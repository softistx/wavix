# Troubleshooting

Find the exact text you see, in the order a session meets it: your API mints a
token, the relay admits it, the agent starts, the browser connects, a turn runs.
Every code below is emitted by the code in this repository.

## Quick map

| Where you see it | Codes |
| --- | --- |
| `VoiceSession.error.code` (React) | `get-session-failed`, `mic-denied`, `mic-unavailable`, `unsupported-browser`, `connect-failed`, `agent-timeout`, `connection-lost` |
| `RoomError.code`, `Room.error.code` (React) | `room-full`, `not-publishing`, `closed`; `publish-refused` ([large rooms](#large-rooms)) |
| `wavix_relay_auth_refused_total{reason}` | `no-token`, `malformed`, `bad-header`, `unknown-kid`, `bad-signature`, `wrong-audience`, `wrong-issuer`, `expired`, `not-yet-valid`, `lifetime-too-long`, `bad-claims`, `wrong-room`, `replayed` |
| `wavix_relay_events_total{outcome}`, `verifyRelayEvent` | `delivered`, `retried`, `failed`, `dropped`; `missing-header`, `unknown-key`, `bad-signature`, `stale-timestamp`, `malformed` ([session events](#session-events)) |
| `wavix_relay_admin_requests_total{outcome}`, `CloseParticipantError.reason` | `closed`, the token refusals above and `replayed`; `unreachable`, `unexpected-response` ([closing](#closing-a-participants-sessions)) |
| `wavix_relay_limit_refused_total{reason}` | `rate-limited`, `too-many-sessions`, `relay-full` |
| agent control API, `{ "error": ... }` | `unauthorized`, `invalid-body`, `invalid-field`, `busy`, `relay-unreachable`, `vad-unavailable`, `stt-unavailable`, `unknown-brain`, `unsupported-language`, `no-such-session` |
| `wavix_agent_brain_errors_total{code}` and the `error` event | `brain-unreachable`, `brain-timeout`, `brain-redirect`, `brain-status`, `brain-oversized`, `brain-protocol`, `brain-failed`, `brain-truncated`, plus the code your brain sends |
| the `error` event of a turn | `stt-failed`, `vad-failed`, `tts-failed`, `brain-failed` |

## Token refusals (relay)

The relay admits a connection only with a valid token and counts each refusal
by reason. `verifyToken` raises the same reasons as `TokenError.reason`, except
`no-token`, `wrong-room` and `replayed`, which only the relay can tell.

### `no-token`

The URL carried no `jwt` and no token header. Pass `token` to `Session.connect`
(the React hook does it from `getSession`'s `token`). Against a `--dev` relay
no token is needed.

### `malformed`, `bad-header`

The token is not three dot-separated parts, is too long, or its header is not
`{ "alg": "EdDSA", "typ": "wavix+jwt" }`. Check that you pass the string `mint`
returned, whole, and not a JSON object: `mintForTransports` returns
`{ webtransport, websocket }`, and the client takes that object as `token`.

### `unknown-kid`

The relay's JWKS has no key with the token's `kid`. Add the public key
(`minter.jwks()`) to the file mounted with `--jwks`; the relay reloads it
within 2 s. During a rotation keep the old key for 60 s so tokens minted just
before still verify.

### `bad-signature`

The token was not signed by the key the JWKS lists under that `kid`. The key
file and the JWKS entry come from different keys, or `kid` was reused for a new
key. `createMinter` checks that `d` yields `x`, so a bad key file fails at start.

### `wrong-audience`

`audience` in `createMinter` must equal the relay's own audience (its public
URL, as configured on the relay). A staging token on the production relay lands
here.

### `wrong-issuer`

The token's issuer is its `app`, and the JWKS entry belongs to a different app.
Use the same `app` in `createMinter` as the one the key was registered for.

### `expired`

A token is valid for 60 seconds at most, with 5 s of clock skew allowed. It
expired between minting and connecting, or a server clock is wrong. Mint the
token as late as possible and let the client connect at once. With the React
hook, `getSession` runs after the microphone prompt for this reason; if you
fetch the token earlier and cache it, it dies.

### `not-yet-valid`

The minting server's clock is ahead of the relay's by more than 5 s. Fix the
clock (NTP).

### `lifetime-too-long`

`exp - iat` is over 60 s. `createMinter` refuses `ttlSeconds` above 60
(`ttlSeconds must be an integer from 1 to 60`), so this comes from another
minter.

### `bad-claims`

A claim is missing or malformed (a path in `pubs` or `subs` that is not a valid
path or pattern, a missing `room`, `exp` before `iat`). `verifyToken` throws
`TokenError` with the detail, for example `bad-claims (exp before iat)`.

### `wrong-room`

The token was presented for a path other than `wavix/<app>/<room>`. The `url`
you give the client must end with the same path as the token's room, and
`root` (if you set it) must equal it. A token for `conversation-7` does not
open `conversation-8`.

### `replayed`

A token's `jti` is admitted once. Typical causes: the same token string was
used for a second attempt (a retry or a reconnect: mint a new one each time);
a single string was given where the client races two transports (use
`mintForTransports`, see the WebSocket section below); or the page connected
twice (React StrictMode in development with a hand-rolled effect; the hooks
are safe).

## Session events

### The application receives no events

The relay posts only when the application's key entry in the JWKS has an
`events_url` **and** the relay has an events key (`--events-key`). Without the
key it logs a warning at start and posts nothing. Check
`wavix_relay_events_total{outcome}`: `failed` means the application answered a
final `4xx` or never answered after 10 attempts; `dropped` means the queue was full.

### `bad-signature` or `unknown-key` from `verifyRelayEvent`

You verified with the wrong public key, or read the body as parsed JSON and
re-serialised it. Verify the exact bytes (`await request.text()`), with the
public half of the relay's **events** key (not your minting key). During
rotation pass an array of keys.

### `stale-timestamp`

Your clock and the relay's differ by more than 300 seconds, or a message was
replayed late. Fix the clock, or raise `toleranceSeconds`.

### A session shows as opened after it closed

Delivery is unordered. Keep one record per `sessionId` and let a close win.

## Closing a participant's sessions

`closeParticipant` throws a `CloseParticipantError` whose `reason` says why.
The relay answers `401` with the same reason; it is counted in
`wavix_relay_admin_requests_total{outcome}`.

### `no-token`, `malformed`, `bad-header`

No `Authorization: Bearer` header, a token that is not a compact JWS, or a
header that is not `EdDSA` with `typ` `wavix-admin+jwt`. A session token is not
an admin token: use `closeParticipant` (or `minter.mintAdmin`), not `mint`. A
proxy that strips `Authorization` gives `no-token`.

### `unknown-kid`, `bad-signature`

The key is not in the relay's JWKS, or the signature does not match it. Use the
minter whose key the relay holds (the same `kid` as your session tokens), and
reload the relay's JWKS after a rotation.

### `wrong-audience`, `wrong-issuer`

`audience` of the minter must be the relay's `--audience`, and `app` must be the
`app` of the key in the JWKS (as for session tokens).

### `expired`, `not-yet-valid`, `lifetime-too-long`

The admin token lives 60 seconds and the relay allows 5 seconds of skew: sync
the clock of the machine that calls. A token cannot be reused later; each call
mints a new one.

### `bad-claims`

`room` or `sub` is not a valid id: 1 to 128 printable ASCII characters with no
space, as for session tokens.

### `replayed`

The token's `jti` was already used. Never resend a token: call again, which mints
a new one. Retrying a request your own HTTP layer duplicated gives this on the
copy; the first one succeeded.

### `unreachable`

The relay's ops listener did not answer in time (`timeoutMs`, 5 seconds by
default). `relayUrl` must be the ops listener (`--ops-bind`, default
`127.0.0.1:9100`), reachable from your API; it is not the public address.

### `unexpected-response`

The answer was not the relay's JSON: a proxy error page, a redirect (not
followed), or a relay that predates the endpoint. Check `status` and the URL.

### Closed, but the person is back

Closing ends the running sessions only. Stop minting tokens for that person
first.

### The tab crashes ("Aw, Snap!", Playwright `Target crashed`) right after a close

Upgrade `@softistx/wavix-client` to 0.6.1 or later
([#74](https://github.com/softistx/wavix/issues/74)).

Chromium 160 and 161 can crash the renderer (a null read in the page's main
thread) a fraction of a second after the relay ends a session, with or without a
camera. `WebTransport.getStats()` triggers it: the transport library calls it
every 100 ms while the relay asks for bandwidth probes, and the crash is gone
without it. Chrome 159 does not have the method. The exact Chromium fault is not
known: polling `getStats()` on a bare WebTransport that the server closes does
not crash.

On Chromium the client now hides `getStats` on its own transport, so it sends
the relay no bandwidth estimate, exactly as on Chrome 159. Nothing changes in
other browsers, nor for a WebTransport your application opens itself.

`scripts/e2e-room-close-browser.ts` (`CAMERA=both CLOSES=40`) checks it.

## Relay limits

`wavix_relay_limit_refused_total{reason}`; see the relay README for the flags.

- `rate-limited`: one source address opened more than `--connections-per-minute`
  (60) sessions in a minute. Several users behind one NAT share an address:
  raise the flag.
- `too-many-sessions`: one `sub` holds `--max-sessions-per-sub` (4) live
  sessions already. End the old ones (a tab left open) or raise it.
- `relay-full`: `--max-sessions` (256) reached. Add capacity.

A trusted proxy of `0.0.0.0/0` makes the relay trust every IPv4 peer's
forwarded address, so any client can dodge `rate-limited`; `::/0` does the same
for IPv6 peers only (it does not match an IPv4 peer, so list both to trust
everything, which you should not). The relay logs a warning at start for either;
list only your proxy's address or range. An IPv4-mapped range
(`::ffff:10.0.0.0/104`) is read as the IPv4 range it covers (`10.0.0.0/8`). A
mapped range shorter than `/96` (`::ffff:0.0.0.0/64`, say) cannot be expressed
as IPv4: the relay refuses to start with `... is shorter than /96 and cannot be
mapped to IPv4`. Write the IPv4 range, or a plain IPv6 one.

## Starting the agent (control API)

Your API calls `POST /sessions` on the agent. The answer is `{ "error": "<code>" }`
with a status.

| Status and code | Meaning and fix |
| --- | --- |
| `401 unauthorized` | the bearer is missing or not the one in `--secret-file`. Send `Authorization: Bearer <secret>`. |
| `400 invalid-body` | the body is not the JSON of the control API (it rejects unknown fields). |
| `400 invalid-field` with `"field": "<name>"` | that field is empty, too long or not an identifier; `relay` must be an `https` (or local `moql`) URL on the `--allow-relay` list, without the token. A voice session takes exactly one of `user` (named when neither is sent) and `listen` (named when both are); `address` wants 1 to 4 `names` of 2 to 40 characters and at most 4 words, and `followUpMs` up to 30000; `contextUtterances` is 0 to 20. |
| `400 unknown-brain` | `brain` is not a name the agent was started with (`--brain main=<url>`). |
| `400 unsupported-language` | no voice for `language`; English and French are built in. |
| `400 unknown-sink` | `sink` is not a name the agent was started with (`--sink captions=<url>`). |
| `503 busy` | the agent holds `--max-sessions` (4) sessions already, or, for a transcribe request, `--max-transcribe-sessions` (2). Stop idle ones (`DELETE /sessions/{id}`) or add an agent. |
| `502 relay-unreachable` | the agent could not join the relay (its log line says why: a refused token, a wrong `relay`, TLS). The agent's token is single use: do not reuse one. The agent gives up dialling after `--relay-connect-timeout` seconds (default 3, `WAVIX_AGENT_RELAY_CONNECT_TIMEOUT`, 1 to 30): a relay across a slow link needs a higher value. |
| `503 vad-unavailable`, `503 stt-unavailable` | a model failed to load. Run `scripts/fetch-models.ts` and check `--models-dir`. |
| `404 no-such-session` | `DELETE /sessions/{id}` for a session that already ended. Harmless. `DELETE /sessions/{id}/natural-voice` also answers it for a session with no natural voice. |

A voice session with `address` that never answers: the name must be among the
first 4 words of an utterance, as the speech to text spells it. Give the
spellings it produces as further `names` (up to 4).

A session also ends by itself with the reason `alone` (30 s with nobody in the
room), `link-closed` (the relay dropped) or `vad-failed`.

### A session asked for a natural voice and speaks with the local one

The `voice` event's `reason`, or `GET /sessions/{id}`, says why
([natural voices](../crates/wavix-agent/README.md#natural-voices)).

- `unavailable`: the agent has no `ELEVENLABS_API_KEY`. Set it and restart.
- `refused`: the provider refused the key, the plan, the quota, the voice or the
  model. The agent logs `wavix-agent: the natural voice failed on turn <n>: …`
  with the status. Fix the account or the ids and start a new session.
- `stopped`: your application called `DELETE /sessions/{id}/natural-voice`.
- `natural: true` but some sentences are local: a transient failure (rate limit,
  concurrency limit, `5xx`, unreachable, no audio within 3 s). Check the
  agent's egress to `api.elevenlabs.io:443` and
  `wavix_agent_natural_voice_failures_total`.

## In the browser (React hooks)

`useVoiceSession` sets `state: "error"` and `error: { code, message }` and calls
`onError` once.

### `get-session-failed`

Your `getSession` threw or rejected (a 401 from your API, a network error, the
agent refusing). `error.message` carries its message. It is retried on a
reconnect (called with `{ reconnect: true, previous }`), so it must be
idempotent per conversation.

### `mic-denied`

The user refused the microphone, or the site is not allowed to ask for it
(a page not on https, an embedding frame without `allow="microphone"`). Not
retried. Show how to re-enable it, then call `start()` again from a click.

### `mic-unavailable`

No microphone exists, or capturing or encoding it failed. Not retried. The
message says which: `this browser has no microphone access` (no
`getUserMedia`, often a page not on https), `cannot encode the microphone: the
stream has no audio track` (a device that gave no audio).

### `unsupported-browser`

The browser lacks WebCodecs audio (`AudioEncoder`, `AudioDecoder`, `AudioData`)
or `AudioContext`. Capture works without `MediaStreamTrackProcessor`: where it is
missing (Firefox, Safari) the client falls back to an AudioWorklet, which needs
the page's CSP to allow a `blob:` worklet module (`script-src blob:`). Verified
on Chromium only; Firefox 130+ and Safari 26+ ship the required WebCodecs audio
according to their vendors' documentation and are not tested here. Not retried.
Ask for a current browser; see the browser matrix in
[the architecture](architecture.md#61-browser-support).

### `connect-failed`

`Session.connect` could not reach the relay (`could not reach the relay: ...`).
Check the `url` (https, the relay's name, `/wavix/<app>/<room>` path), the
certificate (a self-signed one needs `certificateFingerprint`, dev only), and
the token refusals above. If WebTransport is blocked see the next section.
This is the browser's side. The agent's own dial to the relay is bounded too
(`--relay-connect-timeout`, 3 s by default): when it runs out the start answers
`502 relay-unreachable` (see "Starting the agent") and the browser never sees
the agent, so it ends in `agent-timeout`.

### `agent-timeout`

`the agent did not join the room`: the agent's broadcast did not appear within
15 s (`agentTimeoutMs`). The agent was not started, refused its token, joined
another room, or `agent` / `root` in the credentials do not match the room it
joined. Check the control API call succeeded and the agent logs.

### `connection-lost`

The connection dropped and the reconnect attempts (default 2, with
`getSession` called again each time) ran out. The relay restarted, the network
changed, or a token was refused on retry. Raise `reconnect.attempts` or show a
retry button that calls `start()`. When the link closes while the connection is
still opening, the message is `the connection dropped while opening` (the
relay closed it, or the network changed between the token and the first
frame): start again.

When the message is `the microphone encoder failed: Input audio buffer is
incompatible with codec parameters` (seen as a call that stays at
`waiting-peer` on both sides, then fails or reconnects, with no bytes through
the relay): the capture track was not 48 kHz mono (audio processing turned
off, a 44.1 kHz or stereo device) and the Chromium path handed it to the Opus
encoder unchanged. `@softistx/wavix-client` 0.3.3 downmixes and resamples it;
upgrade it (and `@softistx/wavix-react` with it).

### `wavix: a VoiceSessionProvider serves one useVoiceSession; give each session its own provider`

**When:** a second `useVoiceSession` mounts below the same `VoiceSessionProvider`.
**Why:** the provider holds one session so `useAudioLevel` knows which to read.
**Fix:** wrap each session in its own provider.

```tsx
import type { ReactElement } from "react";
import { VoiceSessionProvider } from "@softistx/wavix-react";

declare const Call: (props: { id: string }) => ReactElement;

export const Two = () => (
  <>
    <VoiceSessionProvider><Call id="a" /></VoiceSessionProvider>
    <VoiceSessionProvider><Call id="b" /></VoiceSessionProvider>
  </>
);
```

### `agentError`

Not a session failure: the agent's latest turn failed (`stt-failed`,
`tts-failed`, `brain-failed`, or a code from your brain) and the session goes
on. Listen with `onEvent` or read `voice.agentError`.

## The brain endpoint

The agent counts each failure in `wavix_agent_brain_errors_total{code}` and
publishes it as the turn's `error` event, and the user hears nothing for that
turn.

- `brain-unreachable`: connection refused or DNS. Check the `--brain` URL from
  the agent's network.
- `brain-timeout`: no first event within the deadline. Stream the first delta
  early; do not wait for the whole answer.
- `brain-redirect`: the brain answered 3xx. Redirects are refused; give the
  final URL.
- `brain-status`: a non-2xx answer (401 for a bearer mismatch: set
  `--brain-secret <name>=<file>` to the secret your endpoint checks).
- `brain-oversized`: an answer past the size cap.
- `brain-protocol`: the stream is not `text/event-stream` events `delta`,
  `done`, `error` with JSON data (`sseFrame` writes them).
- `brain-failed`: your brain sent `event: error` with a code that is not a plain
  identifier (letters, digits, `-`, `_`); the agent replaces it.
- `brain-truncated`: the stream ended with neither `done` nor `error`. Always
  finish with `done`.
- Any plain identifier your brain sends with `event: error` is passed through
  as is in the turn's `error` event; the metric groups codes it does not know
  under `other`.

## The transcript sink

- Nothing arrives: the token of a transcribe session needs `subs` covering the
  speakers (`["*"]` for `listen: "all"`; `*` matches a whole broadcast name, so
  `u-*` matches nothing), `listen` must name ids that are in the room, and a
  segment is sent only once the speaker pauses.
- `a sink with a bearer must be https, on loopback, or listed in
  --sink-plaintext-host / WAVIX_AGENT_SINK_PLAINTEXT_HOSTS`: the agent does not
  start rather than send the bearer in clear text. Use `https`, or list the host
  if it is on your own network.
- ``--sink-secret names `x`, which is not a --sink``: the secret's name matches no
  sink.
- `sink x is configured twice`: two `--sink` entries share a name.
- `wavix_agent_segments_lost_total` grows: the sink answered a non-retried
  status (401 for a bearer mismatch: set `--sink-secret <name>=<file>`; a 3xx,
  redirects are refused), stayed down through the retries, or answered so
  slowly that the queue filled. The agent's log names the session and the segment number, never the text.
  A failed transcription, and what a stopping session could not post in time,
  count there too.
- `wavix_agent_speakers_refused_total` grows: more than 16 people in one
  session. The ones over the limit are heard as others leave.
- A segment appears twice: a post was retried after your endpoint had stored
  it. Store once per `(session, segment)`.

## WebSocket fallback

The browser races WebTransport (UDP 443) against MoQ over WebSocket (TCP) and
keeps the first. The WebSocket starts 1.5 s after WebTransport, or at once on a
relay where it won before. `voice.transport` (or `session.transport` in the
client) says which won, and `fallbackReason` why:

- `unsupported`: the browser has no WebTransport. Not a fault.
- `slow`: WebTransport had not connected in time: UDP is blocked or slow
  (a corporate network). The call works, with a slightly higher delay.
- `remembered`: the WebSocket won last time for this relay, so it went first.

If neither connects (`connect-failed`):

- Behind your proxy or tunnel, forward `wss://` on TCP 443 to the relay's HTTP
  listener (`--web-bind`); the relay serves the WebSocket on it and checks the
  same token on the `jwt` query parameter.
- Give the client both tokens (`mintForTransports`). A single string feeds one
  transport only, and the fallback is off for it. If WebTransport is admitted late
  with the same token the WebSocket needs, the second attempt is refused
  `replayed`.
- A proxy that strips the query string drops `jwt` (`no-token`): let it through.
- Track fallback rates with `onTransport` in `Session.connect`.

## Minting and key file (your API)

- `wavix key file <path> cannot be read`: the file is missing or unreadable by
  the API's user.
- `wavix key file <path> must not be readable by group or others (mode 0600)`:
  `chmod 600` it.
- `EEXIST` from `generateKeyFile`: the file exists and is never overwritten;
  delete it deliberately or pick another path.
- `wavix key file <path> is not JSON`, `... is not an Ed25519 JWK with 32-byte d
  and x`, `... x does not match d`: the file is damaged or the wrong key.
  `generateKeyFile(path)` writes a new one.
- `ttlSeconds must be an integer from 1 to 60`: pass a whole number of seconds,
  60 at most.
- `kid, app and audience are required`: `createMinter` needs all three.
- `cannot mint a user token: "agent" is the agent's id`: `mintForTransports`
  refuses `sub: "agent"`. Give users their own id (`u-${user.id}`); the agent's
  own token is made with `mint({ sub: "agent", ... })`.
- `cannot mint a token: invalid <field>`: `sub`, `room` or a path in `pubs` /
  `subs` is not valid (paths are `/`-separated segments, `*` is one segment, a
  last `**` any run).

## No sound, or sound cuts

### Nothing is heard, or the meter stays flat

- The page must have had a user gesture before `start()`; start from a click.
- The agent started without `--models-dir` answers in text only (no audio
  content): check its log at start-up.
- `RemoteAudio.stats()` tells what reached the speaker: `received`, `played`,
  `dropped` (the jitter buffer was too deep), `underruns` (it ran dry). Many
  underruns point to a network that cannot keep up; raise `jitterMs`.
- A meter that stays at 0: the track is muted (`voice.muted`), the wrong input
  device is chosen, or the level is below the meter's floor (about -48 dBFS).

### Words missing from a long utterance (`wavix_agent_stt_dropped_total` grows)

The speech-to-text model fell more than 20 s behind real time (an overloaded
machine, or a model too slow for the load), so the agent dropped audio. It never
leaves a silent hole in the middle of a sentence: at the first drop it ends the
current utterance with what the model has (a forced final transcript), and the
rest of that speech is not transcribed. A turn the VAD cancelled has its queued
audio skipped, not decoded. Fix the load: fewer sessions per agent, or a faster
machine; `wavix_agent_stt_backlog_max_ms` shows how close to the limit it runs.

## Large rooms

### `room-full`

`setSubscriptions` or `subscribe` was asked for more broadcasts than
`maxSubscriptions` (64 by default). Every subscription is a stream of media in
the browser. Subscribe only to the speakers and a page of tiles; raise
`maxSubscriptions` only after measuring the device.

### `not-publishing`

`startPublishing` was called on a `RoomCall` joined without `me`. Pass `me`
(your own `u-<id>` name, `tokens.self`) when you join.

### `publish-refused`

The client tried to publish and could not: the credentials carry no `self`
(your API minted a listen-only token, `publish` was false), or a connection that
was listen-only was asked to publish. In `useRoom`, `getCredentials` receives
`publish: true` for that attempt: mint with `publish: true` there, after your
own check that the person may speak. The room keeps listening and `publishError`
holds the reason.

### `screen-denied`

The browser's screen picker was cancelled or refused (permission denied, or the
person closed the dialog). Nothing was published; the room goes on, and
`screenError` holds the code. The picker must open inside a click: call
`startScreenShare` from the button's handler, not after an `await`.

### `screen-unavailable`, or "does not support screen capture"

`getDisplayMedia` failed for another reason, or the browser lacks it or WebCodecs
(`VideoEncoder`, `MediaStreamTrackProcessor`): use a recent Chromium-based
browser. Mobile browsers mostly cannot share a screen.

### `publish-refused` on a screen share

The credentials carry no `screen` id: your API did not mint with `screen: true`.
In `useRoom`, `getCredentials` receives `screen: true` for that attempt; pass
`screen: canShare` to `mintRoomTokens` after your own check. A user id ending in
`-screen` is refused by `mintRoomTokens`.

In `useCall`, credentials without `screen` set `screenError` to
`screen-unavailable` ("the credentials carry no `screen`"): mint with
`mintCallTokens(minter, { ..., screen: true })` and return
`screen: tokens.screenSelf`. If this side shares but the other sees nothing, the
other person's tokens were minted without `screen: true`.

### A listener hears nothing from a speaker

The speaker's `u-<id>` is missing from the listener's `subs` (a token minted with
`listen` ids that leave them out) or from `setSubscriptions`. A subscription to a
broadcast that has not started waits silently until it does. Against a
production relay a big class can also hit `rate-limited` (60 connections a
minute per address) or `relay-full` (256 sessions): see
[large rooms](guide/large-rooms.md#raise-the-relays-limits-first).
