import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  anyMatches,
  createMinter,
  generateKeyFile,
  type Minter,
  mintRoomTokens,
  roomName,
  verifyToken,
} from "../src";

let dir: string;
let minter: Minter;
const audience = "https://relay.example";

beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "wavix-room-"));
  const keyFile = join(dir, "key.json");
  await generateKeyFile(keyFile);
  minter = await createMinter({ keyFile, kid: "k1", app: "pilot", audience, now: () => 1000 });
});
afterAll(() => rm(dir, { recursive: true, force: true }));

const claimsOf = (token: string) =>
  verifyToken(token, { jwks: minter.jwks(), audience, now: 1000 });

describe("mintRoomTokens", () => {
  test("the room is r-<roomId>", () => {
    expect(roomName("42")).toBe("r-42");
  });

  test("a listen-only token has no publish grant and subscribes to every participant", async () => {
    const t = await mintRoomTokens(minter, { roomId: "e1", me: "lee" });
    expect(t).toMatchObject({ room: "r-e1", self: undefined, listen: ["*"] });
    for (const token of [t.webtransport, t.websocket]) {
      const claims = await claimsOf(token);
      expect(claims).toMatchObject({ sub: "u-lee", room: "r-e1", pubs: [], subs: ["*"] });
      expect(anyMatches(claims.pubs, "u-lee")).toBe(false);
      expect(anyMatches(claims.subs, "u-host")).toBe(true);
      expect(anyMatches(claims.subs, "a/b")).toBe(false);
    }
  });

  test("a publisher may publish only its own broadcast", async () => {
    const t = await mintRoomTokens(minter, { roomId: "e1", me: "host", publish: true });
    expect(t.self).toBe("u-host");
    const claims = await claimsOf(t.webtransport);
    expect(claims.pubs).toEqual(["u-host"]);
    expect(anyMatches(claims.pubs, "u-lee")).toBe(false);
  });

  test("an explicit listen list narrows the subscriptions", async () => {
    const t = await mintRoomTokens(minter, { roomId: "e1", me: "lee", listen: ["host", "co"] });
    expect(t.listen).toEqual(["u-host", "u-co"]);
    const claims = await claimsOf(t.websocket);
    expect(anyMatches(claims.subs, "u-host")).toBe(true);
    expect(anyMatches(claims.subs, "u-other")).toBe(false);
  });

  test("the two transports get their own jti", async () => {
    const t = await mintRoomTokens(minter, { roomId: "e1", me: "lee" });
    const [wt, ws] = await Promise.all([claimsOf(t.webtransport), claimsOf(t.websocket)]);
    expect(wt.jti).not.toBe(ws.jti);
  });

  test("passes limits through, and leaves them out otherwise", async () => {
    const limited = await mintRoomTokens(minter, {
      roomId: "e1",
      me: "host",
      publish: true,
      lim: { maxKbps: 1500 },
    });
    expect((await claimsOf(limited.webtransport)).lim).toEqual({ maxKbps: 1500 });
    const plain = await mintRoomTokens(minter, { roomId: "e1", me: "lee" });
    expect((await claimsOf(plain.webtransport)).lim).toBeUndefined();
  });

  test("refuses missing ids, an empty or oversized listen list", async () => {
    await expect(mintRoomTokens(minter, { roomId: "", me: "a" })).rejects.toThrow("roomId");
    await expect(mintRoomTokens(minter, { roomId: "e", me: "" })).rejects.toThrow("me is required");
    await expect(mintRoomTokens(minter, { roomId: "e", me: "a", listen: [] })).rejects.toThrow(
      "at least one",
    );
    const many = Array.from({ length: 33 }, (_, i) => `p${i}`);
    await expect(mintRoomTokens(minter, { roomId: "e", me: "a", listen: many })).rejects.toThrow(
      "at most 32",
    );
  });

  test("an id that could widen the grant or move the room is refused", async () => {
    for (const bad of ["a/b", "a*", "..", "a b"]) {
      await expect(mintRoomTokens(minter, { roomId: bad, me: "a" })).rejects.toThrow(
        "roomId must be",
      );
      await expect(mintRoomTokens(minter, { roomId: "e", me: bad })).rejects.toThrow("me must be");
      await expect(mintRoomTokens(minter, { roomId: "e", me: "a", listen: [bad] })).rejects.toThrow(
        "listen id must be",
      );
    }
  });
});
