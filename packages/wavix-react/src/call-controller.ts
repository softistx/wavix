import type { PlayoutStats } from "@softistx/wavix-client";
import {
  type CallClient,
  type CallConnection,
  type CallCredentials,
  type CallError,
  type CallErrorCode,
  type CallLevelSource,
  type CallMedia,
  type CallOptions,
  CallSessionError,
  type CallSnapshot,
} from "./call-types";
import { normaliseLevel } from "./levels";

/**
 * How long peer-left waits for the link's own report before it is final. A
 * network drop ends the peer's broadcast and closes the link, in either order
 * and a few milliseconds apart; this is long enough to see the second report
 * and short enough not to be felt.
 */
export const PEER_LEFT_GRACE_MS = 150;

const ACTIVE = new Set(["connecting", "waiting-peer", "live", "reconnecting"]);

const INITIAL: CallSnapshot = {
  state: "idle",
  muted: false,
  transport: undefined,
  reconnects: 0,
  error: undefined,
  endReason: undefined,
  cameraOn: false,
  localPreview: undefined,
  remoteCamera: false,
  cameraError: undefined,
  sharing: false,
  remoteScreen: false,
  screenError: undefined,
};

/** Codes a retry cannot fix. */
const FINAL: ReadonlySet<CallErrorCode> = new Set([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "peer-timeout",
  "camera-denied",
  "camera-unavailable",
]);

const KNOWN: ReadonlySet<string> = new Set<CallErrorCode>([
  "get-credentials-failed",
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "connect-failed",
  "peer-timeout",
  "connection-lost",
  "camera-denied",
  "camera-unavailable",
  "screen-denied",
  "screen-unavailable",
]);

export interface CallController {
  getSnapshot(): CallSnapshot;
  subscribe(listener: () => void): () => void;
  /** Joins the call: asks for the microphone, then `getCredentials`, connects and publishes. Allowed again after `ended` or `error`. */
  join(): Promise<void>;
  /** Ends the call and releases the microphone and the audio. */
  hangUp(): void;
  setMuted(muted: boolean): void;
  toggleMute(): void;
  /**
   * Turns the camera on or off. Before the call is joined it records the wish
   * and the camera starts with the call. A failure sets `cameraError` and
   * never ends the call.
   */
  setCamera(on: boolean): Promise<void>;
  toggleCamera(): Promise<void>;
  /** Draws the other person's camera on `canvas` (`null` detaches). Survives reconnects. */
  attachRemoteCanvas(canvas: HTMLCanvasElement | null): void;
  /**
   * Shares the screen. Shows the browser's picker at once (call it from a
   * click). Does nothing unless this side is in the room. A failure sets
   * `screenError` and never ends the call.
   */
  startScreenShare(): Promise<void>;
  /** Stops sharing the screen. */
  stopScreenShare(): Promise<void>;
  /** Draws the other person's screen on `canvas` (`null` detaches). Survives reconnects. */
  attachRemoteScreenCanvas(canvas: HTMLCanvasElement | null): void;
  /** The current level of `source`, normalised 0..1 (0 when not connected). */
  level(source: CallLevelSource): number;
  /** What the peer's audio did on this side, when the client reports it. */
  playoutStats(): PlayoutStats | undefined;
  /** Replaces the options (the hook calls it on every render). */
  configure(options: CallOptions): void;
  /** Releases the microphone and the audio and returns to `idle`, for an unmount. The controller stays usable. */
  release(): void;
}

function toError(cause: unknown, fallback: CallErrorCode): CallError {
  if (cause instanceof CallSessionError) return { code: cause.code, message: cause.message };
  const message = cause instanceof Error ? cause.message : String(cause);
  const code = (cause as { code?: unknown } | null)?.code;
  return {
    code: typeof code === "string" && KNOWN.has(code) ? (code as CallErrorCode) : fallback,
    message,
  };
}

const sleep = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal.addEventListener(
      "abort",
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true },
    );
  });

/**
 * The call's state machine, free of React: `useCall` subscribes to it.
 * `defaultClient` is used when the options name none.
 */
