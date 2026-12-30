import { describe, expect, test } from "bun:test";
import { StatsGuard, type TransportScope } from "../src/stats-guard";

const CHROMIUM =
  "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko) Chrome/161.0.0.0 Safari/537.36";
const FIREFOX = "Mozilla/5.0 (X11; Linux x86_64; rv:155.0) Gecko/20100101 Firefox/155.0";
const relay = new URL("https://relay.example/wavix/pilot/room-1?jwt=a");

class FakeTransport {
  readonly url: string;
  constructor(url: string | URL) {
    this.url = String(url);
  }
  async getStats() {
    return { smoothedRtt: 12 };
  }
}

type Dialed = FakeTransport & { getStats?: () => Promise<unknown> };

function setup(userAgent = CHROMIUM, Transport: unknown = FakeTransport) {
  const scope: TransportScope = { WebTransport: Transport, navigator: { userAgent } };
  const dial = (url: string | URL) =>
    new (scope.WebTransport as new (url: string | URL) => Dialed)(url);
  return { scope, dial, guard: new StatsGuard(scope) };
}

describe("StatsGuard", () => {
  test("hides getStats on the session's transport", async () => {
    const { dial, guard } = setup();
    const transport = await guard.run(relay, async () => dial(relay));
    expect(transport.getStats).toBeUndefined();
    expect(transport).toBeInstanceOf(FakeTransport);
    expect(transport.url).toBe(relay.href);
  });

  test("matches an http relay dialed on https", async () => {
    const { dial, guard } = setup();
    const http = new URL("http://localhost:4443/room");
    const transport = await guard.run(http, async () => dial("https://localhost:4443/room"));
    expect(transport.getStats).toBeUndefined();
  });

  test("leaves transports to other URLs, and later ones, alone", async () => {
    const { scope, dial, guard } = setup();
    const other = await guard.run(relay, async () => dial("https://other.example/"));
    expect(await other.getStats?.()).toEqual({ smoothedRtt: 12 });
    expect(scope.WebTransport).toBe(FakeTransport);
    expect(typeof dial(relay).getStats).toBe("function");
  });

  test("overlapping connects are all guarded, and the constructor comes back after the last", async () => {
    const { scope, dial, guard } = setup();
    const gate = Promise.withResolvers<void>();
    const second = new URL("https://relay.example/wavix/pilot/room-2?jwt=b");
    const slow = guard.run(second, async () => {
      await gate.promise;
      return dial(second);
    });
    const fast = await guard.run(relay, async () => dial(relay));
    gate.resolve();
    expect(fast.getStats).toBeUndefined();
    expect((await slow).getStats).toBeUndefined();
    expect(scope.WebTransport).toBe(FakeTransport);
  });

  test("a failed connect gives the constructor back", async () => {
    const { scope, guard } = setup();
    const refused = guard.run(relay, async () => {
      throw new Error("refused");
    });
    await expect(refused).rejects.toThrow("refused");
    expect(scope.WebTransport).toBe(FakeTransport);
  });

  test("does nothing outside Chromium, or where getStats does not exist", async () => {
    const firefox = setup(FIREFOX);
    await firefox.guard.run(relay, async () => {
      expect(firefox.scope.WebTransport).toBe(FakeTransport);
    });
    class Older {}
    const older = setup(CHROMIUM, Older);
    await older.guard.run(relay, async () => {
      expect(older.scope.WebTransport).toBe(Older);
    });
  });
});
