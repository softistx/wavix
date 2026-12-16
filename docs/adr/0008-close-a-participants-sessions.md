# 0008. Close a participant's sessions from the application

- Status: accepted (2026-12-16)
- Amends: [0007](0007-session-events-to-the-application.md), whose note that
  closing from the application "gets its own ADR" this is.

## Context

A class needs the teacher's application to remove someone from a room: a
student leaves the class, is excluded, or a seat is revoked. A token cannot be
recalled (it is verified offline, ADR 0003), so the only way to end a session
that is running is to tell the relay. The relay has no inbound call from the
application until now, and ADR 0007's invariant said it sends the application
nothing but signed events.

The relay already holds the application's public keys (its JWKS). The
application already holds the matching private key. No new secret should be
introduced on either side.

## Decision

- **An admin endpoint on the relay's ops listener**:
  `POST /admin/close-participant`, `Authorization: Bearer <jws>`. It closes
  every live session of one participant in one room, for the calling
  application only, and answers `200 {"closed": n}`. No session is a success
  with `n = 0` (idempotent).
- **The caller proves itself with a short-lived signed token**, not a shared
  secret: an EdDSA compact JWS signed with the application's existing minting
  key (same `kid`), verified offline against the relay's JWKS exactly as session
  tokens are. Its header `typ` is `wavix-admin+jwt`, so a session token is never
  accepted as an admin token and the reverse. Claims: `iss` (the application,
  which must be the key's `app`), `aud` (the relay's audience, as for session
  tokens), `iat`, `exp` (at most 60 s after `iat`, 5 s clock skew), `jti`,
  `room` and `sub` (the participant). The `jti` is burnt in a replay set of its
  own, so a captured request cannot be replayed within its lifetime.
- **Scoped by construction**: the sessions to close are those admitted with the
  token's `iss`, `room` and `sub`. An application cannot close another
  application's sessions, because the issuer comes from the verified key.
- **The close is a revoke, reported as usual**: each session ends with the
  reason `admin`, which the relay maps to `CLOSED` in the `session.closed`
  event (ADR 0007) and counts in `wavix_relay_sessions_ended_total{reason="admin"}`.
  Every call is counted in `wavix_relay_admin_requests_total{outcome}`.
- **Refusals are `401 {"error": reason}`** with the reasons token refusals
  already use (`no-token`, `malformed`, `bad-header`, `unknown-kid`,
  `bad-signature`, `wrong-audience`, `wrong-issuer`, `expired`, `not-yet-valid`,
  `lifetime-too-long`, `bad-claims`) plus `replayed`.
- **Client**: `@softistx/wavix-server` gets `minter.mintAdmin` and
  `closeParticipant(...)`, which returns the number closed and throws a typed
  `CloseParticipantError`.

The AGENTS.md invariant becomes: the relay never stores media; it sends the
application nothing but signed session events, and takes nothing from it but a
signed request to close a participant's sessions, off the media path.

## Consequences

- The relay's ops listener now accepts a request that changes state. It stays
  plain HTTP, meant for an internal network: the operator routes it to the
  application (a private network, or a proxy that terminates TLS), and the
  signature, not the network, authenticates the caller. A holder of the
  application's private key could already mint any session, so this widens
  nothing.
- Closing does not stop the participant from minting or using a new token. An
  application stops issuing tokens to the person first, then closes.
- The call is synchronous but cheap: it signals each session's task and returns
  the number signalled, without waiting for the sessions to finish.
- No new secret, key or configuration option.

## Alternatives considered

- **A shared bearer secret**: a new secret to provision and rotate on both
  sides, and a second authentication scheme. Rejected.
- **mTLS between the application and the relay**: heavier operations for a
  deployment that already has signing keys. Rejected.
- **Reply to the session event with an order to close**: the relay reads
  nothing from the application's answer (ADR 0007), and an event is not a
  command. Rejected.
- **Short tokens, so no close is needed**: a class lasts an hour; revoking
  within seconds is the point. Rejected as the only mechanism.

## When to revisit

- A need to close by `sessionId`, or a whole room at once.
- A relay deployment where the ops listener cannot be reached by the
  application, which would call for a public, TLS-terminated admin listener.
