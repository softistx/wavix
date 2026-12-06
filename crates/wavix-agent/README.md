# wavix-agent

The Wavix voice agent. This slice is the skeleton: it joins a room, decodes the
user's Opus audio to 16 kHz, runs a voice activity detector and publishes
`state` and `speech` events on `agent/events`. Speech to text, the brain and
speech synthesis come in the next slices.

## Run

```sh
scripts/fetch-models.sh                       # Silero VAD into ./models
head -c 32 /dev/urandom | base64 > secret     # the control bearer secret (keep it private)
wavix-agent --secret-file secret --allow-relay relay.example.com:443 --models-dir models
```

Flags (each also read from `WAVIX_AGENT_*`): `--listen` (default
`127.0.0.1:7451`), `--max-sessions` (default 4), `--allow-relay` (repeatable;
the relay of a request must be listed), `--models-dir`, `--insecure-tls` and
`--anonymous` (local `wavix-relay --dev` only). Without the model the agent
falls back to a loudness gate.

## Control API

All calls carry `Authorization: Bearer <secret>`.

- `POST /sessions` with `{ token, relay, room, user, brain, language }`: `201 { id }`;
  `400` invalid body or field, `401`, `502 relay-unreachable`, `503 busy` at the cap.
- `DELETE /sessions/{id}`: `204` or `404`.
- `GET /health`.

A session leaves after 30 s alone in the room.

## Try it

See [examples/agent](../../examples/agent/README.md).
