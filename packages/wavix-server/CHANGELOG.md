# @softistx/wavix-server

## 0.7.0

### Minor Changes

- 44eba9c: A voice session of the agent may ask for a natural voice: `naturalVoice` on
  `VoiceSessionStart`, and the `voice` event (`natural`, `characters`, `reason`)
  in `WavixEvent` and `parseEvent`.

## 0.6.0

### Minor Changes

- 89ba1ff: Screen sharing in one-to-one calls, as rooms have it.
  
  - `useCall` gains `startScreenShare()`, `stopScreenShare()`, `sharing`, `screenError`, `remoteScreen`, `remoteScreenRef`, the `onScreenError` and `screenAudio` options, and `CallCredentials.screen`.
  - `PeerCall` gains `startScreenShare()`, `stopScreenShare()`, `sharing`, `remoteScreen`, `setRemoteScreenCanvas()` and the `peerScreen`, `onRemoteScreen`, `onScreenEnded` and `onScreenError` options.
  - `mintCallTokens` takes `screen: true` and returns `screenSelf`. Mint both sides with it.
  
  Additive only: a call whose credentials carry no `screen` behaves as before.

## 0.5.0

### Minor Changes

- a02a467: Voice runs can hear a room and answer by name. `BrainRequest` gains `speaker`
  (required, sent by the agent on every turn), `addressed` and `context`;
  `brainRequestProblem` checks them and `createFakeBrain` records them. New
  `VoiceSessionStart` type for the start body, with `listen`, `address`,
  `contextUtterances` and `sink`. A brain handler or test that builds a
  `BrainRequest` by hand must add `speaker`.

## 0.4.0

### Minor Changes

- cecc02b: Add the transcript sink of the agent's transcribe sessions: the `TranscriptSegment` type, `transcriptSegmentProblem` and `createFakeTranscriber`.

## 0.3.0

### Minor Changes

- 76970e8: Add `mintRoomTokens`: listen-only and publishing grants for one person of a one-to-many room.
- f431ee1: Add `verifyRelayEvent`, which checks the signature and timestamp of a session open or close event the relay posts to your API and returns the typed event.
- 4c875d2: `mintRoomTokens` takes `screen: true` to grant publishing `u-<me>-screen` (`tokens.screenSelf`), and `listenScreens` (default true) so an explicit `listen` list also covers each person's screen. A user id ending in `-screen` is refused.
- e9d21fc: Add `closeParticipant`, which ends every live session of a participant in a room through the relay's ops listener and returns the number closed, with a typed `CloseParticipantError`, and `minter.mintAdmin`, which signs the short-lived admin token it sends.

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
