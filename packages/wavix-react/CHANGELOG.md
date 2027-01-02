# @softistx/wavix-react

## 0.6.1

### Patch Changes

- 28ab19b: A track that throws on `stop()` no longer leaves the next ones running: the
  camera and the microphone of a room, and the microphone of a call or a voice
  session.
- Updated dependencies [44eba9c]
  - @softistx/wavix-client@0.7.0

## 0.6.0

### Minor Changes

- 89ba1ff: Screen sharing in one-to-one calls, as rooms have it.
  
  - `useCall` gains `startScreenShare()`, `stopScreenShare()`, `sharing`, `screenError`, `remoteScreen`, `remoteScreenRef`, the `onScreenError` and `screenAudio` options, and `CallCredentials.screen`.
  - `PeerCall` gains `startScreenShare()`, `stopScreenShare()`, `sharing`, `remoteScreen`, `setRemoteScreenCanvas()` and the `peerScreen`, `onRemoteScreen`, `onScreenEnded` and `onScreenError` options.
  - `mintCallTokens` takes `screen: true` and returns `screenSelf`. Mint both sides with it.
  
  Additive only: a call whose credentials carry no `screen` behaves as before.

### Patch Changes

- Updated dependencies [89ba1ff]
  - @softistx/wavix-client@0.6.0

## 0.5.0

### Minor Changes

- 498b387: `useRoom` publishes this side's camera: `startCamera`, `stopCamera`, `setCamera`, `toggleCamera`, `cameraOn`, `localPreview` and `cameraError`, plus an `onCameraError` option. `getCredentials` receives `camera`; a camera without a publish grant reconnects once with one. It survives reconnects and stops on leave, on unmount and when the credentials lose `me`. New error codes `camera-denied` and `camera-unavailable`. Listeners keep reading `cameras` and `videoRef` unchanged.

### Patch Changes

- Updated dependencies [498b387]
  - @softistx/wavix-client@0.5.0

## 0.4.0

### Minor Changes

- 76970e8: Add `useRoom` for one-to-many rooms: subscriptions by name, publishing on demand (reconnects with a publishing token, keeps listening if refused), levels and the active speaker.
- 4c875d2: `useRoom` gains `startScreenShare`, `stopScreenShare`, `sharing`, `screens`, `screenError` and `screenRef(name)`. `getCredentials` receives `screen`; a share without a screen grant reconnects once with it. New error codes `screen-denied` and `screen-unavailable`.

### Patch Changes

- Updated dependencies [76970e8]
- Updated dependencies [4c875d2]
  - @softistx/wavix-client@0.4.0

## 0.3.2

### Patch Changes

- 601ef64: The microphone publisher no longer fails on Chromium when the capture track is not 48 kHz mono. `MediaStreamTrackProcessor` hands over the device's own rate and channels (44.1 kHz or stereo when audio processing is off, or on such a device), and the Opus encoder refused them with "Input audio buffer is incompatible with codec parameters": nothing was published, so a call stayed at `waiting-peer` on both sides. Such blocks are now downmixed and resampled to 48 kHz mono, as the AudioWorklet path already did.
  
  `@softistx/wavix-react` is released with it so that its dependency on the client moves to the fixed version.
- Updated dependencies [601ef64]
  - @softistx/wavix-client@0.3.3

## 0.3.1

### Patch Changes

- 425b94a: Fix the default broadcast root doubling the room path. `credentials.root` used to default to the path of `url`, so a relay URL that already dials the room (`https://relay/wavix/<app>/<room>`, what a minter's `relayUrl(room)` returns) published and subscribed `wavix/<app>/<room>/u-…`, outside the token's grant: the call connected but no media flowed. The relay roots a session at the dialled room and checks names relative to it, so the default is now `""` (names are `<user>`, `<agent>`, `<me>`, `<peer>`). An explicit `root` still prefixes the names as before, and `root: ""` keeps working. `PeerCall` accepts an empty `root`. This is a patch: the old default never worked against the relay.
- Updated dependencies [425b94a]
  - @softistx/wavix-client@0.3.2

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
