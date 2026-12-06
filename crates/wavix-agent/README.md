# wavix-agent

The Wavix voice agent. It joins a room, decodes the user's Opus audio to
16 kHz, finds the turns (VAD), transcribes them, asks the application's brain
what to say, and speaks the answer sentence by sentence: the text is split
(first clause early), each piece is synthesized, resampled to 48 kHz, encoded
as 20 ms Opus frames and published on the `agent/audio` track, with the
`state`, `speech`, `transcript`, `reply` and `latency` events on
`agent/events`.

## Run

```sh
scripts/fetch-models.sh                       # Silero, Parakeet, Piper and Kokoro into ./models
head -c 32 /dev/urandom | base64 > secret     # the control bearer secret (keep it private)
wavix-agent --secret-file secret --allow-relay relay.example.com:443 --models-dir models
```

Flags (each also read from `WAVIX_AGENT_*`): `--listen` (default
`127.0.0.1:7451`), `--max-sessions` (default 4), `--allow-relay` (repeatable;
the relay of a request must be listed), `--models-dir`, `--insecure-tls` and
`--anonymous` (local `wavix-relay --dev` only), `--espeak-ng` (the
phonemizer, default `espeak-ng` on the PATH). Without `--models-dir` the agent
falls back to a loudness gate and answers in text only (no `audio` track
content).

## Voices and phonemization

The voice of a session follows its `language`: French is **Piper**
`fr_FR-siwis-medium` (22.05 kHz), English is **Kokoro-82M v1.0** int8 with the
`af_heart` voice (24 kHz); a language with no voice is refused with
`400 unsupported-language`. Both run in process on ONNX Runtime, CPU only
(see the CoreML note below), and each sentence is synthesized as it is ready.

Both models take phonemes, which **espeak-ng** produces. espeak-ng is GPL-3, so
it is **run as a separate process** (`espeak-ng -q --ipa -v <voice> --stdin`)
and never linked: no GPL code is in the agent binary. The trade-offs are that
`espeak-ng` must be installed beside the agent (the agent image, when it exists, must add the
package) and each sentence costs one process spawn (a few milliseconds). A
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

## Control API

All calls carry `Authorization: Bearer <secret>`.

- `POST /sessions` with `{ token, relay, room, user, brain, language }`: `201 { id }`;
  `400` invalid body or field, `401`, `502 relay-unreachable`, `503 busy` at the cap.
- `DELETE /sessions/{id}`: `204` or `404`.
- `GET /health`.

A session leaves after 30 s alone in the room.

## Try it

See [examples/agent](../../examples/agent/README.md).
