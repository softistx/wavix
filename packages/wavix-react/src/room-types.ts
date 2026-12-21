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
   * `u-alice`). Required when the request asked to publish (the microphone or
   * the camera, which share it). Without it a camera is stopped and
   * reported as `publish-refused`.
   */
  me?: string;
  /**
   * The screen broadcast this person may share (`screenSelf` of
   * `mintRoomTokens`, e.g. `u-alice-screen`). Required when the request asked
   * to share a screen.
   */
  screen?: string;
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
  /** The credentials do not let this person publish (a listen-only token, or no `me`) or share a screen (no `screen`). */
  | "publish-refused"
  /** The user dismissed or refused the screen picker. */
  | "screen-denied"
  /** No screen could be captured or encoded, or the share failed while running. */
  | "screen-unavailable"
  /** The user refused the camera. Reported as `cameraError`, never as the room's `error`. */
  | "camera-denied"
  /** No camera, it could not be opened, or the browser cannot encode video. Reported as `cameraError`. */
  | "camera-unavailable";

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
  /**
   * The participants (`u-bob`) whose screen is shared and plays, from the
   * `<name>-screen` broadcasts in `subscriptions`. Never in `peers` or `cameras`.
   */
  screens: readonly string[];
  /** True while this side shares its screen. */
  sharing: boolean;
  /**
   * True while this side publishes its camera, or asked for it while the
   * connection is being opened or re-opened (it comes back once connected).
   * Independent of `publishing` (the microphone) and `sharing`.
   */
  cameraOn: boolean;
  /**
   * A stream for a self-view `<video muted autoPlay playsInline>`: this side's
   * camera only, no sound. Defined while the camera is publishing.
   */
  localPreview: MediaStream | undefined;
  /** Why the camera could not start or stopped (`camera-denied`, `camera-unavailable`, `publish-refused`). The room and the microphone go on; clears when the camera next starts. */
  cameraError: RoomError | undefined;
  /** Why the last screen share failed or stopped on its own; the room itself goes on. Clears when sharing next starts. */
  screenError: RoomError | undefined;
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
  /** A participant's screen (`name` is the participant, not `<name>-screen`) went on or off. */
  onPeerScreen(name: string, on: boolean): void;
  /**
   * This side's screen share stopped on its own: the browser's own "stop
   * sharing" (no error) or a capture or encoder failure (an error).
   */
  onScreenEnded(error?: RoomError): void;
  /**
   * This side's camera stopped on its own: the device went away or the encoder
   * failed. The room goes on. Optional: a client without video leaves it out.
   */
  onCameraEnded?(error: RoomError): void;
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
  /** True while this connection shares a screen. */
  readonly sharing: boolean;
  /** Whether its credentials carry a screen grant; without one `setScreen(true)` is refused. */
  readonly screenAllowed: boolean;
  /** True while this connection publishes the camera. Optional: a client without video leaves it out. */
  readonly cameraOn?: boolean;
  /** Whether its credentials carry `me`, the broadcast the camera publishes on; without it `setCamera(true)` is refused. */
  readonly cameraAllowed?: boolean;
  /** Makes the played set exactly `names`. */
  setSubscriptions(names: readonly string[]): void;
  /** Starts or stops publishing the microphone; starting needs `me` in the credentials it connected with. */
  setPublishing(on: boolean): Promise<void>;
  /**
   * Starts or stops sharing the screen on this connection. Starting asks the
   * browser for a screen (call it from a click) and needs `screenAllowed`;
   * refuses with `publish-refused` otherwise.
   */
  setScreen(on: boolean): Promise<void>;
  /**
   * Turns this side's camera on or off on this connection. Starting opens the
   * camera (the browser's permission prompt: call it from a click) and needs
   * `cameraAllowed`, else it refuses with `publish-refused`. Rejects with
   * `camera-denied` or `camera-unavailable` and leaves the connection as it
   * was. Optional: a client without video leaves it out.
   */
  setCamera?(on: boolean): Promise<void>;
  /** The camera stream for a self-view, while the camera is on. */
  localPreview?(): MediaStream | undefined;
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
  /**
   * True when the credentials must carry a publish grant: the microphone or
   * the camera is wanted (`microphone || camera`).
   */
  publish: boolean;
  /** True when this connection must publish the microphone (acquired first, with the prompt). */
  microphone: boolean;
  /** True when this connection must publish the camera (acquired first, with the prompt), kept from the previous connection when there was one. */
  camera: boolean;
  /** True when this connection must share a screen (the picker is shown first, like the microphone). */
  screen: boolean;
  /** Whether the shared screen also carries sound (`screenAudio` of the options). */
  screenAudio: boolean;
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
  /**
   * True when the credentials must carry a publish grant (`publish: true` of
   * `mintRoomTokens`): the microphone or the camera is wanted.
   */
  publish: boolean;
  /** True when the camera is wanted on this connection (a `publish` grant is also asked for, and `me` must be returned). */
  camera: boolean;
  /** True when the credentials must carry a screen grant (`screen: true` of `mintRoomTokens`). */
  screen: boolean;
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
  /** Called when the camera cannot start or stops on its own. The room and the microphone go on. */
  onCameraError?: (error: RoomError) => void;
  /** Called when a screen share cannot start or stops on its own (not for the user's own stop). The room goes on. */
  onScreenError?: (error: RoomError) => void;
  /** Also share the tab's or system's sound with the screen (default false). */
  screenAudio?: boolean;
}
