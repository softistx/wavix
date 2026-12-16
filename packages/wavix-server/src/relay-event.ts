/** Why a session closed. */
export type SessionEndReason = "LEFT" | "DROPPED" | "CLOSED";

interface SessionEventBase {
  /** The room of the token, as your application minted it. */
  room: string;
  /** The `sub` of the token: who your application let in. */
  participant: string;
  /** One per admitted session; a reconnection is a new session. */
  sessionId: string;
  /** When it happened, RFC 3339 UTC with milliseconds. */
  at: string;
}

export interface SessionOpened extends SessionEventBase {
  type: "session.opened";
}

export interface SessionClosed extends SessionEventBase {
  type: "session.closed";
  reason: SessionEndReason;
}

/** An event the relay posts to your application. */
export type RelayEvent = SessionOpened | SessionClosed;

/** The relay's public events key: its base64url `x`, or a JWK-like object. */
export type RelayPublicKey = string | { x: string; kid?: string };

export const RELAY_KEY_ID_HEADER = "wavix-key-id";
export const RELAY_TIMESTAMP_HEADER = "wavix-timestamp";
export const RELAY_SIGNATURE_HEADER = "wavix-signature";

/** An event is accepted when its timestamp is this close to now, in seconds. */
export const DEFAULT_TOLERANCE_SECONDS = 300;

export type RelayEventErrorReason =
  | "missing-header"
  | "unknown-key"
  | "bad-signature"
  | "stale-timestamp"
  | "malformed";

export class RelayEventError extends Error {
  readonly reason: RelayEventErrorReason;
  constructor(reason: RelayEventErrorReason, detail?: string) {
    super(detail ? `${reason} (${detail})` : reason);
    this.name = "RelayEventError";
    this.reason = reason;
  }
}

export interface VerifyRelayEventOptions {
  /** Unix seconds; defaults to the clock. */
  now?: number;
  /** Seconds either side of `now` a timestamp may sit. Default 300. */
  toleranceSeconds?: number;
}

type HeaderBag = Headers | Record<string, string | string[] | undefined>;

function header(headers: HeaderBag, name: string): string | undefined {
  if (headers instanceof Headers) return headers.get(name) ?? undefined;
  for (const [key, value] of Object.entries(headers)) {
    if (key.toLowerCase() === name) return Array.isArray(value) ? value[0] : value;
  }
  return undefined;
}

function isEnd(reason: unknown): reason is SessionEndReason {
  return reason === "LEFT" || reason === "DROPPED" || reason === "CLOSED";
}

function parseEvent(body: string): RelayEvent {
  let raw: unknown;
  try {
    raw = JSON.parse(body);
  } catch {
    throw new RelayEventError("malformed", "not JSON");
  }
  const event = raw as Record<string, unknown> | null;
  const text = (key: string) => typeof event?.[key] === "string" && event[key] !== "";
  if (
    !event ||
    !text("room") ||
    !text("participant") ||
    !text("sessionId") ||
    !text("at") ||
    Number.isNaN(Date.parse(event.at as string))
  ) {
    throw new RelayEventError("malformed", "missing field");
  }
  if (event.type === "session.opened") return event as unknown as SessionOpened;
  if (event.type === "session.closed" && isEnd(event.reason)) {
    return event as unknown as SessionClosed;
  }
  throw new RelayEventError("malformed", "unknown type or reason");
}

/**
 * Checks a request the relay posted and returns its event. `body` is the raw
 * request body, exactly as received (never re-serialised JSON).
 *
 * The relay signs `"<wavix-timestamp>.<body>"` with Ed25519 and sends the
 * signature in `wavix-signature` (base64url), its key id in `wavix-key-id`.
 * `publicKey` is the relay's events key; pass an array to accept several
 * during a rotation (a key with a `kid` only signs events naming that `kid`).
 *
 * @throws {RelayEventError} `missing-header`, `unknown-key`, `bad-signature`,
 * `stale-timestamp` (more than `toleranceSeconds` from now) or `malformed`.
 */
export async function verifyRelayEvent(
  body: string | Uint8Array,
  headers: HeaderBag,
  publicKey: RelayPublicKey | readonly RelayPublicKey[],
  options: VerifyRelayEventOptions = {},
): Promise<RelayEvent> {
  const timestampText = header(headers, RELAY_TIMESTAMP_HEADER);
  const signatureText = header(headers, RELAY_SIGNATURE_HEADER);
  if (!timestampText || !signatureText) {
    throw new RelayEventError(
      "missing-header",
      `${RELAY_TIMESTAMP_HEADER}, ${RELAY_SIGNATURE_HEADER}`,
    );
  }
  const kid = header(headers, RELAY_KEY_ID_HEADER);
  const candidates = ((Array.isArray(publicKey) ? publicKey : [publicKey]) as RelayPublicKey[])
    .map((key) => (typeof key === "string" ? { x: key } : key))
    .filter((key) => !("kid" in key && key.kid !== undefined) || key.kid === kid);
  if (candidates.length === 0) throw new RelayEventError("unknown-key", kid);

  const bytes = typeof body === "string" ? new TextEncoder().encode(body) : body;
  const message = new Uint8Array([...new TextEncoder().encode(`${timestampText}.`), ...bytes]);
  const signature = Buffer.from(signatureText, "base64url");
  let valid = false;
  for (const { x } of candidates) {
    try {
      const key = await crypto.subtle.importKey(
        "raw",
        Buffer.from(x, "base64url"),
        { name: "Ed25519" },
        false,
        ["verify"],
      );
      if (await crypto.subtle.verify("Ed25519", key, signature, message)) {
        valid = true;
        break;
      }
    } catch {
      // A key that cannot be imported verifies nothing: try the next one.
    }
  }
  if (!valid) throw new RelayEventError("bad-signature");

  // Only a signed timestamp is looked at.
  const timestamp = Number(timestampText);
  const now = options.now ?? Math.floor(Date.now() / 1000);
  const tolerance = options.toleranceSeconds ?? DEFAULT_TOLERANCE_SECONDS;
  if (!Number.isInteger(timestamp) || Math.abs(now - timestamp) > tolerance) {
    throw new RelayEventError("stale-timestamp", timestampText);
  }
  return parseEvent(typeof body === "string" ? body : new TextDecoder().decode(body));
}