export function createCallController(
  initial: CallOptions,
  defaultClient: () => CallClient,
): CallController {
  let options = initial;
  let snapshot = INITIAL;
  const listeners = new Set<() => void>();
  let connection: CallConnection | undefined;
  /** The microphone and audio contexts, kept across reconnects of one `join()`. */
  let media: CallMedia | undefined;
  /** The connection whose peer-left is waiting out its grace window. */
  let peerLeftOn: CallConnection | undefined;
  let run: AbortController | undefined;
  let muted = false;
  /** The peer joined while the connection was still opening. */
  let peerEarly = false;
  let previous: CallCredentials | undefined;
  let cameraWanted = initial.video === true;
  let remoteCanvas: HTMLCanvasElement | null = null;
  /** Serialises camera changes so a quick double toggle cannot interleave. */
  let cameraQueue: Promise<void> = Promise.resolve();
  let screenWanted = false;
  /** Bumped by every start, stop and new call, so a late picker result is dropped. */
  let screenTurn = 0;
  let remoteScreenCanvas: HTMLCanvasElement | null = null;

  const set = (patch: Partial<CallSnapshot>) => {
    snapshot = { ...snapshot, ...patch };
    for (const listener of listeners) listener();
  };

  const active = () => ACTIVE.has(snapshot.state);

  /** Stops the run and closes the link; `keepMedia` leaves the microphone open for a reconnect. */
  function teardown(keepMedia = false): void {
    run?.abort();
    run = undefined;
    if (!keepMedia) {
      screenWanted = false;
      screenTurn += 1;
    }
    const cleared = keepMedia
      ? { remoteCamera: false, remoteScreen: false }
      : {
          cameraOn: false,
          localPreview: undefined,
          remoteCamera: false,
          sharing: false,
          remoteScreen: false,
        };
    if (Object.entries(cleared).some(([k, v]) => snapshot[k as keyof CallSnapshot] !== v)) {
      set(cleared);
    }
    const open = connection;
    connection = undefined;
    open?.close(keepMedia);
    if (!keepMedia) {
      media?.release();
      media = undefined;
    }
  }

  function fail(error: CallError): void {
    teardown();
    set({ state: "error", error });
    options.onError?.(error);
  }

  function finish(endReason: CallSnapshot["endReason"]): void {
    teardown();
    set({ state: "ended", endReason });
    if (endReason) options.onEnded?.(endReason);
  }

  /** One connection attempt; resolves once this side is in the room, or throws the failure. */
  async function open(signal: AbortSignal, reconnect: boolean): Promise<void> {
    const client = options.client ?? defaultClient();
    const getCredentials = async (): Promise<CallCredentials> => {
      try {
        const next = await options.getCredentials({ reconnect, previous });
        previous = next;
        return next;
      } catch (cause) {
        throw new CallSessionError(
          "get-credentials-failed",
          toError(cause, "get-credentials-failed").message,
          { cause },
        );
      }
    };
    let early: { reason: Error | null } | undefined;
    peerEarly = false;
    const next = await client.connect(
      getCredentials,
      {
        signal,
        onPeerJoined: () => {
          if (signal.aborted) return;
          if (connection) set({ state: "live" });
          else peerEarly = true;
        },
        onPeerLeft: () => {
          if (signal.aborted) return;
          if (connection) deferPeerLeft(connection, signal);
          else early = { reason: null };
        },
        onPeerTimeout: () => {
          if (signal.aborted) return;
          fail({ code: "peer-timeout", message: "the other person did not join" });
        },
        onPeerCamera: (on) => {
          if (signal.aborted) return;
          set({ remoteCamera: on });
        },
        onCameraError: (error) => {
          if (signal.aborted) return;
          cameraWanted = false;
          cameraFailed(error);
        },
        onPeerScreen: (on) => {
          if (signal.aborted) return;
          set({ remoteScreen: on });
        },
        onScreenEnded: (error) => {
          if (signal.aborted) return;
          screenWanted = false;
          if (error) screenFailed(error);
          else set({ sharing: false });
        },
        onClosed: (reason) => {
          if (signal.aborted) return;
          if (connection) void dropped(reason, signal);
          else early = { reason };
        },
      },
      media,
    );
    media = next.media;
    if (signal.aborted) {
      next.close();
      media = undefined;
      return;
    }
    if (early) {
      // The link closed while the connection was still opening.
      next.close(true);
      throw new CallSessionError(
        "connection-lost",
        early.reason?.message || "the connection dropped while opening",
      );
    }
    connection = next;
    next.setMuted(muted);
    next.setRemoteCanvas?.(remoteCanvas);
    next.setRemoteScreenCanvas?.(remoteScreenCanvas);
    // Stopped while this connection was being opened: it must not keep sharing.
    if (!screenWanted && next.sharing) void next.setScreen?.(false);
    screenWanted &&= next.sharing === true;
    set({
      sharing: screenWanted,
      state: peerEarly ? "live" : "waiting-peer",
      transport: next.transport,
      error: undefined,
    });
    if (cameraWanted || snapshot.cameraOn) void applyCamera();
  }

  /**
   * A dropped link also ends the peer's broadcast, and the two reports can
   * arrive in either order. Peer-left is final only while the link is still
   * open one tick later: a drop that settles `closed` with an error in between
   * reconnects instead of ending the call.
   */
  function deferPeerLeft(lost: CallConnection, signal: AbortSignal): void {
    peerLeftOn = lost;
    setTimeout(() => {
      if (peerLeftOn === lost) peerLeftOn = undefined;
      if (signal.aborted || connection !== lost) return;
      finish("peer-left");
    }, PEER_LEFT_GRACE_MS);
  }

  async function dropped(reason: Error | null, signal: AbortSignal): Promise<void> {
    const lost = connection;
    connection = undefined;
    lost?.close(true);
    // A clean close is the room ending (the peer left, or the session's time ran out).
    if (reason === null) {
      const peerGone = lost !== undefined && peerLeftOn === lost;
      peerLeftOn = undefined;
      finish(peerGone ? "peer-left" : "closed");
      return;
    }
    peerLeftOn = undefined;
    await retry(
      { code: "connection-lost", message: reason.message || "the connection dropped" },
      signal,
    );
  }

  /** Reconnects with a new `getCredentials({ reconnect: true, previous })`, or fails once the attempts run out. */
  async function retry(cause: CallError, signal: AbortSignal): Promise<void> {
    const policy = options.reconnect === false ? { attempts: 0 } : (options.reconnect ?? {});
    const attempts = policy.attempts ?? 2;
    const delayMs = policy.delayMs ?? 500;
    let last = cause;
    for (let attempt = 1; attempt <= attempts && !FINAL.has(last.code); attempt++) {
      if (signal.aborted) return;
      set({ state: "reconnecting", remoteScreen: false, reconnects: snapshot.reconnects + 1 });
      await sleep(delayMs * attempt, signal);
      if (signal.aborted) return;
      try {
        await open(signal, true);
        return;
      } catch (error) {
        if (signal.aborted) return;
        last = toError(error, "connect-failed");
      }
    }
    if (!signal.aborted) fail(last);
  }

  function cameraFailed(error: CallError): void {
    set({ cameraOn: false, localPreview: undefined, cameraError: error });
    options.onCameraError?.(error);
  }

  /** Brings the connection's camera to `cameraWanted`; a failure is reported, never thrown. */
  function applyCamera(): Promise<void> {
    cameraQueue = cameraQueue.then(async () => {
      const open = connection;
      if (!open?.setCamera) return;
      const want = cameraWanted;
      if (!want && !snapshot.cameraOn) return;
      try {
        await open.setCamera(want);
      } catch (cause) {
        if (connection !== open) return;
        cameraWanted = false;
        cameraFailed(toError(cause, "camera-unavailable"));
        return;
      }
      if (connection !== open) return;
      set({
        cameraOn: want,
        localPreview: want ? open.localPreview?.() : undefined,
        cameraError: want ? undefined : snapshot.cameraError,
      });
    });
    return cameraQueue;
  }

  function screenFailed(error: CallError): void {
    screenWanted = false;
    set({ sharing: false, screenError: error });
    options.onScreenError?.(error);
  }

  /** Not queued and no `await` before `setScreen`: the picker must open inside the click. */
  async function startScreenShare(): Promise<void> {
    const open = connection;
    if (!open?.setScreen || screenWanted) return;
    if (!open.screenAllowed) {
      screenFailed({
        code: "screen-unavailable",
        message: "the credentials carry no `screen` to share a screen as",
      });
      return;
    }
    screenWanted = true;
    screenTurn += 1;
    const turn = screenTurn;
    const picked = open.setScreen(true, { audio: options.screenAudio === true });
    set({ screenError: undefined });
    try {
      await picked;
    } catch (cause) {
      // Stopped or hung up meanwhile: nothing to report. A dropped link is.
      if (turn === screenTurn && (screenWanted || connection !== open))
        screenFailed(toError(cause, "screen-unavailable"));
      return;
    }
    if (screenWanted && connection === open) set({ sharing: true });
  }

  async function stopScreenShare(): Promise<void> {
    screenWanted = false;
    screenTurn += 1;
    media?.stopScreen?.();
    if (snapshot.sharing) set({ sharing: false });
    try {
      await connection?.setScreen?.(false);
    } catch {
      // already stopped
    }
  }

  async function setCamera(on: boolean): Promise<void> {
    cameraWanted = on;
    if (!connection) {
      // Before the join, or while reconnecting: shown as asked, applied once connected.
      if (active() || snapshot.state === "idle") set({ cameraOn: on });
      return;
    }
    await applyCamera();
  }

  function setMuted(value: boolean): void {
    muted = value;
    connection?.setMuted(value);
    if (snapshot.muted !== value) set({ muted: value });
  }

  return {
    getSnapshot: () => snapshot,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    async join() {
      if (active()) return;
      teardown();
      screenWanted = false;
      const controller = new AbortController();
      run = controller;
      snapshot = { ...INITIAL, muted, cameraOn: cameraWanted };
      previous = undefined;
      set({ state: "connecting" });
      try {
        await open(controller.signal, false);
      } catch (error) {
        if (controller.signal.aborted) return;
        fail(toError(error, "connect-failed"));
      }
    },
    hangUp() {
      if (!active()) return;
      finish("hung-up");
    },
    setMuted,
    toggleMute: () => setMuted(!muted),
    setCamera,
    toggleCamera: () => setCamera(!cameraWanted),
    attachRemoteCanvas(canvas) {
      remoteCanvas = canvas;
      connection?.setRemoteCanvas?.(canvas);
    },
    startScreenShare,
    stopScreenShare,
    attachRemoteScreenCanvas(canvas) {
      remoteScreenCanvas = canvas;
      connection?.setRemoteScreenCanvas?.(canvas);
    },
    playoutStats() {
      return connection?.playoutStats?.();
    },
    level(source) {
      if (!connection) return 0;
      return normaliseLevel(
        source === "local" ? connection.localLevel() : connection.remoteLevel(),
      );
    },
    configure(next) {
      options = next;
    },
    release() {
      teardown();
      if (active()) set({ ...INITIAL, muted, cameraOn: cameraWanted });
    },
  };
}
