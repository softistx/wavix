import { describe, expect, test } from "bun:test";
import { RelayEventError, type RelayEventErrorReason, verifyRelayEvent } from "../src";

interface Fixture {
  kid: string;
  publicKey: string;
  timestamp: number;
  body: string;
  signature: string;
}

// The same file the Rust relay's spec reads.
const fixture: Fixture = await Bun.file(
  new URL("../../../crates/wavix-proto/fixtures/relay-event.json", import.meta.url),
).json();

const headers = (over: Record<string, string> = {}) => ({
  "wavix-key-id": fixture.kid,
  "wavix-timestamp": String(fixture.timestamp),
  "wavix-signature": fixture.signature,
  ...over,
});
const at = { now: fixture.timestamp };

async function reason(run: Promise<unknown>): Promise<RelayEventErrorReason | undefined> {
  const error = await run.then(
    () => undefined,
    (e: unknown) => e,
  );
  expect(error).toBeInstanceOf(RelayEventError);
  return (error as RelayEventError).reason;
}

/** Signs `body` with a fresh key the way the relay does. */
async function signed(body: string, timestamp: number) {
  const pair = await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
  const jwk = await crypto.subtle.exportKey("jwk", pair.publicKey);
  const signature = await crypto.subtle.sign(
    "Ed25519",
    pair.privateKey,
    new TextEncoder().encode(`${timestamp}.${body}`),
  );
  return {
    x: jwk.x as string,
    headers: {
      "wavix-timestamp": String(timestamp),
      "wavix-signature": Buffer.from(signature).toString("base64url"),
    },
  };
}

describe("verifyRelayEvent", () => {
  test("returns the typed event the relay signed (the shared fixture)", async () => {
    const event = await verifyRelayEvent(fixture.body, headers(), fixture.publicKey, at);
    expect(event).toEqual({
      type: "session.closed",
      room: "class-1",
      participant: "u-42",
      sessionId: "00112233445566778899aabbccddeeff",
      at: "2027-01-15T08:00:00.123Z",
      reason: "LEFT",
    });
    if (event.type === "session.closed") expect(event.reason).toBe("LEFT");
  });

  test("reads Headers, raw bytes and a key object", async () => {
    const event = await verifyRelayEvent(
      new TextEncoder().encode(fixture.body),
      new Headers(headers()),
      { x: fixture.publicKey, kid: fixture.kid },
      at,
    );
    expect(event.sessionId).toBe("00112233445566778899aabbccddeeff");
  });

  test("a tampered body, signature or timestamp is a bad signature", async () => {
    const key = fixture.publicKey;
    expect(
      await reason(verifyRelayEvent(fixture.body.replace("u-42", "u-43"), headers(), key, at)),
    ).toBe("bad-signature");
    expect(
      await reason(
        verifyRelayEvent(fixture.body, headers({ "wavix-timestamp": "1800000001" }), key, at),
      ),
    ).toBe("bad-signature");
    const other = await signed(fixture.body, fixture.timestamp);
    expect(await reason(verifyRelayEvent(fixture.body, headers(), other.x, at))).toBe(
      "bad-signature",
    );
    expect(
      await reason(verifyRelayEvent(fixture.body, headers({ "wavix-signature": "AAAA" }), key, at)),
    ).toBe("bad-signature");
    expect(await reason(verifyRelayEvent(fixture.body, headers(), "not-a-key", at))).toBe(
      "bad-signature",
    );
  });

  test("a stale or future timestamp is refused, a close one is not", async () => {
    const key = fixture.publicKey;
    expect(
      await reason(
        verifyRelayEvent(fixture.body, headers(), key, { now: fixture.timestamp + 301 }),
      ),
    ).toBe("stale-timestamp");
    expect(
      await reason(
        verifyRelayEvent(fixture.body, headers(), key, { now: fixture.timestamp - 301 }),
      ),
    ).toBe("stale-timestamp");
    await verifyRelayEvent(fixture.body, headers(), key, { now: fixture.timestamp + 300 });
    expect(
      await reason(
        verifyRelayEvent(fixture.body, headers(), key, {
          now: fixture.timestamp + 11,
          toleranceSeconds: 10,
        }),
      ),
    ).toBe("stale-timestamp");
  });

  test("a missing header is named, and the signature is checked before the timestamp", async () => {
    const key = fixture.publicKey;
    expect(await reason(verifyRelayEvent(fixture.body, {}, key, at))).toBe("missing-header");
    expect(await reason(verifyRelayEvent(fixture.body, { "wavix-timestamp": "1" }, key, at))).toBe(
      "missing-header",
    );
    const forged = { ...headers(), "wavix-timestamp": "1" };
    expect(await reason(verifyRelayEvent(fixture.body, forged, key, at))).toBe("bad-signature");
  });

  test("several keys are accepted during a rotation, matched by kid", async () => {
    const old = await signed(fixture.body, fixture.timestamp);
    const keys = [
      { x: old.x, kid: "old" },
      { x: fixture.publicKey, kid: fixture.kid },
    ];
    await verifyRelayEvent(fixture.body, headers(), keys, at);
    await verifyRelayEvent(fixture.body, { ...old.headers, "wavix-key-id": "old" }, keys, at);
    expect(
      await reason(verifyRelayEvent(fixture.body, headers({ "wavix-key-id": "gone" }), keys, at)),
    ).toBe("unknown-key");
    // A key without a kid is tried for every event.
    await verifyRelayEvent(fixture.body, headers(), [old.x, fixture.publicKey], at);
  });

  test("a signed body that is not an event is malformed", async () => {
    for (const body of [
      "not json",
      "{}",
      JSON.stringify({
        type: "session.closed",
        room: "r",
        participant: "p",
        sessionId: "s",
        at: "2027-01-15T08:00:00Z",
      }),
      JSON.stringify({
        type: "session.opened",
        room: "r",
        participant: "p",
        sessionId: "s",
        at: "yesterday",
      }),
      JSON.stringify({
        type: "other",
        room: "r",
        participant: "p",
        sessionId: "s",
        at: "2027-01-15T08:00:00Z",
      }),
    ]) {
      const s = await signed(body, fixture.timestamp);
      expect(await reason(verifyRelayEvent(body, s.headers, s.x, at))).toBe("malformed");
    }
    const opened = JSON.stringify({
      type: "session.opened",
      room: "r",
      participant: "p",
      sessionId: "s",
      at: "2027-01-15T08:00:00Z",
    });
    const s = await signed(opened, fixture.timestamp);
    expect((await verifyRelayEvent(opened, s.headers, s.x, at)).type).toBe("session.opened");
  });
});
