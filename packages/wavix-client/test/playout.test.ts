import { describe, expect, test } from "bun:test";
import { Playout } from "../src/playout";

const FRAME = 0.02;

describe("Playout", () => {
  test("the first frame waits for the jitter target", () => {
    const p = new Playout({ jitterS: 0.06 });
    expect(p.schedule(1, FRAME)).toEqual({ start: 1.06, restarted: true });
  });

  test("frames that arrive in time follow one another with no gap", () => {
    const p = new Playout();
    const first = p.schedule(1, FRAME);
    let end = (first?.start ?? 0) + FRAME;
    for (let i = 1; i < 10; i++) {
      // Arrives every 20 ms, always before the previous one has finished.
      const slot = p.schedule(1 + i * FRAME, FRAME);
      expect(slot?.restarted).toBe(false);
      expect(slot?.start).toBeCloseTo(end, 9);
      end += FRAME;
    }
  });

  test("a frame that arrives after the buffer ran dry restarts it at the jitter target", () => {
    const p = new Playout({ jitterS: 0.06 });
    p.schedule(1, FRAME);
    const late = p.schedule(2, FRAME);
    expect(late).toEqual({ start: 2.06, restarted: true });
  });

  test("a burst is spread out in order, not played at once", () => {
    const p = new Playout();
    const starts = Array.from({ length: 5 }, () => p.schedule(1, FRAME)?.start ?? 0);
    let previous = starts[0] ?? 0;
    for (const start of starts.slice(1)) {
      expect(start).toBeCloseTo(previous + FRAME, 9);
      previous = start;
    }
  });

  test("a frame is dropped once the buffer is too deep", () => {
    const p = new Playout({ maxAheadS: 0.1 });
    let dropped = 0;
    for (let i = 0; i < 20; i++) if (!p.schedule(1, FRAME)) dropped++;
    expect(dropped).toBeGreaterThan(10);
    expect(p.queued(1)).toBeLessThanOrEqual(0.1 + 0.06 + FRAME);
  });

  test("reset forgets the queue, so the next reply starts at the jitter target", () => {
    const p = new Playout({ jitterS: 0.06 });
    p.schedule(1, 0.5);
    p.reset();
    const slot = p.schedule(1.1, FRAME);
    expect(slot?.restarted).toBe(true);
    expect(slot?.start).toBeCloseTo(1.16, 9);
    expect(p.queued(1.1)).toBeCloseTo(0.08, 9);
  });

  test("interrupt drops the queue and refuses late frames of that reply and earlier ones", () => {
    const p = new Playout({ jitterS: 0.06 });
    expect(p.accepts(3)).toBe(true);
    p.schedule(1, 0.5);
    p.interrupt(3);
    expect(p.queued(1)).toBe(0);
    expect(p.accepts(3)).toBe(false);
    expect(p.accepts(2)).toBe(false);
    expect(p.accepts(4)).toBe(true);
    // The next reply starts at the jitter target, not behind the cut one.
    const slot = p.schedule(1.1, FRAME);
    expect(slot?.restarted).toBe(true);
    expect(slot?.start).toBeCloseTo(1.16, 9);
  });

  test("an older interrupt never lowers the floor", () => {
    const p = new Playout();
    p.interrupt(5);
    p.interrupt(2);
    expect(p.accepts(5)).toBe(false);
    expect(p.accepts(6)).toBe(true);
  });

  test("interrupt keeps the audio of another reply that is still scheduled", () => {
    const p = new Playout({ jitterS: 0.06 });
    p.schedule(1, FRAME);
    // A later reply is already scheduled until 1.5 s: the next frame follows it.
    p.interrupt(1, 1.5);
    expect(p.schedule(1.1, FRAME)).toEqual({ start: 1.5, restarted: false });
  });
});
