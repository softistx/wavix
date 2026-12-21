import { CAPTURE_WORKLET_SOURCE, downmix, FRAME_SAMPLES, FrameAssembler } from "./capture";
import { FRAME_MS, SAMPLE_RATE } from "./header";
import type { LocalBroadcast } from "./local";
import { UnsupportedBrowserError } from "./support";

// MediaStreamTrackProcessor is Chromium-only and missing from lib.dom.
interface TrackProcessor {
  readable: ReadableStream<AudioData>;
}
declare const MediaStreamTrackProcessor: new (init: { track: MediaStreamTrack }) => TrackProcessor;

export interface MicOptions {
  /**
   * The `AudioContext` the AudioWorklet capture fallback runs on (Firefox and
   * Safari). Create it inside the user gesture that starts the session, or the
   * browser may leave it suspended. The publisher never closes it. Without
   * one the fallback makes its own.
   */
  context?: AudioContext;
  /** The capture or the encoder failed: the microphone no longer publishes. */
  onError?: (error: Error) => void;
}

const BASE_CONFIG = {
  codec: "opus",
  sampleRate: SAMPLE_RATE,
  numberOfChannels: 1,
  bitrate: 24_000,
} as const;
const OPUS_CONFIG = {
  ...BASE_CONFIG,
  opus: { frameDuration: 20_000, useinbandfec: true, usedtx: true },
} as const;

/** The richest Opus configuration this browser encodes, or a clear refusal. */
async function encoderConfig(): Promise<AudioEncoderConfig> {
  for (const config of [OPUS_CONFIG, BASE_CONFIG]) {
    const support = await AudioEncoder.isConfigSupported(config).catch(() => undefined);
    if (support?.supported) return config;
  }
  throw new UnsupportedBrowserError("this browser cannot encode Opus with WebCodecs");
}

/** Runs `step`, ignoring a failure so the steps after it still run. */
function attempt(step: () => unknown): void {
  try {
    const result = step();
    if (result instanceof Promise) result.catch(() => {});
  } catch {
    // already closed
  }
}

/**
 * Encodes a microphone stream to Opus (WebCodecs) and writes it to a local
 * broadcast. Capture uses `MediaStreamTrackProcessor` where it exists
 * (Chromium) and an `AudioWorklet` elsewhere; both feed the same encoder.
 */
export class MicPublisher {
  readonly #encodedAt = new Map<number, number>();
  readonly #encoder: AudioEncoder;
  readonly #onError: ((error: Error) => void) | undefined;
  #reader: ReadableStreamDefaultReader<AudioData> | undefined;
  #teardown: (() => void) | undefined;
  #sequence = 0;
  #stopped = false;
  #firstUs: number | undefined;
  /** The resampler of a track that is not 48 kHz mono, and the rate it was made for. */
  #resampler:
    | { rate: number; assembler: FrameAssembler; startUs: number; frame: number }
    | undefined;

  readonly #local: LocalBroadcast;

