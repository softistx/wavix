# Wavix documentation

| Page | Read it when |
| --- | --- |
| [Add a voice agent to your app](guide/add-a-voice-agent.md) | you start: mint tokens and start the agent on your API, answer its turns, build the React UI |
| [Troubleshooting](troubleshooting.md) | you have an error message, a refused token or a call with no sound |
| [Roadmap](roadmap.md) | you want to know what shipped and what comes next |

For people who run the relay and the agent, or change Wavix:

| Page | Read it when |
| --- | --- |
| [Architecture](architecture.md) | you want the whole design: transport, tokens, the agent pipeline, metrics, the threat model, deployment |
| [ADR 0001: moq-lite over WebTransport](adr/0001-transport-moq-lite-over-webtransport.md) | you ask why MoQ |
| [ADR 0002: Rust for the relay and agent](adr/0002-rust-for-relay-and-agent.md) | you ask why Rust |
| [ADR 0003: Ed25519 tokens verified offline](adr/0003-ed25519-tokens-verified-offline.md) | you ask how the relay trusts your API |
| [ADR 0004: WebSocket fallback](adr/0004-websocket-fallback.md) | UDP is blocked on your users' network |
| [ADR 0005: models behind ports](adr/0005-models-behind-ports.md) | you want to swap a speech model |

The packages' own pages: [`wavix-client`](../packages/wavix-client/README.md),
[`wavix-react`](../packages/wavix-react/README.md),
[`wavix-server`](../packages/wavix-server/README.md); the programs:
[`wavix-relay`](../crates/wavix-relay/README.md),
[`wavix-agent`](../crates/wavix-agent/README.md).
