import {
  assertBrowserSupport,
  type ConnectOptions,
  captureScreen,
  PeerCall,
  type PeerSession,
  Session,
  UnsupportedBrowserError,
} from "@softistx/wavix-client";
import { asVoiceError, type Contexts, createContexts, microphone, runAll } from "./browser-client";
import {
  type CallClient,
  type CallConnection,
  type CallCredentials,
  type CallErrorCode,
  type CallHandlers,
  type CallMedia,
  CallSessionError,
} from "./call-types";
import { type CameraFailure, encodeFailure, openCamera, previewOf } from "./camera-capture";
import {
  captureFailure,
  type ScreenFailure,
  screenEncodeFailure,
  stopTracks,
} from "./screen-capture";
import { VoiceSessionError } from "./types";

export interface CallBrowserClientOptions {
  /** How long to wait for the other person to join (default 60 000 ms). */
  peerTimeoutMs?: number;
  /** `getUserMedia` constraints for the microphone (echo cancellation stays on by default). */
  audio?: MediaTrackConstraints;
  /** `getUserMedia` constraints for the camera (default: 1280x720 ideal, 24 fps, front camera). */
  camera?: MediaTrackConstraints;
}

/** What the call client needs of a `Session`; a seam for tests. */
export type CallSession = PeerSession & Pick<Session, "info" | "closed">;

export interface CallBrowserClientDeps {
  connect(options: ConnectOptions): Promise<CallSession>;
}

const failure: CameraFailure = (code, message, cause) =>
  new CallSessionError(code, message, { cause });

const screenFailure: ScreenFailure = (code, message, cause) =>
  new CallSessionError(code, message, { cause });

