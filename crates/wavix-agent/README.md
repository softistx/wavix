# wavix-agent

The Wavix voice agent. It joins a room, decodes the user's Opus audio to
16 kHz, finds the turns (VAD), transcribes them, asks the application's brain
what to say, and speaks the answer sentence by sentence: the text is split
(first clause early), each piece is synthesized, resampled to 48 kHz, encoded
as 20 ms Opus frames and published on the `agent/audio` track, with the
`state`, `speech`, `transcript`, `reply` and `latency` events on
`agent/events`.

It can also join a room only to take it down: a
[transcribe session](#transcribe-sessions) listens to every speaker, says
nothing, and posts each utterance to your application.

## Run

```sh
scripts/fetch-models.ts                       # Silero, Parakeet, Piper and Kokoro into ./models
head -c 32 /dev/urandom | base64 > secret     # the control bearer secret (keep it private)
wavix-agent --secret-file secret --allow-relay relay.example.com:443 --models-dir models
```

Flags and the environment variables that stand for them (a flag wins):

| Flag | Environment variable | Meaning |
|---|---|---|
| `--secret-file` | `WAVIX_AGENT_SECRET_FILE` | the control bearer secret (required) |
| `--listen` | `WAVIX_AGENT_LISTEN` | control and `/metrics` address (default `127.0.0.1:7451`) |
| `--max-sessions` | `WAVIX_AGENT_MAX_SESSIONS` | concurrent sessions (default 4) |
| `--allow-relay` (repeatable) | `WAVIX_AGENT_ALLOW_RELAY` (comma separated) | the relays a request may name (at least one) |
| `--brain <name>=<url>` (repeatable) | `WAVIX_AGENT_BRAINS` (comma separated) | the application's brain endpoints |
| `--brain-secret <name>=<file>` (repeatable) | `WAVIX_AGENT_BRAIN_SECRETS` (comma separated) | the bearer secret file of a brain |
| `--brain-plaintext-host <host>` (repeatable) | `WAVIX_AGENT_BRAIN_PLAINTEXT_HOSTS` (comma separated) | host names allowed to receive a brain bearer over plain `http`, besides loopback. Use it when the agent and the app's API share a private container network (`main=http://<api-service>:<port>/...`). Domain names only: an IP literal is ignored |
| `--sink <name>=<url>` (repeatable) | `WAVIX_AGENT_SINKS` (comma separated) | the endpoints transcribe sessions post to |
| `--sink-secret <name>=<file>` (repeatable) | `WAVIX_AGENT_SINK_SECRETS` (comma separated) | the bearer secret file of a sink |
| `--sink-plaintext-host <host>` (repeatable) | `WAVIX_AGENT_SINK_PLAINTEXT_HOSTS` (comma separated) | as `--brain-plaintext-host`, for a sink bearer; the two lists are separate |
| `--max-transcribe-sessions` | `WAVIX_AGENT_MAX_TRANSCRIBE_SESSIONS` | concurrent transcribe sessions (default 2), apart from `--max-sessions` |
| `--models-dir` | `WAVIX_AGENT_MODELS_DIR` | the fetched models; without it the agent falls back to a loudness gate and answers in text only (no `audio` track content) |
| `--espeak-ng` | `WAVIX_AGENT_ESPEAK_NG` | the phonemizer program (default `espeak-ng` on the PATH) |
| `--relay-connect-timeout` | `WAVIX_AGENT_RELAY_CONNECT_TIMEOUT` | seconds the agent waits to join the relay before answering `502 relay-unreachable` (default 3, 1 to 30) |
| `--insecure-tls`, `--anonymous` | none | local `wavix-relay --dev` only |
| none | `ELEVENLABS_API_KEY` | the key for [natural voices](#natural-voices); unset or empty, every session speaks with the local voice |

## Voices and phonemization

The voice of a session follows its `language`: French is **Piper**
`fr_FR-siwis-medium` (22.05 kHz), English is **Kokoro-82M v1.0** int8 with the
`af_heart` voice (24 kHz); a language with no voice is refused with
`400 unsupported-language`. Both run in process on ONNX Runtime, CPU only
(see the CoreML note below), and each sentence is synthesized as it is ready.

Both models take phonemes, which **espeak-ng** produces. espeak-ng is GPL-3, so
it is **run as a separate process** (`espeak-ng -q --ipa -v <voice> --stdin`)
and never linked: no GPL code is in the agent binary. The trade-offs are that
`espeak-ng` must be installed beside the agent (the Dockerfile's image installs it) and each sentence costs one process spawn (a few milliseconds). A
missing espeak-ng stops the agent at start-up with a clear error. Piper's
phoneme ids and Kokoro's tokenizer are the models' own; the agent only maps
espeak's IPA to them.

Licences: Piper runtime and the adapter code MIT or Apache-2.0 as the
repository; the `fr_FR-siwis-medium` voice is CC BY 4.0 (SIWIS dataset,
University of Edinburgh; attribution required); Kokoro-82M is Apache-2.0. See
[fixtures/README.md](fixtures/README.md).

**CoreML note.** On macOS, ONNX Runtime registers the CoreML provider by
default, which crashed the Piper decoder on outputs longer than about 1.3 s.
The TTS sessions pin the CPU provider (`AutoDevicePolicy::PreferCPU`).

## Natural voices

A session may ask for a hosted voice of ElevenLabs in its start request:

```json
{ "token": "…", "relay": "https://…", "room": "…", "user": "u-1",
  "brain": "main", "language": "fr",
  "naturalVoice": { "voiceId": "…", "modelId": "eleven_flash_v2_5" } }
```

`voiceId` and `modelId` are 1 to 64 ASCII letters, digits, `-` or `_`.
`modelId` defaults to `eleven_flash_v2_5`, the low-latency model. The key is
the agent's `ELEVENLABS_API_KEY`: it is never part of a request, and appears in
no log, error, event or metric. Without `naturalVoice`, nothing changes.

- **What leaves the agent**: the sentence to speak, the model id and, for
  `…_v2_5` models, the session's language. Never the user's audio or transcript.
  The reply text does go to the provider: say so to your users.
- **Streaming**: audio (`pcm_24000`) is published as it arrives. A barge-in or
  the end of the session closes the request in flight.
- **Fallback**: a sentence the provider does not speak is spoken by the local
  voice of the language, and the session goes on. After a refused key, plan,
  quota, voice or model (`401`, `402`, `403`, `404`, quota codes) the session
  stays local. After anything else (rate limit, `5xx`, unreachable, no audio
  within 3 s) the next sentence asks again. A sentence whose audio had started
  to play is not said twice: it is cut there.
- **The `voice` event** on `agent/events`:
  `{ "type": "voice", "natural": true, "characters": 128 }`, sent when either
  value changes. `natural` says whether the next sentence is asked of the
  provider; when `false`, `reason` is `stopped` (the application), `refused`
  (the provider) or `unavailable` (the agent has no key).
- **Characters**: those of the texts sent to the provider, also when the
  request then fails or is interrupted; a request that never connected does not
  count. The provider bills credits, whose rate depends on the model, so this is
  not its invoice.
- **Allowance**: to stop a running session from using the natural voice, call
  `DELETE /sessions/{id}/natural-voice`. It holds from the next sentence.

## Control API

All calls carry `Authorization: Bearer <secret>`.

- `POST /sessions` with `{ token, relay, room, user, brain, language }`: `201 { id }`;
  `400` invalid body or field, `401`, `502 relay-unreachable`, `503 busy` at the cap.
  An error answer is `{ "error": "<code>" }` (`unauthorized`, `invalid-body`,
  `invalid-field`, `busy`, `relay-unreachable`, `vad-unavailable`,
  `stt-unavailable`, `unknown-brain`, `unsupported-language`,
  `no-such-session`); each code's cause and fix is in
  [troubleshooting](../../docs/troubleshooting.md#starting-the-agent-control-api).
  `mode: "voice"` may be added and changes nothing. A voice session may hear
  [a room, and answer by name](#voice-sessions-in-a-room).
- `POST /sessions` with `mode: "transcribe"`: see
  [transcribe sessions](#transcribe-sessions).
- `DELETE /sessions/{id}`: `204` or `404`.
- `GET /sessions/{id}`: `200 { "naturalVoice": { "active", "characters",
  "reason"? } | null, "ended" }`, or `404`. `naturalVoice` is `null` when the
  session asked for none. The counts of the last ended sessions are kept, so the
  total can still be read after `DELETE`.
- `DELETE /sessions/{id}/natural-voice`: the session keeps its local voice from
  its next sentence; `200 { "characters" }`, or `404` when there is no running
  session with a [natural voice](#natural-voices).
- `GET /health`: `200` when the agent is up.
- `GET /metrics` (no bearer: keep the port internal): Prometheus text with
  `wavix_agent_sessions` (voice sessions), `wavix_agent_transcribe_sessions`,
  `wavix_agent_segments_posted_total`, `wavix_agent_segments_lost_total`,
  `wavix_agent_speakers_refused_total`, `wavix_agent_stage_ms{stage}` and
  `wavix_agent_first_audio_ms` (histograms, buckets 10 ms to 5 s),
  `wavix_agent_barge_in_total`, `wavix_agent_brain_errors_total{code}`,
  `wavix_agent_natural_voice_failures_total{kind}` (`transient`, `refused`),
  `wavix_agent_stt_dropped_total` (audio dropped because the speech-to-text
  fell behind) and `wavix_agent_stt_backlog_max_ms` (the peak backlog).
  The real-time factor of the speech-to-text model is logged, not exported.

`wavix-agent health [--listen <addr>]` probes `/health` on the agent's own
listen address (`--listen`, else `WAVIX_AGENT_LISTEN`, else the default) and
exits `0` healthy, `1` unhealthy, `2` for a usage error. The image's
`HEALTHCHECK` uses it, so no shell or second runtime is needed.

A session leaves after 30 s alone in the room.

## Voice sessions in a room

A voice session takes `listen` instead of `user` (exactly one of the two) when
the agent sits among several people.

```json
{ "token": "…", "relay": "https://…", "room": "…", "listen": "all",
  "address": { "names": ["Marvin"], "followUpMs": 8000 },
  "contextUtterances": 10, "brain": "main", "language": "en" }
```

- `listen` is `"all"` or 1 to 16 distinct user ids, as in a
  [transcribe session](#transcribe-sessions): late joiners are heard, leavers
  dropped, screen shares skipped. The token publishes `agent` and subscribes to
  `*`, or to the listed ids.
- `address.names` (1 to 4 names, 2 to 40 characters, at most 4 words each):
  an utterance is a turn only when a name is among its first 4 words. Case and
  diacritics are ignored; a name of 5 letters or more may be one letter off.
  With `followUpMs` (0 to 30000, default 0), the speaker just answered may go on
  without the name for that long after the reply ends. Anything else never
  reaches the brain and causes no `thinking` state and no `transcript` event.
- Without `address`, every final utterance is a turn, except one from somebody
  else while a reply is in flight.
- Only the speaker being answered, or an utterance naming the agent, cuts a
  reply off.
- The brain request carries `speaker`, `addressed` (the matched name) and, with
  `contextUtterances` (0 to 20, default 0), `context`: what anyone said before
  the turn.
- `agent/events`: `transcript` events carry `speaker`, and there are no
  `speech` events in a `listen` session. With `address`, no partial transcripts
  are sent.
- `sink` (a name from `--sink`) also posts every final utterance, addressed or
  not, as [transcribe sessions](#transcribe-sessions) do, so live captions need
  no second run.
- It leaves after 30 s with no participant in the room.

**Cost:** one slot of `--max-sessions`, but a voice detector and a speech to
text per speaker (up to 16), and one text to speech. Each speaker's audio is
transcribed whether or not it is addressed to the agent.

`user` alone, with none of these fields, behaves as it always has. `user` with
any of `address`, `contextUtterances` or `sink` runs like a room of one.

## Transcribe sessions

A session that listens to a room and writes down what each person says. It
publishes nothing: no voice, no barge-in, no events. Mint its token with `subs`
for the speakers and an empty `pubs`: `subs: ["*"]` for `listen: "all"` (`*`
matches one whole broadcast name, never a prefix such as `u-*`, which would
leave the session hearing nobody), or the listed ids.

```ts
await minter.mint({ sub: "agent", room: "conversation-7", pubs: [], subs: ["*"] });
```

```json
{ "mode": "transcribe", "token": "…", "relay": "https://…", "room": "…",
  "listen": "all", "sink": "captions", "language": "auto" }
```

- `listen` is `"all"` or 1 to 16 distinct user ids (`u-…`). `"all"` follows
  whoever is or later arrives in the room, screen shares (`…-screen`) aside; a
  `-screen` id is heard only when listed.
- `sink` is a name from `--sink`; an unknown one is `400 unknown-sink`.
- `language` is a tag, or `"auto"` for the speech-to-text to decide.
- The answer is `201 { id }`; `503 busy` at `--max-transcribe-sessions`.
  `DELETE /sessions/{id}` ends it, and it leaves by itself after 30 s alone.
  Its slot is freed once the last texts are posted, so a start right after a
  stop can get `503 busy` for up to 4 s.
- Its id is unique across restarts and agents, so `(session, segment)` is a
  safe key.

Each utterance is posted to the sink when it ends, with the sink's bearer:

```json
{ "session": "…", "room": "…", "speaker": "u-…", "segment": 1,
  "language": "fr", "text": "…", "startMs": 1200, "endMs": 2600 }
```

- Only final texts are sent. Segments are numbered from 1 within the session,
  across speakers, in the order they are posted.
- `startMs` and `endMs` are when the speech was detected to start and end, in
  milliseconds since the session started.
- Someone who talks on for 30 s without a pause is cut into several segments.
- A session hears at most 16 speakers at once. The next ones wait, and are
  heard as others leave (`wavix_agent_speakers_refused_total` counts them).
- Voice and transcribe sessions share the speech-to-text model: heavy
  transcription can delay a voice reply. Run a second agent to keep them apart.
- A 5xx, 408, 429 or unreachable sink is retried five times with a growing
  delay (0.25 s to 4 s); any other answer drops the segment, as does a full
  queue. These, a failed transcription and what a stopping session cannot post
  in time count in `wavix_agent_segments_lost_total`. A retried post may
  arrive twice: store it once per `(session, segment)`.
- Stopping the session posts what was being said, within 4 s.

`@softistx/wavix-server` has the `TranscriptSegment` type,
`transcriptSegmentProblem` and `createFakeTranscriber`.

## Barge-in

While the agent speaks, user speech of at least 300 ms (voiced windows only,
the silent tail does not count) with a non-empty speech-to-text partial cuts it
off: the voice and the queued audio stop, the audio group ends, the agent
publishes `interrupted { groupId, playedMs }`, aborts the brain request and
goes back to `listening`. A cough is ignored: it is too short to be a turn and
yields no words. The next brain request carries
`interrupted: { turn, heardText }`, where `heardText` is the text that was
really played (whole sentences, then the interrupted sentence cut at a word in
proportion to the time played). The audio group's MoQ sequence is the reply's
group id, so the client matches `interrupted.groupId` to the group it plays and
flushes it (`RemoteAudio.interrupt`).

The first speech-to-text partial of the Parakeet adapter comes after about
half a second of speech, so a barge-in cuts the voice that long after the user
starts to speak; the cut itself follows the qualifying partial at once.

## Docker

```sh
docker build -f crates/wavix-agent/Dockerfile -t wavix-agent .
```

There is no published image yet: build it from the Dockerfile.

The image runs as a non-root user, has `espeak-ng` and expects the models at
`/models` (mount them read-only; `scripts/fetch-models.ts` fills a folder).
`deploy/compose.yaml` shows the service with its limits (2 CPUs, 2 GB) and
healthcheck.

On SIGTERM (or Ctrl-C) the agent stops taking new sessions, lets the running
ones end for up to 5 seconds, then exits; compose runs it with `init: true` so
the signal reaches it. If the speech-to-text backlog passes 20 s the agent drops
new audio and counts it in `wavix_agent_stt_dropped_total`
(`wavix_agent_stt_backlog_max_ms` shows the peak).

## Troubleshooting

Start-up errors, control API answers and brain failures are listed in
[troubleshooting](../../docs/troubleshooting.md).

## Try it

See [examples/agent](../../examples/agent/README.md).
