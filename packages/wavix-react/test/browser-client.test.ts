import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createClient, runAll, type SessionLike } from "../src/browser-client";
import { type VoiceHandlers, VoiceSessionError } from "../src/types";
import { credentials } from "./fake";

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
    return {
      connect() {},
      disconnect() {
        log.push("meter disconnected");
      },
    };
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

function useMic(result: Promise<unknown> | (() => never)) {
  Object.defineProperty(globalThis.navigator, "mediaDevices", {
    configurable: true,
    value: {
      getUserMedia: () => {
        log.push("getUserMedia");
        return typeof result === "function" ? result() : result;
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
  const value: VoiceHandlers = {
    signal: controller.signal,
    onEvent: () => {},
    onClosed: (reason) => calls.push(`closed:${reason?.message ?? "clean"}`),
    onAgentLeft: () => calls.push("agent-left"),
  };
  return { value, calls, controller };
}

/** A relay session whose agent broadcast and mic publisher the test steers. */
function fakeSession(opts: { playClose?: () => void } = {}) {
  const ctl: { endAgent: () => void; micFail: (e: Error) => void } = {
    endAgent: () => {},
    micFail: () => {},
  };
  const endListeners: (() => void)[] = [];
  const agent = {
    onEvent() {},
    onEnded: (fn: () => void) => endListeners.push(fn),
    playAudio: () => ({
      stats: () => ({ level: 0 }),
      close: () => {
        log.push("audio closed");
        opts.playClose?.();
      },
    }),
    close: () => log.push("agent closed"),
  };
  ctl.endAgent = () => {
    for (const fn of endListeners) fn();
  };
  const session = {
    info: { transport: "webtransport", connectMs: 1 },
    closed: new Promise<Error | null>(() => {}),
    publish: (path: string) => ({
      publishMic: async (_stream: unknown, options: { onError?: (e: Error) => void }) => {
        paths.push(`publish ${path}`);
        if (options.onError) ctl.micFail = options.onError;
        return { stop: () => log.push("mic stopped") };
      },
    }),
    subscribe: async (path: string) => {
      paths.push(`subscribe ${path}`);
      return agent;
    },
    close: () => log.push("session closed"),
  };
  return { session: session as unknown as SessionLike, ctl };
}

describe("createClient", () => {
  test("a browser without WebCodecs fails at once as unsupported-browser, before any prompt", async () => {
    g["AudioEncoder"] = undefined;
    const client = createClient({ connect: async () => fakeSession().session }, {});
    const failure = await client
      .connect(async () => credentials(1), handlers().value)
      .catch((e: unknown) => e);
    expect(failure).toBeInstanceOf(VoiceSessionError);
    expect((failure as VoiceSessionError).code).toBe("unsupported-browser");
    expect(log).not.toContain("getUserMedia");
    expect(contextCount).toBe(0);
  });

  test("both audio contexts exist before the first await (inside the click)", () => {
    useMic(new Promise(() => {}));
    const client = createClient({ connect: async () => fakeSession().session }, {});
    void client.connect(async () => credentials(1), handlers().value);
    expect(contextCount).toBe(2);
  });

  test("a refused microphone maps to mic-denied and closes both contexts", async () => {
    useMic(Promise.reject(new DOMException("no", "NotAllowedError")));
    const client = createClient({ connect: async () => fakeSession().session }, {});
    const failure = await client
      .connect(async () => credentials(1), handlers().value)
      .catch((e: unknown) => e);
    expect((failure as VoiceSessionError).code).toBe("mic-denied");
    expect(log.filter((l) => l.endsWith("closed"))).toEqual([
      "context 1 closed",
      "context 2 closed",
    ]);
  });

  test("a relay that cannot be reached maps to connect-failed and frees the microphone", async () => {
    useMic(Promise.resolve(fakeStream()));
    const client = createClient(
      {
        connect: async () => {
          throw new Error("refused");
        },
      },
      {},
    );
    const failure = await client
      .connect(async () => credentials(1), handlers().value)
      .catch((e: unknown) => e);
    expect((failure as VoiceSessionError).code).toBe("connect-failed");
    expect(log).toContain("track stopped");
    expect(log.filter((l) => l.startsWith("context"))).toHaveLength(2);
  });

  test("the names are relative to the room the URL dials (no root by default)", async () => {
    useMic(Promise.resolve(fakeStream()));
    const client = createClient({ connect: async () => fakeSession().session }, {});
    const connection = await client.connect(async () => credentials(1), handlers().value);
    expect(paths).toEqual(["publish u-1", "subscribe agent"]);
    connection.close();
    paths.length = 0;
    const prefixed = await client.connect(
      async () => ({ ...credentials(1), root: "sub" }),
      handlers().value,
    );
    expect(paths).toEqual(["publish sub/u-1", "subscribe sub/agent"]);
    prefixed.close();
  });

  test("close runs every step in order, even when one throws, and stops the microphone", async () => {
    useMic(Promise.resolve(fakeStream()));
    const { session } = fakeSession({
      playClose: () => {
        throw new Error("decoder already closed");
      },
    });
    const client = createClient({ connect: async () => session }, {});
    const connection = await client.connect(async () => credentials(1), handlers().value);
    log.length = 0;
    connection.close();
    expect(log).toEqual([
      "audio closed",
      "agent closed",
      "mic stopped",
      "meter disconnected",
      "session closed",
      "track stopped",
      "context 1 closed",
      "context 2 closed",
    ]);
  });

  test("the agent's broadcast ending reports agent-left, never after our own close", async () => {
    useMic(Promise.resolve(fakeStream()));
    const first = fakeSession();
    const h1 = handlers();
    const client = createClient({ connect: async () => first.session }, {});
    await client.connect(async () => credentials(1), h1.value);
    first.ctl.endAgent();
    expect(h1.calls).toEqual(["agent-left"]);

    const second = fakeSession();
    const h2 = handlers();
    const closing = createClient({ connect: async () => second.session }, {});
    const connection = await closing.connect(async () => credentials(2), h2.value);
    connection.close();
    second.ctl.endAgent();
    expect(h2.calls).toEqual([]);
  });

  test("a microphone encoder failure is reported as a closed connection", async () => {
    useMic(Promise.resolve(fakeStream()));
    const { session, ctl } = fakeSession();
    const h = handlers();
    const client = createClient({ connect: async () => session }, {});
    await client.connect(async () => credentials(1), h.value);
    ctl.micFail(new Error("encoder died"));
    expect(h.calls).toEqual(["closed:the microphone encoder failed: encoder died"]);
  });
});

describe("runAll", () => {
  test("a step that throws or rejects never skips the next", async () => {
    const ran: number[] = [];
    runAll([
      () => {
        throw new Error("a");
      },
      () => Promise.reject(new Error("b")),
      () => ran.push(3),
    ]);
    await Promise.resolve();
    expect(ran).toEqual([3]);
  });
});
