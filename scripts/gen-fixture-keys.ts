/**
 * Writes crates/wavix-proto/fixtures/tokens.json: a throwaway Ed25519 key signs
 * a fixed set of tokens, and only the PUBLIC half is kept. The private key lives
 * in a temp file that is deleted before the script ends, so no secret reaches
 * the repository. Run again to regenerate the fixtures (new key, new tokens).
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createMinter, generateKeyFile } from "../packages/wavix-server/src";

const NOW = 1_800_000_000;
const AUDIENCE = "https://relay.example";
const APP = "pilot";
const KID = "fixture-1";
const OUTPUT = new URL("../crates/wavix-proto/fixtures/tokens.json", import.meta.url);

const dir = await mkdtemp(join(tmpdir(), "wavix-fixture-"));
try {
  const keyFile = join(dir, "key.json");
  const otherFile = join(dir, "other.json");
  await generateKeyFile(keyFile);
  await generateKeyFile(otherFile);
  const key = JSON.parse(await Bun.file(keyFile).text()) as JsonWebKey;
  const other = JSON.parse(await Bun.file(otherFile).text()) as JsonWebKey;

  const minterAt = (now: number, extra: Partial<Parameters<typeof createMinter>[0]> = {}) =>
    createMinter({
      keyFile,
      kid: KID,
      app: APP,
      audience: AUDIENCE,
      now: () => now,
      ...extra,
    });
  const input = {
    sub: "u-42",
    room: "room-1",
    pubs: ["u-42"],
    subs: ["agent/*"],
  };
  const b64 = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const sign = async (jwk: JsonWebKey, header: object, claims: object): Promise<string> => {
    const privateKey = await crypto.subtle.importKey(
      "jwk",
      { kty: "OKP", crv: "Ed25519", d: jwk.d as string, x: jwk.x as string },
      { name: "Ed25519" },
      false,
      ["sign"],
    );
    const signingInput = `${b64(header)}.${b64(claims)}`;
    const signature = await crypto.subtle.sign(
      "Ed25519",
      privateKey,
      new TextEncoder().encode(signingInput),
    );
    return `${signingInput}.${Buffer.from(signature).toString("base64url")}`;
  };
  const header = { alg: "EdDSA", typ: "wavix+jwt", kid: KID };
  const claimsAt = (iat: number, lifetime: number) => ({
    iss: APP,
    sub: "u-42",
    aud: AUDIENCE,
    iat,
    exp: iat + lifetime,
    jti: `jti-${iat}-${lifetime}`,
    room: "room-1",
    pubs: ["u-42"],
    subs: ["agent/*"],
  });

  const minter = await minterAt(NOW);
  const minted = await minter.mint(input);
  const pair = await minter.mintForTransports(input);
  const [h, p, s] = minted.split(".") as [string, string, string];
  const forged = Buffer.from(
    Buffer.from(p, "base64url").toString().replace('"sub":"u-42"', '"sub":"u-43"'),
  ).toString("base64url");

  const cases: { name: string; token: string; expect: string }[] = [
    { name: "minted by wavix-server", token: minted, expect: "ok" },
    { name: "pair: webtransport", token: pair.webtransport, expect: "ok" },
    { name: "pair: websocket", token: pair.websocket, expect: "ok" },
    {
      name: "lifetime of exactly 60 s",
      token: await sign(key, header, claimsAt(NOW, 60)),
      expect: "ok",
    },
    {
      name: "lifetime of 61 s",
      token: await sign(key, header, claimsAt(NOW, 61)),
      expect: "lifetime-too-long",
    },
    {
      name: "expired 61 s ago",
      token: await (await minterAt(NOW - 121)).mint(input),
      expect: "expired",
    },
    {
      name: "expired within the skew",
      token: await sign(key, header, claimsAt(NOW - 65, 60)),
      expect: "ok",
    },
    {
      name: "issued 5 s ahead (skew)",
      token: await sign(key, header, claimsAt(NOW + 5, 60)),
      expect: "ok",
    },
    {
      name: "issued 6 s ahead",
      token: await sign(key, header, claimsAt(NOW + 6, 60)),
      expect: "not-yet-valid",
    },
    {
      name: "wrong audience",
      token: await (await minterAt(NOW, { audience: "https://elsewhere.example" })).mint(input),
      expect: "wrong-audience",
    },
    {
      name: "wrong issuer",
      token: await (await minterAt(NOW, { app: "other-app" })).mint(input),
      expect: "wrong-issuer",
    },
    {
      name: "unknown kid",
      token: await (await minterAt(NOW, { kid: "rotated-away" })).mint(input),
      expect: "unknown-kid",
    },
    {
      name: "signed by another key",
      token: await sign(other, header, claimsAt(NOW, 60)),
      expect: "bad-signature",
    },
    { name: "tampered payload", token: `${h}.${forged}.${s}`, expect: "bad-signature" },
    {
      name: "alg none",
      token: await sign(key, { ...header, alg: "none" }, claimsAt(NOW, 60)),
      expect: "bad-header",
    },
    { name: "not a token", token: "abc.def", expect: "malformed" },
  ];

  const paths = [
    { pattern: "agent/*", path: "agent/audio", matches: true },
    { pattern: "agent/*", path: "agent", matches: false },
    { pattern: "agent/*", path: "agent/audio/x", matches: false },
    { pattern: "u-42", path: "u-42", matches: true },
    { pattern: "u-42", path: "u-421", matches: false },
    { pattern: "u-42", path: "u-42/audio", matches: false },
    { pattern: "agent/**", path: "agent", matches: true },
    { pattern: "agent/**", path: "agent/a/b", matches: true },
    { pattern: "agent/*", path: "agent/..", matches: false },
  ];

  const jwks = { keys: [{ kty: "OKP", crv: "Ed25519", x: key.x, kid: KID, app: APP }] };
  const fixture = {
    note: "Generated by scripts/gen-fixture-keys.ts. Only the public key is kept.",
    audience: AUDIENCE,
    now: NOW,
    jwks,
    cases,
    paths,
  };
  await Bun.write(OUTPUT, `${JSON.stringify(fixture, null, 2)}\n`);
  console.log(`wrote ${cases.length} token cases and ${paths.length} path cases`);
} finally {
  await rm(dir, { recursive: true, force: true });
}
