import type { PlayoutStats, TransportInfo, TransportTokens } from "@softistx/wavix-client";

/**
 * Where a one-to-one call is, from this person's side. `idle` before `join()`;
 * `waiting-peer` once this side is in the room and the other is not yet;
 * `reconnecting` while the link is re-established after a drop.
 */
export type CallState =
  | "idle"
  | "connecting"
  | "waiting-peer"
  | "live"
  | "reconnecting"
  | "ended"
  | "error";

/** What your API returns to the browser to join a call (from `mintCallTokens`). */
export interface CallCredentials {
  /** The relay's https URL; with tokens, its path is `wavix/<app>/<room>`. */
  url: string;
  /** The tokens from `mintCallTokens`. Omit against a dev relay. */
  token?: string | TransportTokens;
  /** Hex SHA-256 of a self-signed relay certificate (dev only). */
  certificateFingerprint?: string;
  /**
   * A prefix for the broadcast names, relative to the room the relay URL
   * dials. Default `""`: the names are `<user>` and `<agent>`, which the
   * token's grant is relative to. Never the room path itself.
   */
  root?: string;
  /** The broadcast this person publishes under the root (`self` of `mintCallTokens`, e.g. `u-alice`). */
  me: string;
  /** The broadcast of the other person (`peerBroadcast` of `mintCallTokens`, e.g. `u-bob`). */
  peer: string;
}

/** Why a call failed. `code` is stable; `message` is for logs, not for users. */
export interface CallError {
  code: CallErrorCode;
  message: string;
}

export type CallErrorCode =
  /** `getCredentials` threw or rejected. */
  | "get-credentials-failed"
  /**
   * The user refused the camera. Reported as `cameraError`, never as the
   * call's `error`: the audio call goes on.
   */
  | "camera-denied"
  /**
   * No camera, it could not be opened, or the browser cannot encode video.
   * Reported as `cameraError`, never as the call's `error`.
   */
  | "camera-unavailable"
  /** The user refused the microphone. */
  | "mic-denied"
  /** No microphone, or it could not be opened or fed. */
  | "mic-unavailable"
  /** The browser lacks WebCodecs audio or Web Audio. Not retried. */
  | "unsupported-browser"
  /** The relay refused or could not be reached. */
  | "connect-failed"
  /** The other person did not join in time. Not retried. */
  | "peer-timeout"
  /** The connection dropped and the reconnect attempts ran out. */
  | "connection-lost";

/** An error a `CallClient` throws with a code the controller keeps. */
export class CallSessionError extends Error {
  readonly code: CallErrorCode;
  constructor(code: CallErrorCode, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "CallSessionError";
    this.code = code;
  }
}

/** Why a call reached `ended`. */
export type CallEndReason =
  /** This person hung up. */
  | "hung-up"
  /** The other person's broadcast went away: they hung up or left. */
  | "peer-left"
  /** The relay closed the session cleanly (its time limit, or the room ended). */
  | "closed";

/**
 * Everything a UI shows, as one immutable snapshot. Fields are only ever
 * added, never changed.
 */
export interface CallSnapshot {
  state: CallState;
  muted: boolean;
  /** The transport of the current connection. */
  transport: TransportInfo | undefined;
  /** How many times the connection was re-established after a drop. */
  reconnects: number;
  /** Set when `state` is `error`. */
  error: CallError | undefined;
  /** Set when `state` is `ended`. */
  endReason: CallEndReason | undefined;
  /**
   * This side's camera: true while it is on, or asked for before the call is
   * joined (it starts once this side is in the room).
   */
  cameraOn: boolean;
  /**
   * A stream for a self-view `<video muted autoPlay playsInline>`: the camera
   * only, no sound. Defined while the camera is publishing.
   */
  localPreview: MediaStream | undefined;
  /** True while the other person's catalog lists a camera. */
  remoteCamera: boolean;
  /**
   * Why the camera could not start or stopped (`camera-denied`,
   * `camera-unavailable`). The call itself goes on as an audio call; the field
   * clears when the camera next starts.
   */
  cameraError: CallError | undefined;
}

