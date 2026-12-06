# @softistx/wavix-client

The browser side of Wavix, over `@moq/net`: open a session to a relay, publish
the microphone as an Opus `audio` track (WebCodecs, 20 ms frames, an 8-byte
sequence and 48 kHz timestamp header on every object), subscribe to a remote
participant's audio and play it through a small jitter buffer, and exchange the
JSON `events` track (`ping` / `pong` and the agent's `interrupted`). It mirrors the
wire types of the `wavix-proto` crate and reads the same JSON fixtures in its
tests.

```ts
import { Session } from "@softistx/wavix-client";

const session = await Session.connect({ url: "https://127.0.0.1:4443" });
const local = session.publish("wavix/app/room/u-1");
await local.publishMic(await navigator.mediaDevices.getUserMedia({ audio: true }));
```

## Playing the agent's reply

```ts
const agent = await session.subscribe("wavix/app/room/agent");
const audio = agent.playAudio({ jitterMs: 60 });
audio.stats(); // { received, played, dropped, underruns, peakLevel, level, firstPlayAt }
audio.flush(); // stop scheduled sources and reset the playout; frames that arrive later play normally
audio.interrupt(groupId); // stop sources, refuse late frames of that reply group and earlier
```

Frames go through `Playout`, a pure scheduler (exported, tested without an
audio device): frames that arrive in time follow one another with no gap, the
first frame of a reply or one that arrives after the buffer ran dry restarts it
`jitterMs` ahead, and a frame is dropped when more than `maxAheadMs` (1 s) is
already queued. `stats()` and the `onFrame` level are what a level meter or a
headless test reads.

When the agent is cut off by the user speaking, it publishes `interrupted
{ groupId, playedMs }` on the `events` track. A `RemoteBroadcast` that has
called `playAudio()` reads that track itself and calls `audio.interrupt(groupId)`
at once: scheduled sources stop and late frames of that group are dropped. No
extra code is needed; `onEvent()` still receives the event.

## WebTransport and the WebSocket fallback

`Session.connect` races WebTransport (UDP) against MoQ over a WebSocket (TCP)
and keeps the first to connect. The WebSocket starts **1.5 s** after
WebTransport (`WEBSOCKET_DELAY_MS`; the library's own default is 500 ms), and at
once for a relay where it won before (remembered per origin and path). Pass the
pair minted by `mintForTransports` so each transport has its own single-use token:

```ts
const tokens = await minter.mintForTransports({ sub, room, pubs, subs }); // on your API
const session = await Session.connect({
  url: "https://relay.example/wavix/my-app/room-1",
  token: tokens, // { webtransport, websocket }
  onTransport: ({ transport, fallbackReason, connectMs }) => {
    if (fallbackReason) metrics.count("fallback_total", { reason: fallbackReason });
  },
});
session.transport; // "webtransport" | "websocket"
session.fallbackReason; // undefined | "unsupported" | "remembered" | "slow"
```

A single token string feeds one transport only, so the fallback is off for it
(unless the browser has no WebTransport, where the WebSocket is the only path).

## Detecting a drop

`session.closed` is a promise that settles when the connection ends: `null` for
a clean close, an `Error` when it failed. Start a new session (with a new token)
when it settles and you did not call `close()` yourself:

```ts
void session.closed.then((reason) => {
  if (reason) reconnect(); // your code: mint a new token and Session.connect again
});
```

## React

`@softistx/wavix-react` wraps this client in hooks (`useVoiceSession`,
`useAudioLevel`) that handle the microphone, the reconnect, the transcript and
the levels. See [its README](../wavix-react/README.md). The errors you can meet
are listed in the [troubleshooting guide](../../docs/troubleshooting.md).
