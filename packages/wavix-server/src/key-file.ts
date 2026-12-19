import { readFile, stat, writeFile } from "node:fs/promises";

const KEY_BYTES = 32;

/** The private key file: a JWK `{ kty: "OKP", crv: "Ed25519", d, x }`. */
export interface PrivateJwk {
  kty: "OKP";
  crv: "Ed25519";
  d: string;
  x: string;
}

export interface LoadedKey {
  privateKey: CryptoKey;
  /** Base64url public key, for the relay's JWKS. */
  x: string;
}

function b64urlLength(value: unknown): number {
  return typeof value === "string" && /^[A-Za-z0-9_-]+$/.test(value)
    ? Buffer.from(value, "base64url").length
    : -1;
}

/** Reads a key file and checks it: mode, shape, and that `d` really yields `x`. */
export async function loadKeyFile(path: string): Promise<LoadedKey> {
  const info = await stat(path).catch(() => {
    throw new Error(`wavix key file ${path} cannot be read`);
  });
  if (process.platform !== "win32" && (info.mode & 0o077) !== 0) {
    throw new Error(`wavix key file ${path} must not be readable by group or others (mode 0600)`);
  }
  let jwk: Partial<PrivateJwk>;
  try {
    jwk = JSON.parse(await readFile(path, "utf8"));
  } catch {
    throw new Error(`wavix key file ${path} is not JSON`);
  }
  if (
    jwk.kty !== "OKP" ||
    jwk.crv !== "Ed25519" ||
    b64urlLength(jwk.d) !== KEY_BYTES ||
    b64urlLength(jwk.x) !== KEY_BYTES
  ) {
    throw new Error(`wavix key file ${path} is not an Ed25519 JWK with 32-byte d and x`);
  }
  const { d, x } = jwk as PrivateJwk;
  // Newer runtimes reject a mismatched pair at import; older ones only at the probe below.
  const privateKey = await crypto.subtle
    .importKey("jwk", { kty: "OKP", crv: "Ed25519", d, x }, { name: "Ed25519" }, false, ["sign"])
    .catch(() => {
      throw new Error(`wavix key file ${path}: x does not match d`);
    });
  // A mismatched x would publish a JWKS that rejects every token: catch it now.
  const probe = new TextEncoder().encode("wavix");
  const signature = await crypto.subtle.sign("Ed25519", privateKey, probe);
  const publicKey = await crypto.subtle.importKey(
    "raw",
    Buffer.from(x, "base64url"),
    { name: "Ed25519" },
    false,
    ["verify"],
  );
  if (!(await crypto.subtle.verify("Ed25519", publicKey, signature, probe))) {
    throw new Error(`wavix key file ${path}: x does not match d`);
  }
  return { privateKey, x };
}

/** Writes a new key file (mode 0600, never over an existing file) and returns its public half. For setup scripts and tests. */
export async function generateKeyFile(path: string): Promise<{ x: string }> {
  const pair = await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
  const jwk = (await crypto.subtle.exportKey("jwk", pair.privateKey)) as JsonWebKey;
  // "wx" refuses to overwrite an existing key; the mode is set at creation, never widened.
  await writeFile(path, JSON.stringify({ kty: "OKP", crv: "Ed25519", d: jwk.d, x: jwk.x }), {
    mode: 0o600,
    flag: "wx",
  });
  return { x: jwk.x as string };
}
