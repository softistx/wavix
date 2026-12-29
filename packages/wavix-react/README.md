# @softistx/wavix-react

React hooks for a live voice session with a Wavix agent. They hold the state
machine and the audio plumbing and expose exactly what a UI needs: the state,
the transcript and the reply text, mute, end, and the microphone and agent
levels. They render nothing: bring your own components.

## Install

```sh
bun add @softistx/wavix-react zod react
```

Required peers: `react` (`^19.0.0`) and `zod` (`^4.5.0`, used by the transport of
`@softistx/wavix-client`, which installs with this package). Your API mints the
tokens with [`@softistx/wavix-server`](../wavix-server/README.md).

## A session in one component

```tsx
import {
  useAudioLevel,
  useVoiceSession,
  type VoiceCredentials,
  VoiceSessionProvider,
} from "@softistx/wavix-react";

// Your API starts the agent and mints the tokens (see docs/guide/add-a-voice-agent.md).
async function getSession(): Promise<VoiceCredentials> {
  const response = await fetch("/api/voice/start", { method: "POST" });
  if (!response.ok) throw new Error(`start refused: ${response.status}`);
  return (await response.json()) as VoiceCredentials; // { url, token, user, root? }
}

function Call() {
  const voice = useVoiceSession({ getSession });
  const mic = useAudioLevel("mic"); // 0..1, once per animation frame

  if (voice.state === "idle" || voice.state === "ended") {
    return <button onClick={() => void voice.start()}>Talk</button>;
  }
  return (
    <>
      <p>{voice.state}</p>
      <p>You: {voice.transcript}</p>
      <p>Agent: {voice.reply}</p>
      <meter min={0} max={1} value={mic} />
      <button onClick={voice.toggleMute}>{voice.muted ? "Unmute" : "Mute"}</button>
      <button onClick={voice.end}>Hang up</button>
    </>
  );
}

export const App = () => (
  <VoiceSessionProvider>
    <Call />
  </VoiceSessionProvider>
);
```

Call `start()` from a click: browsers let a page capture the microphone and play
audio only after a user gesture.

## `useVoiceSession(options)`

```ts
const voice = useVoiceSession({
  getSession,                       // required: ({ reconnect, previous }) => Promise<VoiceCredentials>
  reconnect: { attempts: 2, delayMs: 500 }, // default; `false` turns it off
  autoStart: false,                 // start on mount (needs a prior gesture)
  onError: (error) => console.warn(error.code), // or your reporting
  onEvent: (event) => {},           // every event of the agent
});
```

`getSession` returns the credentials your API produced:

| Field | Meaning |
| --- | --- |
| `url` | the relay's https URL |
| `token` | from `mintForTransports` (or `mint`); omit against a dev relay |
| `root` | a prefix under the dialled room for the broadcast names (default `""`: names are relative to the room `url` dials; never the room path itself) |
| `user` | the broadcast the user publishes under the root, e.g. `u-42` |
| `agent` | the agent's broadcast (default `agent`) |
| `certificateFingerprint` | hex SHA-256 of a self-signed certificate (dev only) |

It is called for **every** connection attempt, reconnects included, because a
token is single use and lives 60 seconds. It receives `{ reconnect, previous }`:
`reconnect` is `true` for an automatic retry and `previous` holds the credentials
of the attempt that dropped (`undefined` on the first). Make your API idempotent
per conversation: a retry mints a fresh token for the same room, it never starts
a second agent. A `VoiceSessionProvider` serves one `useVoiceSession`; a second
registration throws, so give each session its own provider.

When the agent's broadcast ends (it left or crashed) the session ends with
`state: "ended"` and `endReason: "agent-left"`, and is not retried. (`onAgentLeft`
is a handler of the `VoiceClient` seam below, not an option of the hook: read
`endReason`.) A clean close within 150 ms of the agent's broadcast ending still
counts as `agent-left`; a drop a few milliseconds later reconnects instead.

An `onEvent` that throws is logged and never stops the session. The microphone
is acquired first and `getSession` runs after it, so a permission prompt never
eats the token's life.

The returned object:

| Member | Meaning |
| --- | --- |
| `state` | `idle`, `connecting`, `listening`, `thinking`, `speaking`, `ended`, `error` |
| `transcript`, `reply` | the user's words and the agent's answer in the latest turn |
| `turns` | every turn: `{ turn, user, userFinal, agent, interrupted }` |
| `userSpeaking` | true while the agent hears the user |
| `muted` | the microphone is muted |
| `transport` | `{ transport: "webtransport" \| "websocket", fallbackReason?, connectMs }` |
| `reconnects` | how many times the connection was re-established |
| `latency` | the agent's latest per-stage latency, in ms |
| `error` | `{ code, message }` when `state` is `error` |
| `endReason` | `"agent-left"` when `state` is `ended` and the user did not end it |
| `agentError` | the code of the agent's latest turn failure (the session goes on) |
| `start()`, `end()` | start and end the session; `start()` works again after `ended` or `error` |
| `setMuted(bool)`, `toggleMute()` | mute through the track, so no audio is sent |
| `levels` | the level reader, for `useAudioLevel` outside a provider |

