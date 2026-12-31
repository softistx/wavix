import { fail, open, type Sending, wantedSending } from "./room-controller-connection";
import {
  cameraFailed,
  GONE,
  publishFailed,
  type RoomControllerState,
  screenFailed,
  toError,
} from "./room-controller-state";
import type { RoomConnection } from "./room-types";
import { set } from "./session-store";

/** Queues `step` after the publish changes already under way. */
function queued(state: RoomControllerState, step: () => Promise<void>): Promise<void> {
  state.publishQueue = state.publishQueue.then(step);
  return state.publishQueue;
}

/**
 * Replaces the connection with one that sends `asked`. A failure is given to
 * `report`, then the room is joined again with `without`.
 */
async function rejoin(
  state: RoomControllerState,
  signal: AbortSignal,
  asked: Sending,
  without: () => Sending,
  report: (cause: unknown) => void,
): Promise<void> {
  try {
    await open(state, signal, false, asked);
  } catch (cause) {
    if (signal.aborted) return;
    report(cause);
    // A failure to send never costs the room.
    try {
      await open(state, signal, false, without());
    } catch (again) {
      if (!signal.aborted) fail(state, toError(again, "connect-failed"));
    }
  }
}

/** Closes `old`, keeping the media, before a `rejoin`. */
function leaveForRejoin(state: RoomControllerState, old: RoomConnection): void {
  state.connection = undefined;
  old.close(true);
}

/** Brings the room's publishing to `wantPublish`; a failure is reported, never thrown. */
export function applyPublishing(state: RoomControllerState): Promise<void> {
  return queued(state, async () => {
    const signal = state.run?.signal;
    const current = state.connection;
    if (!signal || !current) return;
    const want = state.wantPublish;
    if (want === state.snapshot.publishing) return;
    if (!want) {
      try {
        await current.setPublishing(false);
      } catch {
        // already stopped
      }
      if (state.connection === current) set(state, { publishing: false });
      return;
    }
    // Starting needs a token with a publish grant: reconnect with a new one.
    leaveForRejoin(state, current);
    set(state, { peers: [], cameras: [], screens: [], publishError: undefined });
    await rejoin(
      state,
      signal,
      { ...wantedSending(state), publish: true },
      () => ({ ...wantedSending(state), publish: false }),
      (cause) => publishFailed(state, toError(cause, "connect-failed")),
    );
  });
}

/** Brings the screen share to `wantScreen`; a failure is reported, never thrown. */
export function applyScreen(state: RoomControllerState): Promise<void> {
  return queued(state, async () => {
    const signal = state.run?.signal;
    const current = state.connection;
    if (!signal || !current) return;
    const want = state.wantScreen;
    if (want === state.snapshot.sharing) return;
    if (!want) {
      try {
        await current.setScreen(false);
      } catch {
        // already stopped
      }
      if (state.connection === current) set(state, { sharing: false });
      return;
    }
    set(state, { screenError: undefined });
    const report = (cause: unknown) => screenFailed(state, toError(cause, "screen-unavailable"));
    if (current.screenAllowed) {
      try {
        await current.setScreen(true);
        if (state.connection === current) set(state, { sharing: true });
      } catch (cause) {
        report(cause);
      }
      return;
    }
    // The token has no screen grant: reconnect with one (the picker comes first).
    leaveForRejoin(state, current);
    set(state, { ...GONE });
    await rejoin(
      state,
      signal,
      { ...wantedSending(state), screen: true },
      () => ({ ...wantedSending(state), screen: false }),
      report,
    );
  });
}

/** Brings the camera to `wantCamera`; a failure is reported, never thrown. */
export function applyCamera(state: RoomControllerState): Promise<void> {
  return queued(state, async () => {
    const signal = state.run?.signal;
    const current = state.connection;
    if (!signal || !current) return;
    const want = state.wantCamera;
    if (want === state.snapshot.cameraOn) return;
    if (!want) {
      try {
        await current.setCamera?.(false);
      } catch {
        // already stopped
      }
      if (state.connection === current) set(state, { cameraOn: false, localPreview: undefined });
      return;
    }
    set(state, { cameraError: undefined });
    const report = (cause: unknown) => cameraFailed(state, toError(cause, "camera-unavailable"));
    if (current.cameraAllowed && current.setCamera) {
      try {
        await current.setCamera(true);
        if (state.connection === current) {
          set(state, { cameraOn: true, localPreview: current.localPreview?.() });
        }
      } catch (cause) {
        if (state.connection === current) report(cause);
      }
      return;
    }
    // The token has no publish grant: reconnect with one (the camera prompt comes first).
    leaveForRejoin(state, current);
    set(state, { ...GONE });
    await rejoin(
      state,
      signal,
      { ...wantedSending(state), camera: true },
      () => ({ ...wantedSending(state), camera: false }),
      report,
    );
  });
}
