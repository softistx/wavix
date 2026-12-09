import {
  assertBrowserSupport,
  type ConnectOptions,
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

/** The camera, or a `camera-denied` / `camera-unavailable` error. */
async function camera(constraints: MediaTrackConstraints | undefined): Promise<MediaStream> {
  if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
    throw new CallSessionError("camera-unavailable", "this browser has no camera access");
  }
  try {
    return await navigator.mediaDevices.getUserMedia({
      video: {
        width: { ideal: 1280 },
        height: { ideal: 720 },
        frameRate: { ideal: 24 },
        facingMode: "user",
        ...constraints,
      },
    });
  } catch (cause) {
    const name = cause instanceof DOMException ? cause.name : "";
    const denied = name === "NotAllowedError" || name === "SecurityError";
    throw new CallSessionError(
      denied ? "camera-denied" : "camera-unavailable",
      denied ? "camera permission was refused" : `no usable camera (${name || "unknown"})`,
      { cause },
    );
  }
}

/** The microphone, the camera when on, and the two audio contexts, kept across reconnects. */
class BrowserMedia implements CallMedia {
  #released = false;
  /** The camera stream while the camera is on; it outlives a reconnect. */
  camera: MediaStream | undefined;
  stopCamera(): void {
    const stream = this.camera;
    this.camera = undefined;
    if (stream) for (const track of stream.getTracks()) track.stop();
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
      const stream = media.camera ?? (await camera(options.camera));
      media.camera = stream;
      try {
        await call.startCamera(stream);
      } catch (cause) {
        media.stopCamera();
        if (cause instanceof UnsupportedBrowserError) {
          throw new CallSessionError("camera-unavailable", cause.message, { cause });
        }
        throw new CallSessionError(
          "camera-unavailable",
          `cannot encode the camera: ${message(cause)}`,
          { cause },
        );
      }
    },
    localPreview: () => {
      const stream = media.camera;
      return stream ? new MediaStream(stream.getVideoTracks()) : undefined;
    },
    setRemoteCanvas: (canvas) => call.setRemoteCanvas(canvas),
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

function message(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}
