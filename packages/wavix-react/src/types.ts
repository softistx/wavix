import type {
  PlayoutStats,
  TransportInfo,
  TransportTokens,
  WavixEvent,
} from "@softistx/wavix-client";

/**
 * Where the session is, from the user's side. `idle` before `start()`;
 * `listening`, `thinking` and `speaking` follow the agent's `state` events.
 */
export type VoiceState =
  | "idle"
  | "connecting"
  | "listening"
  | "thinking"
  | "speaking"
  | "ended"
  | "error";

/** What your API returns to the browser to start a session. */
export interface VoiceCredentials {
  /** The relay's https URL; with tokens, its path is `wavix/<app>/<room>`. */
  url: string;
  /** From `mintForTransports` (or `mint`, one transport only). Omit against a dev relay. */
  token?: string | TransportTokens;
  /** Hex SHA-256 of a self-signed relay certificate (dev only). */
  certificateFingerprint?: string;
  /**
   * A prefix for the broadcast names, relative to the room the relay URL
   * dials. Default `""`: the names are `<user>` and `<agent>`, which the
   * token's grant is relative to. Never the room path itself.
   */
  root?: string;
  /** The broadcast the user publishes under the root, e.g. `u-42`. */
  user: string;
  /** The agent's broadcast under the root (default `agent`). */
  agent?: string;
}

/** Why a session failed. `code` is stable; `message` is for logs, not for users. */
export interface VoiceError {
  code: VoiceErrorCode;
  message: string;
}

export type VoiceErrorCode =
  /** `getSession` threw or rejected. */
  | "get-session-failed"
  /** The user refused the microphone. */
  | "mic-denied"
  /** No microphone, or it could not be opened or fed. */
  | "mic-unavailable"
  /** The browser lacks WebCodecs audio or Web Audio (see the browser matrix in the docs). Not retried. */
  | "unsupported-browser"
  /** The relay refused or could not be reached. */
  | "connect-failed"
  /** The agent did not announce its broadcast in time. */
  | "agent-timeout"
  /** The connection dropped and the reconnect attempts ran out. */
  | "connection-lost";

/** An error a `VoiceClient` throws with a code the controller keeps. */
export class VoiceSessionError extends Error {
  readonly code: VoiceErrorCode;
  constructor(code: VoiceErrorCode, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "VoiceSessionError";
    this.code = code;
  }
}

/** One turn of the conversation: what the user said and what the agent answered. */
export interface VoiceTurn {
  turn: number;
  /** The user's words so far (a partial until `userFinal`). */
  user: string;
  userFinal: boolean;
  /** The agent's reply, sentence by sentence, joined. */
  agent: string;
  /** True when the user cut the reply off. */
  interrupted: boolean;
}

/** Why a session reached `ended` on its own (a session the user ended has no reason). */
export type VoiceEndReason =
  /** The agent's broadcast went away: it left the room or its session timed out. */
  "agent-left";

/** Everything a UI shows, as one immutable snapshot. */
export interface VoiceSnapshot {
  state: VoiceState;
  muted: boolean;
  /** True while the agent hears the user speak (`speech` events). */
  userSpeaking: boolean;
  /** The user's words in the latest turn. */
  transcript: string;
  /** The agent's reply in the latest turn. */
  reply: string;
  turns: readonly VoiceTurn[];
  /** The transport of the current connection. */
  transport: TransportInfo | undefined;
  /** How many times the connection was re-established after a drop. */
  reconnects: number;
  /** The agent's latest per-stage latency (ms), from `latency` events. */
  latency: Readonly<Record<string, number>> | undefined;
  /** Set when `state` is `error`. */
  error: VoiceError | undefined;
  /** The code of the agent's latest `error` event (a turn failed; the session goes on). */
  agentError: string | undefined;
  /** Set when `state` is `ended` and the user did not end it. */
  endReason: VoiceEndReason | undefined;
}

/** What `VoiceClient.connect` calls back. */
export interface VoiceHandlers {
  /** Aborted when the session is ended or replaced: stop and release what you hold. */
  signal: AbortSignal;
  onEvent(event: WavixEvent): void;
  /** The connection ended without `close()`: `null` is a clean close, an `Error` a failure. */
  onClosed(reason: Error | null): void;
  /** The agent's broadcast went away while the link to the relay is still up. */
  onAgentLeft(): void;
}

/** A live connection, as the controller drives it. */
export interface VoiceConnection {
  readonly transport: TransportInfo;
  setMuted(muted: boolean): void;
  /** The microphone's level now: an RMS, 0 to 1 (not yet normalised). */
  micLevel(): number;
  /** The agent's voice level now: an RMS, 0 to 1. */
  agentLevel(): number;
  /** What the reply audio did on this side (frames played, peak level), when the client keeps it. */
  playoutStats?(): PlayoutStats;
  close(): void;
}

/**
 * The seam over `@softistx/wavix-client`. `createBrowserClient()` is the real
 * one; tests pass a fake. `connect` gets the microphone first, then calls
 * `getCredentials` (so a permission prompt never eats the token's 60 seconds),
 * then connects.
 */
export interface VoiceClient {
  connect(
    getCredentials: () => Promise<VoiceCredentials>,
    handlers: VoiceHandlers,
  ): Promise<VoiceConnection>;
}

export interface ReconnectOptions {
  /** Attempts after an unexpected drop (default 2). 0 turns reconnecting off. */
  attempts?: number;
  /** Wait before attempt `n` is `delayMs * n` (default 500). */
  delayMs?: number;
}

/** What `getSession` is told about the attempt it serves. */
export interface SessionRequest {
  /** False for the first attempt of a `start()`, true for each automatic reconnect. */
  reconnect: boolean;
  /**
   * The credentials the previous attempt of this `start()` used, so the app
   * can keep the room and the agent and mint only a new user token. Undefined
   * on the first attempt.
   */
  previous: VoiceCredentials | undefined;
}

export interface VoiceSessionOptions {
  /**
   * Asks your API for a session. Called for every connection attempt,
   * reconnects included, because a token is single use and lives 60 seconds.
   * On the first attempt start the conversation and the agent; on a reconnect
   * (`reconnect: true`) reuse them and mint a fresh user token only.
   */
  getSession: (request: SessionRequest) => Promise<VoiceCredentials>;
  /** Defaults to the provider's client, else `createBrowserClient()`. */
  client?: VoiceClient;
  /** Start on mount instead of waiting for `start()`. Needs a prior user gesture for audio. */
  autoStart?: boolean;
  reconnect?: ReconnectOptions | false;
  /** Called once when the session reaches `error`. */
  onError?: (error: VoiceError) => void;
  /** Called for every event of the agent, after the snapshot is updated. */
  onEvent?: (event: WavixEvent) => void;
}

/** Which side a level reads. */
export type LevelSource = "mic" | "agent";
