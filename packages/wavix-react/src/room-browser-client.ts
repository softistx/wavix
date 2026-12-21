import {
  assertBrowserSupport,
  type ConnectOptions,
  captureScreen,
  RoomCall,
  type RoomSession,
  ScreenShareError,
  Session,
  UnsupportedBrowserError,
} from "@softistx/wavix-client";
import { asVoiceError, type Contexts, createContexts, microphone, runAll } from "./browser-client";
import { type CameraFailure, encodeFailure, openCamera, previewOf } from "./camera-capture";
import {
  type RoomClient,
  type RoomConnection,
  type RoomConnectRequest,
  type RoomCredentials,
  type RoomErrorCode,
  type RoomHandlers,
  type RoomMedia,
  RoomSessionError,
} from "./room-types";
import { VoiceSessionError } from "./types";

export interface RoomBrowserClientOptions {
  /** `getUserMedia` constraints for the microphone (echo cancellation stays on by default). */
  audio?: MediaTrackConstraints;
  /** `getUserMedia` constraints for the camera (default: 1280x720 ideal, 24 fps, front camera). */
  camera?: MediaTrackConstraints;
  /** Most broadcasts played at once (default 64). */
  maxSubscriptions?: number;
}

/** What the room client needs of a `Session`; a seam for tests. */
export type RoomBrowserSession = RoomSession & Pick<Session, "info" | "closed">;

export interface RoomBrowserClientDeps {
  connect(options: ConnectOptions): Promise<RoomBrowserSession>;
}

