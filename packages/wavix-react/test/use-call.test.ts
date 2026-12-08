import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { GlobalRegistrator } from "@happy-dom/global-registrator";
import { callCredentials, FakeCallClient, tick } from "./call-fake";

GlobalRegistrator.register();
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const React = await import("react");
const { createRoot } = await import("react-dom/client");
const { act, createElement: h, StrictMode } = React;
const { useCall } = await import("../src/index");

afterAll(() => GlobalRegistrator.unregister());
beforeAll(() => {
  document.body.innerHTML = "";
});

type Call = ReturnType<typeof useCall>;
type Box = { call?: Call; renders: number };

function Probe({ box, client }: { box: Box; client: FakeCallClient }) {
  box.call = useCall({
    getCredentials: async () => callCredentials(1),
    client,
    reconnect: { attempts: 0, delayMs: 0 },
  });
  box.renders += 1;
  return h("span", null, box.call.state);
}

function mount(box: Box, client: FakeCallClient) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  act(() => root.render(h(StrictMode, null, h(Probe, { box, client }))));
  return { container, unmount: () => act(() => root.unmount()) };
}

describe("useCall", () => {
  test("starts idle, joins, goes live, mutes and ends when the peer leaves", async () => {
    const client = new FakeCallClient();
    const box: Box = { renders: 0 };
    const view = mount(box, client);
    expect(box.call?.state).toBe("idle");
    expect(box.call?.muted).toBe(false);

    await act(async () => {
      void box.call?.join();
      await tick();
    });
    expect(box.call?.state).toBe("waiting-peer");

    await act(async () => {
      client.last.peerJoins();
      await tick();
    });
    expect(box.call?.state).toBe("live");

    act(() => box.call?.toggleMute());
    expect(box.call?.muted).toBe(true);
    expect(client.last.muted).toBe(true);

    await act(async () => {
      client.last.peerLeaves();
      await tick(250);
    });
    expect(box.call?.state).toBe("ended");
    expect(box.call?.endReason).toBe("peer-left");
    view.unmount();
  });

  test("unmounting mid-call hangs up and releases the microphone", async () => {
    const client = new FakeCallClient();
    const box: Box = { renders: 0 };
    const view = mount(box, client);
    await act(async () => {
      void box.call?.join();
      await tick();
    });
    view.unmount();
    expect(client.last.closed).toBe(true);
    expect(client.last.media.released).toBe(true);
  });
});
