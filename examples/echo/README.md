# echo

A page that proves the audio path end to end: the microphone is encoded to Opus,
published to a local relay, received back by a second session of the same page
and played, while `ping` / `pong` events measure the round trip.

```sh
cargo run -p wavix-relay -- --dev         # dev relay on 127.0.0.1:4443, anonymous
bun run --cwd examples/echo dev           # the page, in Chrome
```

Use headphones: the page plays what the microphone hears. "Ping round trip" is
the median of 20 probes (page, relay, page, relay, page). "Echo delay" is the
time from capture to the decoded frame plus the playout buffer and the output
latency the browser reports.

## With tokens

The relay can also run as in production, checking Ed25519 tokens. The script
generates a throwaway key, writes its JWKS, prints the relay command and the
page URL carrying two single-use tokens (one per session of the page; they
live 60 s, so start the page right away):

```sh
bun scripts/mint-dev-token.ts             # prints both commands
```
