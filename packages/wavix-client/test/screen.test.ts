import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import type { LocalBroadcast } from "../src/local";
import {
  captureScreen,
  publishScreen,
  SCREEN_SUFFIX,
  ScreenShareError,
  screenName,
  screenOwner,
} from "../src/screen";
import { UnsupportedBrowserError } from "../src/support";

describe("screen broadcast names", () => {
  test("a screen is the participant's name plus -screen", () => {
    expect(SCREEN_SUFFIX).toBe("-screen");
    expect(screenName("u-bob")).toBe("u-bob-screen");
    expect(screenOwner("u-bob-screen")).toBe("u-bob");
    expect(screenOwner("u-bob")).toBeUndefined();
    expect(screenOwner("-screen")).toBeUndefined();
  });
});

const g = globalThis as unknown as Record<string, unknown>;

describe("captureScreen", () => {
  const saved = g.navigator;
  afterEach(() => {
    Object.defineProperty(globalThis, "navigator", { value: saved, configurable: true });
  });
  const withDisplay = (getDisplayMedia: unknown) =>
    Object.defineProperty(globalThis, "navigator", {
      value: { mediaDevices: { getDisplayMedia } },
      configurable: true,
    });

  test("asks for full HD at 5 fps, no audio by default, and hints detail", async () => {
    const track = { contentHint: "" };
    let asked: MediaStreamConstraints | undefined;
    withDisplay(async (c: MediaStreamConstraints) => {
      asked = c;
      return { getVideoTracks: () => [track] };
    });
    await captureScreen();
    expect(track.contentHint).toBe("detail");
    expect(asked?.audio).toBe(false);
    expect(asked?.video).toMatchObject({
      width: { max: 1920 },
      height: { max: 1080 },
      frameRate: { ideal: 5, max: 5 },
    });
  });

  test("system audio is asked for only on request", async () => {
    let asked: MediaStreamConstraints | undefined;
    withDisplay(async (c: MediaStreamConstraints) => {
      asked = c;
      return { getVideoTracks: () => [] };
    });
    await captureScreen({ audio: true, fps: 10 });
    expect(asked?.audio).toBeTruthy();
    expect(asked?.video).toMatchObject({ frameRate: { ideal: 10, max: 10 } });
  });

  test("a dismissed picker is screen-denied, another failure screen-unavailable", async () => {
    withDisplay(async () => {
      throw Object.assign(new Error("x"), { name: "NotAllowedError" });
    });
    await expect(captureScreen()).rejects.toMatchObject({ code: "screen-denied" });
    withDisplay(async () => {
      throw Object.assign(new Error("x"), { name: "NotFoundError" });
    });
    const error = await captureScreen().catch((e) => e);
    expect(error).toBeInstanceOf(ScreenShareError);
    expect(error.code).toBe("screen-unavailable");
  });

  test("a browser with no getDisplayMedia is unsupported", async () => {
    withDisplay(undefined);
    await expect(captureScreen()).rejects.toBeInstanceOf(UnsupportedBrowserError);
  });
});

/** An encoder that answers every frame with a chunk of a size the test picks. */
class FakeVideoEncoder {
  static configs: VideoEncoderConfig[] = [];
  static frameBytes = 100;
  static encodedKeys: boolean[] = [];
  static supported = (config: VideoEncoderConfig) => config.codec === "vp8";
  state = "unconfigured";
  readonly #output: (chunk: unknown) => void;
  encodeQueueSize = 0;
  constructor(init: { output: (chunk: unknown) => void }) {
    this.#output = init.output;
  }
  static async isConfigSupported(config: VideoEncoderConfig) {
    return { supported: FakeVideoEncoder.supported(config) };
  }
  configure(config: VideoEncoderConfig) {
    FakeVideoEncoder.configs.push(config);
    this.state = "configured";
  }
  encode(frame: { timestamp: number }, options: { keyFrame: boolean }) {
    FakeVideoEncoder.encodedKeys.push(options.keyFrame);
    const bytes = FakeVideoEncoder.frameBytes;
    this.#output({
      type: options.keyFrame ? "key" : "delta",
      byteLength: bytes,
      timestamp: frame.timestamp,
      copyTo: () => {},
    });
  }
  close() {
    this.state = "closed";
  }
}

