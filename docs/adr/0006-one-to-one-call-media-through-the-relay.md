# 0006. One-to-one call media through the relay

- Status: accepted (2026-12-08)

## Context

v1 adds calls between two people, audio and video. The usual way is WebRTC:
peers find a direct path with ICE, with STUN and TURN servers to help, and the
media never touches a server when the path exists. Wavix already has a relay,
tokens verified offline (ADR 0003), a WebSocket fallback (ADR 0004) and a
WebCodecs media path in the browser for the voice agent.

## Decision

- Both people connect to the relay and publish their own broadcast
  (`u-<me>`); each subscribes to the other's. The media path is the one the
  voice agent uses: Opus audio and, for video, VP8 or H.264 frames, as
  WebCodecs objects carried over MoQ.
- Authorization is the existing token: `mintCallTokens` grants publish on the
  caller's broadcast and subscribe on the peer's, in the room `c-<callId>`.
- Ringing, accept, decline and hang-up stay in the application. Wavix starts at
  the moment both sides have credentials.
- No peer-to-peer path, no STUN or TURN, no SDP exchange in v1.

## Consequences

- **No NAT traversal.** Each side only needs an outbound connection to the relay
  on UDP 443, or TCP 443 through the WebSocket fallback. There is no ICE to
  debug, no TURN to run, and the same two ports serve every feature.
- **Latency.** The media makes one detour through the relay: about one extra
  network hop each way compared with a direct path. It is small when the relay
  is near both people and noticeable when it is far from one of them.
- **Bandwidth on the relay.** Each call costs the relay the sum of both
  directions, about 2.5 Mbit/s with video both ways (1.2 Mbit/s a picture plus
  voice). The relay's per-session cap must allow it
  (`WAVIX_RELAY_MAX_KBPS`, see architecture 2.3), and the number of concurrent
  video calls is a capacity question for the operator, not for the client.
- **Safari.** Safari stays on the WebSocket path (ADR 0004), so its calls carry
  TCP head-of-line risk: a lost packet delays the frames behind it. Video
  recovers at the next key frame (every 2 s).
- **Recovery.** Without a receiver-to-sender key-frame request, a picture that
  breaks stays broken until the next key frame. Acceptable at a 2 s interval.
- **No end-to-end encryption.** The relay forwards frames it can read, as for
  the voice agent. v3 plans keys exchanged between participants.
- The application keeps a small surface: one endpoint that mints tokens, its
  own signalling, and one hook.

## When to revisit

- Relay egress or CPU for calls becomes the main cost, or calls are mostly
  between people on the same network: add a direct WebRTC path with the relay
  as fallback (roadmap, Next).
- Measured call latency or picture recovery misses its budget: add the
  key-frame request first.
- Calls of more than two people, or end-to-end encryption, change the
  trade-off: the relay's fan-out becomes the point (v2, v3).
- Safari's WebTransport stops stalling long sessions: take it off the WebSocket
  path.
