import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createCallClient } from "../src/call-browser-client";
import type { CallCredentials, CallHandlers } from "../src/call-types";
import { callCredentials, tick } from "./call-fake";

const g = globalThis as unknown as Record<string, unknown>;
const NAMES = ["AudioContext", "AudioEncoder", "AudioDecoder", "AudioData", "EncodedAudioChunk"];
const saved: Record<string, unknown> = {};
const mediaDevices = Object.getOwnPropertyDescriptor(globalThis.navigator, "mediaDevices");
const log: string[] = [];

class FakeContext {
  resume() {
    return Promise.resolve();
  }
  close() {
    return Promise.resolve();
  }
  createAnalyser() {
    return { fftSize: 0, getFloatTimeDomainData() {} };
  }
  createMediaStreamSource() {
    return { connect() {}, disconnect() {} };
  }
}

function fakeStream(name: string) {
  const track = {
    enabled: true,
    readyState: "live",
    stop() {
      log.push(`${name} stopped`);
    },
  };
  return {
    getTracks: () => [track],
    getAudioTracks: () => (name === "mic" ? [track] : []),
    getVideoTracks: () => (name === "screen" ? [track] : []),
  };
}

/** `getDisplayMedia` fails with `refusal` when given. */
function useDevices(refusal?: Error) {
  Object.defineProperty(globalThis.navigator, "mediaDevices", {
    configurable: true,
    value: {
      getUserMedia: async () => fakeStream("mic"),
      getDisplayMedia: () => {
        log.push("getDisplayMedia");
        return refusal ? Promise.reject(refusal) : Promise.resolve(fakeStream("screen"));
      },
    },
  });
}

beforeEach(() => {
  for (const name of NAMES) saved[name] = g[name];
  for (const name of NAMES) g[name] = name === "AudioContext" ? FakeContext : class {};
  log.length = 0;
  useDevices();
});
afterEach(() => {
  for (const name of NAMES) g[name] = saved[name];
  if (mediaDevices) Object.defineProperty(globalThis.navigator, "mediaDevices", mediaDevices);
  else Reflect.deleteProperty(globalThis.navigator, "mediaDevices");
});

function fakeSession() {
  const session = {
    info: { transport: "webtransport", connectMs: 1 },
    closed: new Promise<Error | null>(() => {}),
    publish: (path: string) => ({
      publishMic: async () => ({ stop: () => {} }),
      publishScreen: async () => {
        log.push(`share ${path}`);
        return { stop: () => log.push("share stopped") };
      },
      close: () => {},
    }),
    subscribe: (path: string, signal?: AbortSignal) => {
      log.push(`subscribe ${path}`);
      return new Promise((_resolve, reject) => {
        signal?.addEventListener("abort", () => reject(signal.reason), { once: true });
      });
    },
    close: () => {},
  };
  return session as never;
}

const handlers = (): CallHandlers => ({
  signal: new AbortController().signal,
  onPeerJoined: () => {},
  onPeerLeft: () => {},
  onPeerTimeout: () => {},
  onClosed: () => {},
  onScreenEnded: (error) => log.push(`screen ended ${error?.code ?? "clean"}`),
});

const granted = async (): Promise<CallCredentials> => ({
  ...callCredentials(1),
  screen: "u-a-screen",
});
const connect = (
  get = granted,
  reuse?: Parameters<ReturnType<typeof createCallClient>["connect"]>[2],
) => createCallClient({ connect: async () => fakeSession() }).connect(get, handlers(), reuse);

describe("createCallClient screen share", () => {
  test("without `screen` the call never looks for the peer's screen and refuses to share", async () => {
    const connection = await connect(async () => callCredentials(1));
    await tick();
    expect(log).toEqual(["subscribe u-b"]);
    await expect(connection.setScreen?.(true)).rejects.toMatchObject({
      code: "screen-unavailable",
    });
    expect(log).not.toContain("getDisplayMedia");
    connection.close();
  });

  test("shares <me>-screen and watches <peer>-screen; the picker opens at once", async () => {
    const connection = await connect();
    await tick();
    expect(log).toContain("subscribe u-b-screen");
    const shared = connection.setScreen?.(true);
    expect(log).toContain("getDisplayMedia");
    await shared;
    expect(log).toContain("share u-a-screen");
    expect(connection.sharing).toBe(true);
    await connection.setScreen?.(false);
    expect(log).toContain("share stopped");
    expect(log).toContain("screen stopped");
    expect(log).not.toContain("mic stopped");
    connection.close();
  });

  test("a refused picker is screen-denied", async () => {
    useDevices(Object.assign(new Error("no"), { name: "NotAllowedError" }));
    const connection = await connect();
    await expect(connection.setScreen?.(true)).rejects.toMatchObject({ code: "screen-denied" });
    expect(connection.sharing).toBe(false);
    connection.close();
  });

  test("a reconnect publishes the same capture again, without a new picker", async () => {
    const first = await connect();
    await first.setScreen?.(true);
    log.length = 0;
    first.close(true);
    const second = await connect(granted, first.media);
    expect(second.sharing).toBe(true);
    expect(log).toContain("share u-a-screen");
    expect(log).not.toContain("getDisplayMedia");
    expect(log).not.toContain("screen stopped");
    second.close();
    expect(log).toContain("screen stopped");
  });

  test("new credentials without `screen` end the share and say why", async () => {
    const first = await connect();
    await first.setScreen?.(true);
    first.close(true);
    const second = await connect(async () => callCredentials(2), first.media);
    expect(second.sharing).toBe(false);
    expect(log).toContain("screen stopped");
    expect(log).toContain("screen ended screen-unavailable");
    second.close();
  });
});
