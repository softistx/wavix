import { screenOwner } from "@softistx/wavix-client";
import { cameraFailed, type RoomControllerState } from "./room-controller-state";
import type { RoomHandlers } from "./room-types";
import { set } from "./session-store";

const without = (names: readonly string[], name: string) => names.filter((n) => n !== name);
const withName = (names: readonly string[], name: string) =>
  names.includes(name) ? names : [...names, name];

/** What one connection attempt reports into the snapshot; nothing once `signal` aborts. */
export function roomHandlers(
  state: RoomControllerState,
  signal: AbortSignal,
  onClosed: (reason: Error | null) => void,
): RoomHandlers {
  return {
    signal,
    onPeerJoined: (name) => {
      // A screen broadcast is not a participant: it shows in `screens`.
      if (!signal.aborted && screenOwner(name) === undefined)
        set(state, { peers: withName(state.snapshot.peers, name) });
    },
    onPeerLeft: (name) => {
      if (signal.aborted) return;
      const { peers, cameras, screens } = state.snapshot;
      const owner = screenOwner(name);
      if (owner !== undefined) set(state, { screens: without(screens, owner) });
      else set(state, { peers: without(peers, name), cameras: without(cameras, name) });
    },
    onPeerScreen: (name, on) => {
      if (signal.aborted) return;
      const { screens } = state.snapshot;
      set(state, { screens: on ? withName(screens, name) : without(screens, name) });
    },
    onScreenEnded: (error) => {
      if (signal.aborted) return;
      state.wantScreen = false;
      set(state, error ? { sharing: false, screenError: error } : { sharing: false });
      if (error) state.options.onScreenError?.(error);
    },
    onPeerCamera: (name, on) => {
      if (signal.aborted) return;
      const { cameras } = state.snapshot;
      set(state, { cameras: on ? withName(cameras, name) : without(cameras, name) });
    },
    onCameraEnded: (error) => {
      if (signal.aborted) return;
      state.wantCamera = false;
      cameraFailed(state, error);
    },
    onSubscribeError: (name, error) => {
      if (signal.aborted) return;
      set(state, { subscribeErrors: { ...state.snapshot.subscribeErrors, [name]: error } });
    },
    onClosed: (reason) => {
      if (!signal.aborted) onClosed(reason);
    },
  };
}
