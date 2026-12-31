import {
  active,
  type CallControllerState,
  cameraFailed,
  screenFailed,
  toError,
} from "./call-controller-state";
import { set } from "./session-store";

/** Brings the connection's camera to `cameraWanted`; a failure is reported, never thrown. */
export function applyCamera(state: CallControllerState): Promise<void> {
  state.cameraQueue = state.cameraQueue.then(async () => {
    const current = state.connection;
    if (!current?.setCamera) return;
    const want = state.cameraWanted;
    if (!want && !state.snapshot.cameraOn) return;
    try {
      await current.setCamera(want);
    } catch (cause) {
      if (state.connection !== current) return;
      state.cameraWanted = false;
      cameraFailed(state, toError(cause, "camera-unavailable"));
      return;
    }
    if (state.connection !== current) return;
    set(state, {
      cameraOn: want,
      localPreview: want ? current.localPreview?.() : undefined,
      cameraError: want ? undefined : state.snapshot.cameraError,
    });
  });
  return state.cameraQueue;
}

export async function setCamera(state: CallControllerState, on: boolean): Promise<void> {
  state.cameraWanted = on;
  if (!state.connection) {
    // Before the join, or while reconnecting: shown as asked, applied once connected.
    if (active(state) || state.snapshot.state === "idle") set(state, { cameraOn: on });
    return;
  }
  await applyCamera(state);
}

/** Not queued and no `await` before `setScreen`: the picker must open inside the click. */
export async function startScreenShare(state: CallControllerState): Promise<void> {
  const current = state.connection;
  if (!current?.setScreen || state.screenWanted) return;
  if (!current.screenAllowed) {
    screenFailed(state, {
      code: "screen-unavailable",
      message: "the credentials carry no `screen` to share a screen as",
    });
    return;
  }
  state.screenWanted = true;
  state.screenTurn += 1;
  const turn = state.screenTurn;
  const picked = current.setScreen(true, { audio: state.options.screenAudio === true });
  set(state, { screenError: undefined });
  try {
    await picked;
  } catch (cause) {
    // Stopped or hung up meanwhile: nothing to report. A dropped link is.
    if (turn === state.screenTurn && (state.screenWanted || state.connection !== current))
      screenFailed(state, toError(cause, "screen-unavailable"));
    return;
  }
  if (state.screenWanted && state.connection === current) set(state, { sharing: true });
}

export async function stopScreenShare(state: CallControllerState): Promise<void> {
  state.screenWanted = false;
  state.screenTurn += 1;
  state.media?.stopScreen?.();
  if (state.snapshot.sharing) set(state, { sharing: false });
  try {
    await state.connection?.setScreen?.(false);
  } catch {
    // already stopped
  }
}
