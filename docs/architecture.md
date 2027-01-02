# Wavix architecture

Status: plan for v0 (a voice conversation between a browser and a server-side
voice agent). Later milestones are in `roadmap.md`; settled decisions are in
`adr/`.

## 1. Overview

```
 browser                         VPS                                   application
 ┌──────────────┐  WebTransport  ┌─────────────┐   MoQ (QUIC, local)  ┌──────────────┐
 │ wavix-client │◄──UDP 443─────►│ wavix-relay │◄────────────────────►│ wavix-agent  │
 │ mic → Opus   │  (or WSS/TCP   │ fan-out,    │                      │ VAD → STT →  │
 │ Opus → play  │   fallback)    │ no storage  │                      │ brain → TTS  │
 └──────┬───────┘                └─────────────┘                      └──────┬───────┘
        │ asks for a token                                                   │ HTTP + SSE
        ▼                                                                    ▼
 ┌──────────────────────────────────────────────────────────────────────────────────┐
 │ the application's API: wavix-server mints tokens, starts an agent session,       │
 │ and serves the brain port (what the persona says)                                │
 └──────────────────────────────────────────────────────────────────────────────────┘
```

- **wavix-relay** (Rust) accepts sessions, checks the token, and forwards MoQ
  objects between publishers and subscribers. It holds no media.
- **wavix-agent** (Rust) is a MoQ participant like a browser. It listens to the
  user's audio, decides when the user has finished, transcribes, asks the
  application what to answer, speaks it and publishes the audio.
- **@softistx/wavix-client** (browser) captures the mic (with the browser's
  echo cancellation), encodes Opus with WebCodecs, publishes it, and plays the
  agent's audio.
- **@softistx/wavix-server** (Bun, on the app's API) mints tokens and starts an
  agent session; it also exports the brain-port types and a fake brain.
- **@softistx/wavix-react** wraps the client in hooks.

## 2. Wire protocol

### 2.1 Pinned version: moq-lite through `moq-net`

Wavix speaks **moq-lite** (`draft-lcurley-moq-lite`), negotiated by the
`moq-net` Rust crate and its TypeScript twin `@moq/net`, both from the moq-dev
project. The exact crate and package versions are pinned in `Cargo.lock` and
`bun.lock`; the wire version they negotiate (the `moq-lite-xx` identifier,
advertised in `WT-Available-Protocols` / `WT-Protocol` over WebTransport, or as
the ALPN on raw QUIC) is recorded in `wavix-proto` as a constant and checked by
a test, so a dependency bump that changes it fails loudly.

At the time of writing:

- `draft-ietf-moq-transport` is at **revision 23 (2 November 2026)**, after
  revisions 16 to 23 within 2026 alone.
- `draft-lcurley-moq-lite` is at **revision 06 (September 2026)**.
- The `moq-lite` crate is deprecated at 0.17.0 and renamed `moq-net`, which
  "negotiates either the moq-lite protocol or the full IETF moq-transport
  protocol at session setup" and supports moq-transport drafts 14 and later.

**Why moq-lite and not the IETF draft:**

1. The IETF draft changes every two months or so; each revision is a wire
   break between a relay and its clients. moq-lite is a small, deliberately
   stable subset, described by its authors as forward-compatible with
   moq-transport, so a later move to the IETF draft (or to a public MoQ CDN)
   stays open.
2. The relay and the browser client then come from one maintained
   implementation (`moq-net` and `@moq/net`), with the WebSocket fallback built
   in on both sides (section 6).
3. Voice needs only what moq-lite has: announce, subscribe, groups and
   ordered objects with priorities.

See ADR 0001.

### 2.2 Framing of audio

- Codec: **Opus**, 48 kHz mono, 20 ms frames, 16–24 kbit/s, **DTX on**
  (silence costs about one frame every 400 ms), in-band FEC on (both set on the encoder in
  `crates/wavix-agent/src/publish.rs`, with an expected loss of 5 %).
- One Opus frame is one MoQ **object**. A **group** is one talk spurt (the
  publisher starts a new group after a silence or after a barge-in), so a late
  subscriber or a subscriber that skipped ahead starts at a clean boundary.
- Each object carries a small header before the Opus payload: a 32-bit
  sequence and a 48 kHz timestamp (for the jitter buffer and the latency
  probes). The layout is defined once in `wavix-proto` and mirrored in
  `wavix-client`.
- Audio is sent at a higher priority than the `events` track; a subscriber that
  falls more than 200 ms behind drops to the newest group.

### 2.3 Video

Video is optional, one-to-one calls only (the agent pipeline stays audio).

- Codec: **VP8**, or **H.264** (`avc1.42001f`, Annex B) where VP8 cannot be
  encoded. The sender's `VideoEncoder` runs in `realtime` latency mode at most
  1280x720, 24 fps, about 1.2 Mbit/s, and the codec, size and rate are
  published in the `video` entry of the catalog
  (`{ codec, width, height, fps }`). Defined once in `wavix-proto`
  (`catalog.rs`), mirrored in `wavix-client` (`catalog.ts`).
- One encoded frame is one MoQ object with a 9-byte header: a 32-bit sequence,
  a 32-bit timestamp on a **90 kHz** clock, and a flags byte (bit 0 is the
  key-frame flag, the other bits are reserved and ignored). Both ends test it
  against `crates/wavix-proto/fixtures/video-header.json`.
- **One group per GOP.** A key frame closes the open group and opens a new one;
  the sender forces a key frame every 2 s. A subscriber that joins late, or
  whose group lost its first object, skips the delta frames until the next
  group's key frame instead of feeding the decoder a picture it cannot rebuild.
  A delta frame with no open group is dropped.
- Priority: the `video` track is served after `audio` (200) and `events` (100),
  at 50, so a congested link thins the picture before it breaks the voice.
- The receiver drops a frame decoded more than 250 ms after it arrived, and
  jumps to the next key frame when its decoder queue grows past 8 frames.
- Camera off removes `video` from the catalog and closes the group; camera back
  on starts with a key frame. A camera failure never ends an audio call.
- **Sizing.** The relay's per-session cap (`WAVIX_RELAY_MAX_KBPS`, default
  256 kbit/s, sized for audio) closes a session that exceeds it over 5 s. A
  call with video needs about 1.2 Mbit/s for the picture plus the voice, so a
  deployment that offers video sets `WAVIX_RELAY_MAX_KBPS` to 1500 or more (or
  mints tokens with a matching `lim.maxKbps`, which can only lower the
  ceiling). The default is unchanged.
