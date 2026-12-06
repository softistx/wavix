---
"@softistx/wavix-server": patch
---

Runs on Node as well as Bun (`node:fs/promises`, node build target), `generateKeyFile` creates the key with mode 0600 and never overwrites an existing file, and the `maxKbps` doc says it is per session and enforced by the relay.
