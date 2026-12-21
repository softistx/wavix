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
      microphone: false,
      camera: false,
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
      { publish: true, microphone: true, camera: false, screen: false, screenAudio: false },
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
        microphone: true,
        camera: false,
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
        microphone: true,
        camera: false,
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
        { publish: false, microphone: false, camera: false, screen: true, screenAudio: false },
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
        microphone: false,
        camera: false,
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
        microphone: false,
        camera: false,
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
      microphone: false,
      camera: false,
      screen: false,
      screenAudio: false,
    });
    await expect(connection.setPublishing(true)).rejects.toMatchObject({ code: "publish-refused" });
    connection.close();
  });
});

describe("camera", () => {
  const savedStream = g.MediaStream;
  beforeEach(() => {
    g.MediaStream = class {
      constructor(readonly tracks: unknown[]) {}
      getVideoTracks() {
        return this.tracks;
      }
    };
  });
  afterEach(() => {
    g.MediaStream = savedStream;
  });

  function cameraStream() {
    const track = {
      stop() {
        log.push("camera track stopped");
      },
    };
    return { getTracks: () => [track], getVideoTracks: () => [track] };
  }

  function grantCamera(result: Promise<unknown>) {
    Object.defineProperty(globalThis.navigator, "mediaDevices", {
      configurable: true,
      value: {
        getUserMedia: (constraints: { audio?: unknown; video?: unknown }) => {
          log.push(constraints.video ? "getUserMedia video" : "getUserMedia audio");
          return result;
        },
      },
    });
  }

  function cameraSession() {
    const paths: string[] = [];
    const session = {
      info: { transport: "webtransport", connectMs: 1 },
      closed: new Promise<Error | null>(() => {}),
      publish: (path: string) => {
        paths.push(`publish ${path}`);
        return {
          publishMic: async () => ({ stop() {} }),
          publishCamera: async () => ({
            stop() {
              log.push("camera stopped");
            },
          }),
          endAudio() {},
          close() {
            log.push("broadcast closed");
          },
        };
      },
      subscribe: () => new Promise(() => {}),
      close: () => log.push("session closed"),
    } as unknown as RoomBrowserSession;
    return { session, paths };
  }

  const listen = { publish: false, microphone: false, camera: false, screen: false } as const;

  test("joining never asks for the camera, and starting does", async () => {
    grantCamera(Promise.resolve(cameraStream()));
    const { session, paths } = cameraSession();
    const client = createRoomClient({ connect: async () => session });
    const connection = await client.connect(
      async () => roomCredentials(1, "u-me"),
      handlers().value,
      { ...listen, screenAudio: false },
    );
    expect(log).not.toContain("getUserMedia video");
    expect(connection.cameraAllowed).toBe(true);
    await connection.setCamera?.(true);
    expect(log).toContain("getUserMedia video");
    expect(log).not.toContain("getUserMedia audio");
    expect(paths).toEqual(["publish u-me"]);
    expect(connection.cameraOn).toBe(true);
    expect(connection.localPreview?.()).toBeDefined();
    await connection.setCamera?.(false);
    expect(log).toContain("camera stopped");
    expect(log).toContain("camera track stopped");
    expect(connection.cameraOn).toBe(false);
    connection.close();
  });

  test("a camera-only connect publishes as me with no microphone prompt", async () => {
    grantCamera(Promise.resolve(cameraStream()));
    const { session, paths } = cameraSession();
    const client = createRoomClient({ connect: async () => session });
    const connection = await client.connect(
      async () => roomCredentials(1, "u-me"),
      handlers().value,
      { publish: true, microphone: false, camera: true, screen: false, screenAudio: false },
    );
    expect(log).not.toContain("getUserMedia audio");
    expect(paths).toEqual(["publish u-me"]);
    expect(connection.cameraOn).toBe(true);
    expect(connection.publishing).toBe(false);
    connection.close();
    expect(log).toContain("camera stopped");
    expect(log).toContain("camera track stopped");
    expect(log).toContain("broadcast closed");
  });

  test("a refused camera is camera-denied before any credentials", async () => {
    grantCamera(Promise.reject(new DOMException("no", "NotAllowedError")));
    const { session } = cameraSession();
    const client = createRoomClient({ connect: async () => session });
    await expect(
      client.connect(
        async () => {
          log.push("credentials");
          return roomCredentials(1, "u-me");
        },
        handlers().value,
        { publish: true, microphone: false, camera: true, screen: false, screenAudio: false },
      ),
    ).rejects.toMatchObject({ code: "camera-denied" });
    expect(log).not.toContain("credentials");
  });

  test("a start with no grant refuses and a leave frees the camera", async () => {
    grantCamera(Promise.resolve(cameraStream()));
    const { session } = cameraSession();
    const client = createRoomClient({ connect: async () => session });
    const none = await client.connect(async () => roomCredentials(1), handlers().value, {
      ...listen,
      screenAudio: false,
    });
    await expect(none.setCamera?.(true)).rejects.toMatchObject({ code: "publish-refused" });
    expect(log).not.toContain("getUserMedia video");
    none.close();

    const granted = await client.connect(async () => roomCredentials(2, "u-me"), handlers().value, {
      ...listen,
      screenAudio: false,
    });
    await granted.setCamera?.(true);
    granted.close();
    expect(log).toContain("camera track stopped");
  });
});
