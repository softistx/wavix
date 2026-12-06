# 0001. Transport: Media over QUIC (moq-lite) over WebTransport, Opus via WebCodecs

- Status: accepted (2026-12-06)

## Context

Wavix carries live voice between browsers, a server-side agent and, later,
several people. The options were WebRTC (an SFU), a WebSocket with raw audio,
or Media over QUIC (MoQ) on WebTransport. MoQ has two wire dialects:
the IETF `draft-ietf-moq-transport` (revision 23, 2 November 2026, with eight
revisions in 2026) and `draft-lcurley-moq-lite` (revision 06, September 2026),
which the `moq-net` crate and the `@moq/net` package negotiate.

## Decision

- Media over QUIC, **moq-lite dialect**, through `moq-net` (Rust, relay and
  agent) and `@moq/net` (browser), versions pinned in the lock files; the
  negotiated wire identifier is a constant in `wavix-proto`, checked by a test.
- Audio: Opus 48 kHz mono, 20 ms frames, 16–24 kbit/s, DTX and FEC on, encoded
  and decoded in the browser by WebCodecs.
- One object per Opus frame; one group per talk spurt.
- WebRTC is kept only for 1:1 person-to-person calls in v1 (peer to peer).

## Consequences

- One relay serves fan-out for every later milestone (groups, video with SVC)
  without an SFU.
- The IETF draft's churn does not reach Wavix; moq-lite is a forward-compatible
  subset, so moving to the IETF dialect later is a negotiation change.
- Wavix depends on the moq-dev project's cadence; a bump that changes the wire
  identifier is a deliberate PR.
