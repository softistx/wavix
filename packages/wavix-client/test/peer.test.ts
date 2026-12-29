import { describe, expect, test } from "bun:test";
import { PeerCall, type PeerSession } from "../src/peer";

const tick = (ms = 0) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** The few parts of the world a `PeerCall` touches, with a record of what it did. */
function world() {
  const log: string[] = [];
  const track = { enabled: true };
  const stream = { getAudioTracks: () => [track] } as unknown as MediaStream;
  let rmsValue = 0;
  const analyser = {
    fftSize: 0,
    getFloatTimeDomainData: (block: Float32Array) => block.fill(rmsValue),
  };
  const captureContext = {
    createAnalyser: () => analyser,
    createMediaStreamSource: () => ({
      connect: () => log.push("meter-connect"),
      disconnect: () => log.push("meter-disconnect"),
    }),
  } as unknown as AudioContext;
  const playoutContext = {} as AudioContext;

  let endPeer: () => void = () => {};
  let peerLevel = 0;
  let catalogReady = true;
  let catalogListener: ((catalog: object) => void) | undefined;
  let onFrame: ((frame: { receivedAt: number }) => void) | undefined;
  const remote = {
    playAudio: (options: { onFrame?: typeof onFrame }) => {
      log.push("play");
      onFrame = options.onFrame;
      return { stats: () => ({ level: peerLevel }), close: () => log.push("audio-close") };
    },
    onEnded: (listener: () => void) => {
      endPeer = listener;
    },
    onCatalog: (listener: (catalog: object) => void) => {
      catalogListener = listener;
      if (catalogReady) listener({});
    },
    close: () => log.push("remote-close"),
  };
  let announced: (() => void) | undefined;
  const subscribed: string[] = [];
  const session = {
    publish: (path: string) => {
      log.push(`publish ${path}`);
      return {
        publishMic: async () => ({ stop: () => log.push("mic-stop") }),
        close: () => log.push("local-close"),
      };
    },
    subscribe: async (path: string, signal?: AbortSignal) => {
      subscribed.push(path);
      await new Promise<void>((resolve, reject) => {
        announced = resolve;
        signal?.addEventListener("abort", () => reject(signal.reason), { once: true });
      });
      return remote;
    },
    close: () => log.push("session-close"),
  } as unknown as PeerSession;

  return {
    log,
    track,
    subscribed,
    session,
    options: {
      root: "wavix/pilot/c-1",
      me: "u-a",
      peer: "u-b",
      stream,
      captureContext,
      playoutContext,
    },
    announce: () => announced?.(),
    /** The relay answers at once, before the peer has published anything. */
    blind: () => {
      catalogReady = false;
      announced?.();
    },
    sendCatalog: () => catalogListener?.({}),
    endPeer: () => endPeer(),
    setMic: (v: number) => {
      rmsValue = v;
    },
    setPeer: (v: number) => {
      peerLevel = v;
      onFrame?.({ receivedAt: performance.now() });
    },
  };
}

