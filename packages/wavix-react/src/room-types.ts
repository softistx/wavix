import type { TransportInfo, TransportTokens } from "@softistx/wavix-client";

/**
 * Where a room session is, from this person's side. `idle` before `join()`;
 * `reconnecting` while the link is re-established after a drop.
 */
export type RoomState = "idle" | "connecting" | "live" | "reconnecting" | "ended" | "error";

/** What your API returns to the browser to join a room (from `mintRoomTokens`). */
export interface RoomCredentials {
  /** The relay's https URL; with tokens, its path is `wavix/<app>/<room>`. */
  url: string;
  /** The tokens from `mintRoomTokens`. Omit against a dev relay. */
  token?: string | TransportTokens;
  /** Hex SHA-256 of a self-signed relay certificate (dev only). */
  certificateFingerprint?: string;
  /** A prefix for the broadcast names, relative to the room. Default `""`. */
  root?: string;
  /**
   * The broadcast this person publishes (`self` of `mintRoomTokens`, e.g.
   * `u-alice`). Required when the request asked to publish.
   */
  me?: string;
}

/** Why a room session failed. `code` is stable; `message` is for logs, not for users. */
export interface RoomError {
  code: RoomErrorCode;
  message: string;
}

export type RoomErrorCode =
  /** `getCredentials` threw or rejected. */
  | "get-credentials-failed"
  /** The user refused the microphone (only when publishing). */
  | "mic-denied"
  /** No microphone, or it could not be opened or fed. */
  | "mic-unavailable"
  /** The browser lacks WebCodecs audio or Web Audio. Not retried. */
  | "unsupported-browser"
  /** The relay refused or could not be reached. */
  | "connect-failed"
  /** The connection dropped and the reconnect attempts ran out. */
  | "connection-lost"
  /** More broadcasts asked than the room plays at once. Reported per name, never ends the session. */
  | "room-full"
  /** The credentials do not let this person publish (a listen-only token, or no `me`). */
  | "publish-refused";

/** An error a `RoomClient` throws with a code the controller keeps. */
export class RoomSessionError extends Error {
  readonly code: RoomErrorCode;
  constructor(code: RoomErrorCode, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "RoomSessionError";
    this.code = code;
  }
}

/** Why a room session reached `ended`. */
export type RoomEndReason =
  /** This person left. */
  | "left"
  /** The relay closed the session cleanly (its time limit, or the room ended). */
  | "closed";

/** Everything a UI shows, as one immutable snapshot. Fields are only ever added. */
export interface RoomSnapshot {
  state: RoomState;
  /** True while this side publishes its microphone. */
  publishing: boolean;
  muted: boolean;
  transport: TransportInfo | undefined;
  reconnects: number;
  error: RoomError | undefined;
  endReason: RoomEndReason | undefined;
  /** The broadcasts asked for with `setSubscriptions`. */
  subscriptions: readonly string[];
  /** The ones that have arrived and play (a subset of `subscriptions`). */
  peers: readonly string[];
  /** The ones whose catalog lists a camera. */
  cameras: readonly string[];
  /** Why the last publish attempt failed; the room itself goes on listening. Clears when publishing next starts. */
  publishError: RoomError | undefined;
  /** Subscriptions that failed, by name; the others play on. */
  subscribeErrors: Readonly<Record<string, RoomError>>;
}

/** What `RoomClient.connect` calls back. */
export interface RoomHandlers {
  /** Aborted when the session is ended or replaced: stop and release what you hold. */
  signal: AbortSignal;
  onPeerJoined(name: string): void;
  onPeerLeft(name: string): void;
  onPeerCamera(name: string, on: boolean): void;
  onSubscribeError(name: string, error: RoomError): void;
  /** The connection ended without `close()`: `null` is a clean close, an `Error` a failure. */
  onClosed(reason: Error | null): void;
}

/** The audio contexts and the microphone, kept across reconnects; released when the session ends. */
export interface RoomMedia {
  release(): void;
}

/** A live connection, as the controller drives it. */
export interface RoomConnection {
  readonly transport: TransportInfo;
  readonly media: RoomMedia;
  /** True while this connection publishes. */
  readonly publishing: boolean;
  /** Makes the played set exactly `names`. */
  setSubscriptions(names: readonly string[]): void;
  /** Starts or stops publishing the microphone; starting needs `me` in the credentials it connected with. */
  setPublishing(on: boolean): Promise<void>;
  setMuted(muted: boolean): void;
  /** This side's microphone level now: an RMS, 0 to 1 (not normalised). */
  localLevel(): number;
  /** Every played voice's level now: an RMS, 0 to 1 (not normalised). */
  levels(): Map<string, number>;
  /** Who holds the floor now, with hysteresis. */
  activeSpeaker(): string | undefined;
  setCanvas(name: string, canvas: HTMLCanvasElement | null): void;
  /** Closes the link and the room's audio. `keepMedia` leaves `media` open for a reconnect. */
  close(keepMedia?: boolean): void;
}

/** How a connection is asked for. */
export interface RoomConnectRequest {
  /** True when this connection must publish (the microphone is acquired first). */
  publish: boolean;
  /** The media of the previous connection of this session, to reuse. */
  reuse?: RoomMedia;
}

/**
 * The seam over `@softistx/wavix-client`. `createRoomBrowserClient()` is the
 * real one; tests pass a fake. When publishing, `connect` gets the microphone
 * first, then calls `getCredentials` (so a permission prompt never eats the
 * token's 60 seconds), then connects.
 */
export interface RoomClient {
  connect(
    getCredentials: () => Promise<RoomCredentials>,
    handlers: RoomHandlers,
    request: RoomConnectRequest,
  ): Promise<RoomConnection>;
}

export interface RoomReconnectOptions {
  /** Attempts after an unexpected drop (default 2). 0 turns reconnecting off. */
  attempts?: number;
  /** Wait before attempt `n` is `delayMs * n` (default 500). */
  delayMs?: number;
}

/** What `getCredentials` is told about the attempt it serves. */
export interface RoomRequest {
  /** True when the credentials must carry a publish grant (`publish: true` of `mintRoomTokens`). */
  publish: boolean;
  /** False for the first attempt of a `join()` or a publish change, true for each automatic reconnect. */
  reconnect: boolean;
  /** The credentials the previous attempt used. Undefined on the first. */
  previous: RoomCredentials | undefined;
}

export interface RoomOptions {
  /**
   * Asks your API for tokens. Called for every connection attempt, reconnects
   * included, and again when publishing is turned on (the listener's token has
   * no publish grant), because a token is single use and lives 60 seconds.
   */
  getCredentials: (request: RoomRequest) => Promise<RoomCredentials>;
  /** Defaults to the browser client. */
  client?: RoomClient;
  reconnect?: RoomReconnectOptions | false;
  /** Called once when the session reaches `error`. */
  onError?: (error: RoomError) => void;
  /** Called once when the session reaches `ended`. */
  onEnded?: (reason: RoomEndReason) => void;
  /** Called when publishing cannot start or stops on its own. The room goes on listening. */
  onPublishError?: (error: RoomError) => void;
}
