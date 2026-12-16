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
  publishError: undefined,
  subscribeErrors: {},
};

/** Codes a retry cannot fix. */
const FINAL: ReadonlySet<RoomErrorCode> = new Set([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "publish-refused",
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
  setMuted(muted: boolean): void;
  toggleMute(): void;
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

  function fail(error: RoomError): void {
    teardown();
    set({ state: "error", error, publishing: false, peers: [], cameras: [] });
    options.onError?.(error);
  }

  function finish(endReason: RoomSnapshot["endReason"]): void {
    teardown();
    set({ state: "ended", endReason, publishing: false, peers: [], cameras: [] });
    if (endReason) options.onEnded?.(endReason);
  }

  /** One connection attempt; resolves once the connection is open, or throws the failure. */
  async function open(signal: AbortSignal, reconnect: boolean, publish: boolean): Promise<void> {
    const client = options.client ?? defaultClient();
    const getCredentials = async (): Promise<RoomCredentials> => {
      try {
        const next = await options.getCredentials({ publish, reconnect, previous });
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
          if (!signal.aborted) set({ peers: withName(snapshot.peers, name) });
        },
        onPeerLeft: (name) => {
          if (signal.aborted) return;
          set({ peers: without(snapshot.peers, name), cameras: without(snapshot.cameras, name) });
        },
        onPeerCamera: (name, on) => {
          if (signal.aborted) return;
          set({ cameras: on ? withName(snapshot.cameras, name) : without(snapshot.cameras, name) });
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
      { publish, ...(media ? { reuse: media } : {}) },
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
      peers: [],
      cameras: [],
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
      set({ state: "reconnecting", reconnects: snapshot.reconnects + 1, peers: [], cameras: [] });
      await sleep(delayMs * attempt, signal);
      if (signal.aborted) return;
      try {
        await open(signal, true, wantPublish);
        return;
      } catch (error) {
        if (signal.aborted) return;
        last = toError(error, "connect-failed");
      }
    }
    if (!signal.aborted) fail(last);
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
      set({ peers: [], cameras: [], publishError: undefined });
      try {
        await open(signal, false, true);
      } catch (cause) {
        if (signal.aborted) return;
        const error = toError(cause, "connect-failed");
        publishFailed(error);
        // Back to listening: a failure to publish never costs the room.
        try {
          await open(signal, false, false);
        } catch (again) {
          if (!signal.aborted) fail(toError(again, "connect-failed"));
        }
      }
    });
    return publishQueue;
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
      const controller = new AbortController();
      run = controller;
      snapshot = { ...INITIAL, muted, subscriptions: wanted };
      previous = undefined;
      wantPublish = false;
      set({ state: "connecting" });
      try {
        await open(controller.signal, false, false);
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
    setMuted,
    toggleMute: () => setMuted(!muted),
    attachCanvas(name, canvas) {
      if (canvas) canvases.set(name, canvas);
      else canvases.delete(name);
      connection?.setCanvas(name, canvas);
    },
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
