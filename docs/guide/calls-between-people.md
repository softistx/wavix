# Calls between people

Two signed-in users talk, with or without video. Your application does three
things; Wavix does the media.

1. Your API mints a pair of tokens for each person with `mintCallTokens`.
2. Your application carries the ringing itself: who calls whom, accept, decline
   and hang-up travel on your own channel (a notification, a socket, a
   mutation). Wavix has no signalling.
3. Once the call is accepted, both sides use `useCall` and call `join()` from a
   click.

All media goes through your relay, for audio and video alike; see
[ADR 0006](../adr/0006-one-to-one-call-media-through-the-relay.md). For a
video call, the relay's bitrate cap must allow it (architecture
[section 2.3](../architecture.md#23-video)).

## Your API: credentials for one person

Mint on every connection attempt, reconnects included: a token is single use and
lives 60 seconds. Check that the signed-in user is one of the two people of the
call before minting. The options and rules of `mintCallTokens` are in the
[`wavix-server` README](../../packages/wavix-server/README.md#mint-a-calls-tokens).

```ts
import { callRoom, mintCallTokens } from "@softistx/wavix-server";

// GET /api/calls/:callId/credentials
export async function credentials(callId: string, me: string, peer: string) {
  const tokens = await mintCallTokens(minter, { callId, me, peer });
  return {
    // The URL dials the room: the relay admits a token only at its room's path.
    url: `https://relay.example.com/wavix/my-app/${callRoom(callId)}`,
    token: tokens.token, // { webtransport, websocket }
    me: tokens.self,
    peer: tokens.peerBroadcast,
  };
}
```

The broadcast names (`me`, `peer`) are relative to the room the `url` dials,
so no `root` is needed. Leave it out, or pass `root: ""`: a `root` is only a
prefix under the room, never the room path itself (that path would be doubled and
fall outside the token's grant, so no media would flow).

## Your UI: join and talk

Both people call `join()` once your signalling says the call is on. The first
one in waits for the other (`waiting-peer`).

```tsx
import { useCall } from "@softistx/wavix-react";

export function Call({ callId }: { callId: string }) {
  const call = useCall({
    video: true,
    getCredentials: ({ reconnect }) =>
      fetch(`/api/calls/${callId}/credentials?reconnect=${reconnect}`).then((r) => r.json()),
  });

  if (call.state === "idle") return <button onClick={() => void call.join()}>Join</button>;
  if (call.state === "ended" || call.state === "error") return <p>Call over ({call.endReason ?? call.error?.code})</p>;
  return (
    <>
      <canvas ref={call.remoteVideoRef} hidden={!call.remoteCamera} />
      <button onClick={call.toggleMute}>{call.muted ? "Unmute" : "Mute"}</button>
      <button onClick={call.hangUp}>Hang up</button>
    </>
  );
}
```

Mute, levels, the camera, reconnection and the error codes are described in the
[`wavix-react` README](../../packages/wavix-react/README.md#usecalloptions-a-one-to-one-call).
When your signalling says a person hung up or declined, call `hangUp()` on the
other side too; when the other broadcast disappears, `useCall` ends with
`endReason: "peer-left"` by itself.

## Sharing a screen

Either person can share a screen as its own broadcast, `u-<me>-screen`, beside
the microphone and the camera. It is opt-in: your API grants it, and mints
**both** people with it, since it also grants watching the other's screen.

```ts
const tokens = await mintCallTokens(minter, { callId, me, peer, screen: true });
return {
  url: `https://relay.example.com/wavix/my-app/${callRoom(callId)}`,
  token: tokens.token,
  me: tokens.self,
  peer: tokens.peerBroadcast,
  screen: tokens.screenSelf, // "u-<me>-screen"
};
```

With `screen: true`, a user id may not end in `-screen`. A call whose credentials
carry no `screen` behaves as one without this feature: nothing is watched, and
`startScreenShare` only sets `screenError` (`screen-unavailable`).

```tsx
const call = useCall({ getCredentials, screenAudio: false });

// From the click itself: the browser's picker opens at once. Do not await first.
<button onClick={() => void (call.sharing ? call.stopScreenShare() : call.startScreenShare())}>
  {call.sharing ? "Stop sharing" : "Share screen"}
</button>
<canvas ref={call.remoteScreenRef} hidden={!call.remoteScreen} />
```

- `startScreenShare` does nothing before the call is joined or while it
  reconnects.
- The browser's own "stop sharing" sets `sharing` to `false`, with no error.
- A refused picker (`screen-denied`) or a failed capture or encoder
  (`screen-unavailable`) sets `screenError` and calls `onScreenError`. The
  microphone, the camera and the call go on.
- A share survives a reconnect without a new picker. It stops on `hangUp()`, on
  unmount, and when fresh credentials no longer carry `screen`.

The screen is encoded as in a room, light by default (see
[large rooms](large-rooms.md#sharing-a-screen)). The relay's bitrate cap must
allow it beside the camera. Without React, pass `peerScreen: true` to
`PeerCall.join` and use `call.startScreenShare({ stream })`, `stopScreenShare()`
and `setRemoteScreenCanvas(canvas)`.
