# @softistx/wavix-react

React hooks for a live voice session with a Wavix agent. They hold the state
machine and the audio plumbing and expose exactly what a UI needs: the state,
the transcript and the reply text, mute, end, and the microphone and agent
levels. They render nothing: bring your own components.

```sh
bun add @softistx/wavix-react   # peers: react ^19; it depends on @softistx/wavix-client
```

## A session in one component

```tsx
import { useAudioLevel, useVoiceSession, VoiceSessionProvider } from "@softistx/wavix-react";

// Your API starts the agent and mints the tokens (see docs/guide/add-a-voice-agent.md).
async function getSession() {
  const response = await fetch("/api/voice/start", { method: "POST" });
  if (!response.ok) throw new Error(`start refused: ${response.status}`);
  return response.json(); // { url, token, user, root? }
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
| `root` | the room's broadcast root, `wavix/<app>/<room>` (default: the path of `url`) |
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
`state: "ended"` and `endReason: "agent-left"`; `onAgentLeft` is not retried.
An `onEvent` that throws is logged and never stops the session. The microphone is acquired first and
`getSession` runs after it, so a permission prompt never eats the token's life.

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
| `agentError` | the code of the agent's latest turn failure (the session goes on) |
| `start()`, `end()` | start and end the session; `start()` works again after `ended` or `error` |
| `setMuted(bool)`, `toggleMute()` | mute through the track, so no audio is sent |
| `levels` | the level reader, for `useAudioLevel` outside a provider |

Error codes: `get-session-failed`, `mic-denied`, `mic-unavailable`,
`connect-failed`, `agent-timeout`, `connection-lost`. See the
[troubleshooting guide](../../docs/troubleshooting.md).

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

## `VoiceSessionProvider`

Lets `useAudioLevel` find the session of a `useVoiceSession` below the same
provider, and takes an optional `client` (see below). One provider holds one
session.

## Testing a UI: the client seam

`useVoiceSession` talks to a `VoiceClient`, which has one method,
`connect(getCredentials, handlers)`. `createBrowserClient()` is the real one;
hand a fake to the provider (or to the hook as `client`) to test a screen
without a microphone or a relay:

```tsx
<VoiceSessionProvider client={fakeClient /* a VoiceClient you wrote for the test */}>
  <Call />
</VoiceSessionProvider>
```

`createBrowserClient({ audio, agentTimeoutMs, onFrame })` accepts the
`getUserMedia` constraints, how long to wait for the agent (default 15 s) and a
callback for every frame of the agent's voice. `createVoiceController` is the
framework-free state machine under the hook, for other UI libraries.

See also [`@softistx/wavix-client`](../wavix-client/README.md) (the browser
session the hooks drive) and [`@softistx/wavix-server`](../wavix-server/README.md)
(minting tokens on your API).

`@softistx/wavix-client` has `zod` as a peer dependency (its transport imports
`zod/mini`); install it beside it.
