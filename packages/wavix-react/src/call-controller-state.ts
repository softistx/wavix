import {
  type CallClient,
  type CallConnection,
  type CallCredentials,
  type CallError,
  type CallErrorCode,
  type CallMedia,
  type CallOptions,
  CallSessionError,
  type CallSnapshot,
} from "./call-types";
import { codedError, type Store, set } from "./session-store";

const ACTIVE = new Set(["connecting", "waiting-peer", "live", "reconnecting"]);

export const INITIAL: CallSnapshot = {
  state: "idle",
  muted: false,
  transport: undefined,
  reconnects: 0,
  error: undefined,
  endReason: undefined,
  cameraOn: false,
  localPreview: undefined,
  remoteCamera: false,
  cameraError: undefined,
  sharing: false,
  remoteScreen: false,
  screenError: undefined,
};

const KNOWN: ReadonlySet<string> = new Set<CallErrorCode>([
  "get-credentials-failed",
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "connect-failed",
  "peer-timeout",
  "connection-lost",
  "camera-denied",
  "camera-unavailable",
  "screen-denied",
  "screen-unavailable",
]);

/** What the call controller's modules share: the snapshot, its listeners and the call under way. */
export interface CallControllerState extends Store<CallSnapshot> {
  options: CallOptions;
  readonly defaultClient: () => CallClient;
  connection: CallConnection | undefined;
  /** The microphone and audio contexts, kept across reconnects of one `join()`. */
  media: CallMedia | undefined;
  /** The connection whose peer-left is waiting out its grace window. */
  peerLeftOn: CallConnection | undefined;
  run: AbortController | undefined;
  muted: boolean;
  /** The peer joined while the connection was still opening. */
  peerEarly: boolean;
  /** The credentials of the latest `getCredentials` of this `join()`, handed to the next call. */
  previous: CallCredentials | undefined;
  cameraWanted: boolean;
  remoteCanvas: HTMLCanvasElement | null;
  /** Serialises camera changes so a quick double toggle cannot interleave. */
  cameraQueue: Promise<void>;
  screenWanted: boolean;
  /** Bumped by every start, stop and new call, so a late picker result is dropped. */
  screenTurn: number;
  remoteScreenCanvas: HTMLCanvasElement | null;
}

export function initialCallState(
  options: CallOptions,
  defaultClient: () => CallClient,
): CallControllerState {
  return {
    options,
    defaultClient,
    snapshot: INITIAL,
    listeners: new Set(),
    connection: undefined,
    media: undefined,
    peerLeftOn: undefined,
    run: undefined,
    muted: false,
    peerEarly: false,
    previous: undefined,
    cameraWanted: options.video === true,
    remoteCanvas: null,
    cameraQueue: Promise.resolve(),
    screenWanted: false,
    screenTurn: 0,
    remoteScreenCanvas: null,
  };
}

export const active = (state: CallControllerState) => ACTIVE.has(state.snapshot.state);

export const toError = (cause: unknown, fallback: CallErrorCode): CallError =>
  codedError(cause, CallSessionError, KNOWN, fallback);

export function cameraFailed(state: CallControllerState, error: CallError): void {
  set(state, { cameraOn: false, localPreview: undefined, cameraError: error });
  state.options.onCameraError?.(error);
}

export function screenFailed(state: CallControllerState, error: CallError): void {
  state.screenWanted = false;
  set(state, { sharing: false, screenError: error });
  state.options.onScreenError?.(error);
}
