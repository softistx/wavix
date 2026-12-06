# 0004. Automatic fallback to MoQ over WebSocket

- Status: accepted (2026-12-06)

## Context

Some networks block UDP; some browsers lack a usable WebTransport. Safari ships
WebTransport since 26.4 (March 2026), but the moq-dev client keeps Safari on
its WebSocket path because WebKit bugs stall long sessions.

## Decision

- The client races WebTransport against MoQ over a WebSocket (`wss://`, TCP 443)
  and keeps the first to connect. The WebSocket starts **1.5 s** after
  WebTransport (instead of the library's 500 ms), and at once for a relay where
  it won before.
- Safari uses the WebSocket path in v0, as the library decides.
- Every fallback is counted (`fallback_total{reason}`).
- The WebSocket reaches the relay through the host's HTTPS reverse proxy; QUIC
  reaches it directly on UDP 443.

## Consequences

- Voice works everywhere a WebSocket does, with TCP head-of-line risk on the
  fallback path; the latency budget is measured on both paths.
- The 1.5 s delay trades a slower start on UDP-blocked networks for fewer
  needless WebSocket sessions; the metric tells whether to tune it.
