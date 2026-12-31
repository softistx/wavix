import { RoomCall, UnsupportedBrowserError } from "@softistx/wavix-client";
import { connectOptionsOf, rootOf } from "./browser-dial";
import { message, runAll } from "./browser-media";
import { connectionOf, type RoomOpening, startCamera } from "./room-connection";
import { asRoomError, type BrowserMedia, screenFailure } from "./room-media";
import type {
  RoomBrowserClientDeps,
  RoomBrowserClientOptions,
  RoomBrowserSession,
} from "./room-session";
import {
  type RoomConnection,
  type RoomConnectRequest,
  type RoomCredentials,
  type RoomHandlers,
  RoomSessionError,
} from "./room-types";
import { screenEncodeFailure } from "./screen-capture";

export async function open(
  deps: RoomBrowserClientDeps,
  credentials: RoomCredentials,
  media: BrowserMedia,
  handlers: RoomHandlers,
  request: RoomConnectRequest,
  options: RoomBrowserClientOptions,
): Promise<RoomConnection> {
  const session = await dial(deps, credentials);
  const opening: RoomOpening = {
    session,
    credentials,
    media,
    handlers,
    request,
    options,
    closing: false,
  };
  session.closed.then((reason) => {
    if (!opening.closing) handlers.onClosed(reason);
  });

  const room = join(opening);
  if (request.microphone && media.stream) await publishMicrophone(opening, room, media.stream);
  if (request.screen && media.screenStream) {
    await publishScreen(opening, room, media.screenStream);
  }
  if (request.camera && media.cameraStream) {
    await publishCamera(opening, room, media.cameraStream);
  }
  return connectionOf(opening, room);
}

async function dial(
  deps: RoomBrowserClientDeps,
  credentials: RoomCredentials,
): Promise<RoomBrowserSession> {
  const connectOptions = connectOptionsOf(credentials);
  try {
    return await deps.connect(connectOptions);
  } catch (cause) {
    throw new RoomSessionError("connect-failed", `could not reach the relay: ${message(cause)}`, {
      cause,
    });
  }
}

function join(opening: RoomOpening): RoomCall {
  const { session, credentials, media, options } = opening;
  return RoomCall.join(session, {
    root: rootOf(credentials),
    ...(credentials.me ? { me: credentials.me } : {}),
    playoutContext: media.contexts.playout,
    ...(options.maxSubscriptions ? { maxSubscriptions: options.maxSubscriptions } : {}),
    ...peerEvents(opening),
    ...captureEvents(opening),
  });
}

/** What the room reports about the others. */
function peerEvents(opening: RoomOpening) {
  const { handlers } = opening;
  return {
    onPeerJoined: (name: string) => {
      if (!opening.closing) handlers.onPeerJoined(name);
    },
    onPeerLeft: (name: string) => {
      if (!opening.closing) handlers.onPeerLeft(name);
    },
    onPeerCamera: (name: string, on: boolean) => {
      if (!opening.closing) handlers.onPeerCamera(name, on);
    },
    onSubscribeError: (name: string, cause: Error) => {
      if (opening.closing) return;
      const code =
        (cause as { code?: unknown }).code === "room-full" ? "room-full" : "connect-failed";
      handlers.onSubscribeError(name, { code, message: cause.message });
    },
    onPeerScreen: (name: string, on: boolean) => {
      if (!opening.closing) handlers.onPeerScreen(name, on);
    },
    onPeerError: () => {
      // One participant's decoder failing silences that participant only.
    },
  };
}

/** What the room reports about our own microphone, camera and screen. */
function captureEvents(opening: RoomOpening) {
  const { media, handlers } = opening;
  return {
    onScreenEnded: () => {
      if (opening.closing) return;
      media.stopScreen();
      handlers.onScreenEnded();
    },
    onScreenError: (cause: unknown) => {
      if (opening.closing) return;
      media.stopScreen();
      handlers.onScreenEnded({
        code: "screen-unavailable",
        message: `the screen share failed: ${message(cause)}`,
      });
    },
    onCameraError: (cause: unknown) => {
      if (opening.closing) return;
      media.stopCamera();
      handlers.onCameraEnded?.({
        code: "camera-unavailable",
        message: `the camera stopped: ${message(cause)}`,
      });
    },
    onPublishError: (cause: unknown) => {
      if (!opening.closing) {
        handlers.onClosed(new Error(`the microphone encoder failed: ${message(cause)}`, { cause }));
      }
    },
  };
}

/** A first publication that fails closes the room. */
function abandon(opening: RoomOpening, room: RoomCall): void {
  opening.closing = true;
  runAll([() => room.close()]);
}

async function publishMicrophone(
  opening: RoomOpening,
  room: RoomCall,
  stream: MediaStream,
): Promise<void> {
  try {
    await room.startPublishing({ stream, captureContext: opening.media.contexts.capture });
  } catch (cause) {
    abandon(opening, room);
    if (cause instanceof UnsupportedBrowserError) throw asRoomError(cause);
    throw new RoomSessionError(
      "mic-unavailable",
      `cannot encode the microphone: ${message(cause)}`,
      { cause },
    );
  }
}

async function publishScreen(
  opening: RoomOpening,
  room: RoomCall,
  stream: MediaStream,
): Promise<void> {
  try {
    await room.startScreenShare({
      stream,
      audio: opening.request.screenAudio,
      captureContext: opening.media.contexts.capture,
    });
  } catch (cause) {
    abandon(opening, room);
    throw screenEncodeFailure(cause, screenFailure, asRoomError);
  }
}

async function publishCamera(
  opening: RoomOpening,
  room: RoomCall,
  stream: MediaStream,
): Promise<void> {
  try {
    await startCamera(opening.media, room, stream);
  } catch (cause) {
    abandon(opening, room);
    throw cause;
  }
}
