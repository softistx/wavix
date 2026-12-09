import {
  assertBrowserSupport,
  type ConnectOptions,
  type MicPublisher,
  type PlayoutStats,
  type ReceivedFrame,
  type RemoteAudio,
  type RemoteBroadcast,
  SAMPLE_RATE,
  Session,
  UnsupportedBrowserError,
} from "@softistx/wavix-client";
import {
  type VoiceClient,
  type VoiceConnection,
  type VoiceCredentials,
  type VoiceHandlers,
  VoiceSessionError,
} from "./types";

export interface BrowserClientOptions {
  /** How long to wait for the agent to appear in the room (default 15 000 ms). */
  agentTimeoutMs?: number;
  /** `getUserMedia` constraints for the microphone (echo cancellation stays on by default). */
  audio?: MediaTrackConstraints;
  /** Called for every frame of the agent's voice as it arrives, e.g. to time a reply's start. */
  onFrame?: (frame: ReceivedFrame) => void;
}

/** RMS of the latest time-domain block of `analyser`. */
function rms(analyser: AnalyserNode, block: Float32Array<ArrayBuffer>): number {
  analyser.getFloatTimeDomainData(block);
  let sum = 0;
  for (const x of block) sum += x * x;
  return Math.sqrt(sum / block.length);
}

/** A frame older than this no longer counts as the agent's voice (frames are 20 ms). */
const AGENT_SILENCE_MS = 120;

/** Asks for the microphone; throws a `VoiceSessionError` coded `mic-denied` or `mic-unavailable`. */
export async function microphone(
  constraints: MediaTrackConstraints | undefined,
): Promise<MediaStream> {
  if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
    throw new VoiceSessionError("mic-unavailable", "this browser has no microphone access");
  }
  try {
    return await navigator.mediaDevices.getUserMedia({
      audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1, ...constraints },
    });
  } catch (cause) {
    const name = cause instanceof DOMException ? cause.name : "";
    const denied = name === "NotAllowedError" || name === "SecurityError";
    throw new VoiceSessionError(
      denied ? "mic-denied" : "mic-unavailable",
      denied ? "microphone permission was refused" : `no usable microphone (${name || "unknown"})`,
      { cause },
    );
  }
}

/** What the browser client needs of a `Session`; a seam for tests. */
export type SessionLike = Pick<Session, "info" | "closed" | "publish" | "subscribe" | "close">;

export interface BrowserClientDeps {
  connect(options: ConnectOptions): Promise<SessionLike>;
}

/** The two audio contexts of a session, made together inside the user gesture. */
export interface Contexts {
  /** 48 kHz output for the agent's voice. */
  playout: AudioContext;
  /** Default-rate context for the level meter and the worklet capture fallback. */
  capture: AudioContext;
}

/** Runs each step on its own, so one that throws never skips the ones after it. */
export function runAll(steps: readonly (() => unknown)[]): void {
  for (const step of steps) {
    try {
      const result = step();
      if (result instanceof Promise) result.catch(() => {});
    } catch {
      // already closed, or never opened
    }
  }
}

/**
 * Creates and resumes the audio contexts synchronously. `connect` calls it
 * before its first `await`, while the click that started the session still
 * counts as a user gesture (Safari, and Chromium's autoplay policy, need it).
 */
export function createContexts(): Contexts {
  const playout = new AudioContext({ sampleRate: SAMPLE_RATE, latencyHint: "interactive" });
  let capture: AudioContext;
  try {
    capture = new AudioContext({ latencyHint: "interactive" });
  } catch (cause) {
    runAll([() => playout.close()]);
    throw cause;
  }
  for (const context of [playout, capture]) context.resume().catch(() => {});
  return { playout, capture };
}

/** The real `VoiceClient`, over `@softistx/wavix-client`. */
export function createBrowserClient(options: BrowserClientOptions = {}): VoiceClient {
  return createClient({ connect: (connectOptions) => Session.connect(connectOptions) }, options);
}

/** `createBrowserClient` over a given `Session` factory, for tests. */
export function createClient(deps: BrowserClientDeps, options: BrowserClientOptions): VoiceClient {
  return {
    async connect(getCredentials, handlers) {
      const { signal } = handlers;
      // Everything up to the first `await` runs inside the user gesture.
      let contexts: Contexts;
      try {
        assertBrowserSupport();
        contexts = createContexts();
      } catch (cause) {
        throw asVoiceError(cause);
      }
      let stream: MediaStream | undefined;
      try {
        stream = await microphone(options.audio);
        signal.throwIfAborted();
        const credentials = await getCredentials();
        signal.throwIfAborted();
        const connection = await open(deps, credentials, stream, contexts, handlers, options);
        if (signal.aborted) {
          connection.close();
          throw signal.reason;
        }
        return connection;
      } catch (cause) {
        runAll([
          () => {
            for (const track of stream?.getTracks() ?? []) track.stop();
          },
          () => contexts.playout.close(),
          () => contexts.capture.close(),
        ]);
        throw cause;
      }
    },
  };
}

