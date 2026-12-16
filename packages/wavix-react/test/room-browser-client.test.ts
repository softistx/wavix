import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createRoomClient, type RoomBrowserSession } from "../src/room-browser-client";
import type { RoomHandlers } from "../src/room-types";
import { roomCredentials } from "./room-fake";

const g = globalThis as unknown as Record<string, unknown>;
const NAMES = ["AudioContext", "AudioEncoder", "AudioDecoder", "AudioData", "EncodedAudioChunk"];
const saved: Record<string, unknown> = {};
const mediaDevices = Object.getOwnPropertyDescriptor(globalThis.navigator, "mediaDevices");
const log: string[] = [];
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
  const value: RoomHandlers = {
    signal: controller.signal,
    onPeerJoined: (name) => calls.push(`joined ${name}`),
    onPeerLeft: (name) => calls.push(`left ${name}`),
    onPeerCamera: (name, on) => calls.push(`camera ${name} ${on}`),
    onPeerScreen: (name, on) => calls.push(`screen ${name} ${on}`),
    onScreenEnded: (error) => calls.push(`screen-ended ${error?.code ?? "clean"}`),
    onSubscribeError: (name, error) => calls.push(`error ${name} ${error.code}`),
    onClosed: (reason) => calls.push(`closed:${reason?.message ?? "clean"}`),
  };
  return { value, calls, controller };
}

/** A relay session that records what it published and subscribed to. */
function fakeSession() {
  const paths: string[] = [];
  const session = {
    info: { transport: "webtransport", connectMs: 1 },
    closed: new Promise<Error | null>(() => {}),
    publish: (path: string) => {
      paths.push(`publish ${path}`);
      return { publishMic: async () => ({ stop() {} }), close() {} };
    },
    subscribe: (path: string) => {
      paths.push(`subscribe ${path}`);
      return new Promise(() => {});
    },
    close: () => log.push("session closed"),
  } as unknown as RoomBrowserSession;
  return { session, paths };
}

describe("createRoomClient", () => {
  test("a listener never asks for the microphone", async () => {
    useMic(Promise.resolve(fakeStream()));
    const { session, paths } = fakeSession();
    const client = createRoomClient({ connect: async () => session });
    const h = handlers();
    const connection = await client.connect(async () => roomCredentials(1), h.value, {
      publish: false,
      screen: false,
      screenAudio: false,
    });
    expect(log).not.toContain("getUserMedia");
    expect(connection.publishing).toBe(false);
    connection.setSubscriptions(["u-a"]);
    await Promise.resolve();
    expect(paths).toEqual(["subscribe u-a"]);
    connection.close();
    expect(log).toContain("session closed");
    expect(log.filter((l) => l.endsWith("closed") && l.startsWith("context"))).toHaveLength(2);
  });

  test("a publisher gets the microphone first, then credentials, and publishes as me", async () => {
    useMic(Promise.resolve(fakeStream()));
    const { session, paths } = fakeSession();
    const client = createRoomClient({ connect: async () => session });
    const connection = await client.connect(
      async () => {
        log.push("credentials");
        return roomCredentials(1, "u-me");
      },
      handlers().value,
      { publish: true, screen: false, screenAudio: false },
    );
    expect(log.indexOf("getUserMedia")).toBeLessThan(log.indexOf("credentials"));
    expect(paths).toContain("publish u-me");
    expect(connection.publishing).toBe(true);
    connection.close();
  });

  test("credentials without me refuse to publish and free the microphone", async () => {
    useMic(Promise.resolve(fakeStream()));
    const { session } = fakeSession();
    const client = createRoomClient({ connect: async () => session });
    await expect(
      client.connect(async () => roomCredentials(1), handlers().value, {
        publish: true,
        screen: false,
        screenAudio: false,
      }),
    ).rejects.toMatchObject({ code: "publish-refused" });
    expect(log).toContain("track stopped");
  });

  test("a refused microphone is mic-denied", async () => {
    const denied = Object.assign(new Error("no"), { name: "NotAllowedError" });
    useMic(Promise.reject(new DOMException("no", denied.name)));
    const { session } = fakeSession();
    const client = createRoomClient({ connect: async () => session });
    await expect(
      client.connect(async () => roomCredentials(1, "u-me"), handlers().value, {
        publish: true,
        screen: false,
        screenAudio: false,
      }),
    ).rejects.toMatchObject({ code: "mic-denied" });
  });

  test("a refused screen picker is screen-denied, before any credentials", async () => {
    Object.defineProperty(globalThis.navigator, "mediaDevices", {
      configurable: true,
      value: {
        getDisplayMedia: () => {
          log.push("getDisplayMedia");
          return Promise.reject(new DOMException("no", "NotAllowedError"));
        },
      },
    });
    const { session } = fakeSession();
    const client = createRoomClient({ connect: async () => session });
    await expect(
      client.connect(
        async () => {
          log.push("credentials");
          return roomCredentials(1, undefined, "u-me-screen");
        },
        handlers().value,
        { publish: false, screen: true, screenAudio: false },
      ),
    ).rejects.toMatchObject({ code: "screen-denied" });
    expect(log).toContain("getDisplayMedia");
    expect(log).not.toContain("credentials");
  });

  test("credentials without a screen grant refuse to share and free the capture", async () => {
    const stream = fakeStream();
    Object.defineProperty(globalThis.navigator, "mediaDevices", {
      configurable: true,
      value: {
        getDisplayMedia: () =>
          Promise.resolve({ ...stream, getVideoTracks: () => stream.getTracks() }),
      },
    });
    const { session } = fakeSession();
    const client = createRoomClient({ connect: async () => session });
    await expect(
      client.connect(async () => roomCredentials(1), handlers().value, {
        publish: false,
        screen: true,
        screenAudio: false,
      }),
    ).rejects.toMatchObject({ code: "publish-refused" });
    expect(log).toContain("track stopped");
  });

  test("an unreachable relay is connect-failed", async () => {
    const client = createRoomClient({
      connect: async () => {
        throw new Error("down");
      },
    });
    await expect(
      client.connect(async () => roomCredentials(1), handlers().value, {
        publish: false,
        screen: false,
        screenAudio: false,
      }),
    ).rejects.toMatchObject({ code: "connect-failed" });
  });

  test("a listener cannot start publishing on the same connection", async () => {
    const { session } = fakeSession();
    const client = createRoomClient({ connect: async () => session });
    const connection = await client.connect(async () => roomCredentials(1), handlers().value, {
      publish: false,
      screen: false,
      screenAudio: false,
    });
    await expect(connection.setPublishing(true)).rejects.toMatchObject({ code: "publish-refused" });
    connection.close();
  });
});
