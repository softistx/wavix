import {
  ADMIN_TOKEN_TYPE,
  type AdminClaims,
  type Claims,
  type Limits,
  MAX_LIFETIME_SECONDS,
  TOKEN_TYPE,
} from "./claims";
import { loadKeyFile } from "./key-file";
import { checkAdminShape, checkShape } from "./paths";

export interface MinterOptions {
  /** Path of the private key file (JWK, mode 0600). */
  keyFile: string;
  /** Key id; the relay's JWKS holds the matching public key under it. */
  kid: string;
  /** The application id (the `iss` claim); the JWKS entry names it as `app`. */
  app: string;
  /** The relay's public origin, e.g. `https://relay.example`. */
  audience: string;
  /** Token lifetime in seconds, 1 to 60 (default 60). */
  ttlSeconds?: number;
  /** Unix seconds; replaced in tests and fixtures. */
  now?: () => number;
}

export interface MintInput {
  /** The participant id (`u-...` or `agent`). */
  sub: string;
  room: string;
  pubs: string[];
  subs: string[];
  lim?: Limits;
}

/** What an admin token asks the relay to do. */
export interface AdminInput {
  room: string;
  /** The `sub` your application minted for the participant. */
  participant: string;
}

/** One entry of the relay's JWKS file. */
export interface PublicJwk {
  kty: "OKP";
  crv: "Ed25519";
  x: string;
  kid: string;
  app: string;
}

/**
 * One token per transport, same grant, two `jti`s. The relay admits each `jti`
 * once, so a client racing WebTransport and a WebSocket must never present one
 * token to both: a WebTransport session admitted late would burn the token the
 * WebSocket then needs.
 */
export interface TransportTokens {
  webtransport: string;
  websocket: string;
}

export interface Minter {
  mint(input: MintInput): Promise<string>;
  /**
   * Two tokens for the same grant, for a client that races its transports.
   * This is the user's call, and the only one that refuses `sub: "agent"` (the
   * id the agent's own token carries): it never hands a user token that could
   * publish as the agent. `mint` does not refuse it, since it is how the
   * agent's own token is made, so never pass a user-supplied `sub` to `mint`.
   */
  mintForTransports(input: MintInput): Promise<TransportTokens>;
  /**
   * A short-lived token (typ `wavix-admin+jwt`, same key and `kid`) that asks
   * the relay to close `participant`'s sessions in `room`. One `jti` per call:
   * the relay accepts each once. Send it with `closeParticipant`.
   */
  mintAdmin(input: AdminInput): Promise<string>;
  /** The public key to mount in the relay's JWKS. */
  publicJwk(): PublicJwk;
  /** The ready-made JWKS document for this one key. */
  jwks(): { keys: PublicJwk[] };
}

const AGENT_ID = "agent";

function encode(value: unknown): string {
  return Buffer.from(JSON.stringify(value)).toString("base64url");
}

/** Reads and checks the key file now, so a bad deployment fails at start. */
export async function createMinter(options: MinterOptions): Promise<Minter> {
  const ttl = options.ttlSeconds ?? MAX_LIFETIME_SECONDS;
  if (!Number.isInteger(ttl) || ttl < 1 || ttl > MAX_LIFETIME_SECONDS) {
    throw new Error(`ttlSeconds must be an integer from 1 to ${MAX_LIFETIME_SECONDS}`);
  }
  if (!options.kid || !options.app || !options.audience) {
    throw new Error("kid, app and audience are required");
  }
  const { privateKey, x } = await loadKeyFile(options.keyFile);
  const clock = options.now ?? (() => Math.floor(Date.now() / 1000));
  const publicJwk: PublicJwk = {
    kty: "OKP",
    crv: "Ed25519",
    x,
    kid: options.kid,
    app: options.app,
  };

  async function sign(typ: string, claims: object): Promise<string> {
    const header = encode({ alg: "EdDSA", typ, kid: options.kid });
    const signingInput = `${header}.${encode(claims)}`;
    const signature = await crypto.subtle.sign(
      "Ed25519",
      privateKey,
      new TextEncoder().encode(signingInput),
    );
    return `${signingInput}.${Buffer.from(signature).toString("base64url")}`;
  }

  async function mint(input: MintInput): Promise<string> {
    const iat = clock();
    const claims: Claims = {
      iss: options.app,
      sub: input.sub,
      aud: options.audience,
      iat,
      exp: iat + ttl,
      jti: crypto.randomUUID(),
      room: input.room,
      pubs: input.pubs,
      subs: input.subs,
      ...(input.lim ? { lim: input.lim } : {}),
    };
    const bad = checkShape(claims);
    if (bad) throw new Error(`cannot mint a token: invalid ${bad}`);
    return sign(TOKEN_TYPE, claims);
  }

  return {
    mint,
    async mintAdmin(input) {
      const iat = clock();
      const claims: AdminClaims = {
        iss: options.app,
        aud: options.audience,
        iat,
        exp: iat + ttl,
        jti: crypto.randomUUID(),
        room: input.room,
        sub: input.participant,
      };
      const bad = checkAdminShape(claims);
      if (bad) throw new Error(`cannot mint an admin token: invalid ${bad}`);
      return sign(ADMIN_TOKEN_TYPE, claims);
    },
    async mintForTransports(input) {
      if (input.sub === AGENT_ID) {
        throw new Error(`cannot mint a user token: "${AGENT_ID}" is the agent's id`);
      }
      const [webtransport, websocket] = await Promise.all([mint(input), mint(input)]);
      return { webtransport, websocket };
    },
    publicJwk: () => ({ ...publicJwk }),
    jwks: () => ({ keys: [{ ...publicJwk }] }),
  };
}
