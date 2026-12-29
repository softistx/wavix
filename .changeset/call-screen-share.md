---
"@softistx/wavix-react": minor
"@softistx/wavix-client": minor
"@softistx/wavix-server": minor
---

Screen sharing in one-to-one calls, as rooms have it.

- `useCall` gains `startScreenShare()`, `stopScreenShare()`, `sharing`, `screenError`, `remoteScreen`, `remoteScreenRef`, the `onScreenError` and `screenAudio` options, and `CallCredentials.screen`.
- `PeerCall` gains `startScreenShare()`, `stopScreenShare()`, `sharing`, `remoteScreen`, `setRemoteScreenCanvas()` and the `peerScreen`, `onRemoteScreen`, `onScreenEnded` and `onScreenError` options.
- `mintCallTokens` takes `screen: true` and returns `screenSelf`. Mint both sides with it.

Additive only: a call whose credentials carry no `screen` behaves as before.
