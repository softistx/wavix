---
"@softistx/wavix-react": patch
"@softistx/wavix-client": patch
---

Fix the default broadcast root doubling the room path. `credentials.root` used to default to the path of `url`, so a relay URL that already dials the room (`https://relay/wavix/<app>/<room>`, what a minter's `relayUrl(room)` returns) published and subscribed `wavix/<app>/<room>/u-…`, outside the token's grant: the call connected but no media flowed. The relay roots a session at the dialled room and checks names relative to it, so the default is now `""` (names are `<user>`, `<agent>`, `<me>`, `<peer>`). An explicit `root` still prefixes the names as before, and `root: ""` keeps working. `PeerCall` accepts an empty `root`. This is a patch: the old default never worked against the relay.
