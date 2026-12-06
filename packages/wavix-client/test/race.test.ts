import { describe, expect, test } from "bun:test";
import { planRace, RaceMemory, WEBSOCKET_DELAY_MS, websocketUrl } from "../src/race";

const relay = new URL("https://relay.example/wavix/pilot/room-1");
const pair = { webtransport: "wt.jwt.token", websocket: "ws.jwt.token" };
const plan = (input: Partial<Parameters<typeof planRace>[0]> = {}) =>
  planRace({
    url: relay,
    token: pair,
    webTransportSupported: true,
    memory: new RaceMemory(),
    ...input,
  });

/** The relay's admission rule: each `jti` is admitted once. */
function fakeRelay() {
  const seen = new Set<string>();
  return (url: URL): boolean => {
    const jwt = url.searchParams.get("jwt");
    if (!jwt || seen.has(jwt)) return false;
    seen.add(jwt);
    return true;
  };
}

describe("planRace", () => {
  test("the WebSocket starts 1.5 s after WebTransport", () => {
    expect(WEBSOCKET_DELAY_MS).toBe(1500);
    expect(plan().websocket.delay).toBe(1500);
  });

  test("each transport carries its own token, WebSocket on wss", () => {
    const p = plan();
    expect(p.url.protocol).toBe("https:");
    expect(p.url.searchParams.get("jwt")).toBe("wt.jwt.token");
    expect(p.websocket.url.protocol).toBe("wss:");
    expect(p.websocket.url.searchParams.get("jwt")).toBe("ws.jwt.token");
    expect(p.websocket.url.pathname).toBe(relay.pathname);
  });

  test("an http dev relay maps to ws", () => {
    expect(websocketUrl(new URL("http://localhost:4443/x")).protocol).toBe("ws:");
  });

  test("a late WebTransport admission cannot burn the WebSocket's token", () => {
    const admit = fakeRelay();
    const p = plan();
    // The WebSocket dials at 1.5 s and is admitted; WebTransport's admission arrives after.
    expect(admit(p.websocket.url)).toBe(true);
    expect(admit(p.url)).toBe(true);
  });

  test("the reverse order is safe too: WebTransport admitted first, WebSocket later", () => {
    const admit = fakeRelay();
    const p = plan();
    expect(admit(p.url)).toBe(true);
    expect(admit(p.websocket.url)).toBe(true);
  });

  test("a single token is never dialed twice", () => {
    const p = plan({ token: "one.jwt.token" });
    expect(p.websocket.enabled).toBe(false);
    expect(p.url.searchParams.get("jwt")).toBe("one.jwt.token");
  });

  test("a single token goes to the WebSocket when the browser has no WebTransport", () => {
    const p = plan({ token: "one.jwt.token", webTransportSupported: false });
    expect(p.websocket.enabled).toBe(true);
    expect(p.websocket.url.searchParams.get("jwt")).toBe("one.jwt.token");
    expect(p.reasonIfWebsocket).toBe("unsupported");
  });

  test("no token (dev relay) races both with no jwt", () => {
    const p = plan({ token: undefined });
    expect(p.websocket.enabled).toBe(true);
    expect(p.url.searchParams.has("jwt")).toBe(false);
    expect(p.websocket.url.searchParams.has("jwt")).toBe(false);
  });

  test("a relay where the WebSocket won starts it at once, whatever the token", () => {
    const memory = new RaceMemory();
    memory.remember(new URL("https://relay.example/wavix/pilot/room-1?jwt=old"), "websocket");
    const p = plan({ memory });
    expect(p.websocket.delay).toBe(0);
    expect(p.reasonIfWebsocket).toBe("remembered");
    memory.remember(relay, "webtransport");
    expect(plan({ memory }).websocket.delay).toBe(1500);
  });

  test("names the reason a WebSocket win would have", () => {
    expect(plan().reasonIfWebsocket).toBe("slow");
    expect(plan({ webTransportSupported: false }).reasonIfWebsocket).toBe("unsupported");
  });
});
