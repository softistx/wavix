import { describe, expect, test } from "bun:test";
import { Conversation } from "../src/turns";

describe("Conversation", () => {
  test("joins reply sentences in order and marks the turn interrupted", () => {
    const c = new Conversation();
    c.apply({ type: "transcript", turn: 1, kind: "final", text: "hello" });
    c.apply({ type: "reply", turn: 1, sentence: 1, text: "second." });
    c.apply({ type: "reply", turn: 1, sentence: 0, text: "First." });
    expect(c.snapshot[0]).toMatchObject({
      user: "hello",
      userFinal: true,
      agent: "First. second.",
    });
    expect(c.apply({ type: "interrupted", groupId: 3, playedMs: 100 })).toBe(true);
    expect(c.snapshot[0]?.interrupted).toBe(true);
  });

  test("an interrupt before any reply changes nothing, and other events are ignored", () => {
    const c = new Conversation();
    expect(c.apply({ type: "interrupted", groupId: 1, playedMs: 0 })).toBe(false);
    expect(c.apply({ type: "state", state: "thinking" })).toBe(false);
    expect(c.snapshot).toEqual([]);
  });
});
