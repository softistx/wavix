import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createCallClient } from "../src/call-browser-client";
import { type CallHandlers, CallSessionError } from "../src/call-types";
import { callCredentials, tick } from "./call-fake";

const g = globalThis as unknown as Record<string, unknown>;
const NAMES = ["AudioContext", "AudioEncoder", "AudioDecoder", "AudioData", "EncodedAudioChunk"];
const saved: Record<string, unknown> = {};
const mediaDevices = Object.getOwnPropertyDescriptor(globalThis.navigator, "mediaDevices");
const log: string[] = [];
const paths: string[] = [];
let contextCount = 0;

class FakeContext {
  constructor() {
    contextCount += 1;
    this.id = contextCount;
  }
  readonly id: number;
  resume() {
    return Promise.resolve();
  }
  close() {
    log.push(`context ${this.id} closed`);
    return Promise.resolve();
  }
  createAnalyser() {
    return { fftSize: 0, getFloatTimeDomainData() {} };
  }
  createMediaStreamSource() {
    return { connect() {}, disconnect() {} };
  }
}

function fakeStream() {
  const track = {
    enabled: true,
    stop() {
      log.push("track stopped");
    },
  };
  return { getTracks: () => [track], getAudioTracks: () => [track] };
}

function useMic(result: Promise<unknown>) {
  Object.defineProperty(globalThis.navigator, "mediaDevices", {
    configurable: true,
    value: {
      getUserMedia: () => {
        log.push("getUserMedia");
        return result;
      },
    },
  });
}

beforeEach(() => {
  for (const name of NAMES) saved[name] = g[name];
  for (const name of NAMES) g[name] = name === "AudioContext" ? FakeContext : class {};
  log.length = 0;
  paths.length = 0;
  contextCount = 0;
});
afterEach(() => {
  for (const name of NAMES) g[name] = saved[name];
  if (mediaDevices) Object.defineProperty(globalThis.navigator, "mediaDevices", mediaDevices);
  else Reflect.deleteProperty(globalThis.navigator, "mediaDevices");
});

function handlers() {
  const calls: string[] = [];
  const controller = new AbortController();
  const value: CallHandlers = {
    signal: controller.signal,
    onPeerJoined: () => calls.push("peer-joined"),
    onPeerLeft: () => calls.push("peer-left"),
    onPeerTimeout: () => calls.push("peer-timeout"),
    onClosed: (reason) => calls.push(`closed:${reason?.message ?? "clean"}`),
  };
  return { value, calls, controller };
}

/** A relay session whose peer broadcast the test announces and ends. */
function fakeSession() {
  const ctl = { announce: () => {}, endPeer: () => {} };
  const ends: (() => void)[] = [];
  const peer = {
    onEnded: (fn: () => void) => ends.push(fn),
    onCatalog: (listener: (catalog: object) => void) => listener({}),
    playAudio: () => ({ stats: () => ({ level: 0 }), close: () => log.push("audio closed") }),
    close: () => log.push("peer closed"),
  };
  ctl.endPeer = () => {
    for (const fn of ends) fn();
  };
  const session = {
    info: { transport: "webtransport", connectMs: 1 },
    closed: new Promise<Error | null>(() => {}),
    publish: (path: string) => ({
      publishMic: async () => {
        paths.push(`publish ${path}`);
        return { stop: () => log.push("mic stopped") };
      },
      close: () => log.push("local closed"),
    }),
    subscribe: (path: string, signal?: AbortSignal) => {
      paths.push(`subscribe ${path}`);
      return new Promise((resolve, reject) => {
        ctl.announce = () => resolve(peer);
        signal?.addEventListener("abort", () => reject(signal.reason), { once: true });
      });
    },
    close: () => log.push("session closed"),
  };
  return { session: session as never, ctl };
}

