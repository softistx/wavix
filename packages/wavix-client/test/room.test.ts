import { describe, expect, test } from "bun:test";
import { RoomCall, RoomError, type RoomSession } from "../src/room";

const tick = (ms = 0) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** A relay where each broadcast is announced by hand. */
function world() {
  const log: string[] = [];
  const track = { enabled: true };
  const stream = {
    getAudioTracks: () => [track],
    getVideoTracks: () => [{ readyState: "live" }],
  } as unknown as MediaStream;
  const analyser = { fftSize: 0, getFloatTimeDomainData: (b: Float32Array) => b.fill(0.25) };
  const captureContext = {
    createAnalyser: () => analyser,
    createMediaStreamSource: () => ({
      connect: () => {},
      disconnect: () => log.push("meter-disconnect"),
    }),
  } as unknown as AudioContext;
  const playoutContext = {} as AudioContext;

  type ScreenHooks = { onEnded?: () => void; onError?: (e: Error) => void };
  const screenHooks: ScreenHooks[] = [];
  const waiting = new Map<string, () => void>();
  const peers = new Map<
    string,
    {
      level: number;
      end: () => void;
      onFrame?: (f: { receivedAt: number }) => void;
      catalog?: (c: object) => void;
    }
  >();
  const session = {
    publish: (path: string) => {
      log.push(`publish ${path}`);
      return {
        publishMic: async (_s: unknown, o: { context?: unknown }) => {
          log.push(`mic ${o.context ? "with-context" : "no-context"}`);
          return { stop: () => log.push("mic-stop") };
        },
        publishScreen: async (_s: unknown, o: ScreenHooks) => {
          log.push(`screen ${path}`);
          screenHooks.push(o);
          return { stop: () => log.push("screen-stop") };
        },
        close: () => log.push("local-close"),
      };
    },
    subscribe: async (path: string, signal?: AbortSignal) => {
      await new Promise<void>((resolve, reject) => {
        waiting.set(path, resolve);
        signal?.addEventListener("abort", () => reject(signal.reason), { once: true });
      });
      const peer: {
        level: number;
        end: () => void;
        onFrame?: (f: { receivedAt: number }) => void;
        catalog?: (c: object) => void;
      } = { level: 0, end: () => {} };
      peers.set(path, peer);
      return {
        playAudio: (options: { onFrame?: (f: { receivedAt: number }) => void }) => {
          if (options.onFrame) peer.onFrame = options.onFrame;
          return {
            stats: () => ({ level: peer.level }),
            close: () => log.push(`audio-close ${path}`),
          };
        },
        onEnded: (listener: () => void) => {
          peer.end = listener;
        },
        onCatalog: (listener: (c: object) => void) => {
          peer.catalog = listener;
        },
        close: () => log.push(`remote-close ${path}`),
      };
    },
    close: () => log.push("session-close"),
  } as unknown as RoomSession;
  return {
    log,
    screenHooks,
    track,
    stream,
    captureContext,
    playoutContext,
    session,
    announce: (path: string) => waiting.get(path)?.(),
    peer: (path: string) => peers.get(path),
    speak: (path: string, level: number) => {
      const p = peers.get(path);
      if (!p) throw new Error(`no ${path}`);
      p.level = level;
      p.onFrame?.({ receivedAt: performance.now() });
    },
  };
}

