# Wavix

Real-time voice for web applications, on Media over QUIC.

Wavix is a small stack you run yourself:

- **wavix-relay**: a Media over QUIC relay (WebTransport on UDP 443, with an
  automatic WebSocket fallback) that checks short-lived Ed25519 tokens offline.
- **wavix-agent**: a voice agent that listens (VAD, streaming speech to text),
  asks your application what to say over HTTP + SSE, and speaks back, with
  interruptions.
- **@softistx/wavix-client**, **@softistx/wavix-server**, **@softistx/wavix-react**:
  the browser session, token minting on your API, and React hooks.

Status: v0 is being built. Start with [adding a voice agent](docs/guide/add-a-voice-agent.md) and [troubleshooting](docs/troubleshooting.md). Read [the architecture](docs/architecture.md), the
[decisions](docs/adr/) and [the roadmap](docs/roadmap.md).

## License

MIT
