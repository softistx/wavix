import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { encodeObject } from "../src/header";
import { RemoteAudio } from "../src/playback";

class FakeDecoder {
  static last: FakeDecoder;
  state: "unconfigured" | "configured" | "closed" = "unconfigured";
  closes = 0;
  decoded: unknown[] = [];
  constructor(readonly init: { output: (d: unknown) => void; error: (e: Error) => void }) {
    FakeDecoder.last = this;
  }
  configure() {
    this.state = "configured";
  }
  decode(chunk: unknown) {
    this.decoded.push(chunk);
  }
  close() {
    if (this.state === "closed") throw new Error("already closed");
    this.state = "closed";
    this.closes += 1;
  }
}

class FakeSource {
  stopped = 0;
  buffer: unknown;
  onended: (() => void) | undefined;
  connect() {}
  start() {}
  stop() {
    this.stopped += 1;
  }
}

class FakeContext {
  static last: FakeContext;
  state = "running";
  currentTime = 0;
  outputLatency = 0;
  baseLatency = 0;
  destination = {};
  sources: FakeSource[] = [];
  closes = 0;
  constructor() {
    FakeContext.last = this;
  }
  resume() {
    return Promise.resolve();
  }
  close() {
    this.closes += 1;
    this.state = "closed";
    return Promise.resolve();
  }
  createBuffer(_channels: number, length: number) {
    return { length, copyToChannel() {} };
  }
  createBufferSource() {
    const s = new FakeSource();
    this.sources.push(s);
    return s;
  }
}

const globals = globalThis as unknown as Record<string, unknown>;
const saved: Record<string, unknown> = {};
beforeEach(() => {
  for (const name of ["AudioDecoder", "AudioContext", "EncodedAudioChunk"])
    saved[name] = globals[name];
  globals["AudioDecoder"] = FakeDecoder;
  globals["AudioContext"] = FakeContext;
  globals["EncodedAudioChunk"] = class {
    constructor(readonly init: unknown) {}
  };
});
afterEach(() => {
  for (const [name, value] of Object.entries(saved)) globals[name] = value;
});

/** A track that never delivers a group. */
function track(_groups: never[]) {
  return { subscribe: () => ({ recvGroup: () => new Promise<never>(() => {}) }) };
}

const frameOf = (n: number) =>
  encodeObject({ sequence: n, timestamp: n * 960 }, new Uint8Array([1, 2, 3]));
const audioData = (timestamp: number) => ({
  timestamp,
  numberOfFrames: 960,
  copyTo() {},
  close() {},
});

async function settle() {
  for (let i = 0; i < 5; i++) await new Promise((r) => setTimeout(r, 0));
}

function readableTrack(frames: Uint8Array[]) {
  const pending = [...frames];
  return {
    subscribe: () => {
      let given = false;
      return {
        recvGroup: async () => {
          if (given) return new Promise<never>(() => {});
          given = true;
          return {
            sequence: 1,
            readFrame: async () => {
              const next = pending.shift();
              return next ? { payload: next } : undefined;
            },
          };
        },
      };
    },
  } as never;
}

describe("RemoteAudio", () => {
  test("a decoder error reports once through onError and releases the decoder and an owned context", () => {
    const errors: Error[] = [];
    const audio = new RemoteAudio(track([]) as never, { onError: (e) => errors.push(e) });
    FakeDecoder.last.init.error(new Error("decode failed"));
    FakeDecoder.last.init.error(new Error("again"));
    expect(errors.map((e) => e.message)).toEqual(["decode failed"]);
    expect(FakeContext.last.closes).toBe(1);
    audio.close(); // after a failure: no throw, no second close
    expect(FakeDecoder.last.closes).toBe(1);
    expect(FakeContext.last.closes).toBe(1);
  });

  test("close() twice does not throw, and a supplied context is left to its owner", () => {
    const context = new FakeContext();
    const audio = new RemoteAudio(track([]) as never, { context: context as never });
    audio.close();
    expect(() => audio.close()).not.toThrow();
    expect(FakeDecoder.last.closes).toBe(1);
    expect(context.closes).toBe(0);
  });

  test("a malformed object is skipped and the reply goes on", async () => {
    const audio = new RemoteAudio(readableTrack([new Uint8Array(3), frameOf(1)]), {});
    await settle();
    expect(FakeDecoder.last.decoded).toHaveLength(1);
    expect(audio.stats().received).toBe(1);
    audio.close();
  });

  test("a frame arriving after the decoder closed is not decoded and does not throw", async () => {
    const audio = new RemoteAudio(readableTrack([frameOf(1), frameOf(2)]), {});
    FakeDecoder.last.state = "closed";
    await settle();
    expect(FakeDecoder.last.decoded).toHaveLength(0);
    audio.close();
  });

  test("flush() stops the scheduled sources and restarts the buffer", () => {
    const audio = new RemoteAudio(track([]) as never, {});
    FakeDecoder.last.init.output(audioData(0));
    FakeDecoder.last.init.output(audioData(20_000));
    expect(FakeContext.last.sources).toHaveLength(2);
    audio.flush();
    expect(FakeContext.last.sources.map((s) => s.stopped)).toEqual([1, 1]);
    audio.close();
  });

  test("interrupt() stops older replies and keeps a newer one playing", async () => {
    const audio = new RemoteAudio(readableTrack([frameOf(1), frameOf(2)]), {});
    await settle();
    // Frames of group 1 decoded; one more scheduled for a later group is simulated
    // by outputting audio the decoder never saw (no metadata joins the newest group).
    FakeDecoder.last.init.output(audioData(0));
    FakeDecoder.last.init.output(audioData(20_000));
    FakeDecoder.last.init.output(audioData(9_999_000_000));
    const sources = FakeContext.last.sources;
    expect(sources.length).toBeGreaterThanOrEqual(3);
    audio.interrupt(1);
    const newest = sources.at(-1);
    expect(newest?.stopped).toBe(0); // unmatched frame sits in the newest group
    expect(sources.slice(0, 2).every((s) => s.stopped === 1)).toBe(true);
    audio.close();
  });

  test("an AudioData is closed even when scheduling throws", () => {
    const errors: Error[] = [];
    new RemoteAudio(track([]) as never, { onError: (e) => errors.push(e) });
    let closed = 0;
    const bad = {
      timestamp: 0,
      numberOfFrames: 960,
      copyTo() {
        throw new Error("copy failed");
      },
      close() {
        closed += 1;
      },
    };
    FakeDecoder.last.init.output(bad);
    expect(closed).toBe(1);
    expect(errors.map((e) => e.message)).toEqual(["copy failed"]);
  });
});
