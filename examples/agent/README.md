# Agent page

Talk to the agent, hear it answer, and watch its `state`, `speech`, `transcript`,
`reply` and `latency` events live.

```sh
cargo run -p wavix-relay -- --dev &
scripts/fetch-models.sh
head -c 32 /dev/urandom | base64 > /tmp/wavix-secret
# A stand-in brain that echoes what it heard (see @softistx/wavix-server's createFakeBrain)
bun -e 'import { createFakeBrain } from "./packages/wavix-server/src"; const b = createFakeBrain(); Bun.serve({ port: 8788, fetch: (r) => b.handle(r) })' &
cargo run -p wavix-agent -- --secret-file /tmp/wavix-secret --allow-relay 127.0.0.1:4443 \
  --models-dir models --insecure-tls --anonymous --brain main=http://127.0.0.1:8788/turn &
WAVIX_AGENT_SECRET_FILE=/tmp/wavix-secret bun examples/agent/dev.ts   # http://localhost:3100
```

The page is built on `@softistx/wavix-react` (`src/main.tsx`: `VoiceSessionProvider`,
`useVoiceSession`, `useAudioLevel`), so it doubles as a copy-paste starting point; see
[Add a voice agent](../../docs/guide/add-a-voice-agent.md).

`dev.ts` plays the application back end: it holds the secret and starts and
stops the agent session. The page exposes `window.wavixAgent`
(`status`, `events` with the time each arrived, `turns`, `replyStarts`, `transport`
and `audio`: the frames played and the loudest level, from `RemoteAudio.stats()`)
for tests.

The headless run is `scripts/e2e-agent-browser.ts` (Chromium with a fake
microphone fed from a WAV, then the page's `window.wavixAgent` is read). It
runs ten turns on WebTransport and on the WebSocket fallback (open the page with
`?transport=websocket` to try the fallback by hand), gates the median of "first
audio minus the brain's time" at 550 ms, then plays a second utterance over a
long reply to measure barge-in.
