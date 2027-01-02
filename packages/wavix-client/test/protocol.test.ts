import { describe, expect, test } from "bun:test";
import { parseCatalog } from "../src/catalog";
import { parseEvent } from "../src/events";
import {
  decodeObject,
  decodeVideoObject,
  encodeObject,
  encodeVideoObject,
  HEADER_LEN,
  VIDEO_HEADER_LEN,
} from "../src/header";

const fixtures = "../../../crates/wavix-proto/fixtures";

const hex = (bytes: Uint8Array) => [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");

describe("object header", () => {
  test("matches the shared fixtures", async () => {
    const vectors: { sequence: number; timestamp: number; bytes: string }[] = await Bun.file(
      new URL(`${fixtures}/object-header.json`, import.meta.url),
    ).json();
    expect(vectors.length).toBeGreaterThan(0);
    for (const v of vectors) {
      const encoded = encodeObject(
        { sequence: v.sequence, timestamp: v.timestamp },
        new Uint8Array(),
      );
      expect(hex(encoded)).toBe(v.bytes);
      expect(decodeObject(encoded).header).toEqual({
        sequence: v.sequence,
        timestamp: v.timestamp,
      });
    }
  });

  test("round-trips a payload", () => {
    const object = encodeObject({ sequence: 9, timestamp: 1920 }, new Uint8Array([1, 2, 3]));
    expect(object.byteLength).toBe(HEADER_LEN + 3);
    const { header, payload } = decodeObject(object);
    expect(header).toEqual({ sequence: 9, timestamp: 1920 });
    expect([...payload]).toEqual([1, 2, 3]);
  });

  test("refuses a short object", () => {
    expect(() => decodeObject(new Uint8Array(7))).toThrow(RangeError);
  });
});

describe("events", () => {
  test("parse the shared fixtures", async () => {
    const cases: { json: string }[] = await Bun.file(
      new URL(`${fixtures}/events.json`, import.meta.url),
    ).json();
    expect(cases.length).toBeGreaterThan(0);
    for (const c of cases) {
      const event = parseEvent(JSON.parse(c.json));
      expect(event).toBeDefined();
      expect(JSON.stringify(event)).toBe(c.json);
    }
  });

  test("cover every type the schema names", async () => {
    const cases: { json: string }[] = await Bun.file(
      new URL(`${fixtures}/events.json`, import.meta.url),
    ).json();
    const types = new Set(cases.map((c) => JSON.parse(c.json).type));
    expect([...types].sort()).toEqual([
      "error",
      "interrupted",
      "latency",
      "ping",
      "pong",
      "reply",
      "speech",
      "state",
      "transcript",
      "voice",
    ]);
  });

  test("reject unknown shapes", () => {
    expect(parseEvent({ type: "state" })).toBeUndefined();
    expect(parseEvent({ type: "state", state: "asleep" })).toBeUndefined();
    expect(parseEvent({ type: "speech", phase: "start", ms: -1, turn: false })).toBeUndefined();
    expect(parseEvent({ type: "latency", turn: 1, stages: { stt: "slow" } })).toBeUndefined();
    expect(parseEvent({ type: "nope" })).toBeUndefined();
    expect(parseEvent(null)).toBeUndefined();
  });
});

describe("video object header", () => {
  test("matches the shared fixtures", async () => {
    const vectors: { sequence: number; timestamp: number; key: boolean; bytes: string }[] =
      await Bun.file(new URL(`${fixtures}/video-header.json`, import.meta.url)).json();
    expect(vectors.length).toBeGreaterThan(0);
    for (const v of vectors) {
      const header = { sequence: v.sequence, timestamp: v.timestamp, key: v.key };
      const encoded = encodeVideoObject(header, new Uint8Array());
      expect(hex(encoded)).toBe(v.bytes);
      expect(decodeVideoObject(encoded).header).toEqual(header);
    }
  });

  test("round-trips a payload and ignores reserved flag bits", () => {
    const header = { sequence: 5, timestamp: 90_000, key: true };
    const object = encodeVideoObject(header, new Uint8Array([7, 8]));
    expect(object.byteLength).toBe(VIDEO_HEADER_LEN + 2);
    object[8] = (object[8] ?? 0) | 0b1110;
    const decoded = decodeVideoObject(object);
    expect(decoded.header).toEqual(header);
    expect([...decoded.payload]).toEqual([7, 8]);
  });

  test("rejects an object shorter than its header", () => {
    expect(() => decodeVideoObject(new Uint8Array(4))).toThrow();
  });
});

describe("catalog", () => {
  test("parses the shared fixtures", async () => {
    const cases: { name: string; json: unknown }[] = await Bun.file(
      new URL(`${fixtures}/catalog.json`, import.meta.url),
    ).json();
    for (const c of cases) {
      const catalog = parseCatalog(c.json);
      expect(catalog?.audio?.codec).toBe("opus");
      const video = (c.json as { video?: unknown }).video;
      expect(catalog?.video).toEqual(video as never);
    }
  });

  test("a malformed video entry is ignored, not fatal", () => {
    const catalog = parseCatalog({
      audio: { codec: "opus", sampleRate: 48000, channels: 1 },
      video: { codec: 5 },
    });
    expect(catalog?.video).toBeUndefined();
  });
});
