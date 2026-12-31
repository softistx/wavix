import { PeerCall, UnsupportedBrowserError } from "@softistx/wavix-client";
import { connectOptionsOf, rootOf } from "./browser-dial";
import { message, runAll } from "./browser-media";
import { type CallOpening, connectionOf, resumeScreen, screenSharer } from "./call-connection";
import { asCallError, type BrowserMedia } from "./call-media";
import type { CallBrowserClientDeps, CallBrowserClientOptions, CallSession } from "./call-session";
import {
  type CallConnection,
  type CallCredentials,
  type CallHandlers,
  CallSessionError,
} from "./call-types";

export async function open(
  deps: CallBrowserClientDeps,
  credentials: CallCredentials,
  media: BrowserMedia,
  handlers: CallHandlers,
  options: CallBrowserClientOptions,
): Promise<CallConnection> {
  const session = await dial(deps, credentials);
  const opening: CallOpening = { session, credentials, media, handlers, options, closing: false };
  session.closed.then((reason) => {
    if (!opening.closing) handlers.onClosed(reason);
  });

  const call = await join(opening);
  call.onPeerLeft(() => {
    if (!opening.closing) handlers.onPeerLeft();
  });
  const waiting = awaitPeer(opening, call);

  const share = screenSharer(media, call);
  await resumeScreen(media, credentials, share, handlers);
  return connectionOf(opening, call, waiting, share);
}

async function dial(
  deps: CallBrowserClientDeps,
  credentials: CallCredentials,
): Promise<CallSession> {
  const connectOptions = connectOptionsOf(credentials);
  try {
    return await deps.connect(connectOptions);
  } catch (cause) {
    throw new CallSessionError("connect-failed", `could not reach the relay: ${message(cause)}`, {
      cause,
    });
  }
}

/** The call over the session; a failure closes the session. */
async function join(opening: CallOpening): Promise<PeerCall> {
  const { session, credentials, media } = opening;
  try {
    return await PeerCall.join(session, {
      root: rootOf(credentials),
      me: credentials.me,
      peer: credentials.peer,
      stream: media.stream,
      playoutContext: media.contexts.playout,
      captureContext: media.contexts.capture,
      // Without `screen` in the credentials, the call has no screens either way.
      peerScreen: Boolean(credentials.screen),
      ...linkEvents(opening),
      ...cameraEvents(opening),
      ...screenEvents(opening),
    });
  } catch (cause) {
    opening.closing = true;
    runAll([() => session.close()]);
    if (cause instanceof UnsupportedBrowserError) throw asCallError(cause);
    throw new CallSessionError(
      "mic-unavailable",
      `cannot encode the microphone: ${message(cause)}`,
      { cause },
    );
  }
}

/** The failures of the sound, each of which ends the link. */
function linkEvents(opening: CallOpening) {
  const { handlers } = opening;
  return {
    onError: (cause: unknown) => {
      if (!opening.closing) {
        handlers.onClosed(new Error(`the microphone encoder failed: ${message(cause)}`, { cause }));
      }
    },
    onPlayoutError: (cause: unknown) => {
      if (!opening.closing) {
        handlers.onClosed(new Error(`the audio decoder failed: ${message(cause)}`, { cause }));
      }
    },
  };
}

function cameraEvents(opening: CallOpening) {
  const { media, handlers } = opening;
  return {
    onRemoteCamera: (on: boolean) => {
      if (!opening.closing) handlers.onPeerCamera?.(on);
    },
    onCameraError: (cause: unknown) => {
      if (opening.closing) return;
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
  };
}

function screenEvents(opening: CallOpening) {
  const { media, handlers } = opening;
  return {
    onRemoteScreen: (on: boolean) => {
      if (!opening.closing) handlers.onPeerScreen?.(on);
    },
    onScreenEnded: () => {
      if (opening.closing) return;
      media.stopScreen();
      handlers.onScreenEnded?.();
    },
    onScreenError: (cause: unknown) => {
      if (opening.closing) return;
      media.stopScreen();
      handlers.onScreenEnded?.(
        new CallSessionError("screen-unavailable", `the screen share failed: ${message(cause)}`, {
          cause,
        }),
      );
    },
  };
}

/** Reports the other person's arrival, or that they did not come; abort to stop waiting. */
function awaitPeer(opening: CallOpening, call: PeerCall): AbortController {
  const { handlers, options } = opening;
  const { signal } = handlers;
  const waiting = new AbortController();
  const timeout = AbortSignal.timeout(options.peerTimeoutMs ?? 60_000);
  call.waitForPeer(AbortSignal.any([signal, timeout, waiting.signal])).then(
    () => {
      if (!opening.closing) handlers.onPeerJoined();
    },
    (cause) => {
      if (opening.closing || signal.aborted) return;
      if (timeout.aborted) handlers.onPeerTimeout();
      else
        handlers.onClosed(new Error(`waiting for the peer failed: ${message(cause)}`, { cause }));
    },
  );
  return waiting;
}
