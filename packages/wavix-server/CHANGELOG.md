# @softistx/wavix-server

## 0.2.0

### Minor Changes

- d746aef: Add one-to-one audio calls: `mintCallTokens` and `callRoom` (server), `PeerCall` (client) and `useCall` (react), with the relay's grants checked so neither person can publish as, or listen to, anyone but the other.

## 0.1.0

### Minor Changes

- 2349f7f: Add the brain port types (`BrainRequest`, `BrainEvent`, `BrainHandler`), `sseFrame` and `brainRequestProblem`, and `createFakeBrain()`: a stand-in brain that echoes or replays a scripted answer, checks the bearer and counts aborted answers, for tests and demos.
- 2349f7f: Race WebTransport against MoQ over a WebSocket (WebSocket starts 1.5 s after WebTransport) and report which transport won. `mintForTransports` mints one token per transport, same grant, two jtis, so a late WebTransport admission cannot burn the WebSocket's token.

### Patch Changes

- 2349f7f: README pages rewritten for the first publish: install and peers, browser support, exports and snippets that type-check. `@softistx/wavix-react` re-declares `zod` (`^4.5.0`) as a peer dependency, as its client needs it.
- 2349f7f: `mintForTransports` refuses `sub: "agent"`, so a user token can never carry the agent's id.
- 2349f7f: Runs on Node as well as Bun (`node:fs/promises`, node build target), `generateKeyFile` creates the key with mode 0600 and never overwrites an existing file, and the `maxKbps` doc says it is per session and enforced by the relay.
- 2349f7f: Document that only `mintForTransports` refuses `sub: "agent"`; `mint` is how the agent's own token is made.
