import { FRAME_MS, SAMPLE_RATE } from "./header";
import type { LocalBroadcast } from "./local";

// MediaStreamTrackProcessor is Chromium-only and missing from lib.dom.
interface TrackProcessor {
  readable: ReadableStream<AudioData>;
}
declare const MediaStreamTrackProcessor: new (init: { track: MediaStreamTrack }) => TrackProcessor;

/** Encodes a microphone stream to Opus (WebCodecs) and writes it to a local broadcast. */
export class MicPublisher {
  readonly #encodedAt = new Map<number, number>();
  readonly #encoder: AudioEncoder;
  readonly #reader: ReadableStreamDefaultReader<AudioData>;
  #sequence = 0;
  #firstUs: number | undefined;

  private constructor(local: LocalBroadcast, track: MediaStreamTrack) {
    this.#encoder = new AudioEncoder({
      output: (chunk) => this.#onChunk(local, chunk),
      error: (error) => console.error("wavix: encoder error", error),
    });
    this.#encoder.configure({
      codec: "opus",
      sampleRate: SAMPLE_RATE,
      numberOfChannels: 1,
      bitrate: 24_000,
      opus: { frameDuration: 20_000, useinbandfec: true, usedtx: true },
    });
    this.#reader = new MediaStreamTrackProcessor({ track }).readable.getReader();
  }

  static async start(local: LocalBroadcast, stream: MediaStream): Promise<MicPublisher> {
    const track = stream.getAudioTracks()[0];
    if (!track) throw new Error("the stream has no audio track");
    if (typeof MediaStreamTrackProcessor === "undefined" || typeof AudioEncoder === "undefined") {
      throw new Error("WebCodecs audio capture is not available in this browser");
    }
    const publisher = new MicPublisher(local, track);
    void publisher.#pump();
    return publisher;
  }

  async #pump(): Promise<void> {
    for (;;) {
      const { value, done } = await this.#reader.read();
      if (done) return;
      if (this.#firstUs === undefined) {
        this.#firstUs = value.timestamp;
      }
      this.#encoder.encode(value);
      value.close();
    }
  }

  #onChunk(local: LocalBroadcast, chunk: EncodedAudioChunk): void {
    const opus = new Uint8Array(chunk.byteLength);
    chunk.copyTo(opus);
    const elapsedUs = chunk.timestamp - (this.#firstUs ?? chunk.timestamp);
    const sequence = this.#sequence++;
    this.#encodedAt.set(sequence, performance.now());
    this.#encodedAt.delete(sequence - 500);
    local.writeAudio(
      { sequence, timestamp: Math.round((elapsedUs * SAMPLE_RATE) / 1_000_000) },
      opus,
    );
  }

  /**
   * `performance.now()` (ms) at which the first sample of frame `sequence` was captured, for
   * latency probes: capture is read within a millisecond, so it is the moment the encoder
   * emitted the frame minus the 20 ms the frame spans. `undefined` once it left the 500-frame
   * window. (The encoder's own timestamps are not used: they drift after a capture stall.)
   */
  captureTime(sequence: number): number | undefined {
    const encodedAt = this.#encodedAt.get(sequence);
    return encodedAt === undefined ? undefined : encodedAt - FRAME_MS;
  }

  stop(): void {
    void this.#reader.cancel();
    this.#encoder.close();
  }
}
