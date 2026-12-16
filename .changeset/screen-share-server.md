---
"@softistx/wavix-server": minor
---

`mintRoomTokens` takes `screen: true` to grant publishing `u-<me>-screen` (`tokens.screenSelf`), and `listenScreens` (default true) so an explicit `listen` list also covers each person's screen. A user id ending in `-screen` is refused.
