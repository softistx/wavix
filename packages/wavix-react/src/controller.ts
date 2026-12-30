import type { PlayoutStats } from "@softistx/wavix-client";
import { fail, open, teardown } from "./controller-connection";
import { toError } from "./controller-retry";
import { active, type ControllerState, INITIAL, initialState, set } from "./controller-state";
import { normaliseLevel } from "./levels";
import { Conversation } from "./turns";
import type { LevelSource, VoiceClient, VoiceSessionOptions, VoiceSnapshot } from "./types";

export { AGENT_LEFT_GRACE_MS } from "./controller-connection";

export interface VoiceController {
  getSnapshot(): VoiceSnapshot;
  subscribe(listener: () => void): () => void;
  /** Starts a session: asks `getSession`, connects, plays the agent. Allowed again after `ended` or `error`. */
  start(): Promise<void>;
  /** Ends the session and releases the microphone and the audio. */
  end(): void;
  setMuted(muted: boolean): void;
  toggleMute(): void;
  /** The current level of `source`, normalised 0..1 (0 when not connected). */
  level(source: LevelSource): number;
  /** What the reply audio did on this side, when the client reports it. */
  playoutStats(): PlayoutStats | undefined;
  /** Replaces the options (the hook calls it on every render). */
  configure(options: VoiceSessionOptions): void;
  /** Releases the microphone and the audio and returns to `idle`, for an unmount. The controller stays usable. */
  release(): void;
}

async function start(state: ControllerState): Promise<void> {
  if (active(state)) return;
  teardown(state);
  state.conversation = new Conversation();
  state.agentState = "listening";
  const controller = new AbortController();
  state.run = controller;
  state.snapshot = { ...INITIAL, muted: state.muted };
  state.previous = undefined;
  set(state, { state: "connecting" });
  try {
    await open(state, controller.signal, false);
  } catch (error) {
    if (controller.signal.aborted) return;
    fail(state, toError(error, "connect-failed"));
  }
}

function setMuted(state: ControllerState, value: boolean): void {
  state.muted = value;
  state.connection?.setMuted(value);
  if (state.snapshot.muted !== value) set(state, { muted: value });
}

/**
 * The session's state machine, free of React: `useVoiceSession` subscribes to
 * it. `defaultClient` is used when the options name none.
 */
export function createVoiceController(
  initial: VoiceSessionOptions,
  defaultClient: () => VoiceClient,
): VoiceController {
  const state = initialState(initial, defaultClient);
  return {
    getSnapshot: () => state.snapshot,
    subscribe(listener) {
      state.listeners.add(listener);
      return () => state.listeners.delete(listener);
    },
    start: () => start(state),
    end() {
      if (!(active(state) || state.snapshot.state === "idle")) return;
      teardown(state);
      set(state, { state: "ended", userSpeaking: false });
    },
    setMuted: (muted) => setMuted(state, muted),
    toggleMute: () => setMuted(state, !state.muted),
    playoutStats() {
      return state.connection?.playoutStats?.();
    },
    level(source) {
      const { connection } = state;
      if (!connection) return 0;
      return normaliseLevel(source === "mic" ? connection.micLevel() : connection.agentLevel());
    },
    configure(next) {
      state.options = next;
    },
    release() {
      teardown(state);
      if (active(state)) set(state, { ...INITIAL, muted: state.muted });
    },
  };
}
