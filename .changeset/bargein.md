---
"@softistx/wavix-client": minor
---

Barge-in: `RemoteAudio.interrupt(groupId)` stops scheduled audio and refuses late frames of an interrupted reply, and `RemoteBroadcast` calls it on the agent's `interrupted` event. `onEvent()` adds a listener on the shared events reader.
