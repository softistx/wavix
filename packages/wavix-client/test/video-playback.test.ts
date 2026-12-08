import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { encodeVideoObject } from "../src/header";
import { RemoteVideo } from "../src/video-playback";

class FakeVideoDecoder {
  static last: FakeVideoDecoder;
  state: "unconfigured" | "configured" | "closed" = "unconfigured";
  decodeQueueSize = 0;
  decoded: { type: string; timestamp: number }[] = [];
  constructor(readonly init: { output: (f: unknown) => void; error: (e: Error) => void }) {
    FakeVideoDecoder.last = this;
  }
  configure() {
    this.state = "configured";
  }
  decode(chunk: { type: string; timestamp: number }) {
    this.decoded.push(chunk);
  }
  close() {
    this.state = "closed";
  }
}

const globals = globalThis as unknown as Record<string, unknown>;
const saved: Record<string, unknown> = {};
beforeEach(() => {
  for (const name of ["VideoDecoder", "EncodedVideoChunk"]) saved[name] = globals[name];
  globals["VideoDecoder"] = FakeVideoDecoder;
  globals["EncodedVideoChunk"] = class {
    type: string;
    timestamp: number;
    constructor(init: { type: string; timestamp: number }) {
      this.type = init.type;
      this.timestamp = init.timestamp;
    }
  };
});
afterEach(() => {
  for (const [name, value] of Object.entries(saved)) globals[name] = value;
});

const object = (sequence: number, key: boolean) =>
  encodeVideoObject({ sequence, timestamp: sequence * 3750, key }, new Uint8Array([1, 2]));

/** One group per entry, delivered in order. */
function groupsTrack(groups: Uint8Array[][]) {
  const queue = [...groups];
  return {
    subscribe: () => ({
      close() {},
      recvGroup: async () => {
        const frames = queue.shift();
        if (!frames) return new Promise<never>(() => {});
        const list = [...frames];
        return {
          sequence: groups.length - queue.length,
          readFrame: async () => {
            const next = list.shift();
            return next ? { payload: next } : undefined;
          },
        };
      },
    }),
  } as never;
}

const settle = async () => {
  for (let i = 0; i < 8; i++) await new Promise((r) => setTimeout(r, 0));
};
const config = { codec: "vp8", width: 640, height: 360, fps: 24 };

describe("RemoteVideo", () => {
  test("skips a group's delta frames until a key frame arrives", async () => {
    const video = new RemoteVideo(
      groupsTrack([
        [object(1, false), object(2, false)],
        [object(3, true), object(4, false)],
      ]),
      { canvas: {} as never, config },
    );
    await settle();
    expect(FakeVideoDecoder.last.decoded.map((c) => c.type)).toEqual(["key", "delta"]);
    expect(video.stats()).toMatchObject({ received: 3, dropped: 1, skippedGroups: 1 });
    video.close();
  });

  test("a decoder that falls behind skips the rest of the group", async () => {
    const video = new RemoteVideo(groupsTrack([[object(1, true), object(2, false)]]), {
      canvas: {} as never,
      config,
    });
    FakeVideoDecoder.last.decodeQueueSize = 99;
    await settle();
    expect(FakeVideoDecoder.last.decoded.map((c) => c.type)).toEqual(["key"]);
    video.close();
  });

  test("drops a frame that is decoded too late and reports a failure once", async () => {
    const drawn: number[] = [];
    const errors: Error[] = [];
    const video = new RemoteVideo(groupsTrack([[object(1, true)]]), {
      canvas: {
        width: 0,
        height: 0,
        getContext: () => ({ drawImage: () => drawn.push(1) }),
      } as never,
      config,
      maxLateMs: -1,
      onError: (e) => errors.push(e),
    });
    await settle();
    const stamp = FakeVideoDecoder.last.decoded[0]?.timestamp ?? -1;
    FakeVideoDecoder.last.init.output({
      timestamp: stamp,
      displayWidth: 640,
      displayHeight: 360,
      close() {},
    });
    expect(drawn).toEqual([]);
    expect(video.stats().dropped).toBe(1);
    FakeVideoDecoder.last.init.error(new Error("boom"));
    FakeVideoDecoder.last.init.error(new Error("again"));
    expect(errors.map((e) => e.message)).toEqual(["boom"]);
    expect(FakeVideoDecoder.last.state).toBe("closed");
  });
});