  private constructor(local: LocalBroadcast, config: AudioEncoderConfig, options: MicOptions) {
    this.#local = local;
    this.#onError = options.onError;
    this.#encoder = new AudioEncoder({
      output: (chunk) => this.#onChunk(local, chunk),
      error: (error) => this.#fail(error),
    });
    this.#encoder.configure(config);
  }

  static async start(
    local: LocalBroadcast,
    stream: MediaStream,
    options: MicOptions = {},
  ): Promise<MicPublisher> {
    const track = stream.getAudioTracks()[0];
    if (!track) throw new Error("the stream has no audio track");
    if (typeof AudioEncoder === "undefined" || typeof AudioData === "undefined") {
      throw new UnsupportedBrowserError(
        "this browser has no WebCodecs AudioEncoder (Chromium 94+, Firefox 130+ or Safari 26+ is needed)",
      );
    }
    const config = await encoderConfig();
    const publisher = new MicPublisher(local, config, options);
    try {
      if (typeof MediaStreamTrackProcessor !== "undefined") {
        publisher.#readTrack(track);
      } else {
        await publisher.#captureWithWorklet(stream, options.context);
      }
    } catch (cause) {
      publisher.stop();
      throw cause;
    }
    return publisher;
  }

  #readTrack(track: MediaStreamTrack): void {
    const reader = new MediaStreamTrackProcessor({ track }).readable.getReader();
    this.#reader = reader;
    void (async () => {
      for (;;) {
        const { value, done } = await reader.read();
        if (done) return;
        this.#conform(value);
      }
    })().catch((cause) => this.#fail(cause));
  }

  /**
   * Feeds one block read from the track, as 48 kHz mono frames. The encoder is
   * configured for 48 kHz mono and refuses anything else ("Input audio buffer
   * is incompatible with codec parameters"), while a track delivers its
   * device's rate and channels: 44.1 kHz or stereo when the browser's audio
   * processing is off or the device runs at another rate. Such blocks are
   * downmixed and resampled, as the AudioWorklet path does.
   */
  #conform(data: AudioData): void {
    if (data.sampleRate === SAMPLE_RATE && data.numberOfChannels === 1) {
      this.#feed(data);
      return;
    }
    // A closed AudioData reads as 0 Hz at 0 µs: take what is needed first.
    const rate = data.sampleRate;
    const timestamp = data.timestamp;
    let samples: Float32Array;
    try {
      samples = downmix(data);
    } catch (cause) {
      this.#fail(cause);
      return;
    } finally {
      data.close();
    }
    if (this.#resampler?.rate !== rate) {
      this.#resampler = {
        rate,
        assembler: new FrameAssembler(rate),
        startUs: timestamp,
        frame: 0,
      };
    }
    const resampler = this.#resampler;
    for (const frame of resampler.assembler.push(samples)) {
      this.#feed(
        new AudioData({
          format: "f32",
          sampleRate: SAMPLE_RATE,
          numberOfFrames: FRAME_SAMPLES,
          numberOfChannels: 1,
          timestamp: resampler.startUs + resampler.frame++ * FRAME_MS * 1000,
          data: frame,
        }),
      );
    }
  }

  async #captureWithWorklet(stream: MediaStream, given: AudioContext | undefined): Promise<void> {
    if (typeof AudioWorkletNode === "undefined") {
      throw new UnsupportedBrowserError(
        "this browser has neither MediaStreamTrackProcessor nor AudioWorklet",
      );
    }
    const owned = given === undefined;
    const context = given ?? new AudioContext({ latencyHint: "interactive" });
    this.#teardown = () => {
      if (owned) attempt(() => context.close());
    };
    await context.resume().catch(() => {});
    const url = URL.createObjectURL(
      new Blob([CAPTURE_WORKLET_SOURCE], { type: "text/javascript" }),
    );
    try {
      await context.audioWorklet.addModule(url);
    } finally {
      URL.revokeObjectURL(url);
    }
    const source = context.createMediaStreamSource(new MediaStream(stream.getAudioTracks()));
    const node = new AudioWorkletNode(context, "wavix-capture", {
      numberOfInputs: 1,
      numberOfOutputs: 1,
      channelCount: 1,
      channelCountMode: "explicit",
    });
    // A worklet nobody listens to may not be run: route it to a muted output.
    const mute = context.createGain();
    mute.gain.value = 0;
    source.connect(node);
    node.connect(mute);
    mute.connect(context.destination);
    const assembler = new FrameAssembler(context.sampleRate);
    let frame = 0;
    node.port.onmessage = (message: MessageEvent<Float32Array>) => {
      for (const samples of assembler.push(message.data)) {
        const data = new AudioData({
          format: "f32",
          sampleRate: SAMPLE_RATE,
          numberOfFrames: FRAME_SAMPLES,
          numberOfChannels: 1,
          timestamp: frame++ * FRAME_MS * 1000,
          data: samples,
        });
        this.#feed(data);
      }
    };
    this.#teardown = () => {
      node.port.onmessage = null;
      attempt(() => source.disconnect());
      attempt(() => node.disconnect());
      attempt(() => mute.disconnect());
      if (owned) attempt(() => context.close());
    };
  }

  /** Hands one captured frame to the encoder and releases it. */
  #feed(data: AudioData): void {
    try {
      if (this.#stopped || this.#encoder.state === "closed") return;
      this.#firstUs ??= data.timestamp;
      this.#encoder.encode(data);
    } catch (cause) {
      this.#fail(cause);
    } finally {
      data.close();
    }
  }

  #fail(cause: unknown): void {
    if (this.#stopped) return;
    const error = cause instanceof Error ? cause : new Error(String(cause));
    this.stop();
    this.#onError?.(error);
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

  /** Stops capturing and closes the encoder. Safe to call twice, or on a closed encoder. */
  stop(): void {
    if (this.#stopped) return;
    this.#stopped = true;
    const reader = this.#reader;
    if (reader) attempt(() => reader.cancel());
    const teardown = this.#teardown;
    if (teardown) attempt(teardown);
    if (this.#encoder.state !== "closed") attempt(() => this.#encoder.close());
    // A broadcast shared with a camera outlives this microphone: end its open group.
    attempt(() => this.#local.endAudio());
  }
}
