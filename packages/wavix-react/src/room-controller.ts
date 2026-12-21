import { screenName, screenOwner } from "@softistx/wavix-client";
import { normaliseLevel } from "./levels";
import {
  type RoomClient,
  type RoomConnection,
  type RoomCredentials,
  type RoomError,
  type RoomErrorCode,
  type RoomMedia,
  type RoomOptions,
  RoomSessionError,
  type RoomSnapshot,
} from "./room-types";

const ACTIVE = new Set(["connecting", "live", "reconnecting"]);

const INITIAL: RoomSnapshot = {
  state: "idle",
  publishing: false,
  muted: false,
  transport: undefined,
  reconnects: 0,
  error: undefined,
  endReason: undefined,
  subscriptions: [],
  peers: [],
  cameras: [],
  screens: [],
  sharing: false,
  cameraOn: false,
  localPreview: undefined,
  cameraError: undefined,
  screenError: undefined,
  publishError: undefined,
  subscribeErrors: {},
};

/** Codes a retry cannot fix. */
const FINAL: ReadonlySet<RoomErrorCode> = new Set([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "publish-refused",
  "screen-denied",
  "camera-denied",
]);

const KNOWN: ReadonlySet<string> = new Set<RoomErrorCode>([
  "get-credentials-failed",
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "connect-failed",
  "connection-lost",
  "room-full",
  "publish-refused",
  "screen-denied",
  "screen-unavailable",
  "camera-denied",
  "camera-unavailable",
]);

export interface RoomController {
  getSnapshot(): RoomSnapshot;
  subscribe(listener: () => void): () => void;
  /** Joins the room, listening to `subscriptions`. Allowed again after `ended` or `error`. */
  join(): Promise<void>;
  /** Leaves the room and releases the audio and the microphone. */
  leave(): void;
  /** Makes the played set exactly `names`; remembered across reconnects, and applied once connected. */
  setSubscriptions(names: readonly string[]): void;
  /**
   * Starts (true) or stops (false) publishing. Starting asks `getCredentials`
   * for a token with a publish grant and reconnects with it (listening
   * resumes at once); call it from a click, as it asks for the microphone.
   * A failure sets `publishError` and the room goes on listening.
   */
  setPublishing(on: boolean): Promise<void>;
  /**
   * Starts (true) or stops (false) sharing the screen. Starting shows the
   * browser's picker (call it from a click) and, when the current token has no
   * screen grant, reconnects with `getCredentials({ screen: true })`. A failure
   * sets `screenError` and the room goes on.
   */
  setScreenShare(on: boolean): Promise<void>;
  /**
   * Starts (true) or stops (false) publishing this side's camera, on the
   * broadcast of the microphone, with or without a microphone published.
   * Starting opens the camera (the browser's prompt, never at `join()`: call
   * it from a click) and, when the current token has no publish grant,
   * reconnects with `getCredentials({ publish: true, camera: true })`. The
   * camera survives reconnects and stops when the credentials no longer
   * carry `me`. A failure sets `cameraError` and the room goes on.
   */
  setCamera(on: boolean): Promise<void>;
  toggleCamera(): Promise<void>;
  setMuted(muted: boolean): void;
  toggleMute(): void;
  /** Draws `name`'s shared screen on `canvas` (`null` detaches). Survives reconnects. */
  attachScreenCanvas(name: string, canvas: HTMLCanvasElement | null): void;
  /** Draws `name`'s camera on `canvas` (`null` detaches). Survives reconnects. */
  attachCanvas(name: string, canvas: HTMLCanvasElement | null): void;
  /** This side's microphone level, normalised 0..1 (0 when not publishing). */
  localLevel(): number;
  /** Every played voice's level, normalised 0..1. */
  levels(): Map<string, number>;
  /** Who holds the floor now. */
  activeSpeaker(): string | undefined;
  /** Replaces the options (the hook calls it on every render). */
  configure(options: RoomOptions): void;
  /** Releases everything and returns to `idle`, for an unmount. The controller stays usable. */
  release(): void;
}

