import type * as Moq from "@moq/net";
import { decodeObject, type ObjectHeader, SAMPLE_RATE } from "./header";
import { Playout } from "./playout";

export interface RemoteAudioOptions {
  /** Jitter buffer target in milliseconds (default 60). */
  jitterMs?: number;
  /** Audio queued beyond this many milliseconds is dropped (default 1000). */
  maxAheadMs?: number;
  /** Called for every received frame, before it plays. */
  onFrame?: (frame: ReceivedFrame) => void;
}

export interface ReceivedFrame {
  header: ObjectHeader;
  /** `performance.now()` (ms) when the object reached the client. */
  receivedAt: number;
  /** Time between now and the scheduled start of this frame's playout (ms). */
  playoutDelayMs: number;
  /** The audio output pipeline's own latency (ms), when the browser reports it. */
  outputLatencyMs: number;
  /** Root mean square of the frame's samples (0 to 1). */
  level: number;
}

/** What the playout has done so far, for a level meter or a headless check. */
export interface PlayoutStats {
  /** Objects that reached the client. */
  received: number;
  /** Frames decoded and scheduled on the audio output. */
  played: number;
  /** Frames dropped because the buffer was too deep. */
  dropped: number;
  /** Times the buffer ran dry and restarted. */
  underruns: number;
  /** Loudest frame so far (RMS, 0 to 1). */
  peakLevel: number;
  /** Level of the latest frame (RMS, 0 to 1). */
  level: number;
  /** `performance.now()` (ms) when the first frame is due to sound. */
  firstPlayAt: number | undefined;
}

/** Decodes Opus objects with WebCodecs and plays them through a jitter buffer. */
export class RemoteAudio {
  readonly #context = new AudioContext({ sampleRate: SAMPLE_RATE, latencyHint: "interactive" });
  readonly #decoder: AudioDecoder;
  readonly #options: RemoteAudioOptions;
  readonly #headers: ObjectHeader[] = [];
  readonly #received: number[] = [];
  /** Group of each frame handed to the decoder, in order (it outputs in order). */
  readonly #groups: number[] = [];
  readonly #sources = new Set<AudioBufferSourceNode>();
  readonly #playout: Playout;
  #closed = false;
  #stats: PlayoutStats = {
    received: 0,
    played: 0,
    dropped: 0,
    underruns: 0,
    peakLevel: 0,
    level: 0,
    firstPlayAt: undefined,
  };

  constructor(track: Moq.Track.Consumer, options: RemoteAudioOptions = {}) {
    this.#options = options;
    this.#playout = new Playout({
      jitterS: (options.jitterMs ?? 60) / 1000,
      maxAheadS: (options.maxAheadMs ?? 1000) / 1000,
    });
    this.#decoder = new AudioDecoder({
      output: (data) => this.#play(data),
      error: (error) => console.error("wavix: decoder error", error),
    });
    this.#decoder.configure({ codec: "opus", sampleRate: SAMPLE_RATE, numberOfChannels: 1 });
    void this.#context.resume();
    void this.#read(track.subscribe());
  }

  async #read(subscriber: Moq.Track.Subscriber): Promise<void> {
    while (!this.#closed) {
      const group = await subscriber.recvGroup().catch(() => undefined);
      if (!group) return;
      void this.#readGroup(group);
    }
  }

  async #readGroup(group: Moq.Group.Consumer): Promise<void> {
    while (!this.#closed) {
      if (!this.#playout.accepts(group.sequence)) return;
      const frame = await group.readFrame().catch(() => undefined);
      if (!frame || !this.#playout.accepts(group.sequence)) return;
      const { header, payload } = decodeObject(frame.payload);
      this.#stats.received += 1;
      this.#headers.push(header);
      this.#received.push(performance.now());
      this.#groups.push(group.sequence);
      this.#decoder.decode(
        new EncodedAudioChunk({
          type: "key",
          timestamp: Math.round((header.timestamp * 1_000_000) / SAMPLE_RATE),
          data: payload,
        }),
      );
    }
  }

  #play(data: AudioData): void {
    const header = this.#headers.shift();
    const receivedAt = this.#received.shift() ?? performance.now();
    const groupId = this.#groups.shift();
    if (groupId !== undefined && !this.#playout.accepts(groupId)) {
      data.close();
      return;
    }
    const context = this.#context;
    const buffer = context.createBuffer(1, data.numberOfFrames, SAMPLE_RATE);
    const samples = new Float32Array(data.numberOfFrames);
    data.copyTo(samples, { planeIndex: 0, format: "f32-planar" });
    buffer.copyToChannel(samples, 0);
    const duration = data.numberOfFrames / SAMPLE_RATE;
    data.close();

    let sum = 0;
    for (const x of samples) sum += x * x;
    const level = Math.sqrt(sum / Math.max(1, samples.length));

    const now = context.currentTime;
    const slot = this.#playout.schedule(now, duration);
    if (!slot) {
      this.#stats.dropped += 1;
      return;
    }
    if (slot.restarted && this.#stats.played > 0) this.#stats.underruns += 1;
    const source = context.createBufferSource();
    source.buffer = buffer;
    source.connect(context.destination);
    this.#sources.add(source);
    source.onended = () => this.#sources.delete(source);
    source.start(slot.start);

    const playoutDelayMs = (slot.start - now) * 1000;
    const stats = this.#stats;
    stats.played += 1;
    stats.level = level;
    stats.peakLevel = Math.max(stats.peakLevel, level);
    stats.firstPlayAt ??= receivedAt + playoutDelayMs;
    if (header) {
      this.#options.onFrame?.({
        header,
        receivedAt,
        playoutDelayMs,
        outputLatencyMs: ((context.outputLatency || 0) + context.baseLatency) * 1000,
        level,
      });
    }
  }

  /** A snapshot of what the playout has done so far. */
  stats(): PlayoutStats {
    return { ...this.#stats };
  }

  /** Stops waiting for queued audio: the next frame starts a fresh buffer. */
  flush(): void {
    this.#playout.reset();
  }

  /**
   * The agent cut reply `groupId` off (an `interrupted` event): silences what
   * is already scheduled and drops the reply's frames still on their way.
   */
  interrupt(groupId: number): void {
    this.#playout.interrupt(groupId);
    for (const source of this.#sources) {
      try {
        source.stop();
      } catch {
        // already ended
      }
    }
    this.#sources.clear();
  }

  close(): void {
    this.#closed = true;
    this.#decoder.close();
    void this.#context.close();
  }
}