describe("PeerCall", () => {
  test("an empty root publishes and subscribes the bare names (relative to the dialled room)", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, { ...w.options, root: "" });
    expect(w.log).toContain("publish u-a");
    const waiting = call.waitForPeer();
    await tick();
    expect(w.subscribed).toEqual(["u-b"]);
    w.announce();
    await waiting;
    call.close();
  });

  test("publishes my broadcast, then subscribes to the peer's and plays it", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    expect(w.log).toContain("publish wavix/pilot/c-1/u-a");
    const waiting = call.waitForPeer();
    await tick();
    expect(w.subscribed).toEqual(["wavix/pilot/c-1/u-b"]);
    expect(w.log).not.toContain("play");
    w.announce();
    await waiting;
    expect(w.log).toContain("play");
  });

  test("a subscription alone is not the peer: waits for its first catalog", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    let joined = false;
    const waiting = call.waitForPeer().then(() => {
      joined = true;
    });
    await tick();
    w.blind();
    await tick(20);
    expect(joined).toBe(false);
    w.sendCatalog();
    await waiting;
    expect(joined).toBe(true);
  });

  test("a subscription alone is not the peer: its first audio frame counts", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    let joined = false;
    const waiting = call.waitForPeer().then(() => {
      joined = true;
    });
    await tick();
    w.blind();
    await tick(20);
    expect(joined).toBe(false);
    w.setPeer(0.1);
    await waiting;
    expect(joined).toBe(true);
  });

  test("aborting while the subscription is active but silent rejects and releases it", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    const abort = new AbortController();
    const waiting = call.waitForPeer(abort.signal);
    await tick();
    w.blind();
    await tick(10);
    abort.abort(new Error("timeout"));
    await expect(waiting).rejects.toThrow("timeout");
    expect(w.log).toContain("remote-close");
  });

  test("reports peer-left once, never for my own close", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    let left = 0;
    call.onPeerLeft(() => left++);
    const waiting = call.waitForPeer();
    await tick();
    w.announce();
    await waiting;
    w.endPeer();
    expect(left).toBe(1);

    const other = world();
    const mine = await PeerCall.join(other.session, other.options);
    let leftAfterClose = 0;
    mine.onPeerLeft(() => leftAfterClose++);
    const w2 = mine.waitForPeer();
    await tick();
    other.announce();
    await w2;
    mine.close();
    other.endPeer();
    expect(leftAfterClose).toBe(0);
  });

  test("waitForPeer rejects when aborted and holds nothing", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    const abort = new AbortController();
    const waiting = call.waitForPeer(abort.signal);
    await tick();
    abort.abort(new Error("gave up"));
    await expect(waiting).rejects.toThrow("gave up");
    expect(w.log).not.toContain("play");
  });

  test("mute disables the microphone track and unmute enables it", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    call.setMuted(true);
    expect(w.track.enabled).toBe(false);
    call.setMuted(false);
    expect(w.track.enabled).toBe(true);
  });

  test("levels: mine from the analyser, the peer's only while its frames arrive", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    expect(call.remoteLevel()).toBe(0);
    w.setMic(0.25);
    expect(call.localLevel()).toBeCloseTo(0.25);
    const waiting = call.waitForPeer();
    await tick();
    w.announce();
    await waiting;
    w.setPeer(0.4);
    expect(call.remoteLevel()).toBeCloseTo(0.4);
    await tick(160);
    expect(call.remoteLevel()).toBe(0);
  });

  test("close releases everything once and leaves the stream to its owner", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    const waiting = call.waitForPeer();
    await tick();
    w.announce();
    await waiting;
    call.close();
    call.close();
    expect(w.log.filter((l) => l === "session-close")).toHaveLength(1);
    for (const step of ["audio-close", "remote-close", "mic-stop", "meter-disconnect"]) {
      expect(w.log).toContain(step);
    }
    expect(call.localLevel()).toBe(0);
    expect(call.remoteLevel()).toBe(0);
  });

  test("a peer that appears after close is dropped", async () => {
    const w = world();
    const call = await PeerCall.join(w.session, w.options);
    const waiting = call.waitForPeer();
    await tick();
    call.close();
    w.announce();
    await waiting;
    expect(w.log).not.toContain("play");
    expect(w.log).toContain("remote-close");
  });
});

describe("PeerCall screen share", () => {
  const extend = (w: ReturnType<typeof world>) => {
    const hooks: { onEnded?: () => void; onError?: (error: Error) => void }[] = [];
    const publish = w.session.publish.bind(w.session);
    w.session.publish = ((path: string) => ({
      ...publish(path),
      publishScreen: async (_stream: unknown, options: (typeof hooks)[number]) => {
        w.log.push(`screen ${path}`);
        hooks.push(options);
        return { stop: () => w.log.push("screen-stop") };
      },
    })) as unknown as typeof w.session.publish;
    return hooks;
  };
  const screen = {
    getVideoTracks: () => [{ readyState: "live" }],
  } as unknown as MediaStream;

  test("is its own broadcast <me>-screen; stopping leaves the microphone", async () => {
    const w = world();
    extend(w);
    const call = await PeerCall.join(w.session, w.options);
    await call.startScreenShare({ stream: screen });
    expect(call.sharing).toBe(true);
    expect(w.log).toContain("screen wavix/pilot/c-1/u-a-screen");
    call.stopScreenShare();
    expect(call.sharing).toBe(false);
    expect(w.log).toContain("screen-stop");
    expect(w.log).not.toContain("mic-stop");
    call.close();
  });

  test("the browser ending the capture ends the share and says so", async () => {
    const w = world();
    const hooks = extend(w);
    let ended = 0;
    const call = await PeerCall.join(w.session, { ...w.options, onScreenEnded: () => ended++ });
    await call.startScreenShare({ stream: screen });
    hooks[0]?.onEnded?.();
    expect(ended).toBe(1);
    expect(call.sharing).toBe(false);
    call.close();
  });

  test("the peer's screen is watched only when asked for", async () => {
    const without = world();
    const first = await PeerCall.join(without.session, without.options);
    await tick();
    expect(without.subscribed).toEqual([]);
    first.close();

    const w = world();
    const seen: boolean[] = [];
    const call = await PeerCall.join(w.session, {
      ...w.options,
      peerScreen: true,
      onRemoteScreen: (on) => seen.push(on),
    });
    await tick();
    expect(w.subscribed).toEqual(["wavix/pilot/c-1/u-b-screen"]);
    call.close();
    expect(call.remoteScreen).toBe(false);
    expect(seen).toEqual([]);
  });
});