Error codes: `get-session-failed`, `mic-denied`, `mic-unavailable`,
`unsupported-browser`, `connect-failed`, `agent-timeout`, `connection-lost`. See
the [troubleshooting guide](../../docs/troubleshooting.md). `mic-denied`,
`mic-unavailable` and `unsupported-browser` are never retried.

## Browser support

The session needs WebCodecs audio (`AudioEncoder`, `AudioDecoder`, `AudioData`),
`AudioContext` and `getUserMedia`. When one is missing `start()` fails at once,
before the microphone prompt, with `error.code === "unsupported-browser"`.
Chromium (Chrome, Edge) is the only browser verified end to end; Firefox and
Safari capture through an AudioWorklet loaded from a `blob:` module, so a strict
Content-Security-Policy needs `script-src blob:`. Details in
[the client README](../wavix-client/README.md#browser-support) and
[the architecture](../../docs/architecture.md#61-browser-support).

Unmounting the component ends the session and releases the microphone. The
hook is safe under React's StrictMode double effects.

## `useAudioLevel(source, options?)`

```tsx
function Bars() {
  const mic = useAudioLevel("mic");     // the user's microphone
  const agent = useAudioLevel("agent"); // the agent's voice
  return <Visualizer user={mic} agent={agent} />; // your component
}
```

Returns a number from 0 to 1 at animation-frame rate, on a decibel scale
(about -48 dBFS to 0), with a fast attack and a slow release so a bar does not
flicker, quantised to 0.01 so a component re-renders only when the value moves.
It reads the provider's session; pass `{ session: voice.levels }` to use it
without a provider, `{ enabled: false }` to stop the animation loop, and
`{ releaseMs }` to tune the fall. Only the component that calls it re-renders.

## `useCall(options)`: a one-to-one call

`useCall` is for a call between two people (the agent hooks above are for a
voice agent). Mint each person's tokens with `mintCallTokens` on your API;
ringing, accepting and declining are your application's own signalling. Call
`join()` from a click on both sides once the call is accepted.

```tsx
import { useCall } from "@softistx/wavix-react";

function CallScreen({ callId, me, peer }: { callId: string; me: string; peer: string }) {
  const call = useCall({
    // Called for every connection attempt, a reconnect included (tokens are single use).
    getCredentials: ({ reconnect }) =>
      fetch(`/api/calls/${callId}/credentials?reconnect=${reconnect}`).then((r) => r.json()),
  });

  if (call.state === "idle") return <button onClick={() => void call.join()}>Join</button>;
  return (
    <div>
      <p>{call.state}</p>
      <Meter local={call.localLevel} remote={call.remoteLevel} /> {/* your component */}
      <button onClick={call.toggleMute}>{call.muted ? "Unmute" : "Mute"}</button>
      <button onClick={call.hangUp}>Hang up</button>
    </div>
  );
}
```

### Video

`useCall({ video: true })` joins with the camera on, or call `toggleCamera()` /
`setCamera(on)` at any time. `localPreview` is a muted stream for a self-view,
`remoteCamera` says the other person's camera is on, and `remoteVideoRef`
attaches their picture to a canvas.

```tsx
<video autoPlay muted playsInline ref={(el) => { if (el) el.srcObject = call.localPreview ?? null; }} />
<canvas ref={call.remoteVideoRef} hidden={!call.remoteCamera} />
<button onClick={() => void call.toggleCamera()}>{call.cameraOn ? "Camera off" : "Camera on"}</button>
```

A refused or missing camera sets `cameraError` (`camera-denied`,
`camera-unavailable`; also passed to `onCameraError`) and the call goes on as an
audio call. The relay's bitrate cap must allow video (see the relay README).

### Screen share

When your API mints both people with `mintCallTokens(minter, { ..., screen: true })`
and returns `screen: tokens.screenSelf`, either side can share a screen:

```tsx
<button onClick={() => void call.startScreenShare()}>Share screen</button> {/* from the click */}
<button onClick={() => void call.stopScreenShare()}>Stop</button>
<canvas ref={call.remoteScreenRef} hidden={!call.remoteScreen} />
```

`sharing` says this side shares, `remoteScreen` that the other does. The browser's
"stop sharing" ends it with no error; a failure sets `screenError`
(`screen-denied`, `screen-unavailable`; also passed to `onScreenError`) and the
call goes on. `screenAudio: true` also shares the tab's or system's sound. A share
survives a reconnect. Without `screen` in the credentials nothing changes
([guide](../../docs/guide/calls-between-people.md#sharing-a-screen)).

`getCredentials` returns `{ url, token, certificateFingerprint?, root?, me, peer, screen? }`.
`state` is `idle`, `connecting`, `waiting-peer`, `live`, `reconnecting`,
`ended` or `error`. The first person in sits in `waiting-peer` (60 s by default,
then `error` with code `peer-timeout`). When the other broadcast goes away the call
ends with `endReason: "peer-left"`; a dropped link reconnects (twice by default,
`reconnect: { attempts, delayMs }`) and asks `getCredentials` again. The microphone
stays open across a reconnect and is released when the call ends or the component
unmounts. Error codes: `get-credentials-failed`, `mic-denied`, `mic-unavailable`,
`unsupported-browser`, `connect-failed`, `peer-timeout`, `connection-lost`.

Also returned: `muted`, `setMuted`, `toggleMute`, `transport`, `reconnects`,
`error`, `endReason`, `localLevel` and `remoteLevel` (0 to 1, animation-frame rate
while in the room). For tests, pass a fake `client` (a `CallClient`) as for
`useVoiceSession`.

## `useRoom(options)`: a large room

For one or a few speakers and many listeners ([guide](../../docs/guide/large-rooms.md)).
Mint the tokens with `mintRoomTokens`; `getCredentials` receives `{ publish,
reconnect }` and returns `{ url, token, root, me }`.

```tsx
import { useRoom } from "@softistx/wavix-react";

function Room({ roomId, speakers }: { roomId: string; speakers: string[] }) {
  const room = useRoom({
    getCredentials: ({ publish }) =>
      fetch(`/api/rooms/${roomId}/credentials?publish=${publish}`).then((r) => r.json()),
  });
  // join() from a click, then:
  // room.setSubscriptions(speakers.map((id) => `u-${id}`));
  // <canvas ref={room.videoRef("u-bob")} />
  // room.startScreenShare() / stopScreenShare(): a screen as its own broadcast
//   (u-<me>-screen); room.sharing, room.screens, room.screenRef("u-bob").
// room.startCamera() / stopCamera() / toggleCamera(): this side's camera on the
//   microphone's broadcast; room.cameraOn, room.localPreview (self-view stream).
// room.setPublishing(true) asks for a publishing token and reconnects.
  return <button onClick={() => void room.join()}>{room.state}</button>;
}
```

It returns the state (`idle`, `connecting`, `live`, `reconnecting`, `ended`,
`error`), `publishing`, `muted`, `peers`, `cameras`, `publishError`,
`subscribeErrors`, and `join`, `leave`, `setSubscriptions`, `setPublishing`,
`setMuted`, `toggleMute`, `videoRef(name)`, `startScreenShare`, `stopScreenShare`,
`sharing`, `screens`, `screenError`, `screenRef(name)`, `startCamera`, `stopCamera`,
`setCamera(on)`, `toggleCamera`, `cameraOn`, `localPreview`, `cameraError`, `localLevel()`, `levels()` and
`activeSpeaker()`. Error codes: `room-full`, `publish-refused`, `screen-denied`, `screen-unavailable`, `camera-denied`, `camera-unavailable`, plus the
connection codes of `useCall`. Listening never asks for the microphone; if
publishing is refused, the room goes on listening.

## `VoiceSessionProvider`

Lets `useAudioLevel` find the session of a `useVoiceSession` below the same
provider, and takes an optional `client` (see below). One provider holds one
session.

## Testing a UI: the client seam

`useVoiceSession` talks to a `VoiceClient`, which has one method,
`connect(getCredentials, handlers)`. `createBrowserClient()` is the real one;
hand a fake to the provider (or to the hook as `client`) to test a screen
without a microphone or a relay. A fake that wants the hook to show a given
error code throws a `VoiceSessionError`:

```tsx
import type { ReactElement } from "react";
import {
  type VoiceClient,
  VoiceSessionError,
  VoiceSessionProvider,
} from "@softistx/wavix-react";

declare const Call: () => ReactElement; // the component under test

const deniedMicrophone: VoiceClient = {
  async connect() {
    throw new VoiceSessionError("mic-denied", "the user refused the microphone");
  },
};

export const Screen = () => (
  <VoiceSessionProvider client={deniedMicrophone}>
    <Call />
  </VoiceSessionProvider>
);
```

`VoiceHandlers.onAgentLeft` is how a client tells the controller the agent's
broadcast went away while the link is up.

`createBrowserClient({ audio, agentTimeoutMs, onFrame })` accepts the
`getUserMedia` constraints, how long to wait for the agent (default 15 s) and a
callback for every frame of the agent's voice. `createVoiceController` is the
framework-free state machine under the hook, for other UI libraries.

See also [`@softistx/wavix-client`](../wavix-client/README.md) (the browser
session the hooks drive) and [`@softistx/wavix-server`](../wavix-server/README.md)
(minting tokens on your API).