describe("createCallClient", () => {
  test("a browser without WebCodecs fails as unsupported-browser before any prompt", async () => {
    g["AudioEncoder"] = undefined;
    const client = createCallClient({ connect: async () => fakeSession().session });
    const failure = await client
      .connect(async () => callCredentials(1), handlers().value)
      .catch((e: unknown) => e);
    expect(failure).toBeInstanceOf(CallSessionError);
    expect((failure as CallSessionError).code).toBe("unsupported-browser");
    expect(log).not.toContain("getUserMedia");
    expect(contextCount).toBe(0);
  });

  test("a refused microphone maps to mic-denied and closes both contexts", async () => {
    useMic(Promise.reject(new DOMException("no", "NotAllowedError")));
    const client = createCallClient({ connect: async () => fakeSession().session });
    const failure = await client
      .connect(async () => callCredentials(1), handlers().value)
      .catch((e: unknown) => e);
    expect((failure as CallSessionError).code).toBe("mic-denied");
    expect(log.filter((l) => l.endsWith("closed"))).toHaveLength(2);
  });

  test("an unreachable relay maps to connect-failed and frees the microphone", async () => {
    useMic(Promise.resolve(fakeStream()));
    const client = createCallClient({
      connect: async () => {
        throw new Error("refused");
      },
    });
    const failure = await client
      .connect(async () => callCredentials(1), handlers().value)
      .catch((e: unknown) => e);
    expect((failure as CallSessionError).code).toBe("connect-failed");
    expect(log).toContain("track stopped");
  });

  test("the room is the URL's path, so the names are relative to it (no root by default)", async () => {
    useMic(Promise.resolve(fakeStream()));
    const client = createCallClient({ connect: async () => fakeSession().session });
    const connection = await client.connect(async () => callCredentials(1), handlers().value);
    await tick();
    expect(paths).toEqual(["publish u-a", "subscribe u-b"]);
    connection.close();
  });

  test("an explicit root still prefixes the names, and an explicit empty root is the default", async () => {
    useMic(Promise.resolve(fakeStream()));
    const client = createCallClient({ connect: async () => fakeSession().session });
    const prefixed = await client.connect(
      async () => ({ ...callCredentials(1), root: "/sub/" }),
      handlers().value,
    );
    await tick();
    prefixed.close();
    expect(paths).toEqual(["publish sub/u-a", "subscribe sub/u-b"]);
    paths.length = 0;
    const empty = await client.connect(
      async () => ({ ...callCredentials(1), root: "" }),
      handlers().value,
    );
    await tick();
    empty.close();
    expect(paths).toEqual(["publish u-a", "subscribe u-b"]);
  });

  test("a live call reports the peer joining and leaving, and close releases everything", async () => {
    useMic(Promise.resolve(fakeStream()));
    const { session, ctl } = fakeSession();
    const h = handlers();
    const client = createCallClient({ connect: async () => session });
    const connection = await client.connect(async () => callCredentials(1), h.value);
    expect(connection.transport.transport).toBe("webtransport");
    ctl.announce();
    await tick();
    ctl.endPeer();
    expect(h.calls).toEqual(["peer-joined", "peer-left"]);
    log.length = 0;
    connection.close();
    expect(log).toContain("session closed");
    expect(log).toContain("track stopped");
    expect(log.filter((l) => l.endsWith("closed") && l.startsWith("context"))).toHaveLength(2);
    ctl.endPeer();
    expect(h.calls).toEqual(["peer-joined", "peer-left"]);
  });

  test("close(true) keeps the microphone and contexts for a reconnect", async () => {
    useMic(Promise.resolve(fakeStream()));
    const { session } = fakeSession();
    const client = createCallClient({ connect: async () => session });
    const connection = await client.connect(async () => callCredentials(1), handlers().value);
    log.length = 0;
    connection.close(true);
    expect(log).not.toContain("track stopped");
    expect(log.some((l) => l.startsWith("context"))).toBe(false);
    const reused = createCallClient({ connect: async () => fakeSession().session });
    const again = await reused.connect(
      async () => callCredentials(1),
      handlers().value,
      connection.media,
    );
    expect(contextCount).toBe(2);
    again.close();
  });

  test("a peer that never joins reports peer-timeout", async () => {
    useMic(Promise.resolve(fakeStream()));
    const h = handlers();
    const client = createCallClient(
      { connect: async () => fakeSession().session },
      { peerTimeoutMs: 20 },
    );
    const connection = await client.connect(async () => callCredentials(1), h.value);
    await tick(60);
    expect(h.calls).toEqual(["peer-timeout"]);
    connection.close();
  });
});
