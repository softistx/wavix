import type { PlayoutStats, WavixEvent } from "@softistx/wavix-client";
import { normaliseLevel } from "./levels";
import { Conversation } from "./turns";
import {
  type LevelSource,
  type ReconnectOptions,
  type VoiceClient,
  type VoiceConnection,
  type VoiceCredentials,
  type VoiceError,
  type VoiceErrorCode,
  VoiceSessionError,
  type VoiceSessionOptions,
  type VoiceSnapshot,
} from "./types";

/**
 * How long agent-left waits for the link's own report before it is final. A
 * network drop ends the agent's broadcast and closes the link, in either
 * order and a few milliseconds apart; this is long enough to see the second
 * report and short enough not to be felt.
 */
export const AGENT_LEFT_GRACE_MS = 150;

const ACTIVE = new Set(["connecting", "listening", "thinking", "speaking"]);

const INITIAL: VoiceSnapshot = {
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

/** Codes a retry cannot fix. */
const FINAL: ReadonlySet<VoiceErrorCode> = new Set([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
]);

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

function toError(cause: unknown, fallback: VoiceErrorCode): VoiceError {
  if (cause instanceof VoiceSessionError) return { code: cause.code, message: cause.message };
  const message = cause instanceof Error ? cause.message : String(cause);
  return { code: fallback, message };
}

const sleep = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal.addEventListener(
      "abort",
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true },
    );
  });

/**
 * The session's state machine, free of React: `useVoiceSession` subscribes to
 * it. `defaultClient` is used when the options name none.
 */
