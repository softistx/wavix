# Agent page

Talk to the agent and watch its `state` and `speech` events live.

```sh
cargo run -p wavix-relay -- --dev &
scripts/fetch-models.sh
head -c 32 /dev/urandom | base64 > /tmp/wavix-secret
cargo run -p wavix-agent -- --secret-file /tmp/wavix-secret --allow-relay 127.0.0.1:4443 \
  --models-dir models --insecure-tls --anonymous &
WAVIX_AGENT_SECRET_FILE=/tmp/wavix-secret bun examples/agent/dev.ts   # http://localhost:3100
```

`dev.ts` plays the application back end: it holds the secret and starts and
stops the agent session. The page exposes `window.wavixAgent`
(`status`, `events`, `turns`) for tests.
