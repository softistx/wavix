import { type CallControllerState, cameraFailed, screenFailed } from "./call-controller-state";
import type { CallError, CallHandlers } from "./call-types";
import { set } from "./session-store";

/** What only the connection module can settle: the link and the peer going away. */
export interface LinkReports {
  onClosed(reason: Error | null): void;
  onPeerLeft(): void;
  onPeerTimeout(error: CallError): void;
}

/** What one connection attempt reports into the snapshot; nothing once `signal` aborts. */
export function callHandlers(
  state: CallControllerState,
  signal: AbortSignal,
  link: LinkReports,
): CallHandlers {
  return {
    signal,
    onPeerJoined: () => {
      if (signal.aborted) return;
      if (state.connection) set(state, { state: "live" });
      else state.peerEarly = true;
    },
    onPeerLeft: () => {
      if (!signal.aborted) link.onPeerLeft();
    },
    onPeerTimeout: () => {
      if (signal.aborted) return;
      link.onPeerTimeout({ code: "peer-timeout", message: "the other person did not join" });
    },
    onPeerCamera: (on) => {
      if (!signal.aborted) set(state, { remoteCamera: on });
    },
    onCameraError: (error) => {
      if (signal.aborted) return;
      state.cameraWanted = false;
      cameraFailed(state, error);
    },
    onPeerScreen: (on) => {
      if (!signal.aborted) set(state, { remoteScreen: on });
    },
    onScreenEnded: (error) => {
      if (signal.aborted) return;
      state.screenWanted = false;
      if (error) screenFailed(state, error);
      else set(state, { sharing: false });
    },
    onClosed: (reason) => {
      if (!signal.aborted) link.onClosed(reason);
    },
  };
}
