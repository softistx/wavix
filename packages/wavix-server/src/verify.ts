import { type Claims, MAX_LIFETIME_SECONDS, TOKEN_TYPE, TokenError } from "./claims";
import type { PublicJwk } from "./minter";
import { checkShape } from "./paths";

const MAX_TOKEN_LENGTH = 4096;
export const DEFAULT_SKEW_SECONDS = 5;

export interface VerifyOptions {
  jwks: { keys: readonly PublicJwk[] };
  audience: string;
  /** Unix seconds. */
  now: number;
  skewSeconds?: number;
}

function decodeJson(part: string, reason: "malformed" | "bad-header"): unknown {
  try {
    return JSON.parse(Buffer.from(part, "base64url").toString("utf8"));
  } catch {
    throw new TokenError(reason);
  }
}

/**
 * Verifies a token the way the relay does (the same order and the same rules),
 * so a conformance spec can run both against the same fixtures. Apps never
 * need it to mint; it is for tests and tools.
 */
export async function verifyToken(token: string, options: VerifyOptions): Promise<Claims> {
  if (token.length > MAX_TOKEN_LENGTH) throw new TokenError("malformed");
  const parts = token.split(".");
  if (parts.length !== 3) throw new TokenError("malformed");
  const [h, p, s] = parts as [string, string, string];
  const header = decodeJson(h, "bad-header") as { alg?: unknown; typ?: unknown; kid?: unknown };
  if (header.alg !== "EdDSA" || header.typ !== TOKEN_TYPE || typeof header.kid !== "string") {
    throw new TokenError("bad-header");
  }
  const key = options.jwks.keys.find((k) => k.kid === header.kid);
  if (!key) throw new TokenError("unknown-kid");
  const publicKey = await crypto.subtle.importKey(
    "raw",
    Buffer.from(key.x, "base64url"),
    { name: "Ed25519" },
    false,
    ["verify"],
  );
  const valid = await crypto.subtle.verify(
    "Ed25519",
    publicKey,
    Buffer.from(s, "base64url"),
    new TextEncoder().encode(`${h}.${p}`),
  );
  if (!valid) throw new TokenError("bad-signature");

  const claims = decodeJson(p, "malformed") as Claims;
  const skew = options.skewSeconds ?? DEFAULT_SKEW_SECONDS;
  if (claims.aud !== options.audience) throw new TokenError("wrong-audience");
  if (claims.iss !== key.app) throw new TokenError("wrong-issuer");
  if (!Number.isInteger(claims.iat) || !Number.isInteger(claims.exp) || claims.exp <= claims.iat) {
    throw new TokenError("bad-claims", "exp before iat");
  }
  if (claims.exp - claims.iat > MAX_LIFETIME_SECONDS) throw new TokenError("lifetime-too-long");
  if (claims.iat > options.now + skew) throw new TokenError("not-yet-valid");
  if (options.now > claims.exp + skew) throw new TokenError("expired");
  const bad = checkShape(claims);
  if (bad) throw new TokenError("bad-claims", bad);
  return claims;
}
