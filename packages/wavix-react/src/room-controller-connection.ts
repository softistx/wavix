import { roomHandlers } from "./room-controller-events";
import {
  cameraFailed,
  GONE,
  publishFailed,
  type RoomControllerState,
  toError,
} from "./room-controller-state";
import {
  type RoomCredentials,
  type RoomError,
  type RoomErrorCode,
  RoomSessionError,
  type RoomSnapshot,
} from "./room-types";
import { reconnectWithBackoff } from "./session-retry";
import { set } from "./session-store";

/** Codes a retry cannot fix. */
const FINAL: ReadonlySet<RoomErrorCode> = new Set([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "publish-refused",
  "screen-denied",
  "camera-denied",
]);

/** What one connection attempt asks to send. */
export interface Sending {
  publish: boolean;
  screen: boolean;
  camera: boolean;
}

/** What is wanted now. */
export const wantedSending = (state: RoomControllerState): Sending => ({
  publish: state.wantPublish,
  screen: state.wantScreen,
  camera: state.wantCamera,
});

export function teardown(state: RoomControllerState, keepMedia = false): void {
  state.run?.abort();
  state.run = undefined;
  const open = state.connection;
  state.connection = undefined;
  open?.close(keepMedia);
  if (!keepMedia) {
    state.media?.release();
    state.media = undefined;
  }
}

export function fail(state: RoomControllerState, error: RoomError): void {
  teardown(state);
  set(state, { ...GONE, state: "error", error });
  state.options.onError?.(error);
}

export function finish(state: RoomControllerState, endReason: RoomSnapshot["endReason"]): void {
  teardown(state);
  set(state, { ...GONE, state: "ended", endReason });
  if (endReason) state.options.onEnded?.(endReason);
}

/** One connection attempt; resolves once the connection is open, or throws the failure. */
export async function open(
  state: RoomControllerState,
  signal: AbortSignal,
  reconnect: boolean,
  { publish, screen, camera }: Sending,
): Promise<void> {
  const client = state.options.client ?? state.defaultClient();
  const getCredentials = async (): Promise<RoomCredentials> => {
    try {
      const next = await state.options.getCredentials({
        publish: publish || camera,
        camera,
        screen,
        reconnect,
        previous: state.previous,
      });
      state.previous = next;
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
  const handlers = roomHandlers(state, signal, (reason) => {
    if (state.connection) void dropped(state, reason, signal);
    else early = { reason };
  });
  const next = await client.connect(getCredentials, handlers, {
    publish: publish || camera,
    microphone: publish,
    camera,
    screen,
    screenAudio: state.options.screenAudio ?? false,
    ...(state.media ? { reuse: state.media } : {}),
  });
  state.media = next.media;
  if (signal.aborted) {
    next.close();
    state.media = undefined;
    return;
  }
  if (early) {
    next.close(true);
    throw new RoomSessionError(
      "connection-lost",
      early.reason?.message || "the connection dropped while opening",
    );
  }
  state.connection = next;
  next.setMuted(state.muted);
  for (const [name, canvas] of state.canvases) next.setCanvas(name, canvas);
  next.setSubscriptions(state.wanted);
  set(state, {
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

async function dropped(
  state: RoomControllerState,
  reason: Error | null,
  signal: AbortSignal,
): Promise<void> {
  const lost = state.connection;
  state.connection = undefined;
  lost?.close(true);
  if (reason === null) {
    finish(state, "closed");
    return;
  }
  await retry(
    state,
    { code: "connection-lost", message: reason.message || "the connection dropped" },
    signal,
  );
}

/** Reconnects with a new `getCredentials({ reconnect: true, previous })`, or fails once the attempts run out. */
function retry(state: RoomControllerState, cause: RoomError, signal: AbortSignal): Promise<void> {
  return reconnectWithBackoff<RoomError>({
    policy: state.options.reconnect,
    cause,
    signal,
    final: FINAL,
    waiting: () =>
      set(state, {
        state: "reconnecting",
        reconnects: state.snapshot.reconnects + 1,
        peers: [],
        cameras: [],
        screens: [],
      }),
    attempt: () => reopen(state, signal),
    fail: (error) => fail(state, error),
  });
}

/** One reconnect: `undefined` once connected or aborted, else what failed. */
async function reopen(
  state: RoomControllerState,
  signal: AbortSignal,
): Promise<RoomError | undefined> {
  try {
    await open(state, signal, true, wantedSending(state));
    return undefined;
  } catch (error) {
    if (signal.aborted) return undefined;
    const failed = toError(error, "connect-failed");
    // New credentials with no `me` no longer allow publishing: the microphone and
    // the camera stop (and are reported), and the room goes on listening.
    const refused = failed.code === "publish-refused" && !state.previous?.me;
    if (!refused || !(state.wantPublish || state.wantCamera)) return failed;
    if (state.wantPublish) publishFailed(state, failed);
    if (state.wantCamera) {
      state.wantCamera = false;
      cameraFailed(state, failed);
    }
    return listenOnly(state, signal);
  }
}

async function listenOnly(
  state: RoomControllerState,
  signal: AbortSignal,
): Promise<RoomError | undefined> {
  try {
    await open(state, signal, true, { publish: false, screen: state.wantScreen, camera: false });
  } catch (again) {
    if (!signal.aborted) return toError(again, "connect-failed");
  }
  return undefined;
}
