import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  anyMatches,
  callRoom,
  createMinter,
  generateKeyFile,
  type Minter,
  mintCallTokens,
  verifyToken,
} from "../src";

let dir: string;
let minter: Minter;
const audience = "https://relay.example";

beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "wavix-call-"));
  const keyFile = join(dir, "key.json");
  await generateKeyFile(keyFile);
  minter = await createMinter({ keyFile, kid: "k1", app: "pilot", audience, now: () => 1000 });
});
afterAll(() => rm(dir, { recursive: true, force: true }));

const claimsOf = (token: string) =>
  verifyToken(token, { jwks: minter.jwks(), audience, now: 1000 });

describe("mintCallTokens", () => {
  test("the room is c-<callId>", () => {
    expect(callRoom("42")).toBe("c-42");
  });

  test("each person publishes only their own broadcast and subscribes only to the peer's", async () => {
    const a = await mintCallTokens(minter, { callId: "k9", me: "alice", peer: "bob" });
    expect(a).toMatchObject({ room: "c-k9", self: "u-alice", peerBroadcast: "u-bob" });
    for (const token of [a.webtransport, a.websocket]) {
      const claims = await claimsOf(token);
      expect(claims).toMatchObject({
        iss: "pilot",
        sub: "u-alice",
        room: "c-k9",
        pubs: ["u-alice"],
        subs: ["u-bob"],
      });
      expect(anyMatches(claims.pubs, "u-bob")).toBe(false);
      expect(anyMatches(claims.subs, "u-carol")).toBe(false);
      expect(anyMatches(claims.subs, "u-alice")).toBe(false);
    }
  });

  test("the two transports get their own jti", async () => {
    const t = await mintCallTokens(minter, { callId: "k9", me: "alice", peer: "bob" });
    const [wt, ws] = await Promise.all([claimsOf(t.webtransport), claimsOf(t.websocket)]);
    expect(wt.jti).not.toBe(ws.jti);
  });

  test("passes limits through, and leaves them out otherwise", async () => {
    const limited = await mintCallTokens(minter, {
      callId: "k9",
      me: "alice",
      peer: "bob",
      lim: { maxKbps: 64 },
    });
    expect((await claimsOf(limited.webtransport)).lim).toEqual({ maxKbps: 64 });
    const plain = await mintCallTokens(minter, { callId: "k9", me: "alice", peer: "bob" });
    expect((await claimsOf(plain.webtransport)).lim).toBeUndefined();
  });

  test("refuses a call with oneself and missing ids", async () => {
    await expect(mintCallTokens(minter, { callId: "k", me: "a", peer: "a" })).rejects.toThrow(
      "two different people",
    );
    await expect(mintCallTokens(minter, { callId: "", me: "a", peer: "b" })).rejects.toThrow(
      "callId",
    );
    await expect(mintCallTokens(minter, { callId: "k", me: "", peer: "b" })).rejects.toThrow(
      "me is required",
    );
  });

  test("an id that could widen the grant or move the room is refused", async () => {
    for (const bad of ["a/b", "a*", "..", "a b"]) {
      await expect(
        mintCallTokens(minter, { callId: bad, me: "alice", peer: "bob" }),
      ).rejects.toThrow("callId must be");
      await expect(mintCallTokens(minter, { callId: "k", me: bad, peer: "bob" })).rejects.toThrow(
        "me must be",
      );
      await expect(mintCallTokens(minter, { callId: "k", me: "alice", peer: bad })).rejects.toThrow(
        "peer must be",
      );
    }
  });
});

describe("mintCallTokens with screen", () => {
  test("adds my screen to what I publish and the peer's to what I watch", async () => {
    const a = await mintCallTokens(minter, {
      callId: "k9",
      me: "alice",
      peer: "bob",
      screen: true,
    });
    expect(a.screenSelf).toBe("u-alice-screen");
    const claims = await claimsOf(a.webtransport);
    expect(claims.pubs).toEqual(["u-alice", "u-alice-screen"]);
    expect(claims.subs).toEqual(["u-bob", "u-bob-screen"]);
  });

  test("without it there is no screen name", async () => {
    const a = await mintCallTokens(minter, { callId: "k9", me: "alice", peer: "bob" });
    expect(a.screenSelf).toBeUndefined();
  });

  test("refuses an id that would collide with a screen name", async () => {
    const input = { callId: "k9", me: "alice", peer: "bob-screen", screen: true };
    await expect(mintCallTokens(minter, input)).rejects.toThrow("-screen");
  });
});
