# @softistx/wavix-client

## 0.7.0

### Minor Changes

- 44eba9c: A voice session of the agent may ask for a natural voice: `naturalVoice` on
  `VoiceSessionStart`, and the `voice` event (`natural`, `characters`, `reason`)
  in `WavixEvent` and `parseEvent`.

## 0.6.1

### Patch Changes

- 35f1cc5: Works around a Chromium crash that killed the tab just after the relay closed a session ([#74](https://github.com/softistx/wavix/issues/74)). Measured on Chromium 161: 9 of 10 runs crashed before, 0 of 13 now. Chromium 160 gets the same workaround but was not run again.
  
  - The transport library's polling of `WebTransport.getStats()` triggers the crash. On Chromium the client now hides `getStats` on its own transport.
  - The relay gets no bandwidth estimate from these browsers, as from Chrome 159. Other browsers, and the transports your application opens itself, are unchanged.

## 0.6.0

### Minor Changes

- 89ba1ff: Screen sharing in one-to-one calls, as rooms have it.
  
  - `useCall` gains `startScreenShare()`, `stopScreenShare()`, `sharing`, `screenError`, `remoteScreen`, `remoteScreenRef`, the `onScreenError` and `screenAudio` options, and `CallCredentials.screen`.
  - `PeerCall` gains `startScreenShare()`, `stopScreenShare()`, `sharing`, `remoteScreen`, `setRemoteScreenCanvas()` and the `peerScreen`, `onRemoteScreen`, `onScreenEnded` and `onScreenError` options.
  - `mintCallTokens` takes `screen: true` and returns `screenSelf`. Mint both sides with it.
  
  Additive only: a call whose credentials carry no `screen` behaves as before.

## 0.5.1

### Patch Changes

- a02a467: `transcript` events may carry `speaker`, the participant who said it.

## 0.5.0

### Minor Changes

- 498b387: `RoomCall` publishes this side's camera: `startCamera({ stream, ...encoderOptions })`, `stopCamera()`, `cameraOn` and the `onCameraError` callback, on the same broadcast as the microphone, with or without it, beside a screen share. Stopping the microphone ends only its group, so a camera on the broadcast goes on. `PeerCall` shares the same camera slot.

## 0.4.0

### Minor Changes

- 76970e8: Add `RoomCall` and `ActiveSpeaker` for one-to-many rooms: a dynamic set of subscribed broadcasts, optional publishing, audio levels and an active speaker, reusing the one-to-one internals. `PeerCall`'s API is unchanged.
- 4c875d2: Share a screen as its own broadcast `u-<me>-screen`: `captureScreen`, `publishScreen`, `RoomCall.startScreenShare` / `stopScreenShare`, `onPeerScreen`, `screenName` / `screenOwner`. Light by default (5 fps, 800 kbit/s, up to 1080p, a key frame every 4 s, contentHint detail); a higher frame rate is an explicit option.

## 0.3.3

### Patch Changes

- 601ef64: The microphone publisher no longer fails on Chromium when the capture track is not 48 kHz mono. `MediaStreamTrackProcessor` hands over the device's own rate and channels (44.1 kHz or stereo when audio processing is off, or on such a device), and the Opus encoder refused them with "Input audio buffer is incompatible with codec parameters": nothing was published, so a call stayed at `waiting-peer` on both sides. Such blocks are now downmixed and resampled to 48 kHz mono, as the AudioWorklet path already did.
  
  `@softistx/wavix-react` is released with it so that its dependency on the client moves to the fixed version.

## 0.3.2

### Patch Changes

- 425b94a: Fix the default broadcast root doubling the room path. `credentials.root` used to default to the path of `url`, so a relay URL that already dials the room (`https://relay/wavix/<app>/<room>`, what a minter's `relayUrl(room)` returns) published and subscribed `wavix/<app>/<room>/u-…`, outside the token's grant: the call connected but no media flowed. The relay roots a session at the dialled room and checks names relative to it, so the default is now `""` (names are `<user>`, `<agent>`, `<me>`, `<peer>`). An explicit `root` still prefixes the names as before, and `root: ""` keeps working. `PeerCall` accepts an empty `root`. This is a patch: the old default never worked against the relay.

## 0.3.1

### Patch Changes

- a5714e1: Fix `PeerCall.waitForPeer` resolving before the other person had joined. `Session.subscribe` now asks for a routed announcement, and `waitForPeer` resolves only once the peer's first catalog or audio frame arrives, so a one-to-one call no longer reads as answered while the callee is still ringing.

## 0.3.0

### Minor Changes

- 4b46607: The `PeerCall` video: `startCamera`, `setRemoteCanvas`, `RemoteVideo`, `CameraPublisher`, the video object header and the catalog `video` entry. Camera capture (getUserMedia stream through VideoEncoder, VP8 with an H.264 fallback, at most 1280x720 at 24 fps, one MoQ group per 2 s GOP, video priority below audio) and decoding to a canvas, late frames dropped.

## 0.2.0

### Minor Changes

- d746aef: Add one-to-one audio calls: `mintCallTokens` and `callRoom` (server), `PeerCall` (client) and `useCall` (react), with the relay's grants checked so neither person can publish as, or listen to, anyone but the other.

## 0.1.0

### Minor Changes

- 2349f7f: Barge-in: `RemoteAudio.interrupt(groupId)` stops scheduled audio and refuses late frames of an interrupted reply, and `RemoteBroadcast` calls it on the agent's `interrupted` event. `onEvent()` adds a listener on the shared events reader.
- 2349f7f: Browser support and robustness: an AudioWorklet capture fallback where `MediaStreamTrackProcessor` is missing, `assertBrowserSupport()` and `UnsupportedBrowserError` (`unsupported-browser`), `RemoteBroadcast.onEnded()` when the agent's broadcast ends, decoder errors reported through `onError` instead of throwing, a throwing `onEvent` listener no longer stops the others, `flush()` stops scheduled sources, and every close step runs even when one fails. Drops the `@zod/mini` peer dependency.
- 2349f7f: Add `Session.closed`, a promise that settles when the connection ends (`null` for a clean close, an `Error` otherwise), so an application can reconnect after a drop.
- 2349f7f: Race WebTransport against MoQ over a WebSocket (WebSocket starts 1.5 s after WebTransport) and report which transport won. `mintForTransports` mints one token per transport, same grant, two jtis, so a late WebTransport admission cannot burn the WebSocket's token.

### Patch Changes

- 2349f7f: Barge-in follow-ups: decoded audio is matched to its frame's group and header by a timestamp it carries, not by queue position, and `RemoteAudio.interrupt(groupId)` stops only the sources of the cut reply (and earlier ones), leaving a later reply's audio playing. `ReceivedFrame` carries `groupId`, and `PlayoutStats` adds `scheduled` and `unmatched`.
- 2349f7f: README pages rewritten for the first publish: install and peers, browser support, exports and snippets that type-check. `@softistx/wavix-react` re-declares `zod` (`^4.5.0`) as a peer dependency, as its client needs it.
- 2349f7f: Document the linear resampler's aliasing in the capture frame assembler.
