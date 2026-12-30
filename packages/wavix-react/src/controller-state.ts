import type { WavixEvent } from "@softistx/wavix-client";
import { Conversation } from "./turns";
import type {
  VoiceClient,
  VoiceConnection,
  VoiceCredentials,
  VoiceSessionOptions,
  VoiceSnapshot,
} from "./types";

const ACTIVE = new Set(["connecting", "listening", "thinking", "speaking"]);

export const INITIAL: VoiceSnapshot = {
  state: "idle",
  muted: false,
  userSpeaking: false,
  transcript: "",
  reply: "",
  turns: [],
  transport: undefined,
  reconnects: 0,
  latency: undefined,
  error: undefined,
  agentError: undefined,
  endReason: undefined,
};

/** What the controller's modules share: the snapshot, its listeners and the session under way. */
export interface ControllerState {
  options: VoiceSessionOptions;
  readonly defaultClient: () => VoiceClient;
  snapshot: VoiceSnapshot;
  readonly listeners: Set<() => void>;
  connection: VoiceConnection | undefined;
  /** The connection whose agent-left is waiting out its grace window. */
  agentLeftOn: VoiceConnection | undefined;
  run: AbortController | undefined;
  conversation: Conversation;
  agentState: "listening" | "thinking" | "speaking";
  muted: boolean;
  /** The credentials of the latest `getSession` of this `start()`, handed to the next call. */
  previous: VoiceCredentials | undefined;
}

export function initialState(
  options: VoiceSessionOptions,
  defaultClient: () => VoiceClient,
): ControllerState {
  return {
    options,
    defaultClient,
    snapshot: INITIAL,
    listeners: new Set(),
    connection: undefined,
    agentLeftOn: undefined,
    run: undefined,
    conversation: new Conversation(),
    agentState: "listening",
    muted: false,
    previous: undefined,
  };
}

export function set(state: ControllerState, patch: Partial<VoiceSnapshot>): void {
  state.snapshot = { ...state.snapshot, ...patch };
  for (const listener of state.listeners) listener();
}

export const active = (state: ControllerState) => ACTIVE.has(state.snapshot.state);

export function onEvent(state: ControllerState, event: WavixEvent): void {
  let patch: Partial<VoiceSnapshot> = {};
  switch (event.type) {
    case "state":
      state.agentState = event.state;
      if (state.connection) patch = { state: event.state };
      break;
    case "speech":
      patch = { userSpeaking: event.phase === "start" };
      break;
    case "latency":
      patch = { latency: event.stages };
      break;
    case "error":
      patch = { agentError: event.code };
      break;
    default:
      if (state.conversation.apply(event)) {
        const turns = state.conversation.snapshot;
        const last = turns.at(-1);
        patch = {
          turns,
          transcript: [...turns].reverse().find((t) => t.user)?.user ?? "",
          reply: last?.agent ?? "",
        };
      }
  }
  if (Object.keys(patch).length > 0) set(state, patch);
  try {
    state.options.onEvent?.(event);
  } catch (error) {
    // The app's listener must not break the session's own handling.
    console.error("wavix: onEvent threw", error);
  }
}
