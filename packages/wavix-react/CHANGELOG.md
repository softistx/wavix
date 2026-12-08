# @softistx/wavix-react

## 0.3.0

### Minor Changes

- 4b46607: `useCall` gains the camera: `video` join option, `cameraOn`, `toggleCamera()`, `setCamera()`, `localPreview`, `remoteVideoRef`, `remoteCamera`, `cameraError` and the `camera-denied` / `camera-unavailable` codes, which never end an audio call.

### Patch Changes

- Updated dependencies [4b46607]
  - @softistx/wavix-client@0.3.0

## 0.2.0

### Minor Changes

- d746aef: Add one-to-one audio calls: `mintCallTokens` and `callRoom` (server), `PeerCall` (client) and `useCall` (react), with the relay's grants checked so neither person can publish as, or listen to, anyone but the other.

### Patch Changes

- Updated dependencies [d746aef]
  - @softistx/wavix-client@0.2.0

## 0.1.0

### Minor Changes

- 2349f7f: New package: `VoiceSessionProvider`, `useVoiceSession` (state, transcript and reply text, mute, end, reconnect with a fresh token) and `useAudioLevel` (a normalised 0..1 level at animation-frame rate), over a `VoiceClient` seam that a fake can replace in tests.
- 2349f7f: `getSession` receives `{ reconnect, previous }` so an API can be idempotent per conversation; an agent that leaves ends the session with `endReason: "agent-left"` and stops the microphone; the new `unsupported-browser` error code; a throwing `onEvent` is logged, not fatal; both audio contexts are created inside the click; a second `useVoiceSession` on one provider throws a clear error. Depends on `@softistx/wavix-client` with a `^` range.

### Patch Changes

- 2349f7f: README pages rewritten for the first publish: install and peers, browser support, exports and snippets that type-check. `@softistx/wavix-react` re-declares `zod` (`^4.5.0`) as a peer dependency, as its client needs it.
- 2349f7f: Agent-left is final only while the connection is still open one tick later: a dropped link that also ends the agent's broadcast now reconnects instead of ending the call.
- 2349f7f: Agent-left waits a short named grace (150 ms) for the link's own report: a clean close inside it still ends as `agent-left`, and a drop a few milliseconds later still reconnects.
- Updated dependencies [2349f7f]
- Updated dependencies [2349f7f]
- Updated dependencies [2349f7f]
- Updated dependencies [2349f7f]
- Updated dependencies [2349f7f]
- Updated dependencies [2349f7f]
- Updated dependencies [2349f7f]
  - @softistx/wavix-client@0.1.0
