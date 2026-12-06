---
"@softistx/wavix-server": patch
---

`mintForTransports` refuses `sub: "agent"`, so a user token can never carry the agent's id.
