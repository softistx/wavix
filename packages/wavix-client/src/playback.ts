import type * as Moq from "@moq/net";
import { decodeObject, type ObjectHeader, SAMPLE_RATE } from "./header";

export interface RemoteAudioOptions {
  /** Jitter buffer target in milliseconds (default 60). */
  jitterMs?: number;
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
}

/** Decodes Opus objects with WebCodecs and plays them through a jitter buffer. */
export class RemoteAudio {
  readonly #context = new AudioContext({ sampleRate: SAMPLE_RATE, latencyHint: "interactive" });
  readonly #decoder: AudioDecoder;
  readonly #options: RemoteAudioOptions;
  readonly #headers: ObjectHeader[] = [];
  readonly #received: number[] = [];
  #nextStart = 0;
  #closed = false;

  constructor(track: Moq.Track.Consumer, options: RemoteAudioOptions = {}) {
    this.#options = options;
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
      const frame = await group.readFrame().catch(() => undefined);
      if (!frame) return;
      const { header, payload } = decodeObject(frame.payload);
      this.#headers.push(header);
      this.#received.push(performance.now());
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
    const context = this.#context;
    const jitter = (this.#options.jitterMs ?? 60) / 1000;
    const buffer = context.createBuffer(1, data.numberOfFrames, SAMPLE_RATE);
    const samples = new Float32Array(data.numberOfFrames);
    data.copyTo(samples, { planeIndex: 0, format: "f32-planar" });
    buffer.copyToChannel(samples, 0);
    const duration = data.numberOfFrames / SAMPLE_RATE;
    data.close();

    const now = context.currentTime;
    // A late frame, or the first of a talk spurt, restarts the buffer at the jitter target.
    const start = this.#nextStart > now ? this.#nextStart : now + jitter;
    const source = context.createBufferSource();
    source.buffer = buffer;
    source.connect(context.destination);
    source.start(start);
    this.#nextStart = start + duration;

    if (header) {
      this.#options.onFrame?.({
        header,
        receivedAt,
        playoutDelayMs: (start - now) * 1000,
        outputLatencyMs: ((context.outputLatency || 0) + context.baseLatency) * 1000,
      });
    }
  }

  close(): void {
    this.#closed = true;
    this.#decoder.close();
    void this.#context.close();
  }
}
