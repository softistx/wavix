---
"@softistx/wavix-server": minor
---

Add `closeParticipant`, which ends every live session of a participant in a room through the relay's ops listener and returns the number closed, with a typed `CloseParticipantError`, and `minter.mintAdmin`, which signs the short-lived admin token it sends.
