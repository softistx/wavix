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
  release(): void {
    if (this.#released) return;
    this.#released = true;
    runAll([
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
        if (request.publish && !media.stream) media.stream = await microphone(options.audio);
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
        if (ownsMedia) media.release();
        else if (request.screen) media.stopScreen();
        if (!ownsMedia && request.publish && media.stream && cause instanceof Error) {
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
  const { publish, screen } = request;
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
    onPeerError: () => {
      // One participant's decoder failing silences that participant only.
    },
    onPublishError: (cause) => {
      if (!closing) {
        handlers.onClosed(new Error(`the microphone encoder failed: ${message(cause)}`, { cause }));
      }
    },
  });

  if (publish && media.stream) {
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

  return {
    transport: session.info,
    media,
    get publishing() {
      return room.publishing;
    },
    get sharing() {
      return room.sharing;
    },
    screenAllowed: Boolean(credentials.screen),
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
