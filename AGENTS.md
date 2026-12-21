# AGENTS.md

Wavix is an **in-house real-time audio (and later video) stack**: a Media over
QUIC relay, a server-side voice agent, and the browser and server libraries an
application uses to open a live session. It is a **public repository** (MIT),
published to registry.npmjs.org only, through CI's `publish.yml`.

The owner's global rules apply (worktrees, commits, integration branches,
plans as issues, merges and releases, in-house packages, deploys); this file
states only what is this repository's own.

Read this file, then `docs/architecture.md`, then the README of the crate or
package you touch. The plan lives in `docs/roadmap.md`; settled decisions live
in `docs/adr/`. A change that contradicts an ADR adds a new ADR that supersedes
it, in the same PR.

## Layout

```
crates/                     Rust (one cargo workspace at the root)
  wavix-proto/              shared wire types: token claims, namespaces and
                            track names, the `events` track's JSON schema
  wavix-relay/              the MoQ relay (WebTransport over UDP 443, plus the
                            WebSocket fallback), verifies tokens offline
  wavix-agent/              the voice agent: VAD, streaming STT, brain port,
                            sentence TTS, Opus; a MoQ client of the relay
  wavix-loadtest/           headless load generator for the one-to-many load test
                            (not published; run by scripts/loadtest-room.ts)
packages/                   Bun / TypeScript (bun workspaces)
  wavix-client/             @softistx/wavix-client: browser session (connect,
                            publish the mic, play remote audio, events)
  wavix-server/             @softistx/wavix-server: mint tokens on the app's
                            API, key files, the brain-port types and a fake
  wavix-react/              @softistx/wavix-react: hooks over wavix-client
docs/                       architecture, ADRs, roadmap
examples/                   runnable demos (the echo page first)
deploy/                     a reference compose file (no host, no secret)
```

Dependency direction: `wavix-proto <- wavix-relay`, `wavix-proto <- wavix-agent`;
`wavix-client <- wavix-react`; `wavix-server` imports nothing from the client.
The TypeScript packages mirror `wavix-proto`'s claims and event schema; a
conformance spec in each language reads the same JSON fixtures under
`crates/wavix-proto/fixtures/`, so the two never drift.

## Invariants

- **The relay never stores media and sends the application nothing but
  signed session events; it takes from it nothing but a signed request to close
  a participant's sessions.** It verifies a token with public keys it already
  holds (offline) and forwards. It never asks the application anything and
  never waits for it: events leave through a bounded queue off the media path
  (ADR 0007), and the close request is verified offline against the same keys
  (ADR 0008).
- **The agent runs no LLM.** What the persona says comes from the
  application's brain port (HTTP + SSE). Speech models sit behind ports
  (`Vad`, `SpeechToText`, `TextToSpeech`) so a model can be swapped without
  touching the pipeline.
- **Tokens live 60 seconds at most**, are signed with Ed25519 (JWS `EdDSA`),
  name one room and the exact paths the holder may publish and subscribe.
- **No private key in the relay or the agent's images**; the private key lives
  only with the application that mints.
- **Models are pinned by SHA-256** and fetched at build or first start, never
  committed.
- **No `snake_case` in TypeScript identifiers** (Biome's `useNamingConvention`);
  wire fields that need it are mapped at the edge. Rust follows `rustfmt` and
  clippy defaults.

## Public repository

Never name a private application, host, IP address or secret in any file,
issue, commit or PR. Say "a pilot app". Fixtures hold no real key: generate
test keys at run time or use obviously fake values.

## Green bar (local, targeted)

Every PR runs, on its head commit:

- Rust, on the crates it touches: `cargo fmt --check`,
  `cargo clippy -p <crate> --all-targets -- -D warnings`,
  `cargo test -p <crate>` (by test name filter when the crate is large).
- TypeScript: `bunx biome ci .`, `bun run typecheck` (`bun check`, never `tsc`),
  `bun run build`, and `bun test <the spec files it touched>`.
- A latency-sensitive change states the echo or first-audio figures it
  measured with the `examples/` page.

Browser runs are local scripts, never run in CI; each one's header says what it
needs (a built relay, `PLAYWRIGHT_CORE` and `CHROMIUM`) and what it checks:

- `scripts/loadtest-room.ts`: the one-to-many load test (a local relay and
  `crates/wavix-loadtest`, N subscribers, CPU and memory sampled); no browser.
- `scripts/e2e-agent-browser.ts`: a voice session with the agent.
- `scripts/e2e-peer-call-browser.ts`: a one-to-one call between two browser
  contexts through a local relay (throwaway key and JWKS), on WebTransport,
  the WebSocket fallback and both mixed, through `PeerCall` and through
  wavix-react's call controller (whose capture runs with processing off, so
  the microphone is 44.1 kHz stereo). `ONLY=<part of a case name>` runs a few
  cases; `RUST_LOG=moq_relay=debug` shows the relay's announces.
- `scripts/e2e-room-close-browser.ts`: a one-to-many room whose guest is closed
  through the admin API and must rejoin, without a tab crash (#74; its header
  lists the stress and bisection knobs).

CI (`.github/workflows/ci.yml`) runs the same steps on a pull request into
`develop` or `feat/**` only, never on a push. Model downloads and browser runs never happen in CI.

## House rules

- Imports carry no extension (`moduleResolution: bundler`); generated code lives
  in a `generated/` folder.
- Files are split by responsibility; none grows large.
- Commits and PR titles are Conventional Commits; the scope is the crate or
  package (`feat(relay): …`, `fix(wavix-client): …`).
- `bun.lock` and `Cargo.lock` are committed. Each milestone has its integration
  branch (`feat/v0`, `feat/v1`, …); slices target it.
- Every compose service sets `deploy.resources.limits` and a light healthcheck
  (30 s or more, the binary's own `health` subcommand, no runtime started).
