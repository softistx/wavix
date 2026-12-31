import { captureScreen, type RoomCall } from "@softistx/wavix-client";
import { runAll } from "./browser-media";
import { encodeFailure, openCamera, previewOf } from "./camera-capture";
import { asRoomError, type BrowserMedia, cameraFailure, screenFailure } from "./room-media";
import type { RoomBrowserClientOptions, RoomBrowserSession } from "./room-session";
import {
  type RoomConnection,
  type RoomConnectRequest,
  type RoomCredentials,
  type RoomHandlers,
  RoomSessionError,
} from "./room-types";
import { captureFailure, screenEncodeFailure } from "./screen-capture";

/** Everything the steps of one `open` share. */
export interface RoomOpening {
  session: RoomBrowserSession;
  credentials: RoomCredentials;
  media: BrowserMedia;
  handlers: RoomHandlers;
  request: RoomConnectRequest;
  options: RoomBrowserClientOptions;
  /** True once our own close has begun: nothing is reported after it. */
  closing: boolean;
}

export async function startCamera(
  media: BrowserMedia,
  room: RoomCall,
  stream: MediaStream,
): Promise<void> {
  try {
    await room.startCamera({ stream });
  } catch (cause) {
    media.stopCamera();
    throw encodeFailure(cause, cameraFailure);
  }
}

export function connectionOf(opening: RoomOpening, room: RoomCall): RoomConnection {
  const { session, credentials, media } = opening;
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
    setCamera: cameraSwitch(opening, room),
    localPreview: () => previewOf(media.cameraStream),
    setScreen: screenSwitch(opening, room),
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
      opening.closing = true;
      runAll([() => room.close(), () => (keepMedia ? undefined : media.release())]);
    },
  };
}

function cameraSwitch(
  opening: RoomOpening,
  room: RoomCall,
): NonNullable<RoomConnection["setCamera"]> {
  const { credentials, media, options } = opening;
  return async (on) => {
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
    if (opening.closing) {
      // The room was left while the prompt was open: do not keep the camera lit.
      for (const track of stream.getTracks()) track.stop();
      throw new RoomSessionError("camera-unavailable", "the room was left");
    }
    media.cameraStream = stream;
    await startCamera(media, room, stream);
  };
}

function screenSwitch(
  opening: RoomOpening,
  room: RoomCall,
): NonNullable<RoomConnection["setScreen"]> {
  const { credentials, media, request } = opening;
  return async (on) => {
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
      throw captureFailure(cause, screenFailure, asRoomError);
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
      throw screenEncodeFailure(cause, screenFailure, asRoomError);
    }
  };
}