/** What `CallClient.connect` calls back. */
export interface CallHandlers {
  /** Aborted when the call is ended or replaced: stop and release what you hold. */
  signal: AbortSignal;
  /** The other person's broadcast is announced and its audio is playing. */
  onPeerJoined(): void;
  /** The other person's broadcast went away while the link to the relay is still up. */
  onPeerLeft(): void;
  /** The other person never joined within the client's wait. */
  onPeerTimeout(): void;
  /** The connection ended without `close()`: `null` is a clean close, an `Error` a failure. */
  onClosed(reason: Error | null): void;
  /** The other person's camera went on (true) or off (false). */
  onPeerCamera?(on: boolean): void;
  /** This side's camera stopped on its own (the device went away, the encoder failed). The call goes on. */
  onCameraError?(error: CallError): void;
}

/**
 * The microphone stream and the audio contexts of a call. They are made inside
 * the user's click and kept across reconnects, so a reconnect needs no new
 * gesture and no new permission. The controller releases them when the call ends.
 */
export interface CallMedia {
  release(): void;
}

/** A live connection, as the controller drives it. */
export interface CallConnection {
  readonly transport: TransportInfo;
  readonly media: CallMedia;
  setMuted(muted: boolean): void;
  /** This person's microphone level now: an RMS, 0 to 1 (not yet normalised). */
  localLevel(): number;
  /** The other person's voice level now: an RMS, 0 to 1. */
  remoteLevel(): number;
  /** What the peer's audio did on this side, when the client keeps it. */
  playoutStats?(): PlayoutStats | undefined;
  /**
   * Turns this side's camera on or off. Rejects with a `CallSessionError`
   * coded `camera-denied` or `camera-unavailable` and leaves the call as it
   * was. Optional: a client without video leaves it out.
   */
  setCamera?(on: boolean): Promise<void>;
  /** The camera stream for a self-view, while the camera is on. */
  localPreview?(): MediaStream | undefined;
  /** Draws the other person's camera on `canvas` (`null` stops). */
  setRemoteCanvas?(canvas: HTMLCanvasElement | null): void;
  /** Closes the link and the call's audio. `keepMedia` leaves `media` open for a reconnect. */
  close(keepMedia?: boolean): void;
}

/**
 * The seam over `@softistx/wavix-client`. `createCallBrowserClient()` is the
 * real one; tests pass a fake. `connect` gets the microphone first (or reuses
 * `reuse`), then calls `getCredentials` (so a permission prompt never eats the
 * token's 60 seconds), then connects and publishes. It resolves once this side
 * is in the room, before the peer is: `handlers.onPeerJoined` follows.
 */
export interface CallClient {
  connect(
    getCredentials: () => Promise<CallCredentials>,
    handlers: CallHandlers,
    reuse?: CallMedia,
  ): Promise<CallConnection>;
}

export interface CallReconnectOptions {
  /** Attempts after an unexpected drop (default 2). 0 turns reconnecting off. */
  attempts?: number;
  /** Wait before attempt `n` is `delayMs * n` (default 500). */
  delayMs?: number;
}

/** What `getCredentials` is told about the attempt it serves. */
export interface CallRequest {
  /** False for the first attempt of a `join()`, true for each automatic reconnect. */
  reconnect: boolean;
  /** The credentials the previous attempt of this `join()` used. Undefined on the first. */
  previous: CallCredentials | undefined;
}

export interface CallOptions {
  /**
   * Asks your API for tokens. Called for every connection attempt, reconnects
   * included, because a token is single use and lives 60 seconds.
   */
  getCredentials: (request: CallRequest) => Promise<CallCredentials>;
  /** Defaults to the browser client. */
  client?: CallClient;
  reconnect?: CallReconnectOptions | false;
  /** Called once when the call reaches `error`. */
  onError?: (error: CallError) => void;
  /** Called once when the call reaches `ended`. */
  onEnded?: (reason: CallEndReason) => void;
  /**
   * Join with the camera on. The camera starts once this side is in the room;
   * when it fails the call stays an audio call and `cameraError` says why.
   * Default: off.
   */
  video?: boolean;
  /** Called when the camera cannot start or stops on its own. The call is not affected. */
  onCameraError?: (error: CallError) => void;
}

/** Which side a level reads. */
export type CallLevelSource = "local" | "remote";
