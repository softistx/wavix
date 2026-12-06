import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { GlobalRegistrator } from "@happy-dom/global-registrator";
import type { ProviderValue } from "../src/provider";
import { credentials, FakeClient, tick } from "./fake";

// React DOM reads `window` when it loads, so the DOM is registered first and
// everything that touches it is imported after.
GlobalRegistrator.register();
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const React = await import("react");
const { createRoot } = await import("react-dom/client");
const { act, createElement: h, StrictMode } = React;
const { useAudioLevel, useVoiceSession, VoiceSessionProvider } = await import("../src/index");
const { VoiceSessionContext } = await import("../src/provider");

afterAll(() => GlobalRegistrator.unregister());
beforeAll(() => {
  document.body.innerHTML = "";
});

type Session = ReturnType<typeof useVoiceSession>;

function mount(node: React.ReactElement) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  act(() => root.render(node));
  return {
    container,
    unmount: () => act(() => root.unmount()),
    text: () => container.textContent ?? "",
  };
}

type Box = { session?: Session; calls: number };
type ProbeProps = {
  box: Box;
  client: FakeClient;
  extra?: Partial<Parameters<typeof useVoiceSession>[0]>;
};

function Probe({ box, client, extra }: ProbeProps) {
  const session = useVoiceSession({
    client,
    getSession: async () => credentials(++box.calls),
    reconnect: { attempts: 1, delayMs: 1 },
    ...extra,
  });
  box.session = session;
  return h("p", null, `${session.state}|${session.transcript}|${session.reply}`);
}

function probe(client: FakeClient, extra: ProbeProps["extra"] = {}) {
  const box: Box = { calls: 0 };
  return { box, element: h(Probe, { box, client, extra }) };
}

describe("useVoiceSession", () => {
  test("renders each state of a conversation", async () => {
    const client = new FakeClient();
    const { box, element } = probe(client);
    const view = mount(element);
    expect(view.text()).toBe("idle||");
    await act(async () => {
      await box.session?.start();
    });
    expect(view.text()).toBe("listening||");
    act(() => {
      client.last.emit({ type: "state", state: "thinking" });
      client.last.emit({ type: "transcript", kind: "final", turn: 1, text: "hi" });
    });
    expect(view.text()).toBe("thinking|hi|");
    act(() => {
      client.last.emit({ type: "state", state: "speaking" });
      client.last.emit({ type: "reply", turn: 1, sentence: 0, text: "hello" });
    });
    expect(view.text()).toBe("speaking|hi|hello");
    act(() => box.session?.end());
    expect(view.text()).toBe("ended|hi|hello");
    expect(client.last.closed).toBe(true);
    view.unmount();
  });

  test("mute reaches the connection", async () => {
    const client = new FakeClient();
    const { box, element } = probe(client);
    const view = mount(element);
    await act(async () => {
      await box.session?.start();
    });
    act(() => box.session?.toggleMute());
    expect(box.session?.muted).toBe(true);
    expect(client.last.muted).toBe(true);
    view.unmount();
  });

  test("unmounting closes the connection and stops listening to events", async () => {
    const client = new FakeClient();
    const { box, element } = probe(client);
    const view = mount(element);
    await act(async () => {
      await box.session?.start();
    });
    const connection = client.last;
    view.unmount();
    expect(connection.closed).toBe(true);
    // A late event or drop after the unmount is ignored, not rendered or retried.
    connection.emit({ type: "state", state: "speaking" });
    connection.drop(new Error("late"));
    await tick(20);
    expect(client.connections).toHaveLength(1);
  });

  test("unmounting while connecting releases the late connection", async () => {
    const client = new FakeClient();
    let release: () => void = () => {};
    client.gate = new Promise((resolve) => {
      release = resolve;
    });
    const { box, element } = probe(client);
    const view = mount(element);
    act(() => {
      void box.session?.start();
    });
    await tick();
    view.unmount();
    release();
    await tick();
    expect(client.last.closed).toBe(true);
  });

  test("refetches the token on reconnect", async () => {
    const client = new FakeClient();
    const { box, element } = probe(client);
    const view = mount(element);
    await act(async () => {
      await box.session?.start();
    });
    await act(async () => {
      client.last.drop(new Error("reset"));
      await tick(30);
    });
    expect(box.calls).toBe(2);
    expect(client.last.credentials.token).toEqual({ webtransport: "wt-2", websocket: "ws-2" });
    expect(box.session?.state).toBe("listening");
    expect(box.session?.reconnects).toBe(1);
    view.unmount();
  });

  test("autoStart works under StrictMode's double effect", async () => {
    const client = new FakeClient();
    const { box, element } = probe(client, { autoStart: true });
    const view = mount(h(StrictMode, null, element));
    await act(async () => {
      await tick(10);
    });
    expect(box.session?.state).toBe("listening");
    const open = client.connections.filter((c) => !c.closed);
    expect(open).toHaveLength(1);
    view.unmount();
    expect(client.connections.every((c) => c.closed)).toBe(true);
  });
});

