---
"@softistx/wavix-react": patch
---

Agent-left waits a short named grace (150 ms) for the link's own report: a clean close inside it still ends as `agent-left`, and a drop a few milliseconds later still reconnects.
