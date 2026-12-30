import {
  type MicPublisher,
  type PlayoutStats,
  type RemoteAudio,
  type RemoteBroadcast,
  UnsupportedBrowserError,
} from "@softistx/wavix-client";
import { asVoiceError, type Contexts, message, rms, runAll } from "./browser-media";
import type { BrowserClientDeps, BrowserClientOptions, SessionLike } from "./browser-session";
import {
  type VoiceConnection,
  type VoiceCredentials,
  type VoiceHandlers,
  VoiceSessionError,
} from "./types";

/** A frame older than this no longer counts as the agent's voice (frames are 20 ms). */
const AGENT_SILENCE_MS = 120;

/** What one opened session holds, filled as each part comes up so a failure closes what exists. */
interface Held {
  mic?: MicPublisher;
  audio?: RemoteAudio;
  agent?: RemoteBroadcast;
}

/** Everything the steps of one `open` share. */
interface Opening {
  session: SessionLike;
  credentials: VoiceCredentials;
  /** The room-relative prefix of the broadcast names. */
  root: string;
  stream: MediaStream;
  contexts: Contexts;
  handlers: VoiceHandlers;
  options: BrowserClientOptions;
  /** True once our own close has begun: nothing is reported after it. */
  closing: boolean;
}

async function dial(deps: BrowserClientDeps, credentials: VoiceCredentials): Promise<SessionLike> {
  try {
    return await deps.connect({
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
}

export async function open(
  deps: BrowserClientDeps,
  credentials: VoiceCredentials,
  stream: MediaStream,
  contexts: Contexts,
  handlers: VoiceHandlers,
  options: BrowserClientOptions,
): Promise<VoiceConnection> {
  const session = await dial(deps, credentials);
  // The relay roots a session at the room it was dialled at, so names are
  // relative to it: the default is "" and `credentials.root` only adds a prefix.
  const root = (credentials.root ?? "").replace(/^\/+|\/+$/g, "");
  const opening: Opening = {
    session,
    credentials,
    root,
    stream,
    contexts,
    handlers,
    options,
    closing: false,
  };
  session.closed.then((reason) => {
    if (!opening.closing) handlers.onClosed(reason);
  });

  const held: Held = {};
  try {
    held.mic = await publishMicrophone(opening);
    const connected = await joinAgent(opening);
    held.agent = connected;
    connected.onEvent(handlers.onEvent);
    connected.onEnded(() => {
      if (!opening.closing) handlers.onAgentLeft();
    });
    const voice = playAgent(opening, connected);
    held.audio = voice.playing;
    return connectionOf(opening, held.mic, connected, voice);
  } catch (cause) {
    opening.closing = true;
    runAll([
      () => held.audio?.close(),
      () => held.agent?.close(),
      () => held.mic?.stop(),
      () => session.close(),
    ]);
    throw cause;
  }
}

function publishMicrophone(opening: Opening): Promise<MicPublisher> {
  const { session, credentials, root, stream, contexts, handlers } = opening;
  const local = session.publish(under(root, credentials.user));
  return local
    .publishMic(stream, {
      context: contexts.capture,
      onError: (cause) => {
        if (!opening.closing) {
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
}

function joinAgent(opening: Opening): Promise<RemoteBroadcast> {
  const { session, credentials, root, handlers, options } = opening;
  const { signal } = handlers;
  const waitFor = AbortSignal.timeout(options.agentTimeoutMs ?? 15_000);
  return session
    .subscribe(under(root, credentials.agent ?? "agent"), AbortSignal.any([signal, waitFor]))
    .catch((cause) => {
      if (waitFor.aborted && !signal.aborted) {
        throw new VoiceSessionError("agent-timeout", "the agent did not join the room", {
          cause,
        });
      }
      throw cause;
    });
}

/** The agent's playout, and when its latest frame arrived. */
interface AgentVoice {
  playing: RemoteAudio;
  lastFrameAt(): number;
}

function playAgent(opening: Opening, connected: RemoteBroadcast): AgentVoice {
  const { contexts, handlers, options } = opening;
  let lastFrameAt = Number.NEGATIVE_INFINITY;
  const playing = connected.playAudio({
    context: contexts.playout,
    onFrame: (frame) => {
      lastFrameAt = frame.receivedAt;
      options.onFrame?.(frame);
    },
    onError: (cause) => {
      if (!opening.closing) {
        handlers.onClosed(new Error(`the audio decoder failed: ${message(cause)}`, { cause }));
      }
    },
  });
  return { playing, lastFrameAt: () => lastFrameAt };
}

function connectionOf(
  opening: Opening,
  mic: MicPublisher,
  connected: RemoteBroadcast,
  { playing, lastFrameAt }: AgentVoice,
): VoiceConnection {
  const { session, stream, contexts } = opening;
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
      performance.now() - lastFrameAt() < AGENT_SILENCE_MS ? playing.stats().level : 0,
    close: () => {
      opening.closing = true;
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
}

/** A broadcast name under an optional root: `""` gives the bare name. */
function under(root: string, name: string): string {
  return root === "" ? name : `${root}/${name}`;
}
