import type { MicPublisher } from "./mic";
import type { PlayoutStats, RemoteAudio, RemoteAudioOptions } from "./playback";
import type { RemoteBroadcast } from "./remote";
import type { Session } from "./session";

/** What a `PeerCall` needs of a `Session`; a seam for tests. */
export type PeerSession = Pick<Session, "publish" | "subscribe" | "close">;

export interface PeerCallOptions {
  /** The room's broadcast root, `wavix/<app>/<room>` (the path of the relay URL). */
  root: string;
  /** The broadcast this side publishes under the root, e.g. `u-alice`. */
  me: string;
  /** The broadcast the other person publishes under the root, e.g. `u-bob`. */
  peer: string;
  /** The microphone, from `getUserMedia`. The caller owns it and stops its tracks. */
  stream: MediaStream;
  /** 48 kHz output context for the peer's voice, created inside the user gesture. The caller closes it. */
  playoutContext: AudioContext;
  /** Context for the level meter and the AudioWorklet capture fallback. The caller closes it. */
  captureContext: AudioContext;
  /** The microphone capture or its encoder failed: this side no longer publishes. */
  onError?: (error: Error) => void;
  /** The peer's audio decoder or playout failed. */
  onPlayoutError?: (error: Error) => void;
  /** Called for every frame of the peer's voice as it arrives. */
  onFrame?: RemoteAudioOptions["onFrame"];
}

/** A frame older than this no longer counts as the peer's voice (frames are 20 ms). */
const PEER_SILENCE_MS = 120;

function rms(analyser: AnalyserNode, block: Float32Array<ArrayBuffer>): number {
  analyser.getFloatTimeDomainData(block);
  let sum = 0;
  for (const x of block) sum += x * x;
  return Math.sqrt(sum / block.length);
}

/** Runs each step on its own, so one that throws never skips the ones after it. */
function attempt(steps: readonly (() => unknown)[]): void {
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
 * One side of a one-to-one call over a connected `Session`: it publishes this
 * person's microphone as `<root>/<me>`, waits for `<root>/<peer>` to be
 * announced, plays it, and reports when it goes away.
 *
 * `PeerCall` owns the session (`close()` closes it) but not the microphone
 * stream or the audio contexts: the caller made them inside the user gesture
 * and keeps them across a reconnect.
 *
 * The room is symmetric: either person may join first, and the one who joins
 * first waits in `waitForPeer`. A later release adds a camera as a second
 * published track and a second played track here, without changing this
 * surface.
 */
export class PeerCall {
  readonly #session: PeerSession;
  readonly #options: PeerCallOptions;
  readonly #mic: MicPublisher;
  readonly #analyser: AnalyserNode;
  readonly #meter: MediaStreamAudioSourceNode;
  readonly #block: Float32Array<ArrayBuffer>;
  #remote: RemoteBroadcast | undefined;
  #audio: RemoteAudio | undefined;
  #lastFrameAt = Number.NEGATIVE_INFINITY;
  #closed = false;
  #leftListeners = new Set<() => void>();

  private constructor(session: PeerSession, options: PeerCallOptions, mic: MicPublisher) {
    this.#session = session;
    this.#options = options;
    this.#mic = mic;
    this.#analyser = options.captureContext.createAnalyser();
    this.#analyser.fftSize = 1024;
    this.#meter = options.captureContext.createMediaStreamSource(options.stream);
    this.#meter.connect(this.#analyser);
    this.#block = new Float32Array(this.#analyser.fftSize);
  }

  /** Publishes the microphone as `<root>/<me>`. Does not wait for the peer. */
  static async join(session: PeerSession, options: PeerCallOptions): Promise<PeerCall> {
    const local = session.publish(`${options.root}/${options.me}`);
    let mic: MicPublisher;
    try {
      mic = await local.publishMic(options.stream, {
        context: options.captureContext,
        ...(options.onError ? { onError: options.onError } : {}),
      });
    } catch (cause) {
      local.close();
      throw cause;
    }
    try {
      return new PeerCall(session, options, mic);
    } catch (cause) {
      attempt([() => mic.stop(), () => local.close()]);
      throw cause;
    }
  }

  /**
   * Resolves once the peer's broadcast is announced and its voice is playing.
   * Rejects with the signal's reason when `signal` aborts first.
   */
  async waitForPeer(signal?: AbortSignal): Promise<void> {
    const remote = await this.#session.subscribe(
      `${this.#options.root}/${this.#options.peer}`,
      signal,
    );
    if (this.#closed || signal?.aborted) {
      remote.close();
      signal?.throwIfAborted();
      return;
    }
    this.#remote = remote;
    this.#audio = remote.playAudio({
      context: this.#options.playoutContext,
      onFrame: (frame) => {
        this.#lastFrameAt = frame.receivedAt;
        this.#options.onFrame?.(frame);
      },
      ...(this.#options.onPlayoutError ? { onError: this.#options.onPlayoutError } : {}),
    });
    remote.onEnded(() => {
      if (this.#closed) return;
      for (const listener of this.#leftListeners) listener();
      this.#leftListeners.clear();
    });
  }

  /** Calls `listener` once when the peer's broadcast goes away (not when this side closes). */
  onPeerLeft(listener: () => void): void {
    this.#leftListeners.add(listener);
  }

  /** Stops sending (true) or resumes (false) this side's microphone. The room stays joined. */
  setMuted(muted: boolean): void {
    for (const track of this.#options.stream.getAudioTracks()) track.enabled = !muted;
  }

  /** This side's microphone level now: an RMS, 0 to 1 (not normalised). */
  localLevel(): number {
    return this.#closed ? 0 : rms(this.#analyser, this.#block);
  }

  /** The peer's voice level now: an RMS, 0 to 1 (0 when it is silent or absent). */
  remoteLevel(): number {
    const audio = this.#audio;
    if (!audio || this.#closed) return 0;
    return performance.now() - this.#lastFrameAt < PEER_SILENCE_MS ? audio.stats().level : 0;
  }

  /** What the peer's audio did on this side. */
  playoutStats(): PlayoutStats | undefined {
    return this.#audio?.stats();
  }

  /** Stops publishing and playing and closes the session. Safe to call twice. */
  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.#leftListeners.clear();
    attempt([
      () => this.#audio?.close(),
      () => this.#remote?.close(),
      () => this.#mic.stop(),
      () => this.#meter.disconnect(),
      () => this.#session.close(),
    ]);
  }
}
