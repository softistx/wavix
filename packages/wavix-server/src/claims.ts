/** Limits on the session a token admits. */
export interface Limits {
  /** Most kbit/s for the whole session, all its tracks together; the relay enforces it. */
  maxKbps?: number;
  /** Longest session in seconds (the relay's default is 2 h). */
  maxSeconds?: number;
}

/** The claims of a Wavix token (ADR 0003, architecture 4.1). */
export interface Claims {
  iss: string;
  sub: string;
  aud: string;
  iat: number;
  exp: number;
  jti: string;
  room: string;
  /** Broadcast paths, relative to the room, the holder may publish. */
  pubs: string[];
  /** Broadcast paths, relative to the room, the holder may subscribe to. */
  subs: string[];
  lim?: Limits;
}

/** A token lives at most this many seconds after `iat`. */
export const MAX_LIFETIME_SECONDS = 60;
/** The JWS `typ` header of every token. */
export const TOKEN_TYPE = "wavix+jwt";

/** The JWS `typ` header of an admin token (ADR 0008). */
export const ADMIN_TOKEN_TYPE = "wavix-admin+jwt";

/** The claims of an admin token: close `sub`'s sessions in `room`. */
export interface AdminClaims {
  iss: string;
  aud: string;
  iat: number;
  exp: number;
  jti: string;
  room: string;
  sub: string;
}

/** The labels the relay counts; the shared fixtures name them. */
export type RefusalReason =
  | "malformed"
  | "bad-header"
  | "unknown-kid"
  | "bad-signature"
  | "wrong-audience"
  | "wrong-issuer"
  | "expired"
  | "not-yet-valid"
  | "lifetime-too-long"
  | "bad-claims";

export class TokenError extends Error {
  readonly reason: RefusalReason;
  constructor(reason: RefusalReason, detail?: string) {
    super(detail ? `${reason} (${detail})` : reason);
    this.name = "TokenError";
    this.reason = reason;
  }
}

/** The path a client dials, and the root of `pubs` and `subs`. */
export function rootPath(claims: Pick<Claims, "iss" | "room">): string {
  return `wavix/${claims.iss}/${claims.room}`;
}
