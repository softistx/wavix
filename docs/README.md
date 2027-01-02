# Wavix documentation

| Page | Read it when |
| --- | --- |
| [Add a voice agent to your app](guide/add-a-voice-agent.md) | you start: mint tokens and start the agent on your API, answer its turns, build the React UI |
| [Calls between people](guide/calls-between-people.md) | you build a one-to-one call: mint a pair of tokens, ring in your app, join with `useCall` |
| [Large rooms](guide/large-rooms.md) | you build one-to-many: a teacher or a few speakers, up to hundreds of listeners; what it costs per listener |
| [Know who is in a room](guide/session-events.md) | you want presence: the relay posts signed open and close events to your API |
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
| [ADR 0006: one-to-one call media through the relay](adr/0006-one-to-one-call-media-through-the-relay.md) | you ask why calls between people do not go peer to peer |
| [ADR 0007: session events to the application](adr/0007-session-events-to-the-application.md) | you ask why the relay now calls your API, and what it promises |
| [ADR 0008: close a participant's sessions](adr/0008-close-a-participants-sessions.md) | you ask how your API removes someone from a room, and how the call is authenticated |
| [ADR 0009: transcribe-only sessions](adr/0009-transcribe-only-sessions.md) | you ask how a room is transcribed, and why the agent posts segments |
| [ADR 0010: a hosted natural voice](adr/0010-hosted-natural-voice.md) | you ask what a natural voice sends out, and what speaks when it fails |

The packages' own pages: [`wavix-client`](../packages/wavix-client/README.md),
[`wavix-react`](../packages/wavix-react/README.md),
[`wavix-server`](../packages/wavix-server/README.md); the programs:
[`wavix-relay`](../crates/wavix-relay/README.md),
[`wavix-agent`](../crates/wavix-agent/README.md).
