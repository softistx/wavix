---
"@softistx/wavix-client": minor
---

Add `Session.closed`, a promise that settles when the connection ends (`null` for a clean close, an `Error` otherwise), so an application can reconnect after a drop.
