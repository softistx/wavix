import { afterEach, describe, expect, test } from "bun:test";
import { FRAME_SAMPLES, FrameAssembler } from "../src/capture";
import { assertBrowserSupport, UnsupportedBrowserError } from "../src/support";

describe("FrameAssembler", () => {
  test("cuts 128-sample blocks at 48 kHz into 960-sample frames, carrying the rest", () => {
    const a = new FrameAssembler(48_000);
    let frames = 0;
    for (let i = 0; i < 15; i++) frames += a.push(new Float32Array(128).fill(0.5)).length;
    // 15 * 128 = 1920 samples = exactly two frames.
    expect(frames).toBe(2);
    const more = a.push(new Float32Array(128));
    expect(more).toHaveLength(0);
  });

  test("resamples 44.1 kHz to 20 ms frames of 960 samples at 48 kHz", () => {
    const a = new FrameAssembler(44_100);
    const out: Float32Array[] = [];
    for (let i = 0; i < 200; i++) out.push(...a.push(new Float32Array(128).fill(0.25)));
    expect(out.length).toBeGreaterThan(20);
    for (const frame of out) expect(frame.length).toBe(FRAME_SAMPLES);
    // A constant input stays constant after resampling (past the first sample).
    expect(out[3]?.[500]).toBeCloseTo(0.25, 5);
  });
});

describe("assertBrowserSupport", () => {
  const g = globalThis as unknown as Record<string, unknown>;
  const names = ["AudioEncoder", "AudioDecoder", "AudioData", "EncodedAudioChunk", "AudioContext"];
  const saved = names.map((name) => g[name]);
  afterEach(() => {
    names.forEach((name, i) => {
      g[name] = saved[i];
    });
  });

  test("names what is missing", () => {
    g["AudioEncoder"] = undefined;
    for (const name of ["AudioDecoder", "AudioData", "EncodedAudioChunk", "AudioContext"]) {
      g[name] ??= class {};
    }
    try {
      assertBrowserSupport();
      throw new Error("expected a throw");
    } catch (error) {
      expect(error).toBeInstanceOf(UnsupportedBrowserError);
      expect((error as Error).message).toContain("AudioEncoder");
    }
  });
});
