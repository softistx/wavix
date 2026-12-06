import { describe, expect, test } from "bun:test";
import { RemoteBroadcast } from "../src/remote";

const settle = () => new Promise((r) => setTimeout(r, 5));

/** A broadcast whose `events` track yields what the test pushes. */
function fakeBroadcast() {
  const queue: unknown[] = [];
  let wake: (() => void) | undefined;
  let endBroadcast: () => void = () => {};
  const closed = new Promise<void>((resolve) => {
    endBroadcast = resolve;
  });
  let active: unknown;
  let changed: (() => void) | undefined;
  const broadcast = {
    closed,
    closes: 0,
    close() {
      this.closes += 1;
    },
    track: () => ({
      subscribe: () => ({
        ordered: () => ({
          readJson: async () => {
            while (queue.length === 0) await new Promise<void>((r) => (wake = r));
            return queue.shift();
          },
        }),
      }),
    }),
  };
  active = broadcast;
  const request = {
    closes: 0,
    close() {
      this.closes += 1;
    },
    active: {
      peek: () => active,
      changed: () => new Promise<void>((r) => (changed = r)),
    },
  };
  return {
    broadcast,
    request,
    push(value: unknown) {
      queue.push(value);
      wake?.();
    },
    end: () => endBroadcast(),
    replace() {
      active = {};
      changed?.();
    },
  };
}

const state = (s: string) => ({ type: "state", state: s });

describe("RemoteBroadcast", () => {
  test("a throwing listener does not stop the others or the next events", async () => {
    const f = fakeBroadcast();
    const remote = new RemoteBroadcast(f.broadcast as never, f.request as never);
    const original = console.error;
    console.error = () => {};
    const seen: string[] = [];
    try {
      remote.onEvent(() => {
        throw new Error("bad listener");
      });
      remote.onEvent((e) => seen.push(e.type === "state" ? e.state : e.type));
      f.push(state("thinking"));
      f.push(state("speaking"));
      await settle();
    } finally {
      console.error = original;
    }
    expect(seen).toEqual(["thinking", "speaking"]);
    remote.close();
  });

  test("onEnded fires once when the broadcast closes, and at once afterwards", async () => {
    const f = fakeBroadcast();
    const remote = new RemoteBroadcast(f.broadcast as never, f.request as never);
    let ended = 0;
    remote.onEnded(() => {
      ended += 1;
    });
    await settle();
    expect(ended).toBe(0);
    f.end();
    await settle();
    expect(ended).toBe(1);
    let late = 0;
    remote.onEnded(() => {
      late += 1;
    });
    expect(late).toBe(1);
    expect(ended).toBe(1);
  });

  test("a change of the request's active handle alone is not the agent leaving", async () => {
    const f = fakeBroadcast();
    const remote = new RemoteBroadcast(f.broadcast as never, f.request as never);
    let ended = 0;
    remote.onEnded(() => {
      ended += 1;
    });
    await settle();
    f.replace(); // the relay's blind answer swapped for the announced route
    await settle();
    expect(ended).toBe(0);
    remote.close();
  });

  test("closing our own side is not the agent leaving", async () => {
    const f = fakeBroadcast();
    const remote = new RemoteBroadcast(f.broadcast as never, f.request as never);
    let ended = 0;
    remote.onEnded(() => {
      ended += 1;
    });
    remote.close();
    f.end();
    await settle();
    expect(ended).toBe(0);
    expect(f.broadcast.closes).toBe(1);
    expect(f.request.closes).toBe(1);
  });

  test("a throwing end listener does not break the others", async () => {
    const f = fakeBroadcast();
    const remote = new RemoteBroadcast(f.broadcast as never, f.request as never);
    const original = console.error;
    console.error = () => {};
    let second = 0;
    try {
      remote.onEnded(() => {
        throw new Error("boom");
      });
      remote.onEnded(() => {
        second += 1;
      });
      f.end();
      await settle();
    } finally {
      console.error = original;
    }
    expect(second).toBe(1);
  });
});
