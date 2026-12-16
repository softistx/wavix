import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  ADMIN_TOKEN_TYPE,
  CloseParticipantError,
  closeParticipant,
  createMinter,
  generateKeyFile,
  type Minter,
} from "../src";

let dir: string;
let minter: Minter;

beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "wavix-close-"));
  const keyFile = join(dir, "key.json");
  await generateKeyFile(keyFile);
  minter = await createMinter({
    keyFile,
    kid: "k1",
    app: "pilot",
    audience: "https://relay.example",
    now: () => 1000,
  });
});
afterAll(() => rm(dir, { recursive: true, force: true }));

function decode(token: string) {
  const [h, p, s] = token.split(".") as [string, string, string];
  return {
    header: JSON.parse(Buffer.from(h, "base64url").toString()),
    claims: JSON.parse(Buffer.from(p, "base64url").toString()),
    signed: `${h}.${p}`,
    signature: Buffer.from(s, "base64url"),
  };
}

describe("mintAdmin", () => {
  test("signs a 60 s admin token its own key verifies, apart from session tokens", async () => {
    const token = await minter.mintAdmin({ room: "r-1", participant: "u-1" });
    const { header, claims, signed, signature } = decode(token);
    expect(header).toEqual({ alg: "EdDSA", typ: ADMIN_TOKEN_TYPE, kid: "k1" });
    expect(claims).toMatchObject({
      iss: "pilot",
      aud: "https://relay.example",
      iat: 1000,
      exp: 1060,
      room: "r-1",
      sub: "u-1",
    });
    const key = await crypto.subtle.importKey(
      "raw",
      Buffer.from(minter.publicJwk().x, "base64url"),
      { name: "Ed25519" },
      false,
      ["verify"],
    );
    expect(
      await crypto.subtle.verify("Ed25519", key, signature, new TextEncoder().encode(signed)),
    ).toBe(true);
  });

  test("every token has its own jti, and bad values are refused before signing", async () => {
    const [a, b] = await Promise.all([
      minter.mintAdmin({ room: "r-1", participant: "u-1" }),
      minter.mintAdmin({ room: "r-1", participant: "u-1" }),
    ]);
    expect(decode(a).claims.jti).not.toBe(decode(b).claims.jti);
    await expect(minter.mintAdmin({ room: "a/../b", participant: "u-1" })).rejects.toThrow("room");
    await expect(minter.mintAdmin({ room: "r-1", participant: "" })).rejects.toThrow("participant");
  });
});

describe("closeParticipant", () => {
  const reply = (status: number, body: unknown) => async () =>
    new Response(typeof body === "string" ? body : JSON.stringify(body), { status });
  const call = (fetchStub: typeof fetch, extra: object = {}) =>
    closeParticipant({
      minter,
      relayUrl: "http://relay.internal:9100/",
      room: "r-1",
      participant: "u-1",
      fetch: fetchStub,
      ...extra,
    });

  test("posts a bearer admin token to the endpoint and returns the count", async () => {
    let seen: { url: string; init: RequestInit } | undefined;
    const count = await call((async (url: string, init: RequestInit) => {
      seen = { url, init };
      return new Response('{"closed":3}', { status: 200 });
    }) as unknown as typeof fetch);
    expect(count).toBe(3);
    expect(seen?.url).toBe("http://relay.internal:9100/admin/close-participant");
    expect(seen?.init?.method).toBe("POST");
    const bearer = ((seen?.init?.headers ?? {}) as Record<string, string>).authorization ?? "";
    expect(bearer.startsWith("Bearer ")).toBe(true);
    expect(decode(bearer.slice(7)).claims).toMatchObject({ room: "r-1", sub: "u-1" });
  });

  test("no session is a success of 0", async () => {
    expect(await call(reply(200, { closed: 0 }) as unknown as typeof fetch)).toBe(0);
  });

  test.each(["no-token", "bad-signature", "wrong-audience", "expired", "replayed", "unknown-kid"])(
    "a refusal %s is a typed error",
    async (reason) => {
      const error = await call(reply(401, { error: reason }) as unknown as typeof fetch).catch(
        (e) => e,
      );
      expect(error).toBeInstanceOf(CloseParticipantError);
      expect(error).toMatchObject({ reason, status: 401 });
    },
  );

  test("an unreachable relay, a wrong answer and a non-JSON answer are typed errors", async () => {
    const down = (async () => {
      throw new Error("connect ECONNREFUSED");
    }) as unknown as typeof fetch;
    expect(await call(down).catch((e) => e)).toMatchObject({ reason: "unreachable" });
    expect(
      await call(reply(500, { oops: 1 }) as unknown as typeof fetch).catch((e) => e),
    ).toMatchObject({ reason: "unexpected-response", status: 500 });
    expect(
      await call(reply(200, "<html>") as unknown as typeof fetch).catch((e) => e),
    ).toMatchObject({ reason: "unexpected-response", status: 200 });
    expect(
      await call(reply(401, { error: "made-up" }) as unknown as typeof fetch).catch((e) => e),
    ).toMatchObject({ reason: "unexpected-response" });
  });

  test("works over a real HTTP round trip", async () => {
    const server = Bun.serve({
      port: 0,
      fetch: (request) => {
        const url = new URL(request.url);
        const ok =
          request.method === "POST" &&
          url.pathname === "/admin/close-participant" &&
          request.headers.get("authorization")?.startsWith("Bearer ");
        return new Response(JSON.stringify(ok ? { closed: 1 } : { error: "no-token" }), {
          status: ok ? 200 : 401,
        });
      },
    });
    try {
      const closed = await closeParticipant({
        minter,
        relayUrl: `http://127.0.0.1:${server.port}`,
        room: "r-1",
        participant: "u-1",
      });
      expect(closed).toBe(1);
    } finally {
      server.stop(true);
    }
  });
});
