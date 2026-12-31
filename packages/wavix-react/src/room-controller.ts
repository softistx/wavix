import { screenName } from "@softistx/wavix-client";
import { normaliseLevel } from "./levels";
import { fail, finish, open, teardown } from "./room-controller-connection";
import { applyCamera, applyPublishing, applyScreen } from "./room-controller-devices";
import {
  active,
  INITIAL,
  initialRoomState,
  type RoomControllerState,
  toError,
} from "./room-controller-state";
import type { RoomClient, RoomOptions, RoomSnapshot } from "./room-types";
import { set, subscribe } from "./session-store";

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

async function join(state: RoomControllerState): Promise<void> {
  if (active(state)) return;
  teardown(state);
  const controller = new AbortController();
  state.run = controller;
  state.snapshot = { ...INITIAL, muted: state.muted, subscriptions: state.wanted };
  state.previous = undefined;
  state.wantPublish = false;
  state.wantScreen = false;
  state.wantCamera = false;
  set(state, { state: "connecting" });
  try {
    await open(state, controller.signal, false, { publish: false, screen: false, camera: false });
  } catch (error) {
    if (controller.signal.aborted) return;
    fail(state, toError(error, "connect-failed"));
  }
}

async function setCamera(state: RoomControllerState, on: boolean): Promise<void> {
  if (!active(state)) return;
  state.wantCamera = on;
  await applyCamera(state);
}

function setMuted(state: RoomControllerState, value: boolean): void {
  state.muted = value;
  state.connection?.setMuted(value);
  if (state.snapshot.muted !== value) set(state, { muted: value });
}

function attachCanvas(
  state: RoomControllerState,
  name: string,
  canvas: HTMLCanvasElement | null,
): void {
  if (canvas) state.canvases.set(name, canvas);
  else state.canvases.delete(name);
  state.connection?.setCanvas(name, canvas);
}

function levels(state: RoomControllerState): Map<string, number> {
  const out = new Map<string, number>();
  if (!state.connection) return out;
  for (const [name, level] of state.connection.levels()) out.set(name, normaliseLevel(level));
  return out;
}

/**
 * The room's state machine, free of React: `useRoom` subscribes to it.
 * `defaultClient` is used when the options name none.
 */
export function createRoomController(
  initial: RoomOptions,
  defaultClient: () => RoomClient,
): RoomController {
  const state = initialRoomState(initial, defaultClient);
  return {
    getSnapshot: () => state.snapshot,
    subscribe: (listener) => subscribe(state, listener),
    join: () => join(state),
    leave() {
      if (!active(state)) return;
      finish(state, "left");
    },
    setSubscriptions(names) {
      state.wanted = [...new Set(names)];
      set(state, { subscriptions: state.wanted });
      state.connection?.setSubscriptions(state.wanted);
    },
    async setPublishing(on) {
      if (!active(state)) return;
      state.wantPublish = on;
      await applyPublishing(state);
    },
    async setScreenShare(on) {
      if (!active(state)) return;
      state.wantScreen = on;
      await applyScreen(state);
    },
    setCamera: (on) => setCamera(state, on),
    toggleCamera: () => setCamera(state, !state.wantCamera),
    attachScreenCanvas: (name, canvas) => attachCanvas(state, screenName(name), canvas),
    setMuted: (muted) => setMuted(state, muted),
    toggleMute: () => setMuted(state, !state.muted),
    attachCanvas: (name, canvas) => attachCanvas(state, name, canvas),
    localLevel() {
      return state.connection ? normaliseLevel(state.connection.localLevel()) : 0;
    },
    levels: () => levels(state),
    activeSpeaker: () => state.connection?.activeSpeaker(),
    configure(next) {
      state.options = next;
    },
    release() {
      teardown(state);
      if (active(state))
        set(state, { ...INITIAL, muted: state.muted, subscriptions: state.wanted });
    },
  };
}