function SeenMeter({ seen }: { seen: number[] }) {
  const level = useAudioLevel("mic");
  seen.push(level);
  return h("i", null, String(level));
}

function ProviderApp(props: { client: FakeClient; box: { session?: Session }; seen: number[] }) {
  props.box.session = useVoiceSession({
    client: props.client,
    getSession: async () => credentials(1),
  });
  return h(SeenMeter, { seen: props.seen });
}

function ReaderMeter(props: { reader: { level: () => number }; enabled: boolean }) {
  return h(
    "i",
    null,
    String(useAudioLevel("agent", { session: props.reader, enabled: props.enabled })),
  );
}

function BareMeter() {
  return h("i", null, String(useAudioLevel("mic")));
}

describe("useAudioLevel", () => {
  test("follows the level through the provider, quantised, and falls slowly", async () => {
    const client = new FakeClient();
    const seen: number[] = [];
    const box: { session?: Session } = {};
    const view = mount(h(VoiceSessionProvider, { client }, h(ProviderApp, { client, box, seen })));
    await act(async () => {
      await box.session?.start();
      await tick(40);
    });
    expect(seen.at(-1)).toBe(0);

    client.last.mic = 0.1; // -20 dBFS: 40/48 of the scale
    await act(async () => {
      await tick(80);
    });
    expect(seen.at(-1)).toBeCloseTo(40 / 48, 1);
    const peak = seen.at(-1) ?? 0;

    client.last.mic = 0;
    await act(async () => {
      await tick(40);
    });
    const falling = seen.at(-1) ?? 0;
    expect(falling).toBeLessThan(peak);
    expect(falling).toBeGreaterThan(0); // the release is not instant
    // Every rendered value is a multiple of 0.01.
    for (const value of seen) {
      expect(Math.abs(value * 100 - Math.round(value * 100))).toBeLessThan(1e-6);
    }
    view.unmount();
  });

  test("reads an explicit session, and stops when disabled or unmounted", async () => {
    const client = new FakeClient();
    let level = 0;
    const reads: number[] = [];
    const reader = {
      level: () => {
        reads.push(1);
        return level;
      },
    };
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    act(() => root.render(h(ReaderMeter, { reader, enabled: true })));
    level = 0.2;
    await act(async () => {
      await tick(60);
    });
    expect(reads.length).toBeGreaterThan(0);
    expect(Number(container.textContent)).toBeCloseTo(0.2, 1);
    act(() => root.render(h(ReaderMeter, { reader, enabled: false })));
    expect(container.textContent).toBe("0");
    const before = reads.length;
    await act(async () => {
      await tick(60);
    });
    expect(reads.length).toBe(before);
    act(() => root.unmount());
    void client;
  });

  test("outside a provider and without a session it reads 0", () => {
    const view = mount(h(BareMeter));
    expect(view.text()).toBe("0");
    view.unmount();
  });
});

const contextReader: { value: ProviderValue | undefined } = { value: undefined };
function ContextReader() {
  contextReader.value = React.useContext(VoiceSessionContext);
  return null;
}

describe("one provider, one session", () => {
  test("a second registration is refused until the first is released", async () => {
    const { createVoiceController } = await import("../src/controller");
    const client = new FakeClient();
    const make = () =>
      createVoiceController({ client, getSession: async () => credentials(1) }, () => client);
    const view = mount(h(VoiceSessionProvider, { client }, h(ContextReader)));
    const register = contextReader.value?.register;
    if (!register) throw new Error("no provider context");
    let first = () => {};
    act(() => {
      first = register(make());
    });
    expect(() => register(make())).toThrow(/one useVoiceSession/);
    act(() => first());
    act(() => register(make())());
    view.unmount();
  });
});