describe("publishScreen", () => {
  const names = ["VideoEncoder", "VideoFrame", "MediaStreamTrackProcessor"];
  const saved = names.map((n) => g[n]);
  let push: (frame: { timestamp: number; close(): void }) => void;
  let written: { key: boolean }[];
  let catalog: unknown[];
  let ended: (() => void) | undefined;
  let track: {
    contentHint: string;
    readyState: string;
    getSettings(): { width: number; height: number };
    addEventListener(type: string, fn: () => void): void;
    removeEventListener(): void;
  };
  const local = {
    writeVideo: (h: { key: boolean }) => written.push(h),
    setVideo: (e: unknown) => catalog.push(e),
  } as unknown as LocalBroadcast;
  const stream = () => ({ getVideoTracks: () => [track] }) as unknown as MediaStream;

  beforeEach(() => {
    FakeVideoEncoder.configs = [];
    FakeVideoEncoder.encodedKeys = [];
    FakeVideoEncoder.frameBytes = 100;
    FakeVideoEncoder.supported = (c) => c.codec === "vp8";
    written = [];
    catalog = [];
    ended = undefined;
    track = {
      contentHint: "",
      readyState: "live",
      getSettings: () => ({ width: 3840, height: 2160 }),
      addEventListener: (type, fn) => {
        if (type === "ended") ended = fn;
      },
      removeEventListener: () => {},
    };
    g.VideoEncoder = FakeVideoEncoder;
    g.VideoFrame = class {};
    g.MediaStreamTrackProcessor = class {
      readable = {
        getReader: () => ({
          cancel: () => {},
          read: () =>
            new Promise((resolve) => {
              push = (frame) => resolve({ value: frame, done: false });
            }),
        }),
      };
    };
  });
  afterEach(() => {
    names.forEach((n, i) => {
      g[n] = saved[i];
    });
  });

  const frame = (ms: number) => ({ timestamp: ms * 1000, close: () => {} });
  /** Feeds frames every `step` ms and lets the reader loop come round. */
  async function feed(from: number, count: number, step: number) {
    for (let i = 0; i < count; i++) {
      push(frame(from + i * step));
      await new Promise((r) => setTimeout(r, 0));
    }
  }

  test("a 4K screen is encoded at most 1920 x 1080, text-tuned, with the content hint", async () => {
    const publisher = await publishScreen(local, stream());
    expect(track.contentHint).toBe("detail");
    expect(FakeVideoEncoder.configs[0]).toMatchObject({
      codec: "vp8",
      width: 1920,
      height: 1080,
      framerate: 5,
      bitrate: 800_000,
      latencyMode: "realtime",
    });
    expect(publisher.entry).toMatchObject({ width: 1920, height: 1080, fps: 5 });
    expect(catalog.at(-1)).toMatchObject({ codec: "vp8" });
    publisher.stop();
  });

  test("H.264 fallback uses a level that carries 1080p", async () => {
    FakeVideoEncoder.supported = (c) => c.codec.startsWith("avc1");
    const publisher = await publishScreen(local, stream());
    expect(FakeVideoEncoder.configs[0]?.codec).toBe("avc1.420028");
    publisher.stop();
  });

  test("a key frame opens each group, every 4 seconds by default", async () => {
    const publisher = await publishScreen(local, stream());
    await feed(0, 5, 70);
    expect(written[0]?.key).toBe(true);
    await feed(4000, 1, 0);
    expect(written.filter((w) => w.key)).toHaveLength(2);
    publisher.stop();
  });

  test("the rate falls to 5 fps while the picture holds still and rises when it moves", async () => {
    FakeVideoEncoder.frameBytes = 50; // far under a tenth of an average 15 fps frame
    const publisher = await publishScreen(local, stream(), { fps: 15, minFps: 5 });
    await feed(0, 2, 66); // first frame is a key frame, the second a small delta
    const still = written.length;
    // Frames arriving every 66 ms are mostly dropped while still: 5 fps is one per 200 ms.
    await feed(200, 15, 66);
    const sentStill = written.length - still;
    expect(sentStill).toBeLessThanOrEqual(6);
    FakeVideoEncoder.frameBytes = 60_000; // a slide change
    await feed(1500, 1, 0);
    const before = written.length;
    await feed(1600, 15, 66);
    expect(written.length - before).toBeGreaterThanOrEqual(13);
    publisher.stop();
  });

  test("the browser's stop sharing stops the publisher and calls onEnded, not onError", async () => {
    let onEnded = 0;
    let onError = 0;
    const publisher = await publishScreen(local, stream(), {
      onEnded: () => onEnded++,
      onError: () => onError++,
    });
    ended?.();
    expect(onEnded).toBe(1);
    expect(onError).toBe(0);
    expect(catalog.at(-1)).toBeUndefined();
    publisher.stop();
  });

  test("a track that ends with no onEnded is an error, as for a camera", async () => {
    let onError = 0;
    await publishScreen(local, stream(), { onError: () => onError++ });
    ended?.();
    expect(onError).toBe(1);
  });

  test("a browser with no WebCodecs video is unsupported", async () => {
    g.VideoEncoder = undefined;
    await expect(publishScreen(local, stream())).rejects.toBeInstanceOf(UnsupportedBrowserError);
  });
});
