import {
  type RoomClient,
  type RoomConnection,
  type RoomCredentials,
  type RoomError,
  type RoomErrorCode,
  type RoomMedia,
  type RoomOptions,
  RoomSessionError,
  type RoomSnapshot,
} from "./room-types";
import { codedError, type Store, set } from "./session-store";

const ACTIVE = new Set(["connecting", "live", "reconnecting"]);

export const INITIAL: RoomSnapshot = {
  state: "idle",
  publishing: false,
  muted: false,
  transport: undefined,
  reconnects: 0,
  error: undefined,
  endReason: undefined,
  subscriptions: [],
  peers: [],
  cameras: [],
  screens: [],
  sharing: false,
  cameraOn: false,
  localPreview: undefined,
  cameraError: undefined,
  screenError: undefined,
  publishError: undefined,
  subscribeErrors: {},
};

const KNOWN: ReadonlySet<string> = new Set<RoomErrorCode>([
  "get-credentials-failed",
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "connect-failed",
  "connection-lost",
  "room-full",
  "publish-refused",
  "screen-denied",
  "screen-unavailable",
  "camera-denied",
  "camera-unavailable",
]);

/** What a closed or lost connection leaves behind. */
export const GONE = {
  publishing: false,
  sharing: false,
  cameraOn: false,
  localPreview: undefined,
  peers: [],
  cameras: [],
  screens: [],
} as const;

/** What the room controller's modules share: the snapshot, its listeners and the room under way. */
export interface RoomControllerState extends Store<RoomSnapshot> {
  options: RoomOptions;
  readonly defaultClient: () => RoomClient;
  connection: RoomConnection | undefined;
  media: RoomMedia | undefined;
  run: AbortController | undefined;
  muted: boolean;
  wantPublish: boolean;
  wantScreen: boolean;
  wantCamera: boolean;
  /** The names to play. */
  wanted: readonly string[];
  /** The credentials of the latest `getCredentials` of this `join()`, handed to the next call. */
  previous: RoomCredentials | undefined;
  readonly canvases: Map<string, HTMLCanvasElement>;
  /** Serialises publish changes so a quick double toggle cannot interleave. */
  publishQueue: Promise<void>;
}

export function initialRoomState(
  options: RoomOptions,
  defaultClient: () => RoomClient,
): RoomControllerState {
  return {
    options,
    defaultClient,
    snapshot: INITIAL,
    listeners: new Set(),
    connection: undefined,
    media: undefined,
    run: undefined,
    muted: false,
    wantPublish: false,
    wantScreen: false,
    wantCamera: false,
    wanted: [],
    previous: undefined,
    canvases: new Map(),
    publishQueue: Promise.resolve(),
  };
}

export const active = (state: RoomControllerState) => ACTIVE.has(state.snapshot.state);

export const toError = (cause: unknown, fallback: RoomErrorCode): RoomError =>
  codedError(cause, RoomSessionError, KNOWN, fallback);

export function cameraFailed(state: RoomControllerState, error: RoomError): void {
  state.wantCamera = false;
  set(state, { cameraOn: false, localPreview: undefined, cameraError: error });
  state.options.onCameraError?.(error);
}

export function publishFailed(state: RoomControllerState, error: RoomError): void {
  state.wantPublish = false;
  set(state, { publishing: false, publishError: error });
  state.options.onPublishError?.(error);
}

export function screenFailed(state: RoomControllerState, error: RoomError): void {
  state.wantScreen = false;
  set(state, { sharing: false, screenError: error });
  state.options.onScreenError?.(error);
}
