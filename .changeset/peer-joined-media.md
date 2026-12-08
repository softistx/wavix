---
"@softistx/wavix-client": patch
---

Fix `PeerCall.waitForPeer` resolving before the other person had joined. `Session.subscribe` now asks for a routed announcement, and `waitForPeer` resolves only once the peer's first catalog or audio frame arrives, so a one-to-one call no longer reads as answered while the callee is still ringing.
