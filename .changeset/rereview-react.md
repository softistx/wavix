---
"@softistx/wavix-react": patch
---

Agent-left is final only while the connection is still open one tick later: a dropped link that also ends the agent's broadcast now reconnects instead of ending the call.
