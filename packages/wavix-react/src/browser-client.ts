import {
  type PlayoutStats,
  type ReceivedFrame,
  Session,
  type WavixEvent,
} from "@softistx/wavix-client";
import {
  type VoiceClient,
  type VoiceConnection,
  type VoiceCredentials,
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

async function microphone(constraints: MediaTrackConstraints | undefined): Promise<MediaStream> {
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

/** The real `VoiceClient`, over `@softistx/wavix-client`. */
export function createBrowserClient(options: BrowserClientOptions = {}): VoiceClient {
  return {
    async connect(getCredentials, handlers) {
      const { signal } = handlers;
      const stream = await microphone(options.audio);
      try {
        signal.throwIfAborted();
        const credentials = await getCredentials();
        signal.throwIfAborted();
        const connection = await open(credentials, stream, handlers, options);
        if (signal.aborted) {
          connection.close();
          throw signal.reason;
        }
        return connection;
      } catch (cause) {
        for (const track of stream.getTracks()) track.stop();
        throw cause;
      }
    },
  };
}

async function open(
  credentials: VoiceCredentials,
  stream: MediaStream,
  handlers: { signal: AbortSignal; onEvent(e: WavixEvent): void; onClosed(r: Error | null): void },
  options: BrowserClientOptions,
): Promise<VoiceConnection> {
  const { signal } = handlers;
  let session: Session;
  try {
    session = await Session.connect({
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
  const root = (credentials.root ?? new URL(credentials.url).pathname).replace(/^\/+|\/+$/g, "");
  let closing = false;
  session.closed.then((reason) => {
    if (!closing) handlers.onClosed(reason);
  });

  try {
    const local = session.publish(`${root}/${credentials.user}`);
    await local.publishMic(stream).catch((cause) => {
      throw new VoiceSessionError(
        "mic-unavailable",
        `cannot encode the microphone: ${message(cause)}`,
        {
          cause,
        },
      );
    });

    const waitFor = AbortSignal.timeout(options.agentTimeoutMs ?? 15_000);
    const agent = await session
      .subscribe(`${root}/${credentials.agent ?? "agent"}`, AbortSignal.any([signal, waitFor]))
      .catch((cause) => {
        if (waitFor.aborted && !signal.aborted) {
          throw new VoiceSessionError("agent-timeout", "the agent did not join the room", {
            cause,
          });
        }
        throw cause;
      });
    agent.onEvent(handlers.onEvent);

    let lastFrameAt = Number.NEGATIVE_INFINITY;
    const audio = agent.playAudio({
      onFrame: (frame) => {
        lastFrameAt = frame.receivedAt;
        options.onFrame?.(frame);
      },
    });

    const meter = new AudioContext();
    const analyser = meter.createAnalyser();
    analyser.fftSize = 1024;
    meter.createMediaStreamSource(stream).connect(analyser);
    const block = new Float32Array(analyser.fftSize);

    const tracks = stream.getAudioTracks();
    return {
      transport: session.info,
      setMuted: (muted) => {
        for (const track of tracks) track.enabled = !muted;
      },
      micLevel: () => rms(analyser, block),
      playoutStats: (): PlayoutStats => audio.stats(),
      agentLevel: () =>
        performance.now() - lastFrameAt < AGENT_SILENCE_MS ? audio.stats().level : 0,
      close: () => {
        closing = true;
        audio.close();
        agent.close();
        session.close();
        for (const track of stream.getTracks()) track.stop();
        void meter.close();
      },
    };
  } catch (cause) {
    closing = true;
    session.close();
    throw cause;
  }
}

function message(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}