function toError(cause: unknown, fallback: RoomErrorCode): RoomError {
  if (cause instanceof RoomSessionError) return { code: cause.code, message: cause.message };
  const message = cause instanceof Error ? cause.message : String(cause);
  const code = (cause as { code?: unknown } | null)?.code;
  return {
    code: typeof code === "string" && KNOWN.has(code) ? (code as RoomErrorCode) : fallback,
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

const without = (names: readonly string[], name: string) => names.filter((n) => n !== name);
const withName = (names: readonly string[], name: string) =>
  names.includes(name) ? names : [...names, name];

/**
 * The room's state machine, free of React: `useRoom` subscribes to it.
 * `defaultClient` is used when the options name none.
 */
export function createRoomController(
  initial: RoomOptions,
  defaultClient: () => RoomClient,
): RoomController {
  let options = initial;
  let snapshot = INITIAL;
  const listeners = new Set<() => void>();
  let connection: RoomConnection | undefined;
  let media: RoomMedia | undefined;
  let run: AbortController | undefined;
  let muted = false;
  let wantPublish = false;
  let wantScreen = false;
  let wantCamera = false;
  let wanted: readonly string[] = [];
  let previous: RoomCredentials | undefined;
  const canvases = new Map<string, HTMLCanvasElement>();
  /** Serialises publish changes so a quick double toggle cannot interleave. */
  let publishQueue: Promise<void> = Promise.resolve();

  const set = (patch: Partial<RoomSnapshot>) => {
    snapshot = { ...snapshot, ...patch };
    for (const listener of listeners) listener();
  };
  const active = () => ACTIVE.has(snapshot.state);

  function teardown(keepMedia = false): void {
    run?.abort();
    run = undefined;
    const open = connection;
    connection = undefined;
    open?.close(keepMedia);
    if (!keepMedia) {
      media?.release();
      media = undefined;
    }
  }

  /** What a closed or lost connection leaves behind. */
  const gone = {
    publishing: false,
    sharing: false,
    cameraOn: false,
    localPreview: undefined,
    peers: [],
    cameras: [],
    screens: [],
  } as const;

  function fail(error: RoomError): void {
    teardown();
    set({ ...gone, state: "error", error });
    options.onError?.(error);
  }

  function finish(endReason: RoomSnapshot["endReason"]): void {
    teardown();
    set({ ...gone, state: "ended", endReason });
    if (endReason) options.onEnded?.(endReason);
  }

  /** One connection attempt; resolves once the connection is open, or throws the failure. */
  async function open(
    signal: AbortSignal,
    reconnect: boolean,
    publish: boolean,
    screen: boolean,
    camera: boolean,
  ): Promise<void> {
    const client = options.client ?? defaultClient();
    const getCredentials = async (): Promise<RoomCredentials> => {
      try {
        const next = await options.getCredentials({
          publish: publish || camera,
          camera,
          screen,
          reconnect,
          previous,
        });
        previous = next;
        return next;
      } catch (cause) {
        throw new RoomSessionError(
          "get-credentials-failed",
          toError(cause, "get-credentials-failed").message,
          { cause },
        );
      }
    };
    let early: { reason: Error | null } | undefined;
    const next = await client.connect(
      getCredentials,
      {
        signal,
        onPeerJoined: (name) => {
          // A screen broadcast is not a participant: it shows in `screens`.
          if (!signal.aborted && screenOwner(name) === undefined)
            set({ peers: withName(snapshot.peers, name) });
        },
        onPeerLeft: (name) => {
          if (signal.aborted) return;
          const owner = screenOwner(name);
          if (owner !== undefined) set({ screens: without(snapshot.screens, owner) });
          else
            set({ peers: without(snapshot.peers, name), cameras: without(snapshot.cameras, name) });
        },
        onPeerScreen: (name, on) => {
          if (signal.aborted) return;
          set({ screens: on ? withName(snapshot.screens, name) : without(snapshot.screens, name) });
        },
        onScreenEnded: (error) => {
          if (signal.aborted) return;
          wantScreen = false;
          set(error ? { sharing: false, screenError: error } : { sharing: false });
          if (error) options.onScreenError?.(error);
        },
        onPeerCamera: (name, on) => {
          if (signal.aborted) return;
          set({ cameras: on ? withName(snapshot.cameras, name) : without(snapshot.cameras, name) });
        },
        onCameraEnded: (error) => {
          if (signal.aborted) return;
          wantCamera = false;
          cameraFailed(error);
        },
        onSubscribeError: (name, error) => {
          if (signal.aborted) return;
          set({ subscribeErrors: { ...snapshot.subscribeErrors, [name]: error } });
        },
        onClosed: (reason) => {
          if (signal.aborted) return;
          if (connection) void dropped(reason, signal);
          else early = { reason };
        },
      },
      {
        publish: publish || camera,
        microphone: publish,
        camera,
        screen,
        screenAudio: options.screenAudio ?? false,
        ...(media ? { reuse: media } : {}),
      },
    );
    media = next.media;
    if (signal.aborted) {
      next.close();
      media = undefined;
      return;
    }
    if (early) {
      next.close(true);
      throw new RoomSessionError(
        "connection-lost",
        early.reason?.message || "the connection dropped while opening",
      );
    }
    connection = next;
    next.setMuted(muted);
    for (const [name, canvas] of canvases) next.setCanvas(name, canvas);
    next.setSubscriptions(wanted);
    set({
      state: "live",
      transport: next.transport,
      error: undefined,
      publishing: next.publishing,
      sharing: next.sharing,
      cameraOn: next.cameraOn ?? false,
      localPreview: next.cameraOn ? next.localPreview?.() : undefined,
      peers: [],
      cameras: [],
      screens: [],
    });
  }

  async function dropped(reason: Error | null, signal: AbortSignal): Promise<void> {
    const lost = connection;
    connection = undefined;
    lost?.close(true);
    if (reason === null) {
      finish("closed");
      return;
    }
    await retry(
      { code: "connection-lost", message: reason.message || "the connection dropped" },
      signal,
    );
  }

  /** Reconnects with a new `getCredentials({ reconnect: true, previous })`, or fails once the attempts run out. */
  async function retry(cause: RoomError, signal: AbortSignal): Promise<void> {
    const policy = options.reconnect === false ? { attempts: 0 } : (options.reconnect ?? {});
    const attempts = policy.attempts ?? 2;
    const delayMs = policy.delayMs ?? 500;
    let last = cause;
    for (let attempt = 1; attempt <= attempts && !FINAL.has(last.code); attempt++) {
      if (signal.aborted) return;
      set({
        state: "reconnecting",
        reconnects: snapshot.reconnects + 1,
        peers: [],
        cameras: [],
        screens: [],
      });
      await sleep(delayMs * attempt, signal);
      if (signal.aborted) return;
      try {
        await open(signal, true, wantPublish, wantScreen, wantCamera);
        return;
      } catch (error) {
        if (signal.aborted) return;
        last = toError(error, "connect-failed");
        // New credentials with no `me` no longer allow publishing: the microphone and
        // the camera stop (and are reported), and the room goes on listening.
        if (last.code === "publish-refused" && !previous?.me && (wantPublish || wantCamera)) {
          const refusal = last;
          if (wantPublish) publishFailed(refusal);
          if (wantCamera) {
            wantCamera = false;
            cameraFailed(refusal);
          }
          try {
            await open(signal, true, false, wantScreen, false);
            return;
          } catch (again) {
            if (signal.aborted) return;
            last = toError(again, "connect-failed");
          }
        }
      }
    }
    if (!signal.aborted) fail(last);
  }

  function cameraFailed(error: RoomError): void {
    wantCamera = false;
    set({ cameraOn: false, localPreview: undefined, cameraError: error });
    options.onCameraError?.(error);
  }

  function publishFailed(error: RoomError): void {
    wantPublish = false;
    set({ publishing: false, publishError: error });
    options.onPublishError?.(error);
  }

  /** Brings the room's publishing to `wantPublish`; a failure is reported, never thrown. */
  function applyPublishing(): Promise<void> {
    publishQueue = publishQueue.then(async () => {
      const signal = run?.signal;
      if (!signal || !connection) return;
      const want = wantPublish;
      if (want === snapshot.publishing) return;
      if (!want) {
        const open = connection;
        try {
          await open.setPublishing(false);
        } catch {
          // already stopped
        }
        if (connection === open) set({ publishing: false });
        return;
      }
      // Starting needs a token with a publish grant: reconnect with a new one.
      const old = connection;
      connection = undefined;
      old.close(true);
      set({ peers: [], cameras: [], screens: [], publishError: undefined });
      try {
        await open(signal, false, true, wantScreen, wantCamera);
      } catch (cause) {
        if (signal.aborted) return;
        const error = toError(cause, "connect-failed");
        publishFailed(error);
        // Back to listening: a failure to publish never costs the room.
        try {
          await open(signal, false, false, wantScreen, wantCamera);
        } catch (again) {
          if (!signal.aborted) fail(toError(again, "connect-failed"));
        }
      }
    });
    return publishQueue;
  }

  function screenFailed(error: RoomError): void {
    wantScreen = false;
    set({ sharing: false, screenError: error });
    options.onScreenError?.(error);
  }

  /** Brings the screen share to `wantScreen`; a failure is reported, never thrown. */
  function applyScreen(): Promise<void> {
    publishQueue = publishQueue.then(async () => {
      const signal = run?.signal;
      const current = connection;
      if (!signal || !current) return;
      const want = wantScreen;
      if (want === snapshot.sharing) return;
      if (!want) {
        try {
          await current.setScreen(false);
        } catch {
          // already stopped
        }
        if (connection === current) set({ sharing: false });
        return;
      }
      set({ screenError: undefined });
      if (current.screenAllowed) {
        try {
          await current.setScreen(true);
          if (connection === current) set({ sharing: true });
        } catch (cause) {
          screenFailed(toError(cause, "screen-unavailable"));
        }
        return;
      }
      // The token has no screen grant: reconnect with one (the picker comes first).
      connection = undefined;
      current.close(true);
      set({ ...gone });
      try {
        await open(signal, false, wantPublish, true, wantCamera);
      } catch (cause) {
        if (signal.aborted) return;
        screenFailed(toError(cause, "screen-unavailable"));
        try {
          await open(signal, false, wantPublish, false, wantCamera);
        } catch (again) {
          if (!signal.aborted) fail(toError(again, "connect-failed"));
        }
      }
    });
    return publishQueue;
  }

  /** Brings the camera to `wantCamera`; a failure is reported, never thrown. */
  function applyCamera(): Promise<void> {
    publishQueue = publishQueue.then(async () => {
      const signal = run?.signal;
      const current = connection;
      if (!signal || !current) return;
      const want = wantCamera;
      if (want === snapshot.cameraOn) return;
      if (!want) {
        try {
          await current.setCamera?.(false);
        } catch {
          // already stopped
        }
        if (connection === current) set({ cameraOn: false, localPreview: undefined });
        return;
      }
      set({ cameraError: undefined });
      if (current.cameraAllowed && current.setCamera) {
        try {
          await current.setCamera(true);
          if (connection === current) {
            set({ cameraOn: true, localPreview: current.localPreview?.() });
          }
        } catch (cause) {
          if (connection === current) cameraFailed(toError(cause, "camera-unavailable"));
        }
        return;
      }
      // The token has no publish grant: reconnect with one (the camera prompt comes first).
      connection = undefined;
      current.close(true);
      set({ ...gone });
      try {
        await open(signal, false, wantPublish, wantScreen, true);
      } catch (cause) {
        if (signal.aborted) return;
        cameraFailed(toError(cause, "camera-unavailable"));
        try {
          await open(signal, false, wantPublish, wantScreen, false);
        } catch (again) {
          if (!signal.aborted) fail(toError(again, "connect-failed"));
        }
      }
    });
    return publishQueue;
  }

  async function setCamera(on: boolean): Promise<void> {
    if (!active()) return;
    wantCamera = on;
    await applyCamera();
  }

  function setMuted(value: boolean): void {
    muted = value;
    connection?.setMuted(value);
    if (snapshot.muted !== value) set({ muted: value });
  }

  function attachCanvas(name: string, canvas: HTMLCanvasElement | null): void {
    if (canvas) canvases.set(name, canvas);
    else canvases.delete(name);
    connection?.setCanvas(name, canvas);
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
      const controller = new AbortController();
      run = controller;
      snapshot = { ...INITIAL, muted, subscriptions: wanted };
      previous = undefined;
      wantPublish = false;
      wantScreen = false;
      wantCamera = false;
      set({ state: "connecting" });
      try {
        await open(controller.signal, false, false, false, false);
      } catch (error) {
        if (controller.signal.aborted) return;
        fail(toError(error, "connect-failed"));
      }
    },
    leave() {
      if (!active()) return;
      finish("left");
    },
    setSubscriptions(names) {
      wanted = [...new Set(names)];
      set({ subscriptions: wanted });
      connection?.setSubscriptions(wanted);
    },
    async setPublishing(on) {
      if (!active()) return;
      wantPublish = on;
      await applyPublishing();
    },
    async setScreenShare(on) {
      if (!active()) return;
      wantScreen = on;
      await applyScreen();
    },
    setCamera,
    toggleCamera: () => setCamera(!wantCamera),
    attachScreenCanvas: (name, canvas) => attachCanvas(screenName(name), canvas),
    setMuted,
    toggleMute: () => setMuted(!muted),
    attachCanvas,
    localLevel() {
      return connection ? normaliseLevel(connection.localLevel()) : 0;
    },
    levels() {
      const out = new Map<string, number>();
      if (!connection) return out;
      for (const [name, level] of connection.levels()) out.set(name, normaliseLevel(level));
      return out;
    },
    activeSpeaker: () => connection?.activeSpeaker(),
    configure(next) {
      options = next;
    },
    release() {
      teardown();
      if (active()) set({ ...INITIAL, muted, subscriptions: wanted });
    },
  };
}