/** The audio contexts, and the microphone once a publish asked for it; kept across reconnects. */
class BrowserMedia implements RoomMedia {
  #released = false;
  stream: MediaStream | undefined;
  /** The screen capture, kept across reconnects like the microphone. */
  screenStream: MediaStream | undefined;
  /** The camera stream while the camera is on; it outlives a reconnect and is never asked for twice. */
  cameraStream: MediaStream | undefined;
  constructor(readonly contexts: Contexts) {}
  stopScreen(): void {
    const stream = this.screenStream;
    this.screenStream = undefined;
    runAll([
      () => {
        for (const track of stream?.getTracks() ?? []) track.stop();
      },
    ]);
  }
  stopCamera(): void {
    const stream = this.cameraStream;
    this.cameraStream = undefined;
    runAll([
      () => {
        for (const track of stream?.getTracks() ?? []) track.stop();
      },
    ]);
  }
  release(): void {
    if (this.#released) return;
    this.#released = true;
    runAll([
      () => this.stopCamera(),
      () => this.stopScreen(),
      () => {
        for (const track of this.stream?.getTracks() ?? []) track.stop();
      },
      () => this.contexts.playout.close(),
      () => this.contexts.capture.close(),
    ]);
  }
}

const SHARED_CODES: ReadonlySet<string> = new Set<RoomErrorCode>([
  "mic-denied",
  "mic-unavailable",
  "unsupported-browser",
  "connect-failed",
  "screen-denied",
  "screen-unavailable",
]);

const cameraFailure: CameraFailure = (code, message, cause) =>
  new RoomSessionError(code, message, { cause });

/** Maps a capture failure onto the room's codes (`screen-denied`, `screen-unavailable`). */
function asScreenError(cause: unknown): unknown {
  if (cause instanceof ScreenShareError) {
    return new RoomSessionError(cause.code, cause.message, { cause });
  }
  return asRoomError(cause);
}

function asRoomError(cause: unknown): unknown {
  const mapped = asVoiceError(cause);
  if (mapped instanceof VoiceSessionError && SHARED_CODES.has(mapped.code)) {
    return new RoomSessionError(mapped.code as RoomErrorCode, mapped.message, { cause });
  }
  return mapped;
}

/** The real `RoomClient`, over `@softistx/wavix-client`. */
export function createRoomBrowserClient(options: RoomBrowserClientOptions = {}): RoomClient {
  return createRoomClient(
    { connect: (connectOptions) => Session.connect(connectOptions) },
    options,
  );
}

/** `createRoomBrowserClient` over a given `Session` factory, for tests. */
export function createRoomClient(
  deps: RoomBrowserClientDeps,
  options: RoomBrowserClientOptions = {},
): RoomClient {
  return {
    async connect(getCredentials, handlers, request) {
      const { signal } = handlers;
      let media: BrowserMedia;
      if (request.reuse) {
        media = request.reuse as BrowserMedia;
      } else {
        // Everything up to the first `await` runs inside the user gesture.
        try {
          assertBrowserSupport();
          media = new BrowserMedia(createContexts());
        } catch (cause) {
          throw asRoomError(cause);
        }
      }
      // A new microphone is the connection's to stop on failure; reused media belongs to the controller.
      const ownsMedia = !request.reuse;
      try {
        // A camera nobody asks for any more is not kept lit by a reused session.
        if (!request.camera) media.stopCamera();
        if (request.microphone && !media.stream) media.stream = await microphone(options.audio);
        if (request.camera && !media.cameraStream) {
          media.cameraStream = await openCamera(options.camera, cameraFailure);
        }
        if (request.screen && !media.screenStream) {
          try {
            media.screenStream = await captureScreen({ audio: request.screenAudio });
          } catch (cause) {
            throw asScreenError(cause);
          }
        }
        signal.throwIfAborted();
        const credentials = await getCredentials();
        signal.throwIfAborted();
        if (request.screen && !credentials.screen) {
          throw new RoomSessionError(
            "publish-refused",
            "the credentials carry no `screen` to share a screen as",
          );
        }
        if (request.publish && !credentials.me) {
          throw new RoomSessionError(
            "publish-refused",
            "the credentials carry no `me` to publish as",
          );
        }
        const connection = await open(deps, credentials, media, handlers, request, options);
        if (signal.aborted) {
          connection.close(true);
          throw signal.reason;
        }
        return connection;
      } catch (cause) {
        // A leave that came while a prompt was open must not leave what it returned lit.
        if (ownsMedia || signal.aborted) media.release();
        else if (request.screen) media.stopScreen();
        // A refused camera is not kept lit; one a dropped relay interrupted waits for the retry.
        if (!ownsMedia && request.camera && cause instanceof RoomSessionError) {
          if (cause.code !== "connect-failed" && cause.code !== "connection-lost")
            media.stopCamera();
        }
        if (!ownsMedia && request.microphone && media.stream && cause instanceof Error) {
          // Keep the contexts; a refused publish must not keep the microphone lit.
          for (const track of media.stream.getTracks()) track.stop();
          media.stream = undefined;
        }
        throw cause;
      }
    },
  };
}

async function open(
  deps: RoomBrowserClientDeps,
  credentials: RoomCredentials,
  media: BrowserMedia,
  handlers: RoomHandlers,
  request: RoomConnectRequest,
  options: RoomBrowserClientOptions,
): Promise<RoomConnection> {
  const { screen } = request;
  const connectOptions: ConnectOptions = {
    url: credentials.url,
    ...(credentials.token ? { token: credentials.token } : {}),
    ...(credentials.certificateFingerprint
      ? { certificateFingerprint: credentials.certificateFingerprint }
      : {}),
  };
  let session: RoomBrowserSession;
  try {
    session = await deps.connect(connectOptions);
  } catch (cause) {
    throw new RoomSessionError("connect-failed", `could not reach the relay: ${message(cause)}`, {
      cause,
    });
  }
  // The relay roots a session at the room it was dialled at: names are relative to it.
  const root = (credentials.root ?? "").replace(/^\/+|\/+$/g, "");
  let closing = false;
  session.closed.then((reason) => {
    if (!closing) handlers.onClosed(reason);
  });

  const room = RoomCall.join(session, {
    root,
    ...(credentials.me ? { me: credentials.me } : {}),
    playoutContext: media.contexts.playout,
    ...(options.maxSubscriptions ? { maxSubscriptions: options.maxSubscriptions } : {}),
    onPeerJoined: (name) => {
      if (!closing) handlers.onPeerJoined(name);
    },
    onPeerLeft: (name) => {
      if (!closing) handlers.onPeerLeft(name);
    },
    onPeerCamera: (name, on) => {
      if (!closing) handlers.onPeerCamera(name, on);
    },
    onSubscribeError: (name, cause) => {
      if (closing) return;
      const code =
        (cause as { code?: unknown }).code === "room-full" ? "room-full" : "connect-failed";
      handlers.onSubscribeError(name, { code, message: cause.message });
    },
    onPeerScreen: (name, on) => {
      if (!closing) handlers.onPeerScreen(name, on);
    },
    onScreenEnded: () => {
      if (closing) return;
      media.stopScreen();
      handlers.onScreenEnded();
    },
    onScreenError: (cause) => {
      if (closing) return;
      media.stopScreen();
      handlers.onScreenEnded({
        code: "screen-unavailable",
        message: `the screen share failed: ${message(cause)}`,
      });
    },
    onCameraError: (cause) => {
      if (closing) return;
      media.stopCamera();
      handlers.onCameraEnded?.({
        code: "camera-unavailable",
        message: `the camera stopped: ${message(cause)}`,
      });
    },
    onPeerError: () => {
      // One participant's decoder failing silences that participant only.
    },
    onPublishError: (cause) => {
      if (!closing) {
        handlers.onClosed(new Error(`the microphone encoder failed: ${message(cause)}`, { cause }));
      }
    },
  });

  if (request.microphone && media.stream) {
    try {
      await room.startPublishing({ stream: media.stream, captureContext: media.contexts.capture });
    } catch (cause) {
      closing = true;
      runAll([() => room.close()]);
      if (cause instanceof UnsupportedBrowserError) throw asRoomError(cause);
      throw new RoomSessionError(
        "mic-unavailable",
        `cannot encode the microphone: ${message(cause)}`,
        { cause },
      );
    }
  }

  const startScreen = async (stream: MediaStream) => {
    try {
      await room.startScreenShare({
        stream,
        audio: request.screenAudio,
        captureContext: media.contexts.capture,
      });
    } catch (cause) {
      closing = true;
      runAll([() => room.close()]);
      throw cause instanceof UnsupportedBrowserError
        ? asRoomError(cause)
        : new RoomSessionError(
            "screen-unavailable",
            `cannot encode the screen: ${message(cause)}`,
            { cause },
          );
    }
  };
  if (screen && media.screenStream) await startScreen(media.screenStream);

  const startCamera = async (stream: MediaStream) => {
    try {
      await room.startCamera({ stream });
    } catch (cause) {
      media.stopCamera();
      throw encodeFailure(cause, cameraFailure);
    }
  };
  if (request.camera && media.cameraStream) {
    try {
      await startCamera(media.cameraStream);
    } catch (cause) {
      closing = true;
      runAll([() => room.close()]);
      throw cause;
    }
  }

  return {
    transport: session.info,
    media,
    get publishing() {
      return room.publishing;
    },
    get sharing() {
      return room.sharing;
    },
    get cameraOn() {
      return room.cameraOn;
    },
    cameraAllowed: Boolean(credentials.me),
    screenAllowed: Boolean(credentials.screen),
    setCamera: async (on) => {
      if (!on) {
        room.stopCamera();
        media.stopCamera();
        return;
      }
      if (!credentials.me) {
        throw new RoomSessionError("publish-refused", "reconnect with a publish grant to publish");
      }
      if (room.cameraOn) return;
      const stream = media.cameraStream ?? (await openCamera(options.camera, cameraFailure));
      if (closing) {
        // The room was left while the prompt was open: do not keep the camera lit.
        for (const track of stream.getTracks()) track.stop();
        throw new RoomSessionError("camera-unavailable", "the room was left");
      }
      media.cameraStream = stream;
      await startCamera(stream);
    },
    localPreview: () => previewOf(media.cameraStream),
    setScreen: async (on) => {
      if (!on) {
        room.stopScreenShare();
        media.stopScreen();
        return;
      }
      if (!credentials.screen) {
        throw new RoomSessionError("publish-refused", "reconnect with a screen grant to share");
      }
      let stream: MediaStream;
      try {
        stream = media.screenStream ?? (await captureScreen({ audio: request.screenAudio }));
      } catch (cause) {
        throw asScreenError(cause);
      }
      media.screenStream = stream;
      try {
        await room.startScreenShare({
          stream,
          audio: request.screenAudio,
          captureContext: media.contexts.capture,
        });
      } catch (cause) {
        media.stopScreen();
        throw cause instanceof UnsupportedBrowserError
          ? asRoomError(cause)
          : new RoomSessionError(
              "screen-unavailable",
              `cannot encode the screen: ${message(cause)}`,
              { cause },
            );
      }
    },
    setSubscriptions: (names) => {
      void room.setSubscriptions(names);
    },
    setPublishing: async (on) => {
      if (on)
        throw new RoomSessionError("publish-refused", "reconnect with a publish token to publish");
      room.stopPublishing();
    },
    setMuted: (muted) => room.setMuted(muted),
    localLevel: () => room.localLevel(),
    levels: () => room.levels(),
    activeSpeaker: () => room.activeSpeaker(),
    setCanvas: (name, canvas) => room.setCanvas(name, canvas),
    close: (keepMedia = false) => {
      closing = true;
      runAll([() => room.close(), () => (keepMedia ? undefined : media.release())]);
    },
  };
}

function message(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}
