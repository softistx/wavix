# Wavix

Real-time voice for web applications, on Media over QUIC.

Wavix is a small stack you run yourself:

- **wavix-relay**: a Media over QUIC relay (WebTransport on UDP 443, with an
  automatic WebSocket fallback) that checks short-lived Ed25519 tokens offline.
- **wavix-agent**: a voice agent that listens (VAD, streaming speech to text),
  asks your application what to say over HTTP + SSE, and speaks back, with
  interruptions. It can also only transcribe a room, posting each utterance to
  your application.
- **The npm packages**: the browser session, token minting on your API, and
  React hooks.

## Install

```sh
bun add @softistx/wavix-react zod react         # the React hooks (they bring the client)
bun add @softistx/wavix-server                  # on your API: mint tokens
```

| Package | Use it for |
| --- | --- |
| [`@softistx/wavix-client`](https://www.npmjs.com/package/@softistx/wavix-client) | the browser session: connect, publish the microphone, play the agent, events ([README](packages/wavix-client/README.md)) |
| [`@softistx/wavix-react`](https://www.npmjs.com/package/@softistx/wavix-react) | `useVoiceSession` and `useAudioLevel` for a UI ([README](packages/wavix-react/README.md)) |
| [`@softistx/wavix-server`](https://www.npmjs.com/package/@softistx/wavix-server) | mint the tokens the relay checks, and the brain types (Node 20+ or Bun; [README](packages/wavix-server/README.md)) |

The relay and the agent are Rust programs, built from their Dockerfiles (no
published image yet): see [`crates/wavix-relay`](crates/wavix-relay/README.md)
and [`crates/wavix-agent`](crates/wavix-agent/README.md).

## A conversation in a component

```tsx
import { useVoiceSession, type VoiceCredentials, VoiceSessionProvider } from "@softistx/wavix-react";

// Your API starts the agent and mints the tokens (see the guide below).
async function getSession(): Promise<VoiceCredentials> {
  const response = await fetch("/api/voice/start", { method: "POST" });
  if (!response.ok) throw new Error(`start refused: ${response.status}`);
  return (await response.json()) as VoiceCredentials;
}

function Call() {
  const voice = useVoiceSession({ getSession });
  return (
    <>
      <p>{voice.state}</p>
      <p>You: {voice.transcript}</p>
      <p>Agent: {voice.reply}</p>
      <button onClick={() => void voice.start()}>Talk</button>
      <button onClick={voice.end}>Hang up</button>
    </>
  );
}

export const App = () => (
  <VoiceSessionProvider>
    <Call />
  </VoiceSessionProvider>
);
```

## Browser support

The session needs WebCodecs audio, `AudioContext` and `getUserMedia`; a browser
without them fails at once with `unsupported-browser`. Chromium (Chrome, Edge) is
the only browser verified end to end; Firefox 130+ and Safari 26+ are expected to
work through an AudioWorklet (a strict CSP needs `script-src blob:`) but are not
tested. Details: [architecture, section 6.1](docs/architecture.md#61-browser-support).

## Documentation

| Page | Read it when |
| --- | --- |
| [docs/README.md](docs/README.md) | you want the index of everything below |
| [Add a voice agent to your app](docs/guide/add-a-voice-agent.md) | you start: mint, start the agent, answer its turns, build the UI |
| [Troubleshooting](docs/troubleshooting.md) | you have an error message or a silent call |
| [Architecture](docs/architecture.md) and [decisions](docs/adr/) | you run the relay and agent, or want to know why |
| [Roadmap](docs/roadmap.md) | you want to know what ships next |

## License

MIT
