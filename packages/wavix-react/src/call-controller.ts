import type { PlayoutStats } from "@softistx/wavix-client";
import { fail, finish, open, teardown } from "./call-controller-connection";
import { setCamera, startScreenShare, stopScreenShare } from "./call-controller-devices";
import {
  active,
  type CallControllerState,
  INITIAL,
  initialCallState,
  toError,
} from "./call-controller-state";
import type { CallClient, CallLevelSource, CallOptions, CallSnapshot } from "./call-types";
import { normaliseLevel } from "./levels";
import { set, subscribe } from "./session-store";

export { PEER_LEFT_GRACE_MS } from "./call-controller-connection";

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

async function join(state: CallControllerState): Promise<void> {
  if (active(state)) return;
  teardown(state);
  state.screenWanted = false;
  const controller = new AbortController();
  state.run = controller;
  state.snapshot = { ...INITIAL, muted: state.muted, cameraOn: state.cameraWanted };
  state.previous = undefined;
  set(state, { state: "connecting" });
  try {
    await open(state, controller.signal, false);
  } catch (error) {
    if (controller.signal.aborted) return;
    fail(state, toError(error, "connect-failed"));
  }
}

function setMuted(state: CallControllerState, value: boolean): void {
  state.muted = value;
  state.connection?.setMuted(value);
  if (state.snapshot.muted !== value) set(state, { muted: value });
}

function level(state: CallControllerState, source: CallLevelSource): number {
  const { connection } = state;
  if (!connection) return 0;
  return normaliseLevel(source === "local" ? connection.localLevel() : connection.remoteLevel());
}

/**
 * The call's state machine, free of React: `useCall` subscribes to it.
 * `defaultClient` is used when the options name none.
 */
export function createCallController(
  initial: CallOptions,
  defaultClient: () => CallClient,
): CallController {
  const state = initialCallState(initial, defaultClient);
  return {
    getSnapshot: () => state.snapshot,
    subscribe: (listener) => subscribe(state, listener),
    join: () => join(state),
    hangUp() {
      if (!active(state)) return;
      finish(state, "hung-up");
    },
    setMuted: (muted) => setMuted(state, muted),
    toggleMute: () => setMuted(state, !state.muted),
    setCamera: (on) => setCamera(state, on),
    toggleCamera: () => setCamera(state, !state.cameraWanted),
    attachRemoteCanvas(canvas) {
      state.remoteCanvas = canvas;
      state.connection?.setRemoteCanvas?.(canvas);
    },
    startScreenShare: () => startScreenShare(state),
    stopScreenShare: () => stopScreenShare(state),
    attachRemoteScreenCanvas(canvas) {
      state.remoteScreenCanvas = canvas;
      state.connection?.setRemoteScreenCanvas?.(canvas);
    },
    playoutStats(): PlayoutStats | undefined {
      return state.connection?.playoutStats?.();
    },
    level: (source) => level(state, source),
    configure(next) {
      state.options = next;
    },
    release() {
      teardown(state);
      if (active(state))
        set(state, { ...INITIAL, muted: state.muted, cameraOn: state.cameraWanted });
    },
  };
}
