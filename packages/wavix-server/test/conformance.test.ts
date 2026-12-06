import { describe, expect, test } from "bun:test";
import { pathMatches, TokenError, verifyToken } from "../src";

interface Fixture {
  audience: string;
  now: number;
  jwks: { keys: { kty: "OKP"; crv: "Ed25519"; x: string; kid: string; app: string }[] };
  cases: { name: string; token: string; expect: string }[];
  paths: { pattern: string; path: string; matches: boolean }[];
}

// The same file the Rust relay's conformance test reads.
const fixture: Fixture = await Bun.file(
  new URL("../../../crates/wavix-proto/fixtures/tokens.json", import.meta.url),
).json();

describe("shared token fixtures", () => {
  for (const c of fixture.cases) {
    test(`${c.name}: ${c.expect}`, async () => {
      const result = verifyToken(c.token, {
        jwks: fixture.jwks,
        audience: fixture.audience,
        now: fixture.now,
      });
      if (c.expect === "ok") {
        expect((await result).iss).toBe("pilot");
      } else {
        const error = await result.then(
          () => undefined,
          (e: unknown) => e,
        );
        expect(error).toBeInstanceOf(TokenError);
        expect((error as TokenError).reason).toBe(c.expect as TokenError["reason"]);
      }
    });
  }

  for (const c of fixture.paths) {
    test(`path ${c.pattern} vs ${c.path}: ${c.matches}`, () => {
      expect(pathMatches(c.pattern, c.path)).toBe(c.matches);
    });
  }
});
