import { describe, expect, test } from "bun:test";
import { AGENT_LEFT_GRACE_MS, createVoiceController } from "../src/controller";
import { VoiceSessionError, type VoiceSessionOptions } from "../src/types";
import { credentials, FakeClient, tick } from "./fake";

function setup(extra: Partial<VoiceSessionOptions> = {}) {
  const client = new FakeClient();
  let calls = 0;
  const options: VoiceSessionOptions = {
    getSession: async () => credentials(++calls),
    client,
    reconnect: { attempts: 2, delayMs: 1 },
    ...extra,
  };
  const controller = createVoiceController(options, () => client);
  return { client, controller, calls: () => calls };
}

describe("state transitions", () => {
  test("idle, connecting, listening, then the agent's states", async () => {
    const { client, controller } = setup();
    const seen: string[] = [];
    controller.subscribe(() => seen.push(controller.getSnapshot().state));
    expect(controller.getSnapshot().state).toBe("idle");
    await controller.start();
    expect(controller.getSnapshot().state).toBe("listening");
    client.last.emit({ type: "state", state: "thinking" });
    client.last.emit({ type: "state", state: "speaking" });
    client.last.emit({ type: "state", state: "listening" });
    expect(seen).toEqual(["connecting", "listening", "thinking", "speaking", "listening"]);
    controller.end();
    expect(controller.getSnapshot().state).toBe("ended");
    expect(client.last.closed).toBe(true);
  });

  test("stays connecting until the connection is ready", async () => {
    const client = new FakeClient();
    const controller = createVoiceController(
      {
        client,
        getSession: async () => {
          return credentials(1);
        },
      },
      () => client,
    );
    let release: () => void = () => {};
    client.gate = new Promise((resolve) => {
      release = resolve;
    });
    const started = controller.start();
    await tick();
    expect(controller.getSnapshot().state).toBe("connecting");
    release();
    await started;
    expect(controller.getSnapshot().state).toBe("listening");
  });

  test("start while active does nothing; start after ended opens a fresh session", async () => {
    const { client, controller, calls } = setup();
    await controller.start();
    await controller.start();
    expect(calls()).toBe(1);
    controller.end();
    await controller.start();
    expect(calls()).toBe(2);
    expect(controller.getSnapshot().state).toBe("listening");
    expect(client.connections).toHaveLength(2);
  });

  test("ending while connecting releases the connection that arrives late", async () => {
    const { client, controller } = setup();
    let release: () => void = () => {};
    client.gate = new Promise((resolve) => {
      release = resolve;
    });
    const started = controller.start();
    await tick();
    controller.end();
    release();
    await started;
    expect(controller.getSnapshot().state).toBe("ended");
    expect(client.last.closed).toBe(true);
  });

  test("a relay clean close ends the session", async () => {
    const { client, controller } = setup();
    await controller.start();
    client.last.drop(null);
    expect(controller.getSnapshot().state).toBe("ended");
  });
});

describe("errors", () => {
  test("getSession failing is get-session-failed", async () => {
    const { controller } = setup({
      getSession: async () => {
        throw new Error("401 from the app");
      },
    });
    await controller.start();
    const { state, error } = controller.getSnapshot();
    expect(state).toBe("error");
    expect(error).toEqual({ code: "get-session-failed", message: "401 from the app" });
  });

  test("a coded client error keeps its code, and onError is called once", async () => {
    const errors: string[] = [];
    const { client, controller } = setup({ onError: (e) => errors.push(e.code) });
    client.failures = [new VoiceSessionError("mic-denied", "refused")];
    await controller.start();
    expect(controller.getSnapshot().error?.code).toBe("mic-denied");
    expect(errors).toEqual(["mic-denied"]);
  });

  test("any other failure is connect-failed", async () => {
    const { client, controller } = setup();
    client.failures = [new Error("boom")];
    await controller.start();
    expect(controller.getSnapshot().error).toEqual({ code: "connect-failed", message: "boom" });
  });

  test("an agent error event is kept without ending the session", async () => {
    const { client, controller } = setup();
    await controller.start();
    client.last.emit({ type: "error", code: "brain-timeout" });
    expect(controller.getSnapshot().agentError).toBe("brain-timeout");
    expect(controller.getSnapshot().state).toBe("listening");
  });

  test("end after an error does not hide it", async () => {
    const { client, controller } = setup();
    client.failures = [new Error("boom")];
    await controller.start();
    controller.end();
    expect(controller.getSnapshot().state).toBe("error");
  });
});

