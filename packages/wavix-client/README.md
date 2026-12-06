# @softistx/wavix-client

The browser side of Wavix, over `@moq/net`: open a session to a relay, publish
the microphone as an Opus `audio` track (WebCodecs, 20 ms frames, an 8-byte
sequence and 48 kHz timestamp header on every object), subscribe to a remote
participant's audio and play it through a small jitter buffer, and exchange the
JSON `events` track (round-trip `ping` / `pong` in this slice). It mirrors the
wire types of the `wavix-proto` crate and reads the same JSON fixtures in its
tests.

```ts
import { Session } from "@softistx/wavix-client";

const session = await Session.connect({ url: "https://127.0.0.1:4443" });
const local = session.publish("wavix/app/room/u-1");
await local.publishMic(await navigator.mediaDevices.getUserMedia({ audio: true }));
```