describe("RoomCall", () => {
  test("listen-only: subscribes names under the root, never publishes", async () => {
    const w = world();
    const room = RoomCall.join(w.session, { root: "r", playoutContext: w.playoutContext });
    const joined: string[] = [];
    const pending = room.subscribe("u-a");
    await tick();
    w.announce("r/u-a");
    await pending;
    expect(room.subscriptions).toEqual(["u-a"]);
    expect(room.publishing).toBe(false);
    expect(w.log.some((l) => l.startsWith("publish"))).toBe(false);
    expect(joined).toEqual([]);
    room.close();
  });

  test("subscribing a name twice is one subscription", async () => {
    const w = world();
    const room = RoomCall.join(w.session, { root: "", playoutContext: w.playoutContext });
    const first = room.subscribe("u-a");
    await room.subscribe("u-a");
    w.announce("u-a");
    await first;
    await room.subscribe("u-a");
    expect(room.subscriptions).toEqual(["u-a"]);
    room.close();
  });

  test("past the cap, subscribe refuses with room-full", async () => {
    const w = world();
    const room = RoomCall.join(w.session, {
      root: "",
      playoutContext: w.playoutContext,
      maxSubscriptions: 1,
    });
    void room.subscribe("u-a").catch(() => {});
    await expect(room.subscribe("u-b")).rejects.toMatchObject({ code: "room-full" });
    room.close();
  });

  test("setSubscriptions adds, removes and reports a failure without stopping the others", async () => {
    const w = world();
    const errors: string[] = [];
    const room = RoomCall.join(w.session, {
      root: "",
      playoutContext: w.playoutContext,
      maxSubscriptions: 2,
      onSubscribeError: (name) => errors.push(name),
    });
    const settled = room.setSubscriptions(["u-a", "u-b", "u-c"]);
    await tick();
    w.announce("u-a");
    w.announce("u-b");
    await settled;
    expect(errors).toEqual(["u-c"]);
    expect([...room.subscriptions].sort()).toEqual(["u-a", "u-b"]);
    await room.setSubscriptions(["u-b"]);
    expect(room.subscriptions).toEqual(["u-b"]);
    expect(w.log).toContain("remote-close u-a");
    room.close();
  });

  test("unsubscribing a name still waited for stops the wait", async () => {
    const w = world();
    const room = RoomCall.join(w.session, { root: "", playoutContext: w.playoutContext });
    const pending = room.subscribe("u-a");
    await tick();
    room.unsubscribe("u-a");
    await expect(pending).rejects.toBeInstanceOf(RoomError);
    expect(room.subscriptions).toEqual([]);
    room.close();
  });

  test("levels and the active speaker follow the voices that spoke", async () => {
    const w = world();
    const room = RoomCall.join(w.session, { root: "", playoutContext: w.playoutContext });
    const a = room.subscribe("u-a");
    const b = room.subscribe("u-b");
    await tick();
    w.announce("u-a");
    w.announce("u-b");
    await Promise.all([a, b]);
    w.speak("u-a", 0.2);
    w.speak("u-b", 0.01);
    expect(room.levels().get("u-a")).toBe(0.2);
    expect(room.activeSpeaker(0)).toBe("u-a");
    room.close();
  });

  test("a participant that ends is dropped and reported", async () => {
    const w = world();
    const left: string[] = [];
    const room = RoomCall.join(w.session, {
      root: "",
      playoutContext: w.playoutContext,
      onPeerLeft: (name) => left.push(name),
    });
    const pending = room.subscribe("u-a");
    await tick();
    w.announce("u-a");
    await pending;
    w.peer("u-a")?.end();
    expect(left).toEqual(["u-a"]);
    expect(room.subscriptions).toEqual([]);
    room.close();
  });

  test("a participant is reported joined on its first catalog", async () => {
    const w = world();
    const joined: string[] = [];
    const room = RoomCall.join(w.session, {
      root: "",
      playoutContext: w.playoutContext,
      onPeerJoined: (name) => joined.push(name),
    });
    const pending = room.subscribe("u-a");
    await tick();
    w.announce("u-a");
    await pending;
    expect(joined).toEqual([]);
    w.peer("u-a")?.catalog?.({});
    expect(joined).toEqual(["u-a"]);
    room.close();
  });

  test("publishing can go on and off without touching the played set", async () => {
    const w = world();
    const room = RoomCall.join(w.session, {
      root: "r",
      me: "u-me",
      playoutContext: w.playoutContext,
    });
    await room.startPublishing({ stream: w.stream, captureContext: w.captureContext });
    expect(w.log).toContain("publish r/u-me");
    expect(room.publishing).toBe(true);
    expect(room.localLevel()).toBeCloseTo(0.25);
    room.setMuted(true);
    expect(w.track.enabled).toBe(false);
    room.stopPublishing();
    expect(room.publishing).toBe(false);
    expect(w.log).toContain("mic-stop");
    expect(w.log).toContain("local-close");
    expect(room.localLevel()).toBe(0);
    room.close();
  });

  test("publishing without a me name is refused", async () => {
    const w = world();
    const room = RoomCall.join(w.session, { root: "", playoutContext: w.playoutContext });
    await expect(
      room.startPublishing({ stream: w.stream, captureContext: w.captureContext }),
    ).rejects.toMatchObject({
      code: "not-publishing",
    });
    room.close();
  });

  test("close stops everything once and closes the session", async () => {
    const w = world();
    const room = RoomCall.join(w.session, {
      root: "",
      me: "u-me",
      playoutContext: w.playoutContext,
    });
    await room.startPublishing({ stream: w.stream, captureContext: w.captureContext });
    const pending = room.subscribe("u-a");
    await tick();
    w.announce("u-a");
    await pending;
    room.close();
    room.close();
    expect(w.log.filter((l) => l === "session-close")).toHaveLength(1);
    expect(w.log).toContain("mic-stop");
    expect(w.log).toContain("remote-close u-a");
    await expect(room.subscribe("u-b")).rejects.toMatchObject({ code: "closed" });
  });

  test("a screen share is its own broadcast <me>-screen, beside the microphone", async () => {
    const w = world();
    const room = RoomCall.join(w.session, {
      root: "r",
      me: "u-me",
      playoutContext: w.playoutContext,
    });
    await room.startPublishing({ stream: w.stream, captureContext: w.captureContext });
    await room.startScreenShare({ stream: w.stream });
    expect(w.log).toContain("publish r/u-me");
    expect(w.log).toContain("publish r/u-me-screen");
    expect(w.log).toContain("screen r/u-me-screen");
    expect(room.sharing).toBe(true);
    expect(room.publishing).toBe(true);
    // No audio unless asked for.
    expect(w.log.filter((l) => l.startsWith("mic "))).toEqual(["mic with-context"]);
    room.stopScreenShare();
    expect(room.sharing).toBe(false);
    expect(room.publishing).toBe(true);
    expect(w.log).toContain("screen-stop");
    // The broadcast stays announced for the next share.
    expect(w.log).not.toContain("local-close");
    await room.startScreenShare({ stream: w.stream });
    expect(w.log.filter((l) => l === "publish r/u-me-screen")).toHaveLength(1);
    room.close();
    expect(w.log).toContain("local-close");
  });

  test("system audio is published only when asked for and the capture has some", async () => {
    const w = world();
    const room = RoomCall.join(w.session, {
      root: "",
      me: "u-me",
      playoutContext: w.playoutContext,
    });
    await room.startScreenShare({
      stream: w.stream,
      audio: true,
      captureContext: w.captureContext,
    });
    expect(w.log).toContain("mic with-context");
    room.stopScreenShare();
    expect(w.log).toContain("mic-stop");
    const silent = {
      getAudioTracks: () => [],
      getVideoTracks: () => [],
    } as unknown as MediaStream;
    w.log.length = 0;
    await room.startScreenShare({ stream: silent, audio: true });
    expect(w.log.some((l) => l.startsWith("mic "))).toBe(false);
    room.close();
  });

  test("the browser's own stop sharing stops the share and is reported", async () => {
    const w = world();
    let ended = 0;
    const room = RoomCall.join(w.session, {
      root: "",
      me: "u-me",
      playoutContext: w.playoutContext,
      onScreenEnded: () => ended++,
    });
    await room.startScreenShare({ stream: w.stream });
    w.screenHooks[0]?.onEnded?.();
    expect(ended).toBe(1);
    expect(room.sharing).toBe(false);
    expect(w.log).toContain("screen-stop");
    room.close();
  });

  test("an encoder failure stops the share and goes to onScreenError", async () => {
    const w = world();
    const errors: string[] = [];
    const room = RoomCall.join(w.session, {
      root: "",
      me: "u-me",
      playoutContext: w.playoutContext,
      onScreenError: (e) => errors.push(e.message),
    });
    await room.startScreenShare({ stream: w.stream });
    w.screenHooks[0]?.onError?.(new Error("encoder died"));
    expect(errors).toEqual(["encoder died"]);
    expect(room.sharing).toBe(false);
    room.close();
  });

  test("sharing needs a me name and an open room", async () => {
    const w = world();
    const room = RoomCall.join(w.session, { root: "", playoutContext: w.playoutContext });
    await expect(room.startScreenShare({ stream: w.stream })).rejects.toMatchObject({
      code: "not-publishing",
    });
    room.close();
    await expect(room.startScreenShare({ stream: w.stream })).rejects.toMatchObject({
      code: "closed",
    });
  });

  test("a remote screen is reported as a screen, never as a camera, and has no voice level", async () => {
    const w = world();
    const cameras: string[] = [];
    const screens: string[] = [];
    const room = RoomCall.join(w.session, {
      root: "",
      playoutContext: w.playoutContext,
      onPeerCamera: (name, on) => cameras.push(`${name}:${on}`),
      onPeerScreen: (name, on) => screens.push(`${name}:${on}`),
    });
    const a = room.subscribe("u-a");
    const s = room.subscribe("u-a-screen");
    await tick();
    w.announce("u-a");
    w.announce("u-a-screen");
    await Promise.all([a, s]);
    w.peer("u-a-screen")?.catalog?.({
      video: { codec: "vp8", width: 1920, height: 1080, fps: 15 },
    });
    w.peer("u-a")?.catalog?.({ video: { codec: "vp8", width: 640, height: 360, fps: 24 } });
    expect(screens).toEqual(["u-a:true"]);
    expect(cameras).toEqual(["u-a:true"]);
    expect(room.hasScreen("u-a")).toBe(true);
    w.peer("u-a-screen")?.catalog?.({});
    expect(screens).toEqual(["u-a:true", "u-a:false"]);
    expect(room.hasScreen("u-a")).toBe(false);
    expect([...room.levels().keys()]).toEqual(["u-a"]);
    room.close();
  });
});
