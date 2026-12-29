# @softistx/wavix-client

The browser side of Wavix, over `@moq/net`: open a session to a relay, publish
the microphone as an Opus `audio` track (WebCodecs, 20 ms frames, an 8-byte
sequence and 48 kHz timestamp header on every object), subscribe to a remote
participant's audio and play it through a small jitter buffer, and exchange the
JSON `events` track (`ping` / `pong` and the agent's `interrupted`). It mirrors the
wire types of the `wavix-proto` crate and reads the same JSON fixtures in its
tests.

## Install

```sh
bun add @softistx/wavix-client zod
```

`zod` (`^4.5.0`) is a required peer: the transport imports `zod/mini`. The only
other dependency is `@moq/net`, installed with the package. Tokens come from
[`@softistx/wavix-server`](../wavix-server/README.md) on your API; for local work
against `wavix-relay --dev` no token is needed, so `token` is optional.

## Browser support

The audio path needs WebCodecs audio (`AudioEncoder`, `AudioDecoder`,
`AudioData`, `EncodedAudioChunk`), `AudioContext` and `getUserMedia`. Chromium
(Chrome, Edge) is the only browser verified end to end. Where
`MediaStreamTrackProcessor` is missing (Firefox, Safari) the microphone goes
through an AudioWorklet loaded from a `blob:` module: a strict
Content-Security-Policy needs `script-src blob:`. Those browsers are expected to
work from their vendors' documentation and are not tested here.

Check before you ask for the microphone:

```ts
import { assertBrowserSupport, UnsupportedBrowserError } from "@softistx/wavix-client";

try {
  assertBrowserSupport();
} catch (error) {
  if (error instanceof UnsupportedBrowserError) {
    console.warn(error.code, error.message); // "unsupported-browser", names what is missing
  }
}
```

`publishMic` throws the same `UnsupportedBrowserError` when it cannot capture or
encode, and `@softistx/wavix-react` runs `assertBrowserSupport` before the
microphone prompt; with the client alone, call it first. The matrix and the reasoning are in
[the architecture, section 6.1](../../docs/architecture.md#61-browser-support).

## Connect, publish and subscribe

With a token from your API (against a dev relay, leave `token` out):

```ts
import { Session, type TransportTokens } from "@softistx/wavix-client";

declare const tokens: TransportTokens; // from your API: minter.mintForTransports(...)

const session = await Session.connect({
  url: "https://relay.example/wavix/my-app/room-1", // the path is wavix/<app>/<room>
  token: tokens, // string | TransportTokens, optional against a dev relay
});
const local = session.publish("wavix/app/room/u-1");
await local.publishMic(await navigator.mediaDevices.getUserMedia({ audio: true }));
```

## Playing the agent's reply

```ts
import type { Session } from "@softistx/wavix-client";

declare const session: Session;
declare const groupId: number; // from an `interrupted` event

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
import { Session, type TransportTokens } from "@softistx/wavix-client";

declare const tokens: TransportTokens; // { webtransport, websocket }, minted on your API
declare const metrics: { count(name: string, labels: Record<string, string>): void }; // yours

const session = await Session.connect({
  url: "https://relay.example/wavix/my-app/room-1",
  token: tokens,
  onTransport: ({ transport, fallbackReason, connectMs }) => {
    if (fallbackReason) metrics.count("fallback_total", { reason: fallbackReason });
    console.info(transport, connectMs);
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
import type { Session } from "@softistx/wavix-client";

declare const session: Session;
declare function reconnect(): void; // yours: mint a new token and Session.connect again

void session.closed.then((reason) => {
  if (reason) reconnect();
});
```

## A one-to-one call: `PeerCall`

`PeerCall` publishes your microphone as `<root>/<me>` and plays the other
person's `<root>/<peer>` once it is announced. It owns the session (closing the
call closes it) but not the stream or the audio contexts, so a reconnect can
reuse them.

```ts
import { PeerCall, Session } from "@softistx/wavix-client";

const session = await Session.connect({ url, token });
const call = await PeerCall.join(session, {
  root: "wavix/my-app/c-42",
  me: "u-alice",
  peer: "u-bob",
  stream, // from getUserMedia
  playoutContext: new AudioContext(),
  captureContext: new AudioContext(),
});
call.onPeerLeft(() => call.close());
await call.waitForPeer(AbortSignal.timeout(60_000)); // resolves once the peer is playing
call.setMuted(true);
call.localLevel(); // 0 to 1
call.remoteLevel(); // 0 to 1, counted only while frames keep arriving
```

### Video

The camera is optional and never ends the call. The sender publishes it as a
`video` track (VP8, else H.264, at most 1280x720 at 24 fps, one MoQ group per
2 s GOP); the other side draws it on a canvas.

```ts
const camera = await navigator.mediaDevices.getUserMedia({ video: true });
await call.startCamera(camera); // you own the stream and stop its tracks
call.setRemoteCanvas(document.querySelector("canvas")); // drawn while the peer's catalog lists a camera
call.stopCamera();
```

Pass `onRemoteCamera`, `onCameraError` and `onVideoError` to `PeerCall.join`
to follow it. Needs WebCodecs `VideoEncoder` and `VideoDecoder`
(`assertVideoSupport()` checks). The relay's per-session bitrate cap must allow
about 1.5 Mbit/s: see its README.

### Screen share

With `peerScreen: true` in the options, the peer's `<root>/<peer>-screen` is
watched (`onRemoteScreen(on)`, `remoteScreen`, `setRemoteScreenCanvas(canvas)`).
`startScreenShare({ stream })` publishes `<root>/<me>-screen` from a
`getDisplayMedia` stream of yours, `stopScreenShare()` stops it (`sharing`);
`onScreenEnded` reports the browser ending the capture and `onScreenError` an
encoder failure. The token must grant both names (`mintCallTokens` with
`screen: true`).

## A large room: `RoomCall`

`RoomCall` is for one or a few publishers and many listeners (see
[large rooms](../../docs/guide/large-rooms.md)). It reuses the one-to-one
internals, with a dynamic set of subscribed broadcasts and optional publishing.

```ts
import { RoomCall, Session } from "@softistx/wavix-client";

declare const url: string;
declare const tokens: { webtransport: string; websocket: string };
declare const playoutContext: AudioContext;

const session = await Session.connect(url, { token: tokens });
const room = RoomCall.join(session, {
  root: "wavix/my-app/r-42", // the room's path, as in the token
  me: "u-alice", // only needed to publish
  playoutContext,
  onSubscribeError: (name, error) => console.warn(name, error),
});

room.setSubscriptions(["u-bob", "u-carol"]); // diffs: adds, removes
room.levels(); // { "u-bob": 0.12, ... }
room.activeSpeaker(); // "u-bob" | undefined, with hysteresis

await room.startPublishing({ stream, captureContext }); // needs `me`; else RoomError "not-publishing"
room.stopPublishing();
room.close();
```

At most 64 subscriptions at once (`maxSubscriptions`, else `RoomError`
`room-full`). `ActiveSpeaker` is exported on its own for custom meters.

### Publish the camera

The camera goes on the same broadcast as the microphone, `<root>/<me>`, with or
without a microphone published, in any order, and beside a screen share. You
open the stream (the browser asks for the camera when *you* call
`getUserMedia`, never on join) and you stop its tracks; the encoder options are
those of `PeerCall` (`width`, `height`, `fps`, `bitrate`, `keyFrameIntervalMs`).
A key frame opens each group (every 2 s by default), so a subscriber who joins
late starts at the next one.

```ts
const stream = await navigator.mediaDevices.getUserMedia({ video: true });
await room.startCamera({ stream, fps: 24 }); // rejects with `not-publishing` without `me`
room.cameraOn; // true
room.stopCamera(); // the microphone and a screen share go on; the tracks are yours to stop
```

`onCameraError(error)` reports a capture or encoder failure, or a track the
browser ended (the camera is already stopped). `close()` stops the camera.
Others keep reading the camera with `onPeerCamera` and `videoRef` as before.

### Share a screen

A screen is its own broadcast, `u-<me>-screen` (`screenName("u-alice")`), light
by default: 5 fps, 800 kbit/s, up to 1080p, a key frame every 4 s,
`contentHint = "detail"`. A higher frame rate is an explicit option (`fps`,
`minFps`). System audio is off unless `audio: true`.

```ts
import { captureScreen, screenName } from "@softistx/wavix-client";

const stream = await captureScreen(); // ScreenShareError "screen-denied" | "screen-unavailable"
await room.startScreenShare({ stream, onEnded: () => console.log("stopped in the browser") });
room.setSubscriptions([screenName("u-bob")]); // a remote screen, apart from cameras
room.stopScreenShare();
```

`onPeerScreen(owner, on)`, `onScreenEnded` and `onScreenError` report the screens;
`levels()` and the cameras never include them. Needs `me` and a token minted with
`screen: true`.

## Events and exports

The agent publishes JSON messages on the `events` track (`state`, `transcript`,
`reply`, `speech`, `latency`, `error`, `interrupted`, `ping` / `pong`).
`RemoteBroadcast.onEvent` hands you each one, already parsed; `parseEvent`
narrows any unknown JSON to a `WavixEvent` (or `undefined`), for tests and tools:

```ts
import { parseEvent, type Session, type WavixEvent } from "@softistx/wavix-client";

declare const session: Session;

const agent = await session.subscribe("wavix/my-app/room-1/agent");
agent.onEvent((event: WavixEvent) => {
  if (event.type === "transcript" && event.kind === "final") console.log(event.text);
  if (event.type === "state") console.log(event.state); // "listening" | "thinking" | "speaking"
});
agent.onEnded(() => console.log("the agent left the room"));

parseEvent({ type: "state", state: "speaking" }); // { type: "state", state: "speaking" }
parseEvent({ type: "nope" }); // undefined
```

| Export | What it is |
| --- | --- |
| `Session`, `ConnectOptions` | the connection: `connect`, `publish`, `subscribe`, `closed`, `transport`, `fallbackReason`, `close` |
| `LocalBroadcast`, `MicPublisher`, `MicOptions` | what `publish` returns and the microphone publisher it makes |
| `RemoteBroadcast`, `RemoteAudio`, `RemoteAudioOptions`, `PlayoutStats`, `ReceivedFrame` | what `subscribe` returns and the playback of its `audio` track |
| `Playout`, `PlayoutOptions`, `PlayoutSlot` | the pure jitter-buffer scheduler |
| `PeerCall`, `PeerCallOptions`, `PeerSession` | a one-to-one call over a session |
| `RoomCall`, `RoomCallOptions`, `PublishOptions`, `RoomSession`, `RoomError`, `RoomErrorCode`, `DEFAULT_MAX_SUBSCRIPTIONS`, `RemoteParticipant`, `ActiveSpeaker` | a large room: dynamic subscriptions, optional publishing, levels, active speaker |
| `parseEvent`, `WavixEvent`, `AgentState` | the `events` track messages |
| `WEBSOCKET_DELAY_MS`, `TransportInfo`, `TransportName`, `TransportTokens`, `FallbackReason` | the transport race |
| `assertBrowserSupport`, `UnsupportedBrowserError` | the browser check |
| `encodeObject`, `decodeObject`, `HEADER_LEN`, `FRAME_MS`, `SAMPLE_RATE`, `ObjectHeader` | the 8-byte object header, for tests and tools |

## React

`@softistx/wavix-react` wraps this client in hooks (`useVoiceSession`,
`useAudioLevel`) that handle the microphone, the reconnect, the transcript and
the levels. See [its README](../wavix-react/README.md). The errors you can meet
are listed in the [troubleshooting guide](../../docs/troubleshooting.md).