export function createVoiceController(
  initial: VoiceSessionOptions,
  defaultClient: () => VoiceClient,
): VoiceController {
  let options = initial;
  let snapshot = INITIAL;
  const listeners = new Set<() => void>();
  let connection: VoiceConnection | undefined;
  /** The connection whose agent-left is waiting out its grace window. */
  let agentLeftOn: VoiceConnection | undefined;
  let run: AbortController | undefined;
  let conversation = new Conversation();
  let agentState: "listening" | "thinking" | "speaking" = "listening";
  let muted = false;
  /** The credentials of the latest `getSession` of this `start()`, handed to the next call. */
  let previous: VoiceCredentials | undefined;

  const set = (patch: Partial<VoiceSnapshot>) => {
    snapshot = { ...snapshot, ...patch };
    for (const listener of listeners) listener();
  };

  const active = () => ACTIVE.has(snapshot.state);

  function fail(error: VoiceError): void {
    teardown();
    set({ state: "error", error, userSpeaking: false });
    options.onError?.(error);
  }

  function teardown(): void {
    run?.abort();
    run = undefined;
    const open = connection;
    connection = undefined;
    open?.close();
  }

  function onEvent(event: WavixEvent): void {
    let patch: Partial<VoiceSnapshot> = {};
    switch (event.type) {
      case "state":
        agentState = event.state;
        if (connection) patch = { state: event.state };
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
        if (conversation.apply(event)) {
          const turns = conversation.snapshot;
          const last = turns.at(-1);
          patch = {
            turns,
            transcript: [...turns].reverse().find((t) => t.user)?.user ?? "",
            reply: last?.agent ?? "",
          };
        }
    }
    if (Object.keys(patch).length > 0) set(patch);
    try {
      options.onEvent?.(event);
    } catch (error) {
      // The app's listener must not break the session's own handling.
      console.error("wavix: onEvent threw", error);
    }
  }

  /** One connection attempt; resolves once connected, or throws the failure. */
  async function open(signal: AbortSignal, reconnect: boolean): Promise<void> {
    const client = options.client ?? defaultClient();
    const getCredentials = async (): Promise<VoiceCredentials> => {
      try {
        const next = await options.getSession({ reconnect, previous });
        previous = next;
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
        if (!signal.aborted) onEvent(event);
      },
      onClosed: (reason) => {
        if (signal.aborted) return;
        if (connection) void dropped(reason, signal);
        else early = { reason };
      },
      onAgentLeft: () => {
        if (signal.aborted) return;
        if (connection) deferAgentLeft(connection, signal);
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
    connection = next;
    next.setMuted(muted);
    set({ state: agentState, transport: next.transport, error: undefined });
  }

  /**
   * A dropped link also ends the agent's broadcast, and the two reports can
   * arrive in either order. Agent-left is final only while the link is still
   * open one tick later: a drop that settles `closed` with an error in between
   * reconnects instead of ending the call.
   */
  function deferAgentLeft(lost: VoiceConnection, signal: AbortSignal): void {
    agentLeftOn = lost;
    setTimeout(() => {
      if (agentLeftOn === lost) agentLeftOn = undefined;
      if (signal.aborted || connection !== lost) return;
      agentLeft();
    }, AGENT_LEFT_GRACE_MS);
  }

  /** The agent's broadcast ended: the session is over, the microphone is released. */
  function agentLeft(): void {
    agentState = "listening";
    teardown();
    set({ state: "ended", endReason: "agent-left", userSpeaking: false });
  }

  async function dropped(reason: Error | null, signal: AbortSignal): Promise<void> {
    const lost = connection;
    connection = undefined;
    lost?.close();
    agentState = "listening";
    // A clean close is the room ending (the agent left, or the session's time ran out).
    if (reason === null) {
      // Agent-left was reported first and its grace window is still open: the
      // call ended because the agent left, and keeps saying so.
      const agentGone = lost !== undefined && agentLeftOn === lost;
      agentLeftOn = undefined;
      teardown();
      set({
        state: "ended",
        userSpeaking: false,
        ...(agentGone ? { endReason: "agent-left" as const } : {}),
      });
      return;
    }
    agentLeftOn = undefined;
    await retry(
      { code: "connection-lost", message: reason.message || "the connection dropped" },
      signal,
    );
  }

  /** Reconnects with a new `getSession({ reconnect: true, previous })`, or fails once the attempts run out. */
  async function retry(cause: VoiceError, signal: AbortSignal): Promise<void> {
    const policy: ReconnectOptions =
      options.reconnect === false ? { attempts: 0 } : (options.reconnect ?? {});
    const attempts = policy.attempts ?? 2;
    const delayMs = policy.delayMs ?? 500;
    let last = cause;
    for (let attempt = 1; attempt <= attempts && !FINAL.has(last.code); attempt++) {
      if (signal.aborted) return;
      set({ state: "connecting", reconnects: snapshot.reconnects + 1, userSpeaking: false });
      await sleep(delayMs * attempt, signal);
      if (signal.aborted) return;
      try {
        await open(signal, true);
        return;
      } catch (error) {
        if (signal.aborted) return;
        last = toError(error, "connect-failed");
      }
    }
    if (!signal.aborted) fail(last);
  }

  function setMuted(value: boolean): void {
    muted = value;
    connection?.setMuted(value);
    if (snapshot.muted !== value) set({ muted: value });
  }

  return {
    getSnapshot: () => snapshot,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    async start() {
      if (active()) return;
      teardown();
      conversation = new Conversation();
      agentState = "listening";
      const controller = new AbortController();
      run = controller;
      snapshot = { ...INITIAL, muted };
      previous = undefined;
      set({ state: "connecting" });
      try {
        await open(controller.signal, false);
      } catch (error) {
        if (controller.signal.aborted) return;
        fail(toError(error, "connect-failed"));
      }
    },
    end() {
      if (!(active() || snapshot.state === "idle")) return;
      teardown();
      set({ state: "ended", userSpeaking: false });
    },
    setMuted,
    toggleMute: () => setMuted(!muted),
    playoutStats() {
      return connection?.playoutStats?.();
    },
    level(source) {
      if (!connection) return 0;
      return normaliseLevel(source === "mic" ? connection.micLevel() : connection.agentLevel());
    },
    configure(next) {
      options = next;
    },
    release() {
      teardown();
      if (active()) set({ ...INITIAL, muted });
    },
  };
}
