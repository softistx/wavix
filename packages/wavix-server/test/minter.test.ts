import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { chmod, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createMinter, generateKeyFile, TokenError, verifyToken } from "../src";

let dir: string;
let keyFile: string;
const options = () => ({
  keyFile,
  kid: "k1",
  app: "pilot",
  audience: "https://relay.example",
});
const input = { sub: "u-1", room: "r-1", pubs: ["u-1"], subs: ["agent"] };

beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "wavix-minter-"));
  keyFile = join(dir, "key.json");
  await generateKeyFile(keyFile);
});
afterAll(() => rm(dir, { recursive: true, force: true }));

describe("createMinter", () => {
  test("mints a token its own JWKS verifies, valid for 60 s", async () => {
    const minter = await createMinter({ ...options(), now: () => 1000 });
    const token = await minter.mint({ ...input, lim: { maxSeconds: 600 } });
    const claims = await verifyToken(token, {
      jwks: minter.jwks(),
      audience: "https://relay.example",
      now: 1000,
    });
    expect(claims).toMatchObject({ iss: "pilot", sub: "u-1", iat: 1000, exp: 1060, room: "r-1" });
    expect(claims.lim).toEqual({ maxSeconds: 600 });
    expect(claims.jti.length).toBeGreaterThan(8);
  });

  test("every token has its own jti", async () => {
    const minter = await createMinter(options());
    const [a, b] = await Promise.all([minter.mint(input), minter.mint(input)]);
    expect(a).not.toBe(b);
  });

  test("publicJwk carries the kid and the app", async () => {
    const minter = await createMinter(options());
    expect(minter.publicJwk()).toMatchObject({
      kty: "OKP",
      crv: "Ed25519",
      kid: "k1",
      app: "pilot",
    });
    expect(minter.jwks().keys).toHaveLength(1);
  });

  test("refuses a lifetime over 60 s and bad claims", async () => {
    await expect(createMinter({ ...options(), ttlSeconds: 61 })).rejects.toThrow("ttlSeconds");
    const minter = await createMinter(options());
    await expect(minter.mint({ ...input, room: "a/../b" })).rejects.toThrow("room");
    await expect(minter.mint({ ...input, pubs: [], subs: [] })).rejects.toThrow("no pubs or subs");
    await expect(minter.mint({ ...input, subs: ["a/**/b"] })).rejects.toThrow("pattern");
  });

  test("checks the key file at start", async () => {
    await expect(createMinter({ ...options(), keyFile: join(dir, "missing") })).rejects.toThrow(
      "cannot be read",
    );
    const bad = join(dir, "bad.json");
    await Bun.write(bad, JSON.stringify({ kty: "RSA" }));
    await chmod(bad, 0o600);
    await expect(createMinter({ ...options(), keyFile: bad })).rejects.toThrow("Ed25519 JWK");
    const loose = join(dir, "loose.json");
    await Bun.write(loose, await Bun.file(keyFile).text());
    await chmod(loose, 0o644);
    await expect(createMinter({ ...options(), keyFile: loose })).rejects.toThrow("0600");
    const mismatched = join(dir, "mismatch.json");
    const other = join(dir, "other.json");
    await generateKeyFile(other);
    const a = JSON.parse(await Bun.file(keyFile).text());
    const b = JSON.parse(await Bun.file(other).text());
    await Bun.write(mismatched, JSON.stringify({ ...a, x: b.x }));
    await chmod(mismatched, 0o600);
    await expect(createMinter({ ...options(), keyFile: mismatched })).rejects.toThrow(
      "does not match",
    );
  });

  test("a token minted for another room dials another path", async () => {
    const minter = await createMinter(options());
    const claims = await verifyToken(await minter.mint(input), {
      jwks: minter.jwks(),
      audience: "https://relay.example",
      now: Math.floor(Date.now() / 1000),
    });
    expect(claims.room).toBe("r-1");
    await expect(
      verifyToken(await minter.mint(input), {
        jwks: minter.jwks(),
        audience: "https://other.example",
        now: Math.floor(Date.now() / 1000),
      }),
    ).rejects.toBeInstanceOf(TokenError);
  });
});

describe("mintForTransports", () => {
  test("refuses to mint a user token with the agent's id", async () => {
    const minter = await createMinter(options());
    await expect(minter.mintForTransports({ ...input, sub: "agent" })).rejects.toThrow(
      "agent's id",
    );
    // The agent's own token is minted with `mint`.
    await expect(minter.mint({ ...input, sub: "agent", pubs: ["agent"] })).resolves.toBeString();
  });

  test("two tokens with the same grant and two jtis", async () => {
    const minter = await createMinter({ ...options(), now: () => 1000 });
    const tokens = await minter.mintForTransports(input);
    const check = (token: string) =>
      verifyToken(token, { jwks: minter.jwks(), audience: "https://relay.example", now: 1000 });
    const [wt, ws] = await Promise.all([check(tokens.webtransport), check(tokens.websocket)]);
    expect(wt.jti).not.toBe(ws.jti);
    const { jti: _a, ...grantWt } = wt;
    const { jti: _b, ...grantWs } = ws;
    expect(grantWt).toEqual(grantWs);
  });

  test("refuses the same bad grants as mint", async () => {
    const minter = await createMinter(options());
    await expect(minter.mintForTransports({ ...input, room: "a/../b" })).rejects.toThrow("room");
  });
});
