# 0007. Session events to the application

- Status: accepted (2026-12-16)

## Context

Rooms for classes need presence: the application must know who is in a room
and when someone leaves. The relay is the only component that sees a session
open and close. Until now the application learned nothing from it, and an
invariant said the relay never calls the application.

That invariant protected two things: the relay needs nothing from the
application to carry media (it verifies tokens offline, ADR 0003), and the
application cannot slow the relay down. Presence needs neither to be given up.

## Decision

- The relay posts **outbound events only**: `session.opened` when it admits a
  session and `session.closed` (with `LEFT`, `DROPPED` or `CLOSED`) when it
  ends. It reads nothing from the application's answer except its status.
- **Off the hot path.** Events go into a bounded queue (1024) with `try_send`.
  A full queue drops the new event and counts it. Delivery happens in
  background tasks, 16 at a time, with 10 attempts, exponential backoff from 1 s
  to 60 s with jitter, a 5 s timeout and no redirect. Media never waits.
- **At least once, unordered.** The receiver dedupes by `sessionId` and `type`.
- **Opt-in.** The URL is `events_url` on the application's JWKS key entry (per
  application, captured at admission so a reload does not misroute a running
  session). Without it, nothing is posted. The relay needs its own Ed25519 key
  (`--events-key`) to sign.
- **A simple scheme**: headers `wavix-key-id`, `wavix-timestamp`,
  `wavix-signature`; the signature is Ed25519 over `"<timestamp>.<raw body>"`.
  `verifyRelayEvent` in `@softistx/wavix-server` checks it. Chosen over a JWS
  body because the receiver needs the raw JSON anyway and the string to sign is
  trivial to reproduce in any language.
- **`participant` is the token's `sub`**: the identity the application minted,
  present for every session, which a published broadcast is not (it may be
  several or none).
- The relay's events key signs; the application's minting key never reaches the
  relay (the "no private key in the relay" invariant stands: the events key
  can only forge events, never a token).

The AGENTS.md invariant becomes: the relay never stores media, and sends the
application nothing but these signed events, off the hot path.

## Consequences

- The relay now makes outbound HTTP requests. The operator allows them from the
  relay's host, and the application's endpoint is exposed to the relay's
  address; the signature, not the network, authenticates the sender.
- `LEFT` cannot be told apart from a lost network. An application that needs the
  difference has its client say goodbye to its own API first.
- Events may be lost: a full queue, an application down for longer than the
  retries, a process that exits before the queue drains. Presence is a hint to
  reconcile, not a ledger. An application that needs more reads its own records
  of the room.
- Closing a session from the application (`CLOSED` by request) is not part of
  this decision; it needs an inbound path and has its own ADR
  ([0008](0008-close-a-participants-sessions.md)), which amends the invariant
  above.

## When to revisit

- Applications need exact presence: add a periodic roll call or a pull endpoint
  on the ops listener.
- The queue drops events in practice: persist it, or raise the bound.