describe("reconnect", () => {
  test("a drop asks getSession again and connects with the new token", async () => {
    const { client, controller, calls } = setup();
    await controller.start();
    const first = client.last;
    first.drop(new Error("transport reset"));
    expect(controller.getSnapshot().state).toBe("connecting");
    await tick(30);
    expect(calls()).toBe(2);
    expect(client.connections).toHaveLength(2);
    expect(client.last.credentials.token).toEqual({ webtransport: "wt-2", websocket: "ws-2" });
    expect(first.closed).toBe(true);
    const { state, reconnects } = controller.getSnapshot();
    expect(state).toBe("listening");
    expect(reconnects).toBe(1);
  });

  test("a reconnect after a drop while speaking shows listening, not the old state", async () => {
    const { client, controller } = setup();
    await controller.start();
    client.last.emit({ type: "state", state: "speaking" });
    client.last.drop(new Error("transport reset"));
    await tick(30);
    expect(client.connections).toHaveLength(2);
    expect(controller.getSnapshot().state).toBe("listening");
  });

  test("a close that arrives while the connection is opening is not lost", async () => {
    const client = new FakeClient();
    const original = client.connect.bind(client);
    client.connect = async (getCredentials, handlers) => {
      const connection = await original(getCredentials, handlers);
      handlers.onClosed(new Error("closed early"));
      return connection;
    };
    const controller = createVoiceController(
      { getSession: async () => credentials(1), client, reconnect: false },
      () => client,
    );
    await controller.start();
    expect(controller.getSnapshot().state).toBe("error");
    expect(controller.getSnapshot().error?.code).toBe("connection-lost");
    expect(client.last.closed).toBe(true);
  });

  test("attempts run out into connection-lost", async () => {
    const { client, controller, calls } = setup();
    await controller.start();
    client.failures = [new Error("down"), new Error("still down")];
    client.last.drop(new Error("transport reset"));
    await tick(60);
    const { state, error, reconnects } = controller.getSnapshot();
    expect(state).toBe("error");
    expect(error?.message).toBe("still down");
    expect(reconnects).toBe(2);
    // The failed attempts never reached getSession: the fake failed before asking.
    expect(calls()).toBe(1);
  });

  test("reconnect: false fails at once with connection-lost", async () => {
    const { client, controller } = setup({ reconnect: false });
    await controller.start();
    client.last.drop(new Error("transport reset"));
    await tick();
    expect(controller.getSnapshot().error?.code).toBe("connection-lost");
  });

  test("a microphone refusal is never retried", async () => {
    const { client, controller } = setup();
    await controller.start();
    client.failures = [new VoiceSessionError("mic-denied", "refused")];
    client.last.drop(new Error("transport reset"));
    await tick(30);
    expect(controller.getSnapshot().error?.code).toBe("mic-denied");
    expect(controller.getSnapshot().reconnects).toBe(1);
  });

  test("ending during the wait cancels the retry", async () => {
    const { client, controller, calls } = setup();
    await controller.start();
    client.last.drop(new Error("transport reset"));
    controller.end();
    await tick(30);
    expect(calls()).toBe(1);
    expect(controller.getSnapshot().state).toBe("ended");
  });
});

describe("mute", () => {
  test("applies to the connection, and survives a new session", async () => {
    const { client, controller } = setup();
    controller.setMuted(true);
    await controller.start();
    expect(client.last.muted).toBe(true);
    expect(controller.getSnapshot().muted).toBe(true);
    controller.toggleMute();
    expect(client.last.muted).toBe(false);
    expect(controller.getSnapshot().muted).toBe(false);
  });
});

describe("transcript and reply", () => {
  test("partials replace each other, sentences join in order, turns accumulate", async () => {
    const { client, controller } = setup();
    await controller.start();
    const c = client.last;
    c.emit({ type: "speech", phase: "start", ms: 0, turn: false });
    expect(controller.getSnapshot().userSpeaking).toBe(true);
    c.emit({ type: "transcript", kind: "partial", turn: 1, text: "hel" });
    c.emit({ type: "transcript", kind: "partial", turn: 1, text: "hello" });
    expect(controller.getSnapshot().transcript).toBe("hello");
    c.emit({ type: "transcript", kind: "final", turn: 1, text: "hello there" });
    c.emit({ type: "speech", phase: "end", ms: 900, turn: true });
    c.emit({ type: "reply", turn: 1, sentence: 1, text: "How can I help?" });
    c.emit({ type: "reply", turn: 1, sentence: 0, text: "Hi!" });
    c.emit({ type: "latency", turn: 1, stages: { brain: 120 } });
    let snap = controller.getSnapshot();
    expect(snap.userSpeaking).toBe(false);
    expect(snap.reply).toBe("Hi! How can I help?");
    expect(snap.latency).toEqual({ brain: 120 });
    expect(snap.turns).toEqual([
      {
        turn: 1,
        user: "hello there",
        userFinal: true,
        agent: "Hi! How can I help?",
        interrupted: false,
      },
    ]);
    c.emit({ type: "interrupted", groupId: 1, playedMs: 400 });
    c.emit({ type: "transcript", kind: "partial", turn: 2, text: "wait" });
    snap = controller.getSnapshot();
    expect(snap.turns[0]?.interrupted).toBe(true);
    expect(snap.transcript).toBe("wait");
    expect(snap.reply).toBe("");
    expect(snap.turns).toHaveLength(2);
  });

  test("a new session starts from an empty conversation", async () => {
    const { client, controller } = setup();
    await controller.start();
    client.last.emit({ type: "transcript", kind: "final", turn: 1, text: "hello" });
    controller.end();
    await controller.start();
    expect(controller.getSnapshot().turns).toEqual([]);
    expect(controller.getSnapshot().transcript).toBe("");
  });
});

