import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { downmix, FRAME_SAMPLES } from "../src/capture";
import type { LocalBroadcast } from "../src/local";
import { MicPublisher } from "../src/mic";

/** A planar AudioData as MediaStreamTrackProcessor hands it over, one plane per channel. */
class FakeAudioData {
  sampleRate: number;
  numberOfChannels: number;
  numberOfFrames: number;
  timestamp: number;
  readonly planes: Float32Array[];
  closed = false;

  constructor(init: {
    sampleRate: number;
    numberOfChannels: number;
    numberOfFrames: number;
    timestamp: number;
    data: Float32Array | Float32Array[];
  }) {
    this.sampleRate = init.sampleRate;
    this.numberOfChannels = init.numberOfChannels;
    this.numberOfFrames = init.numberOfFrames;
    this.timestamp = init.timestamp;
    this.planes = Array.isArray(init.data) ? init.data : [init.data];
  }

  copyTo(destination: Float32Array, options: { planeIndex: number }): void {
    destination.set(this.planes[options.planeIndex] ?? []);
  }

  /** As a real one, a closed AudioData reads as empty. */
  close(): void {
    this.closed = true;
    this.sampleRate = 0;
    this.numberOfChannels = 0;
    this.numberOfFrames = 0;
    this.timestamp = 0;
  }
}

interface Encoded {
  sampleRate: number;
  numberOfChannels: number;
  numberOfFrames: number;
  timestamp: number;
  plane: Float32Array;
}

/** Refuses what Chromium's Opus encoder refuses: anything but its configured rate and channels. */
class FakeAudioEncoder {
  /** What each encoded frame held when it was encoded (the publisher closes it after). */
  static encoded: Encoded[] = [];
  static isConfigSupported = async () => ({ supported: true });
  state = "unconfigured";
  #config: { sampleRate: number; numberOfChannels: number } | undefined;

  configure(config: { sampleRate: number; numberOfChannels: number }): void {
    this.#config = config;
    this.state = "configured";
  }

  encode(data: FakeAudioData): void {
    if (
      data.sampleRate !== this.#config?.sampleRate ||
      data.numberOfChannels !== this.#config.numberOfChannels
    ) {
      throw new Error("Input audio buffer is incompatible with codec parameters");
    }
    FakeAudioEncoder.encoded.push({
      sampleRate: data.sampleRate,
      numberOfChannels: data.numberOfChannels,
      numberOfFrames: data.numberOfFrames,
      timestamp: data.timestamp,
      plane: Float32Array.from(data.planes[0] ?? []),
    });
  }

  close(): void {
    this.state = "closed";
  }
}

const g = globalThis as unknown as Record<string, unknown>;
const names = ["AudioEncoder", "AudioData", "MediaStreamTrackProcessor"];
const saved = names.map((name) => g[name]);
let blocks: FakeAudioData[] = [];

beforeEach(() => {
  FakeAudioEncoder.encoded = [];
  g["AudioEncoder"] = FakeAudioEncoder;
  g["AudioData"] = FakeAudioData;
  g["MediaStreamTrackProcessor"] = class {
    readonly readable = new ReadableStream<FakeAudioData>({
      start(controller) {
        for (const block of blocks) controller.enqueue(block);
      },
    });
  };
});

afterEach(() => {
  names.forEach((name, i) => {
    g[name] = saved[i];
  });
});

/** Ten 10 ms blocks of a track at `rate` with `channels` channels, holding 0.5 left and -0.1 right. */
function track(rate: number, channels: number): FakeAudioData[] {
  const frames = rate / 100;
  return Array.from(
    { length: 10 },
    (_, i) =>
      new FakeAudioData({
        sampleRate: rate,
        numberOfChannels: channels,
        numberOfFrames: frames,
        timestamp: 1_000_000 + i * 10_000,
        data: Array.from({ length: channels }, (_, c) =>
          new Float32Array(frames).fill(c === 0 ? 0.5 : -0.1),
        ),
      }),
  );
}

async function publish(rate: number, channels: number) {
  blocks = track(rate, channels);
  const errors: Error[] = [];
  const stream = { getAudioTracks: () => [{}] } as unknown as MediaStream;
  const mic = await MicPublisher.start({} as LocalBroadcast, stream, {
    onError: (error) => errors.push(error),
  });
  await Bun.sleep(20);
  mic.stop();
  return { errors, encoded: FakeAudioEncoder.encoded };
}

describe("MicPublisher on MediaStreamTrackProcessor (Chromium)", () => {
  test("passes a 48 kHz mono track through unchanged", async () => {
    const { errors, encoded } = await publish(48_000, 1);
    expect(errors).toEqual([]);
    expect(encoded).toHaveLength(10);
    expect(encoded[0]).toMatchObject({
      sampleRate: 48_000,
      numberOfFrames: 480,
      timestamp: 1_000_000,
    });
  });

  test("encodes a 44.1 kHz stereo track as 48 kHz mono frames instead of failing", async () => {
    const { errors, encoded } = await publish(44_100, 2);
    expect(errors).toEqual([]);
    // 100 ms of input = five 20 ms frames, less the resampler's one-sample lag.
    expect(encoded.length).toBeGreaterThanOrEqual(4);
    for (const frame of encoded) {
      expect(frame.sampleRate).toBe(48_000);
      expect(frame.numberOfChannels).toBe(1);
      expect(frame.numberOfFrames).toBe(FRAME_SAMPLES);
    }
    expect(encoded[0]?.timestamp).toBe(1_000_000);
    expect(encoded[1]?.timestamp).toBe(1_020_000);
    // The mean of both channels.
    expect(encoded[1]?.plane[100]).toBeCloseTo(0.2, 5);
    for (const block of blocks) expect(block.closed).toBe(true);
  });

  test("downmixes a 48 kHz stereo track", async () => {
    const { errors, encoded } = await publish(48_000, 2);
    expect(errors).toEqual([]);
    expect(encoded).toHaveLength(5);
    expect(encoded[0]?.numberOfChannels).toBe(1);
  });
});

describe("downmix", () => {
  test("averages the channels", () => {
    const data = new FakeAudioData({
      sampleRate: 48_000,
      numberOfChannels: 3,
      numberOfFrames: 2,
      timestamp: 0,
      data: [Float32Array.of(0.3, 0), Float32Array.of(0.6, 0.3), Float32Array.of(0, 0.6)],
    });
    const mono = downmix(data);
    expect(mono[0]).toBeCloseTo(0.3, 5);
    expect(mono[1]).toBeCloseTo(0.3, 5);
  });
});
