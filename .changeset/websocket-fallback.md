---
"@softistx/wavix-client": minor
"@softistx/wavix-server": minor
---

Race WebTransport against MoQ over a WebSocket (WebSocket starts 1.5 s after WebTransport) and report which transport won. `mintForTransports` mints one token per transport, same grant, two jtis, so a late WebTransport admission cannot burn the WebSocket's token.