describe("levels", () => {
  test("reads the connection, normalised, and 0 when there is none", async () => {
    const { client, controller } = setup();
    expect(controller.level("mic")).toBe(0);
    await controller.start();
    client.last.mic = 0.1; // -20 dBFS
    client.last.agent = 0;
    expect(controller.level("mic")).toBeCloseTo(40 / 48, 5);
    expect(controller.level("agent")).toBe(0);
    controller.end();
    expect(controller.level("mic")).toBe(0);
  });
});

describe("release", () => {
  test("closes the connection and returns to idle, and the controller can start again", async () => {
    const { client, controller } = setup();
    await controller.start();
    controller.release();
    expect(client.last.closed).toBe(true);
    expect(controller.getSnapshot().state).toBe("idle");
    await controller.start();
    expect(controller.getSnapshot().state).toBe("listening");
  });
});

describe("review fixes", () => {
  test("getSession learns whether it is a reconnect and what the last credentials were", async () => {
    const seen: { reconnect: boolean; previous: string | undefined }[] = [];
    const { client, controller } = setup({
      getSession: async ({ reconnect, previous }) => {
        seen.push({ reconnect, previous: previous?.user });
        return credentials(seen.length);
      },
    });
    await controller.start();
    client.last.drop(new Error("relay gone"));
    await tick(30);
    expect(seen[0]).toEqual({ reconnect: false, previous: undefined });
    expect(seen[1]).toEqual({ reconnect: true, previous: "u-1" });
    controller.end();
  });

  test("the agent's broadcast ending ends the session as agent-left and closes the connection", async () => {
    const { client, controller, calls } = setup();
    await controller.start();
    client.last.agentLeft();
    await tick(AGENT_LEFT_GRACE_MS + 50);
    const snapshot = controller.getSnapshot();
    expect(snapshot.state).toBe("ended");
    expect(snapshot.endReason).toBe("agent-left");
    expect(client.last.closed).toBe(true);
    await tick(20);
    expect(calls()).toBe(1); // not retried
  });

  test("agent-left followed by a link error in the same tick reconnects instead of ending", async () => {
    const { client, controller, calls } = setup();
    await controller.start();
    const first = client.last;
    first.agentLeft();
    first.drop(new Error("network blip"));
    expect(controller.getSnapshot().state).toBe("connecting");
    await tick(30);
    expect(controller.getSnapshot().endReason).toBeUndefined();
    expect(calls()).toBe(2);
    expect(controller.getSnapshot().state).toBe("listening");
    controller.end();
  });

  test("a clean close inside the agent-left window keeps endReason agent-left", async () => {
    const { client, controller, calls } = setup();
    await controller.start();
    const first = client.last;
    first.agentLeft();
    first.drop(null);
    await tick(AGENT_LEFT_GRACE_MS + 50);
    const snapshot = controller.getSnapshot();
    expect(snapshot.state).toBe("ended");
    expect(snapshot.endReason).toBe("agent-left");
    expect(calls()).toBe(1);
  });

  test("a link error a few milliseconds after agent-left still reconnects", async () => {
    const { client, controller, calls } = setup();
    await controller.start();
    const first = client.last;
    first.agentLeft();
    await tick(20);
    expect(controller.getSnapshot().state).not.toBe("ended");
    first.drop(new Error("network drop"));
    await tick(AGENT_LEFT_GRACE_MS + 300);
    expect(controller.getSnapshot().endReason).toBeUndefined();
    expect(calls()).toBe(2);
    expect(controller.getSnapshot().state).toBe("listening");
    controller.end();
  });

  test("a throwing onEvent does not break the session", async () => {
    const original = console.error;
    console.error = () => {};
    try {
      const { client, controller } = setup({
        onEvent: () => {
          throw new Error("listener bug");
        },
      });
      await controller.start();
      client.last.emit({ type: "state", state: "thinking" });
      expect(controller.getSnapshot().state).toBe("thinking");
    } finally {
      console.error = original;
    }
  });

  test("an unsupported browser is final: reported once, never retried", async () => {
    const client = new FakeClient();
    client.failures = [new VoiceSessionError("unsupported-browser", "no AudioEncoder")];
    let calls = 0;
    const codes: string[] = [];
    const controller = createVoiceController(
      {
        client,
        getSession: async () => credentials(++calls),
        reconnect: { attempts: 2, delayMs: 1 },
        onError: (error) => codes.push(error.code),
      },
      () => client,
    );
    await controller.start();
    await tick(20);
    expect(controller.getSnapshot().state).toBe("error");
    expect(codes).toEqual(["unsupported-browser"]);
    expect(client.connections).toHaveLength(0);
  });
});