/** Maps what the client package throws onto the hook's error codes. */
export function asVoiceError(cause: unknown): unknown {
  if (cause instanceof UnsupportedBrowserError) {
    return new VoiceSessionError("unsupported-browser", cause.message, { cause });
  }
  return cause;
}

async function open(
  deps: BrowserClientDeps,
  credentials: VoiceCredentials,
  stream: MediaStream,
  contexts: Contexts,
  handlers: VoiceHandlers,
  options: BrowserClientOptions,
): Promise<VoiceConnection> {
  const { signal } = handlers;
  let session: SessionLike;
  try {
    session = await deps.connect({
      url: credentials.url,
      ...(credentials.token ? { token: credentials.token } : {}),
      ...(credentials.certificateFingerprint
        ? { certificateFingerprint: credentials.certificateFingerprint }
        : {}),
    });
  } catch (cause) {
    throw new VoiceSessionError("connect-failed", `could not reach the relay: ${message(cause)}`, {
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

  let mic: MicPublisher | undefined;
  let audio: RemoteAudio | undefined;
  let agent: RemoteBroadcast | undefined;
  try {
    const local = session.publish(under(root, credentials.user));
    mic = await local
      .publishMic(stream, {
        context: contexts.capture,
        onError: (cause) => {
          if (!closing) {
            handlers.onClosed(
              new Error(`the microphone encoder failed: ${message(cause)}`, { cause }),
            );
          }
        },
      })
      .catch((cause) => {
        if (cause instanceof UnsupportedBrowserError) throw asVoiceError(cause);
        throw new VoiceSessionError(
          "mic-unavailable",
          `cannot encode the microphone: ${message(cause)}`,
          { cause },
        );
      });

    const waitFor = AbortSignal.timeout(options.agentTimeoutMs ?? 15_000);
    agent = await session
      .subscribe(under(root, credentials.agent ?? "agent"), AbortSignal.any([signal, waitFor]))
      .catch((cause) => {
        if (waitFor.aborted && !signal.aborted) {
          throw new VoiceSessionError("agent-timeout", "the agent did not join the room", {
            cause,
          });
        }
        throw cause;
      });
    const connected = agent;
    connected.onEvent(handlers.onEvent);
    connected.onEnded(() => {
      if (!closing) handlers.onAgentLeft();
    });

    let lastFrameAt = Number.NEGATIVE_INFINITY;
    const playing = connected.playAudio({
      context: contexts.playout,
      onFrame: (frame) => {
        lastFrameAt = frame.receivedAt;
        options.onFrame?.(frame);
      },
      onError: (cause) => {
        if (!closing) {
          handlers.onClosed(new Error(`the audio decoder failed: ${message(cause)}`, { cause }));
        }
      },
    });
    audio = playing;

    const analyser = contexts.capture.createAnalyser();
    analyser.fftSize = 1024;
    const meterSource = contexts.capture.createMediaStreamSource(stream);
    meterSource.connect(analyser);
    const block = new Float32Array(analyser.fftSize);

    const tracks = stream.getAudioTracks();
    return {
      transport: session.info,
      setMuted: (muted) => {
        for (const track of tracks) track.enabled = !muted;
      },
      micLevel: () => rms(analyser, block),
      playoutStats: (): PlayoutStats => playing.stats(),
      agentLevel: () =>
        performance.now() - lastFrameAt < AGENT_SILENCE_MS ? playing.stats().level : 0,
      close: () => {
        closing = true;
        // Each step on its own: a closed decoder or session must not leave the microphone open.
        runAll([
          () => playing.close(),
          () => connected.close(),
          () => mic?.stop(),
          () => meterSource.disconnect(),
          () => session.close(),
          () => {
            for (const track of stream.getTracks()) track.stop();
          },
          () => contexts.playout.close(),
          () => contexts.capture.close(),
        ]);
      },
    };
  } catch (cause) {
    closing = true;
    runAll([() => audio?.close(), () => agent?.close(), () => mic?.stop(), () => session.close()]);
    throw cause;
  }
}

/** A broadcast name under an optional root: `""` gives the bare name. */
function under(root: string, name: string): string {
  return root === "" ? name : `${root}/${name}`;
}

function message(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}
