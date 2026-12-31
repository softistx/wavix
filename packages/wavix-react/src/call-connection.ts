import { captureScreen, type PeerCall } from "@softistx/wavix-client";
import { message, runAll } from "./browser-media";
import { asCallError, type BrowserMedia, cameraFailure, screenFailure } from "./call-media";
import type { CallBrowserClientOptions, CallSession } from "./call-session";
import {
  type CallConnection,
  type CallCredentials,
  type CallHandlers,
  CallSessionError,
} from "./call-types";
import { encodeFailure, openCamera, previewOf } from "./camera-capture";
import { captureFailure, screenEncodeFailure, stopTracks } from "./screen-capture";

/** Everything the steps of one `open` share. */
export interface CallOpening {
  session: CallSession;
  credentials: CallCredentials;
  media: BrowserMedia;
  handlers: CallHandlers;
  options: CallBrowserClientOptions;
  /** True once our own close has begun: nothing is reported after it. */
  closing: boolean;
}

/** Publishes a capture on the call. */
type Share = (stream: MediaStream, audio: boolean) => Promise<void>;

export function screenSharer(media: BrowserMedia, call: PeerCall): Share {
  return async (stream, audio) => {
    try {
      await call.startScreenShare({ stream, audio, captureContext: media.contexts.capture });
    } catch (cause) {
      media.stopScreen();
      throw screenEncodeFailure(cause, screenFailure, asCallError);
    }
  };
}

export function connectionOf(
  opening: CallOpening,
  call: PeerCall,
  waiting: AbortController,
  share: Share,
): CallConnection {
  const { session, credentials, media } = opening;
  return {
    transport: session.info,
    media,
    setMuted: (muted) => call.setMuted(muted),
    localLevel: () => call.localLevel(),
    remoteLevel: () => call.remoteLevel(),
    playoutStats: () => call.playoutStats(),
    setCamera: cameraSwitch(opening, call),
    localPreview: () => previewOf(media.camera),
    setRemoteCanvas: (canvas) => call.setRemoteCanvas(canvas),
    get sharing() {
      return call.sharing;
    },
    screenAllowed: Boolean(credentials.screen),
    setScreen: screenSwitch(opening, call, share),
    setRemoteScreenCanvas: (canvas) => call.setRemoteScreenCanvas(canvas),
    close: (keepMedia = false) => {
      opening.closing = true;
      runAll([
        () => waiting.abort(),
        () => call.close(),
        () => (keepMedia ? undefined : media.release()),
      ]);
    },
  };
}

function cameraSwitch(
  opening: CallOpening,
  call: PeerCall,
): NonNullable<CallConnection["setCamera"]> {
  const { media, options } = opening;
  return async (on) => {
    if (!on) {
      call.stopCamera();
      media.stopCamera();
      return;
    }
    if (call.cameraOn) return;
    const stream = media.camera ?? (await openCamera(options.camera, cameraFailure));
    media.camera = stream;
    try {
      await call.startCamera(stream);
    } catch (cause) {
      media.stopCamera();
      throw encodeFailure(cause, cameraFailure);
    }
  };
}

function screenSwitch(
  opening: CallOpening,
  call: PeerCall,
  share: Share,
): NonNullable<CallConnection["setScreen"]> {
  const { credentials, media } = opening;
  /** Bumped by every start and stop, so a capture picked too late is dropped. */
  let turn = 0;
  return async (on, screen) => {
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
    if (asked !== turn || opening.closing) {
      stopTracks(stream);
      if (asked !== turn) return;
      throw new CallSessionError("screen-unavailable", "the link was lost while picking a screen");
    }
    media.screen = stream;
    // The capture's audio is published only when it was asked for, so it has none otherwise.
    await share(stream, screen?.audio === true);
  };
}

/** A share that was on when the link dropped goes on over the new connection, or says why not. */
export async function resumeScreen(
  media: BrowserMedia,
  credentials: CallCredentials,
  share: Share,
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
