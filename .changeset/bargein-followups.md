---
"@softistx/wavix-client": patch
---

Barge-in follow-ups: decoded audio is matched to its frame's group and header by a timestamp it carries, not by queue position, and `RemoteAudio.interrupt(groupId)` stops only the sources of the cut reply (and earlier ones), leaving a later reply's audio playing. `ReceivedFrame` carries `groupId`, and `PlayoutStats` adds `scheduled` and `unmatched`.