/** The microphone, the camera and the screen when on, and the two audio contexts, kept across reconnects. */
class BrowserMedia implements CallMedia {
  #released = false;
  /** The camera stream while the camera is on; it outlives a reconnect. */
  camera: MediaStream | undefined;
  /** The screen capture while it is shared; it outlives a reconnect. */
  screen: MediaStream | undefined;
  stopCamera(): void {
    const stream = this.camera;
    this.camera = undefined;
    stopTracks(stream);
  }
  stopScreen(): void {
    const stream = this.screen;
    this.screen = undefined;
    stopTracks(stream);
  }
  constructor(
    readonly stream: MediaStream,
    readonly contexts: Contexts,
  ) {}
  release(): void {
    if (this.#released) return;
    this.#released = true;
    runAll([
      () => this.stopCamera(),
      () => this.stopScreen(),
      () => {
        for (const track of this.stream.getTracks()) track.stop();
      },
      () => this.contexts.playout.close(),
      () => this.contexts.capture.close(),
    ]);
  }
}

const SHARED_CODES: ReadonlySet<string> = new Set<CallErrorCode>([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "connect-failed",
]);

/** Maps what the voice helpers and the client package throw onto the call's error codes. */
function asCallError(cause: unknown): unknown {
  const mapped = asVoiceError(cause);
  if (mapped instanceof VoiceSessionError && SHARED_CODES.has(mapped.code)) {
    return new CallSessionError(mapped.code as CallErrorCode, mapped.message, { cause });
  }
  return mapped;
}

/** The real `CallClient`, over `@softistx/wavix-client`. */
export function createCallBrowserClient(options: CallBrowserClientOptions = {}): CallClient {
  return createCallClient(
    { connect: (connectOptions) => Session.connect(connectOptions) },
    options,
  );
}

/** `createCallBrowserClient` over a given `Session` factory, for tests. */
export function createCallClient(
  deps: CallBrowserClientDeps,
  options: CallBrowserClientOptions = {},
): CallClient {
  return {
    async connect(getCredentials, handlers, reuse) {
      const { signal } = handlers;
      let media: BrowserMedia;
      if (reuse) {
        media = reuse as BrowserMedia;
      } else {
        // Everything up to the first `await` runs inside the user gesture.
        let contexts: Contexts;
        try {
          assertBrowserSupport();
          contexts = createContexts();
        } catch (cause) {
          throw asCallError(cause);
        }
        try {
          media = new BrowserMedia(await microphone(options.audio), contexts);
        } catch (cause) {
          runAll([() => contexts.playout.close(), () => contexts.capture.close()]);
          throw asCallError(cause);
        }
      }
      try {
        signal.throwIfAborted();
        const credentials = await getCredentials();
        signal.throwIfAborted();
        const connection = await open(deps, credentials, media, handlers, options);
        if (signal.aborted) {
          connection.close(true);
          throw signal.reason;
        }
        return connection;
      } catch (cause) {
        // Reused media belongs to the controller, which releases it.
        if (!reuse) media.release();
        throw cause;
      }
    },
  };
}

async function open(
  deps: CallBrowserClientDeps,
  credentials: CallCredentials,
  media: BrowserMedia,
  handlers: CallHandlers,
  options: CallBrowserClientOptions,
): Promise<CallConnection> {
  const { signal } = handlers;
  const connectOptions: ConnectOptions = {
    url: credentials.url,
    ...(credentials.token ? { token: credentials.token } : {}),
    ...(credentials.certificateFingerprint
      ? { certificateFingerprint: credentials.certificateFingerprint }
      : {}),
  };
  let session: CallSession;
  try {
    session = await deps.connect(connectOptions);
  } catch (cause) {
    throw new CallSessionError("connect-failed", `could not reach the relay: ${message(cause)}`, {
      cause,
    });
  }
  // The relay roots a session at the room it was dialled at, so names are
  // relative to it: the default is "" and `credentials.root` only adds a prefix.
  const root = (credentials.root ?? "").replace(/^\/+|\/+$/g, "");
  let closing = false;
  session.closed.then((reason) => {
    if (!closing) handlers.onClosed(reason);
  });

  let call: PeerCall;
  try {
    call = await PeerCall.join(session, {
      root,
      me: credentials.me,
      peer: credentials.peer,
      stream: media.stream,
      playoutContext: media.contexts.playout,
      captureContext: media.contexts.capture,
      onError: (cause) => {
        if (!closing) {
          handlers.onClosed(
            new Error(`the microphone encoder failed: ${message(cause)}`, { cause }),
          );
        }
      },
      onRemoteCamera: (on) => {
        if (!closing) handlers.onPeerCamera?.(on);
      },
      onCameraError: (cause) => {
        if (closing) return;
        media.stopCamera();
        handlers.onCameraError?.(
          new CallSessionError("camera-unavailable", `the camera stopped: ${message(cause)}`, {
            cause,
          }),
        );
      },
      onVideoError: () => {
        // A decoding failure only blanks the other person's picture; audio goes on.
      },
      // Without `screen` in the credentials, the call has no screens either way.
      peerScreen: Boolean(credentials.screen),
      onRemoteScreen: (on) => {
        if (!closing) handlers.onPeerScreen?.(on);
      },
      onScreenEnded: () => {
        if (closing) return;
        media.stopScreen();
        handlers.onScreenEnded?.();
      },
      onScreenError: (cause) => {
        if (closing) return;
        media.stopScreen();
        handlers.onScreenEnded?.(
          new CallSessionError("screen-unavailable", `the screen share failed: ${message(cause)}`, {
            cause,
          }),
        );
      },
      onPlayoutError: (cause) => {
        if (!closing) {
          handlers.onClosed(new Error(`the audio decoder failed: ${message(cause)}`, { cause }));
        }
      },
    });
  } catch (cause) {
    closing = true;
    runAll([() => session.close()]);
    if (cause instanceof UnsupportedBrowserError) throw asCallError(cause);
    throw new CallSessionError(
      "mic-unavailable",
      `cannot encode the microphone: ${message(cause)}`,
      { cause },
    );
  }

  call.onPeerLeft(() => {
    if (!closing) handlers.onPeerLeft();
  });
  const waiting = new AbortController();
  const timeout = AbortSignal.timeout(options.peerTimeoutMs ?? 60_000);
  call.waitForPeer(AbortSignal.any([signal, timeout, waiting.signal])).then(
    () => {
      if (!closing) handlers.onPeerJoined();
    },
    (cause) => {
      if (closing || signal.aborted) return;
      if (timeout.aborted) handlers.onPeerTimeout();
      else
        handlers.onClosed(new Error(`waiting for the peer failed: ${message(cause)}`, { cause }));
    },
  );

  const share = async (stream: MediaStream, audio: boolean) => {
    try {
      await call.startScreenShare({ stream, audio, captureContext: media.contexts.capture });
    } catch (cause) {
      media.stopScreen();
      throw screenEncodeFailure(cause, screenFailure, asCallError);
    }
  };
  await resumeScreen(media, credentials, share, handlers);
  /** Bumped by every start and stop, so a capture picked too late is dropped. */
  let turn = 0;

  return {
    transport: session.info,
    media,
    setMuted: (muted) => call.setMuted(muted),
    localLevel: () => call.localLevel(),
    remoteLevel: () => call.remoteLevel(),
    playoutStats: () => call.playoutStats(),
    setCamera: async (on) => {
      if (!on) {
        call.stopCamera();
        media.stopCamera();
        return;
      }
      if (call.cameraOn) return;
      const stream = media.camera ?? (await openCamera(options.camera, failure));
      media.camera = stream;
      try {
        await call.startCamera(stream);
      } catch (cause) {
        media.stopCamera();
        throw encodeFailure(cause, failure);
      }
    },
    localPreview: () => previewOf(media.camera),
    setRemoteCanvas: (canvas) => call.setRemoteCanvas(canvas),
    get sharing() {
      return call.sharing;
    },
    screenAllowed: Boolean(credentials.screen),
    setScreen: async (on, screen) => {
      turn += 1;
      if (!on) {
        call.stopScreenShare();
        media.stopScreen();
        return;
      }
      if (!credentials.screen) {
        throw new CallSessionError(
          "screen-unavailable",
          "the credentials carry no `screen` to share a screen as",
        );
      }
      if (call.sharing) return;
      const asked = turn;
      let stream: MediaStream;
      try {
        // Nothing is awaited before this: the picker opens inside the caller's click.
        stream = await captureScreen({ audio: screen?.audio === true });
      } catch (cause) {
        throw captureFailure(cause, screenFailure, asCallError);
      }
      if (asked !== turn || closing) {
        stopTracks(stream);
        if (asked !== turn) return;
        throw new CallSessionError(
          "screen-unavailable",
          "the link was lost while picking a screen",
        );
      }
      media.screen = stream;
      // The capture's audio is published only when it was asked for, so it has none otherwise.
      await share(stream, screen?.audio === true);
    },
    setRemoteScreenCanvas: (canvas) => call.setRemoteScreenCanvas(canvas),
    close: (keepMedia = false) => {
      closing = true;
      runAll([
        () => waiting.abort(),
        () => call.close(),
        () => (keepMedia ? undefined : media.release()),
      ]);
    },
  };
}

/** A share that was on when the link dropped goes on over the new connection, or says why not. */
async function resumeScreen(
  media: BrowserMedia,
  credentials: CallCredentials,
  share: (stream: MediaStream, audio: boolean) => Promise<void>,
  handlers: CallHandlers,
): Promise<void> {
  const stream = media.screen;
  if (!stream) return;
  // The browser's "stop sharing" while there was no connection to hear it.
  if (stream.getVideoTracks()[0]?.readyState === "ended") {
    media.stopScreen();
    handlers.onScreenEnded?.();
    return;
  }
  if (!credentials.screen) {
    media.stopScreen();
    handlers.onScreenEnded?.(
      new CallSessionError("screen-unavailable", "the new credentials carry no `screen`"),
    );
    return;
  }
  try {
    await share(stream, stream.getAudioTracks().length > 0);
  } catch (cause) {
    handlers.onScreenEnded?.(
      cause instanceof CallSessionError
        ? cause
        : new CallSessionError("screen-unavailable", message(cause), { cause }),
    );
  }
}

function message(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}
