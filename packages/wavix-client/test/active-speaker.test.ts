import { describe, expect, test } from "bun:test";
import { ActiveSpeaker } from "../src/active-speaker";

const levels = (entries: Record<string, number>) => new Map(Object.entries(entries));

describe("ActiveSpeaker", () => {
  test("a quiet room has no speaker", () => {
    const speaker = new ActiveSpeaker();
    expect(speaker.update(levels({ a: 0.001, b: 0 }), 0)).toBeUndefined();
  });

  test("the loudest voice above the threshold holds the floor", () => {
    const speaker = new ActiveSpeaker();
    expect(speaker.update(levels({ a: 0.1, b: 0.05 }), 0)).toBe("a");
  });

  test("a close second does not take the floor, a much louder one does", () => {
    const speaker = new ActiveSpeaker();
    speaker.update(levels({ a: 0.1, b: 0 }), 0);
    expect(speaker.update(levels({ a: 0.1, b: 0.12 }), 100)).toBe("a");
    expect(speaker.update(levels({ a: 0.1, b: 0.2 }), 200)).toBe("b");
  });

  test("the speaker keeps the floor through a short pause, then loses it", () => {
    const speaker = new ActiveSpeaker({ holdMs: 500 });
    speaker.update(levels({ a: 0.1 }), 0);
    expect(speaker.update(levels({ a: 0 }), 300)).toBe("a");
    expect(speaker.update(levels({ a: 0 }), 700)).toBeUndefined();
  });

  test("another voice takes over once the speaker has been silent past the hold", () => {
    const speaker = new ActiveSpeaker({ holdMs: 500 });
    speaker.update(levels({ a: 0.1, b: 0 }), 0);
    expect(speaker.update(levels({ a: 0, b: 0.05 }), 200)).toBe("a");
    expect(speaker.update(levels({ a: 0, b: 0.05 }), 800)).toBe("b");
  });

  test("reset forgets the speaker", () => {
    const speaker = new ActiveSpeaker();
    speaker.update(levels({ a: 0.1 }), 0);
    speaker.reset();
    expect(speaker.update(levels({ a: 0 }), 1)).toBeUndefined();
  });
});
