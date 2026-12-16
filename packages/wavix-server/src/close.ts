import type { Minter } from "./minter";

/** Where the relay answers an application's request to close a participant. */
export const CLOSE_PARTICIPANT_PATH = "/admin/close-participant";

/** The longest the call waits for the relay. */
export const DEFAULT_CLOSE_TIMEOUT_MS = 5_000;

/**
 * Why `closeParticipant` failed. The first group is the relay refusing the
 * admin token (its `wavix_relay_admin_requests_total` labels); the rest is
 * the call itself.
 */
export type CloseParticipantErrorReason =
  | "no-token"
  | "malformed"
  | "bad-header"
  | "unknown-kid"
  | "bad-signature"
  | "wrong-audience"
  | "wrong-issuer"
  | "expired"
  | "not-yet-valid"
  | "lifetime-too-long"
  | "bad-claims"
  | "replayed"
  /** The relay could not be reached, or did not answer in time. */
  | "unreachable"
  /** The relay answered something this client does not understand. */
  | "unexpected-response";

export class CloseParticipantError extends Error {
  readonly reason: CloseParticipantErrorReason;
  /** The HTTP status, when the relay answered. */
  readonly status?: number;
  constructor(reason: CloseParticipantErrorReason, status?: number, detail?: string) {
    super(detail ? `${reason} (${detail})` : reason);
    this.name = "CloseParticipantError";
    this.reason = reason;
    if (status !== undefined) this.status = status;
  }
}

export interface CloseParticipantOptions {
  /** Your application's minter: its key signs the admin token. */
  minter: Pick<Minter, "mintAdmin">;
  /**
   * Where the relay's admin endpoint is reachable from your API, without a
   * path: the relay's ops listener (or a private route to it), e.g.
   * `http://relay.internal:9100`. Not the public WebTransport origin.
   */
  relayUrl: string;
  room: string;
  /** The `sub` your application minted for the participant. */
  participant: string;
  /** Milliseconds to wait for the relay. Default 5000. */
  timeoutMs?: number;
  /** Replaces the global `fetch`; for tests. */
  fetch?: typeof fetch;
}

const REASONS: ReadonlySet<string> = new Set([
  "no-token",
  "malformed",
  "bad-header",
  "unknown-kid",
  "bad-signature",
  "wrong-audience",
  "wrong-issuer",
  "expired",
  "not-yet-valid",
  "lifetime-too-long",
  "bad-claims",
  "replayed",
]);

/**
 * Closes every live session of `participant` in `room` and returns how many
 * it closed (0 when there was none: that is a success, so the call is safe to
 * repeat). The relay posts a `session.closed` event with reason `CLOSED` for
 * each one.
 *
 * Closing stops the sessions the participant has now; it does not stop the
 * participant minting a new token. Stop minting first, then close.
 *
 * @throws {CloseParticipantError} when the relay refuses the token, cannot be
 * reached, or answers something unexpected.
 */
export async function closeParticipant(options: CloseParticipantOptions): Promise<number> {
  const token = await options.minter.mintAdmin({
    room: options.room,
    participant: options.participant,
  });
  const url = `${options.relayUrl.replace(/\/+$/, "")}${CLOSE_PARTICIPANT_PATH}`;
  const send = options.fetch ?? fetch;
  let response: Response;
  try {
    response = await send(url, {
      method: "POST",
      headers: { authorization: `Bearer ${token}` },
      redirect: "error",
      signal: AbortSignal.timeout(options.timeoutMs ?? DEFAULT_CLOSE_TIMEOUT_MS),
    });
  } catch (error) {
    throw new CloseParticipantError(
      "unreachable",
      undefined,
      error instanceof Error ? error.message : String(error),
    );
  }
  let body: unknown;
  try {
    body = await response.json();
  } catch {
    throw new CloseParticipantError("unexpected-response", response.status, "not JSON");
  }
  const record = body as { closed?: unknown; error?: unknown } | null;
  if (response.status === 200 && typeof record?.closed === "number") {
    return record.closed;
  }
  if (response.status === 401 && typeof record?.error === "string" && REASONS.has(record.error)) {
    throw new CloseParticipantError(record.error as CloseParticipantErrorReason, 401);
  }
  throw new CloseParticipantError("unexpected-response", response.status);
}