- Browser support: encoding needs WebCodecs `VideoEncoder` (Chromium 94+,
  Firefox 130+, Safari 26+); capture uses `MediaStreamTrackProcessor` where it
  exists, otherwise `requestVideoFrameCallback` on a hidden `<video>`. Only
  Chromium is exercised by the project's own runs.

## 3. Namespaces and tracks

A **room** is one live conversation. Paths:

```
wavix/<app>/<room>/<participant>/<track>
```

- `<app>`: the application's id, fixed per signing key (`app` claim).
- `<room>`: an opaque id the application chooses (for example a conversation
  id hashed by the app; never a person's name).
- `<participant>`: `u-<opaque user id>` for a person, `agent` for the voice
  agent.

Tracks of each participant (broadcast):

| Track     | Content                                                      | Who publishes          |
| --------- | ------------------------------------------------------------ | ---------------------- |
| `catalog` | JSON: the participant's tracks, codec, sample rate, channels | everyone               |
| `audio`   | Opus objects as above                                        | person, agent          |
| `video`   | VP8 / H.264 objects (section 2.3), only while the camera is on | person               |
| `events`  | JSON lines (schema in `wavix-proto`)                         | agent (person: `ping`) |

`events` types for v0: `state` (`listening` / `thinking` / `speaking`),
`speech` (`start` / `end` of the user's speech, with its length in ms and
whether it ended a turn),
`transcript` (`partial` / `final` user text), `reply` (text being spoken, by
sentence), `interrupted` (`groupId`, `playedMs`), `latency` (per-stage
milliseconds of the last turn), `error` (a code, never a provider's text),
`ping` / `pong` (round-trip probes for the echo page). The probes do not feed
client metrics in v0: see section 11.

The agent writes the events of one turn into one MoQ group (a new group starts
at each `speech` start, or after 64 events), because a subscriber that falls
behind skips to the newest group and would lose burst events (partials, reply
sentences) written one group each.

## 4. Tokens

### 4.1 Format and claims

A token is a compact **JWS with `alg: EdDSA` (Ed25519, RFC 8037)**, so any JOSE
library can mint or read it. Header: `{ alg: "EdDSA", typ: "wavix+jwt", kid }`.

| Claim  | Meaning                                                                 |
| ------ | ----------------------------------------------------------------------- |
| `iss`  | the application (`app` id); must match the key's `kid` entry           |
| `sub`  | the participant id (`u-…` or `agent`)                                   |
| `aud`  | the relay's public origin (`https://relay.example`)                     |
| `iat`  | issued at                                                               |
| `exp`  | `iat + ≤ 60 s`; the relay refuses a longer lifetime                     |
| `jti`  | random id (the relay keeps a short replay set for the token's lifetime) |
| `room` | the room                                                                |
| `pubs` | broadcast paths the holder may publish (relative to the room), e.g. `["u-42"]`; `*` is one segment, `**` any run |
| `subs` | broadcast paths the holder may subscribe to, e.g. `["agent"]` |
| `lim`  | optional limits: `maxKbps` (media rate the session may publish, enforced by the relay, lowered by the operator's ceiling), `maxSeconds` (session length, default 7200) |

`pubs` and `subs` name **broadcasts**, not tracks, because the relay authorizes
per broadcast: a broadcast carries `audio`, `catalog` and `events` tracks, so
`u-42` covers all three. The client dials `wavix/<iss>/<room>` and the relay
refuses any other path; the grant is rooted there. The token travels as the
`jwt` query parameter or in the SETUP message. A `jti` is accepted once per
relay: a client that races WebTransport and WebSocket with one token gets one
session, and a WebTransport admitted late would burn the token the WebSocket
needs. `wavix-server` therefore mints **one token per transport** (the same
grant, two `jti`s: `mintForTransports`) and the client never dials two
transports with one token.

The token is checked **once, when the session is set up**; the session then
lives on (expiry ends the right to connect, not a live call). A session that
lasts longer than `lim.maxSeconds` (default 2 h) is closed by the relay.

### 4.2 Key distribution

- The application's API holds the **private key** in a secret file (mode 0600,
  owned by the image's user, rotated by adding a new `kid`). `@softistx/wavix-server`
  reads it; it never travels.
- The relay holds the **public keys** in a read-only JSON file (a JWKS with
  `kty: OKP`, `crv: Ed25519`), mounted by the operator, one entry per
  `kid` and its `app`. It reloads the file on change. Verification is offline:
  the relay makes no network call to check a token.
- Rotation: add the new public key, then switch the minting to the new `kid`,
  then remove the old key after 60 s. Revocation: remove the key (every token of
  that `kid` fails at once).
- The agent receives its own token from the application with each session
  start (section 7.1); it holds no key either.

See ADR 0003.

## 5. Sessions and room flow (v0)

1. The browser asks its app for a voice session (the app's own authenticated
   call). The app mints a user token and an agent token for a fresh room, and
   calls the agent's control endpoint `POST /sessions` (internal network,
   shared bearer secret held in a file) with the agent token, the room, the
   brain URL key and the language.
2. The browser connects to the relay with its token and publishes `u-<id>/audio`;
   it subscribes to `agent`.
3. The agent connects, subscribes to `u-<id>/audio`, publishes `agent/audio` and
   `agent/events`.
4. Either side leaving ends the room; the agent stops after 30 s alone.

### 5.1 Session events

When a key entry of the JWKS names an `events_url` and the relay has an events
key, the relay posts `session.opened` after admitting a session and
`session.closed` when it ends. The post is made from a bounded queue (1024) by
background tasks: `emit` is a `try_send`, so media never waits and a full queue
drops the new event (counted). A task retries a network error, `5xx`, `408` and
`429` up to 10 times with backoff (1 s to 60 s, jittered); other `4xx` are final.
The body is JSON `{type, room, participant, sessionId, at, reason?}`, signed
with the relay's Ed25519 events key: headers `wavix-key-id`, `wavix-timestamp`
and `wavix-signature` (base64url over `"<timestamp>.<body>"`). `participant` is
the token's `sub`. Delivery is at least once and unordered. The relay's end
reasons map to `reason`: bitrate and shutdown to `CLOSED`, an expired, refused
or invalid lease to `DROPPED`, everything else to `LEFT`. See
[the guide](guide/session-events.md) and [ADR 0007](adr/0007-session-events-to-the-application.md).

The application can close a participant's sessions through the ops listener's
`POST /admin/close-participant`, authenticated by a short-lived `wavix-admin+jwt`
signed with its minting key and verified against the same JWKS; each session ends
with the reason `admin` (reported as `CLOSED`). See
[ADR 0008](adr/0008-close-a-participants-sessions.md).

## 6. WebTransport and the WebSocket fallback

- **Primary**: WebTransport (HTTP/3 over QUIC, UDP 443), unreliable-order
  friendly streams per group, no head-of-line blocking across groups.
- **Fallback**: MoQ over a **WebSocket** (`wss://`, TCP 443), multiplexed by the
  moq-dev library, enabled on the relay by its HTTPS web listener. The client
  **races**: it starts WebTransport, then starts the WebSocket after a delay,
  and keeps whichever connects first. Wavix sets the delay to **1.5 s**
  (the library defaults are 500 ms in `@moq/net` and 200 ms in `moq-native`),
  and remembers per relay (origin and path, not the token) when the WebSocket
  won, so the next race starts it at once. Every fallback increments `wavix_client_fallback_total{reason}`
  (kept in the client for now; reporting it through the `events` track is on the roadmap, not in v0).
- **Safari**: Safari ships WebTransport since **26.4 (March 2026)**, but the
  moq-dev client keeps Safari on the WebSocket path because WebKit bugs stall
  long sessions. Wavix follows the library: Safari users get the WebSocket path
  in v0, with its TCP head-of-line cost, and the latency budget below is
  measured for both paths.
- Path: WebTransport reaches the relay directly on UDP 443. The WebSocket goes
  through the host's existing HTTPS reverse proxy on TCP 443, routed by host
  name to the relay's TCP web listener on the internal network.

### 6.1 Browser support

The client needs WebCodecs audio (`AudioEncoder`, `AudioDecoder`, `AudioData`),
`AudioContext` and `getUserMedia`. When one is missing `start()` fails at once
with the code `unsupported-browser`, before the microphone prompt.

| Browser | Capture | Status |
| --- | --- | --- |
| Chromium (Chrome, Edge) | `MediaStreamTrackProcessor` | verified by the e2e run |
| Firefox 130+ | AudioWorklet fallback | expected from the vendor's documentation, not tested here |
| Safari 26+ | AudioWorklet fallback | expected from the vendor's documentation, not tested here |

`MediaStreamTrackProcessor` is Chromium-only. Elsewhere the microphone goes
through an AudioWorklet (a `blob:` module, so a strict CSP needs `script-src
blob:`) that hands 128-sample blocks to a resampler producing 20 ms frames at
48 kHz for the same Opus encoder. The playout context runs at 48 kHz; the
capture context keeps the device rate. Both are created and resumed inside the
user's click.

See ADR 0004.

## 7. The voice-agent pipeline

```
user audio (Opus) ─► decode 16 kHz ─► VAD (Silero) ─► streaming STT ─► end of turn
                                                         │                │
                                       partials → events │                ▼
                                                         │     brain port (HTTP POST, SSE text)
                                                         │                │ deltas
                                                         ▼                ▼
                                                    sentence splitter (first clause early)
                                                                          │
                                                          TTS (Piper fr / Kokoro en) per sentence
                                                                          │
                                         agent audio ◄─ Opus encode 20 ms ◄┘
```

### 7.1 Ports and default models

Every model sits behind a Rust trait, with ONNX Runtime on CPU as the default
backend. A model is an adapter; the pipeline never names one.

| Port           | Default adapter                         | Facts checked (2026-12-06) |
| -------------- | --------------------------------------- | -------------------------- |
| `Vad`          | Silero VAD (ONNX, about 2 MB)           | frame-level, 16 kHz        |
| `SpeechToText` | **Parakeet TDT 0.6B v3** (ONNX export, int8) | 25 European languages, French included; CC BY 4.0; offline model, streamed by chunked inference (NVIDIA ships a chunked-streaming script, not a streaming API) |
| `SpeechToText` (English-only option) | Moonshine streaming models | MIT; speech-to-text languages: English, Spanish, German, Mandarin, Japanese, Korean, Vietnamese, Tagalog, Ukrainian, Arabic — **no French** |
| `TextToSpeech` (French) | **Piper** voices (ONNX, in process) | Piper voices are ONNX models; the default for French |
| `TextToSpeech` (English and others) | **Kokoro-82M v1.0** (ONNX) | languages include French, but **one French voice** (`ff_siwis`, grade B-, under 11 h of training data), hence not the French default |

Consequences for v0, recorded in ADR 0005:

- Parakeet v3 is the default STT because the pilot app needs French; it is
  driven in overlapping chunks (about 1.0 s with 0.5 s of left context) so
  partials appear while the user speaks and only the last chunk is left to
  decode at the end of the turn.
- The TTS adapter is chosen per language: **Piper is the default for French**
  and **Kokoro for English**, both behind the `TextToSpeech` port. Both adapters
  ship in v0; neither is optional.

### 7.2 End of turn

The VAD marks speech start and end per 32 ms window. A turn ends after **200 ms**
of silence following at least 300 ms of speech; the agent then finalizes the
STT. A semantic end-of-turn model is a later improvement (roadmap).

### 7.3 The brain port

`POST <brain URL>` (the URL is operator configuration, keyed by name in the
session start; a session cannot point the agent at an arbitrary URL):

```json
{ "session": "…", "room": "…", "turn": 3, "language": "fr",
  "text": "what the user said", "speaker": "u-ada",
  "interrupted": { "turn": 2, "heardText": "the part of the last reply the user heard" } }
```

Answer: `text/event-stream` with `delta` events (`{ "text": "…" }`), then `done`,
or `error` (`{ "code": "…" }`). A voice session that hears a room and answers by
name also sends `addressed` and, if asked, `context`
([agent's README](../crates/wavix-agent/README.md#voice-sessions-in-a-room)).
The agent aborts the HTTP request on barge-in;
the application stops its run and keeps what was heard. Authentication: a
bearer secret per application, from a file.

### 7.4 Sentence TTS

Text deltas go through a splitter that emits the **first clause early**
(a comma, a dash or 8 words, whichever comes first), then whole sentences.
Each piece is synthesized while the previous one plays; audio is resampled to
48 kHz and encoded into 20 ms Opus frames.

As built: the agent publishes them on the `audio` track of its broadcast, one
MoQ group per reply (a new reply ends the previous group), each object an
8-byte header (sequence, 48 kHz timestamp) plus one Opus packet, sent about
120 ms (`audio_lead`) ahead of real time so the client's jitter buffer fills
without piling up seconds of audio. The first audio of a reply is reported in
the `latency` event: `stt_final`, `brain_first_delta`, `first_clause`,
`tts_first_audio`, `first_frame_sent`, `total` (ms from the end of speech). The
client schedules frames with a pure jitter-buffer scheduler (`Playout`) and
restarts the buffer after an underrun.

A session may ask for a hosted voice instead: its audio is streamed, and the
local voice says any sentence it fails to
([ADR 0010](adr/0010-hosted-natural-voice.md)).

### 7.5 The transcript sink

A session started with `mode: "transcribe"` runs only the first half of the
pipeline, once per speaker: it subscribes to each participant, publishes
nothing, and posts every final text to a sink named at start (operator
configuration, as the brain is). See
[ADR 0009](adr/0009-transcribe-only-sessions.md) and the
[agent's README](../crates/wavix-agent/README.md#transcribe-sessions).

## 8. Barge-in

- The browser keeps echo cancellation on (`getUserMedia` constraints), so the
  agent hears the user, not its own voice.
- While the agent is `speaking`, user speech that lasts **300 ms** (the detector's turn minimum) and yields a
  non-empty STT partial (a cough or a click does not count) is a barge-in.
- The agent then, in this order: stops TTS and drops queued audio; ends the
  current audio group; publishes `interrupted { groupId, playedMs }`; aborts the
  brain request; computes `heardText` from `playedMs` and the per-sentence
  timings; goes to `listening`.
- The client, on `interrupted`, flushes its playout buffer for that group
  at once (it does not wait for the group's end to arrive).
- Target: the agent's voice stops within **150 ms** of the user starting to
  speak (VAD 250 ms window minus overlap, plus one network leg; measured).

As built (v0): the 300 ms count only voiced windows of the VAD, so a cough's
silent tail never adds up. The qualifying event is whichever of the two comes
last, the 300 ms or the first non-empty partial (or a final). The Parakeet
adapter's first partial comes after about half a second of speech, so the
voice stops that long after the user starts, and within one network leg of the
qualifying partial: the 150 ms target is met from qualification, not from the
first sound. `heardText` is cut at a word, in proportion to the time played
within the interrupted sentence. Speech over a reply that is still
`thinking` (nothing spoken yet) is a candidate too: a cough leaves the reply
alone, qualified speech drops it and tells the next request with an empty
`heardText`. The audio group's MoQ sequence is the reply's group id.

## 9. Latency budget (end of user speech → first agent audio heard)

| Stage                                         | Budget (ms) |
| --------------------------------------------- | ----------: |
| Uplink: last frame, network, relay forward    | 40          |
| End-of-turn detection (VAD silence window)    | 200         |
| STT finalization (last chunk only)            | 100         |
| Brain first token (the application's model)   | 250         |
| First clause gathered                         | 40          |
| TTS of the first clause                       | 80          |
| Opus encode and publish                       | 10          |
| Downlink: relay forward, network              | 40          |
| Client jitter buffer and playout start        | 30          |
| **Total (pilot target)**                      | **790**     |
| **Wavix's own budget (total minus the brain)** | **≤ 550**  |

The brain's 250 ms is the application's allowance, not Wavix's: it is reported
separately (`latency` event) so a slow model shows as such. **Wavix's tests gate
its own budget, ≤ 550 ms without the brain** (a fake brain answering at once,
or its time subtracted). The 800 ms total is the pilot app's target. The WebSocket path adds TCP
retransmission risk, not base latency; both paths are measured.

## 10. Bandwidth budget

Per audio direction, Opus at 24 kbit/s with 20 ms frames (50 packets/s) and
about 60 bytes of IP/UDP/QUIC/MoQ overhead per packet: **about 48 kbit/s** while
speaking, about 2 kbit/s in DTX silence. One v0 conversation crosses the
public network on two legs (user up, agent audio down): **under 100 kbit/s per
conversation** at the VPS's edge, about half of it in practice since only one
side speaks at a time. The relay–agent legs stay on the host. A 100 Mbit/s
uplink is therefore never the limit; CPU (the agent's models) is.

## 11. Metrics

Rust services export Prometheus text on their internal TCP port (`/metrics`),
named with the house telemetry conventions; TypeScript packages use
`@softistx/telemetry`.

- Relay: `wavix_relay_sessions{transport}`, `wavix_relay_auth_refused_total{reason}`,
  `wavix_relay_limit_refused_total{reason}`, `wavix_relay_sessions_ended_total{reason}`,
  `wavix_relay_bytes_total{direction}`, `wavix_relay_objects_dropped_total`.
- Relay, also: `wavix_relay_events_total{outcome}` (`delivered`, `retried`,
  `failed`, `dropped`): session events to the application (section 5.1).
- Agent: `wavix_agent_sessions`, `wavix_agent_stage_ms{stage}` (histogram per
  stage of section 9), `wavix_agent_first_audio_ms`, `wavix_agent_barge_in_total`,
  `wavix_agent_brain_errors_total{code}`. The speech-to-text real-time factor
  (`wavix_agent_rtf{model}`) is logged for now, not exported.
- Agent, also: `wavix_agent_stt_dropped_total` (audio dropped when the
  speech-to-text backlog passes 20 s) and `wavix_agent_stt_backlog_max_ms`.
- Transcribe sessions: `wavix_agent_transcribe_sessions`,
  `wavix_agent_segments_posted_total`, `wavix_agent_segments_lost_total` and
  `wavix_agent_speakers_refused_total`.
- Client: `fallback_total{reason}`, `rtt_ms`, `jitter_ms`. **Not implemented in
  v0**: the client does not report them through `events` or ping/pong and the
  agent does not count them; this is on the roadmap.

## 12. Threat model

| Threat | Mitigation |
| ------ | ---------- |
| A stolen token | 60 s lifetime, `aud` bound to one relay, one room, exact paths, `jti` replay set |
| The relay used as an open media relay | only signed tokens connect; per-token kbit/s and duration limits; max sessions per `sub` |
| UDP floods, amplification | QUIC address validation (Retry), connection-rate limit per source address, UDP 443 only |
| A leaked private key | key only in the app's secret file; rotation by `kid`; revocation by removing the public key |
| The agent turned into an SSRF tool | brain URLs are operator configuration, chosen by name; no redirect followed; body caps |
| Eavesdropping | TLS 1.3 on every leg (QUIC, WSS); the relay and agent store no audio; transcripts go only to the endpoints the operator configured, the brain or a transcript sink (E2EE is v3) |
| A malicious model file | models pinned by SHA-256, downloaded over HTTPS, read-only mount |
| Provider or model text in errors | `error` events carry a code only |
| Resource exhaustion on the shared VPS | compose limits; the agent caps concurrent sessions and refuses with `busy` |

## 13. VPS exposure

- **UDP 443 is opened directly** to the relay container. A Cloudflare Tunnel
  carries no UDP, so QUIC cannot ride it, and the relay's DNS record must not be
  proxied by a CDN that does not forward QUIC to the origin.
- The relay **terminates TLS itself**, with a Let's Encrypt certificate for its
  own host name, read from a mounted file and reloaded on change. Since the
  relay owns UDP 443 and not TCP 80, the certificate is obtained by an ACME
  **DNS-01** challenge in a small sidecar (or by the host's existing ACME
  client), never by the relay. The DNS provider's API token is scoped to
  **edit DNS records of that one zone only**, kept in a secret file (mode 0600),
  never in the repository or in a compose file. The token is created when the
  deployment is set up.
- The WebSocket fallback rides the host's existing HTTPS edge (section 6).
- Reference limits (`deploy/compose.yaml`): relay `cpus: "1"`, `memory: 512M`;
  agent `cpus: "2"`, `memory: 2G` (Parakeet int8, Kokoro and Silero loaded
  once, shared by sessions; Piper's French voice too). Healthchecks
  call the binary's `health` subcommand every 30 s.
- **The agent runs on the same VPS** as the relay and the pilot app. When the
  pilot app adopts Wavix, its separate speech-to-text container (2 CPU, 2G) and
  text-to-speech container (1 CPU, 512M) are retired, since the agent runs
  Piper's voices in process. Reserved limits: +3 CPU / 2.5G (relay and agent),
  −3 CPU / 2.5G (the two retired containers), so the VPS ends **no higher than
  before**, and lower in actual use (the old containers idle with their models
  loaded; the agent's work replaces theirs).

## Design choices

1. **French speech synthesis**: Piper is the default for French and Kokoro for
   English, both behind `TextToSpeech` (section 7.1, ADR 0005).
2. **Agent placement**: the agent runs on the same VPS as the relay, at 2 CPU /
   2G; the application's separate speech-to-text (2 CPU / 2G) and
   text-to-speech (1 CPU / 512M) containers are retired when it adopts Wavix,
   so the reserved limits net out to zero (section 13).
3. **Relay certificate**: ACME DNS-01 with a DNS API token scoped to DNS edit on
   the one zone, kept in a secret file, never in the repository or a compose
   file (section 13).
4. **Latency**: the brain's 250 ms is the application's allowance, reported
   separately. Wavix's own budget is 550 ms or less and is what its tests gate;
   800 ms in total is the target for the pilot app (section 9).
5. **Fallback delay**: the WebSocket starts 1.5 s after WebTransport; rationale
   in section 6 and ADR 0004.

## Sources (checked 2026-12-06)

- draft-ietf-moq-transport-23: https://datatracker.ietf.org/doc/draft-ietf-moq-transport/23/
- draft-lcurley-moq-lite-06: https://www.ietf.org/ietf-ftp/internet-drafts/draft-lcurley-moq-lite-06.html
- moq-lite 0.17.0 (deprecated, renamed moq-net): https://docs.rs/crate/moq-lite/latest
- moq-net: https://docs.rs/moq-net
- WebSocket fallback and Safari note: https://doc.moq.dev/concept/layer/web-socket
- `@moq/net` WebSocket options: https://jsr.io/@moq/net/doc/~/Connection.WebSocketOptions
- moq-native fallback delay: https://docs.rs/moq-native/0.16.2/src/moq_native/websocket.rs.html
- Safari 26.4 WebTransport: https://webkit.org/?p=17862 and https://caniuse.com/mdn-api_webtransport
- Parakeet TDT 0.6B v3 model card: https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3
- Parakeet v3 ONNX export: https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx
- Moonshine languages and licences: https://github.com/moonshine-ai/moonshine
- Kokoro voices: https://huggingface.co/hexgrad/Kokoro-82M/blob/main/VOICES.md
- Kokoro ONNX: https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX
