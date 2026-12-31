import { applyCamera } from "./call-controller-devices";
import { callHandlers } from "./call-controller-events";
import { type CallControllerState, toError } from "./call-controller-state";
import {
  type CallConnection,
  type CallCredentials,
  type CallError,
  type CallErrorCode,
  CallSessionError,
  type CallSnapshot,
} from "./call-types";
import { reconnectWithBackoff } from "./session-retry";
import { set } from "./session-store";

/**
 * How long peer-left waits for the link's own report before it is final. A
 * network drop ends the peer's broadcast and closes the link, in either order
 * and a few milliseconds apart; this is long enough to see the second report
 * and short enough not to be felt.
 */
export const PEER_LEFT_GRACE_MS = 150;

/** Codes a retry cannot fix. */
const FINAL: ReadonlySet<CallErrorCode> = new Set([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "peer-timeout",
  "camera-denied",
  "camera-unavailable",
]);

/** Stops the run and closes the link; `keepMedia` leaves the microphone open for a reconnect. */
export function teardown(state: CallControllerState, keepMedia = false): void {
  state.run?.abort();
  state.run = undefined;
  if (!keepMedia) {
    state.screenWanted = false;
    state.screenTurn += 1;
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
  if (Object.entries(cleared).some(([k, v]) => state.snapshot[k as keyof CallSnapshot] !== v)) {
    set(state, cleared);
  }
  const open = state.connection;
  state.connection = undefined;
  open?.close(keepMedia);
  if (!keepMedia) {
    state.media?.release();
    state.media = undefined;
  }
}

export function fail(state: CallControllerState, error: CallError): void {
  teardown(state);
  set(state, { state: "error", error });
  state.options.onError?.(error);
}

export function finish(state: CallControllerState, endReason: CallSnapshot["endReason"]): void {
  teardown(state);
  set(state, { state: "ended", endReason });
  if (endReason) state.options.onEnded?.(endReason);
}

/** One connection attempt; resolves once this side is in the room, or throws the failure. */
export async function open(
  state: CallControllerState,
  signal: AbortSignal,
  reconnect: boolean,
): Promise<void> {
  const client = state.options.client ?? state.defaultClient();
  const getCredentials = async (): Promise<CallCredentials> => {
    try {
      const next = await state.options.getCredentials({ reconnect, previous: state.previous });
      state.previous = next;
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
  state.peerEarly = false;
  const handlers = callHandlers(state, signal, {
    onClosed: (reason) => {
      if (state.connection) void dropped(state, reason, signal);
      else early = { reason };
    },
    onPeerLeft: () => {
      if (state.connection) deferPeerLeft(state, state.connection, signal);
      else early = { reason: null };
    },
    onPeerTimeout: (error) => fail(state, error),
  });
  const next = await client.connect(getCredentials, handlers, state.media);
  state.media = next.media;
  if (signal.aborted) {
    next.close();
    state.media = undefined;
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
  connected(state, next);
}

/** Takes `next` as the call's connection and gives it what was asked meanwhile. */
function connected(state: CallControllerState, next: CallConnection): void {
  state.connection = next;
  next.setMuted(state.muted);
  next.setRemoteCanvas?.(state.remoteCanvas);
  next.setRemoteScreenCanvas?.(state.remoteScreenCanvas);
  // Stopped while this connection was being opened: it must not keep sharing.
  if (!state.screenWanted && next.sharing) void next.setScreen?.(false);
  state.screenWanted &&= next.sharing === true;
  set(state, {
    sharing: state.screenWanted,
    state: state.peerEarly ? "live" : "waiting-peer",
    transport: next.transport,
    error: undefined,
  });
  if (state.cameraWanted || state.snapshot.cameraOn) void applyCamera(state);
}

/**
 * A dropped link also ends the peer's broadcast, and the two reports can
 * arrive in either order. Peer-left is final only while the link is still
 * open one tick later: a drop that settles `closed` with an error in between
 * reconnects instead of ending the call.
 */
function deferPeerLeft(
  state: CallControllerState,
  lost: CallConnection,
  signal: AbortSignal,
): void {
  state.peerLeftOn = lost;
  setTimeout(() => {
    if (state.peerLeftOn === lost) state.peerLeftOn = undefined;
    if (signal.aborted || state.connection !== lost) return;
    finish(state, "peer-left");
  }, PEER_LEFT_GRACE_MS);
}

async function dropped(
  state: CallControllerState,
  reason: Error | null,
  signal: AbortSignal,
): Promise<void> {
  const lost = state.connection;
  state.connection = undefined;
  lost?.close(true);
  // A clean close is the room ending (the peer left, or the session's time ran out).
  if (reason === null) {
    const peerGone = lost !== undefined && state.peerLeftOn === lost;
    state.peerLeftOn = undefined;
    finish(state, peerGone ? "peer-left" : "closed");
    return;
  }
  state.peerLeftOn = undefined;
  await retry(
    state,
    { code: "connection-lost", message: reason.message || "the connection dropped" },
    signal,
  );
}

/** Reconnects with a new `getCredentials({ reconnect: true, previous })`, or fails once the attempts run out. */
function retry(state: CallControllerState, cause: CallError, signal: AbortSignal): Promise<void> {
  return reconnectWithBackoff<CallError>({
    policy: state.options.reconnect,
    cause,
    signal,
    final: FINAL,
    waiting: () =>
      set(state, {
        state: "reconnecting",
        remoteScreen: false,
        reconnects: state.snapshot.reconnects + 1,
      }),
    attempt: async () => {
      try {
        await open(state, signal, true);
      } catch (error) {
        if (!signal.aborted) return toError(error, "connect-failed");
      }
      return undefined;
    },
    fail: (error) => fail(state, error),
  });
}
