import { describe, expect, test } from "bun:test";
import { normaliseLevel, quantise, smooth } from "../src/levels";

describe("normaliseLevel", () => {
  test("silence and garbage are 0", () => {
    expect(normaliseLevel(0)).toBe(0);
    expect(normaliseLevel(-1)).toBe(0);
    expect(normaliseLevel(Number.NaN)).toBe(0);
    expect(normaliseLevel(0.0001)).toBe(0); // -80 dBFS
  });
  test("loud is 1", () => {
    expect(normaliseLevel(1)).toBe(1);
    expect(normaliseLevel(0.5)).toBe(1); // -6 dBFS
  });
  test("is monotonic between the bounds", () => {
    const a = normaliseLevel(0.003);
    const b = normaliseLevel(0.03);
    const c = normaliseLevel(0.2);
    expect(a).toBeGreaterThan(0);
    expect(b).toBeGreaterThan(a);
    expect(c).toBeGreaterThan(b);
    expect(c).toBeLessThan(1);
  });
});

describe("smooth", () => {
  test("a rise is immediate", () => {
    expect(smooth(0.2, 0.8, 16)).toBe(0.8);
  });
  test("a fall decays toward the target", () => {
    const after = smooth(1, 0, 120, 120);
    expect(after).toBeCloseTo(Math.exp(-1), 5);
    expect(smooth(1, 0, 0)).toBe(1);
  });
});

test("quantise rounds to 0.01", () => {
  expect(quantise(0.123)).toBeCloseTo(0.12, 10);
  expect(quantise(0.0049)).toBe(0);
});
