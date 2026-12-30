import { retry, toError } from "./controller-retry";
import { type ControllerState, onEvent, set } from "./controller-state";
import { type VoiceCredentials, type VoiceError, VoiceSessionError } from "./types";

/**
 * How long agent-left waits for the link's own report before it is final. A
 * network drop ends the agent's broadcast and closes the link, in either
 * order and a few milliseconds apart; this is long enough to see the second
 * report and short enough not to be felt.
 */
export const AGENT_LEFT_GRACE_MS = 150;

export function fail(state: ControllerState, error: VoiceError): void {
  teardown(state);
  set(state, { state: "error", error, userSpeaking: false });
  state.options.onError?.(error);
}

export function teardown(state: ControllerState): void {
  state.run?.abort();
  state.run = undefined;
  const open = state.connection;
  state.connection = undefined;
  open?.close();
}

/** One connection attempt; resolves once connected, or throws the failure. */
export async function open(
  state: ControllerState,
  signal: AbortSignal,
  reconnect: boolean,
): Promise<void> {
  const client = state.options.client ?? state.defaultClient();
  const getCredentials = async (): Promise<VoiceCredentials> => {
    try {
      const next = await state.options.getSession({ reconnect, previous: state.previous });
      state.previous = next;
      return next;
    } catch (cause) {
      throw new VoiceSessionError(
        "get-session-failed",
        toError(cause, "get-session-failed").message,
        {
          cause,
        },
      );
    }
  };
  let early: { reason: Error | null } | undefined;
  const next = await client.connect(getCredentials, {
    signal,
    onEvent: (event) => {
      if (!signal.aborted) onEvent(state, event);
    },
    onClosed: (reason) => {
      if (signal.aborted) return;
      if (state.connection) void dropped(state, reason, signal);
      else early = { reason };
    },
    onAgentLeft: () => {
      if (signal.aborted) return;
      if (state.connection) deferAgentLeft(state, state.connection, signal);
      else early = { reason: null };
    },
  });
  if (signal.aborted) {
    next.close();
    return;
  }
  if (early) {
    // The link closed while the connection was still opening.
    next.close();
    throw new VoiceSessionError(
      "connection-lost",
      early.reason?.message || "the connection dropped while opening",
    );
  }
  state.connection = next;
  next.setMuted(state.muted);
  set(state, { state: state.agentState, transport: next.transport, error: undefined });
}

/**
 * A dropped link also ends the agent's broadcast, and the two reports can
 * arrive in either order. Agent-left is final only while the link is still
 * open one tick later: a drop that settles `closed` with an error in between
 * reconnects instead of ending the call.
 */
function deferAgentLeft(
  state: ControllerState,
  lost: NonNullable<ControllerState["connection"]>,
  signal: AbortSignal,
): void {
  state.agentLeftOn = lost;
  setTimeout(() => {
    if (state.agentLeftOn === lost) state.agentLeftOn = undefined;
    if (signal.aborted || state.connection !== lost) return;
    agentLeft(state);
  }, AGENT_LEFT_GRACE_MS);
}

/** The agent's broadcast ended: the session is over, the microphone is released. */
function agentLeft(state: ControllerState): void {
  state.agentState = "listening";
  teardown(state);
  set(state, { state: "ended", endReason: "agent-left", userSpeaking: false });
}

async function dropped(
  state: ControllerState,
  reason: Error | null,
  signal: AbortSignal,
): Promise<void> {
  const lost = state.connection;
  state.connection = undefined;
  lost?.close();
  state.agentState = "listening";
  // A clean close is the room ending (the agent left, or the session's time ran out).
  if (reason === null) {
    // Agent-left was reported first and its grace window is still open: the
    // call ended because the agent left, and keeps saying so.
    const agentGone = lost !== undefined && state.agentLeftOn === lost;
    state.agentLeftOn = undefined;
    teardown(state);
    set(state, {
      state: "ended",
      userSpeaking: false,
      ...(agentGone ? { endReason: "agent-left" as const } : {}),
    });
    return;
  }
  state.agentLeftOn = undefined;
  await retry(
    state,
    { code: "connection-lost", message: reason.message || "the connection dropped" },
    signal,
    { open, fail },
  );
}
