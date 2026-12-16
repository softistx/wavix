# Large rooms: one to many

One person (or a few) publishes, and up to a few hundred people listen or
watch. Your application keeps the roster and the rules; Wavix carries the
media through your relay.

1. Your API mints each person's tokens with `mintRoomTokens`: a listener gets a
   listen-only grant, a speaker gets a grant to publish their own broadcast.
2. The browser joins with `useRoom` (or `RoomCall` without React) and tells it
   whose broadcasts to subscribe to.
3. To let a listener speak (a hand raised and accepted), your API mints a fresh
   `publish: true` token and the client calls `setPublishing(true)`.

Wavix has no signalling and no roster: who is in the room, who may speak and
who is shown on screen are your application's decisions.

## Your API: credentials for one person

```ts
import { mintRoomTokens } from "@softistx/wavix-server";

// GET /api/rooms/:roomId/credentials?publish=true
export async function credentials(roomId: string, me: string, canSpeak: boolean) {
  // Check that `me` is the signed-in user, and that a publisher is allowed to speak.
  const tokens = await mintRoomTokens(minter, {
    roomId,
    me,
    publish: canSpeak, // default false: listen-only, no publish grant at all
    listen: "all", // or an array of up to 32 user ids; "all" is the default
    lim: canSpeak ? { maxKbps: 1500 } : undefined, // a video publisher needs more than the relay default
  });
  // tokens.token -> { webtransport, websocket }; tokens.room -> "r-<roomId>"
  // tokens.self  -> "u-<me>", or undefined when listen-only
  // tokens.listen -> ["*"] or the "u-<id>" names
  return tokens;
}
```

A listen-only token carries `pubs: []`: the relay refuses any publish even from
a modified client. A publisher may publish only their own broadcast. Mint on
every connection attempt, reconnects included; a token is single use and lives
60 seconds.

## The browser

```tsx
import { useRoom } from "@softistx/wavix-react";

function Room({ roomId, speakers }: { roomId: string; speakers: string[] }) {
  const room = useRoom({
    // Called for every connection attempt; `publish` says what this one is for.
    getCredentials: ({ publish, reconnect }) =>
      fetch(`/api/rooms/${roomId}/credentials?publish=${publish}&reconnect=${reconnect}`).then(
        (r) => r.json(),
      ),
  });

  // Subscribe to the people you want to see and hear, from your roster.
  useEffect(() => {
    if (room.state === "live") room.setSubscriptions(speakers.map((id) => `u-${id}`));
  }, [room.state, speakers]);

  if (room.state === "idle") return <button onClick={() => void room.join()}>Join</button>;
  return (
    <div>
      {speakers.map((id) => (
        <canvas key={id} ref={room.videoRef(`u-${id}`)} />
      ))}
      <button onClick={() => void room.setPublishing(!room.publishing)}>
        {room.publishing ? "Stop speaking" : "Speak"}
      </button>
      <button onClick={room.leave}>Leave</button>
    </div>
  );
}
```

Without React, `RoomCall.join(session, options)` offers the same: `subscribe`,
`unsubscribe`, `setSubscriptions(names)` (it diffs the set), `startPublishing`,
`stopPublishing`, `levels()` and `activeSpeaker()`.

### What a room client does

- **A dynamic subscription set.** `setSubscriptions` adds and removes
  broadcasts; each is one media subscription. The client refuses more than 64 at
  once (`room-full`, `maxSubscriptions` raises it): show the active speaker and
  a page of tiles, not 250 videos.
- **Publishing is optional and switchable.** `join()` never asks for the
  microphone. `setPublishing(true)` asks your API for a publishing token,
  reconnects, then captures the microphone. If your API refuses, the room goes
  on listening and `publishError` and `onPublishError` report it
  (`publish-refused`, `mic-denied`).
- **Levels and active speaker.** `levels()` gives each subscribed broadcast's
  level; `activeSpeaker()` picks one with hysteresis (a challenger needs 1.5
  times the holder's level, and a silent holder keeps the floor for 800 ms), so
  a tile does not flicker between two people.
- **Reconnects** restore the subscriptions, the canvases, the mute state and
  the publishing wish.

### Who is there

The relay does not list the broadcasts of a room to a client: the application
passes the names it wants, from the roster it already holds (or from the
presence events, see [session events](session-events.md)). A subscription to a
person who has not started publishing yet waits until they do.

## How far it goes

`scripts/loadtest-room.ts` runs one video and audio publisher and N subscribers,
each with its own QUIC session, against a local relay:

```sh
cargo build --release -p wavix-relay -p wavix-loadtest
bun scripts/loadtest-room.ts --subscribers 250 --seconds 30
```

It prints one JSON document: delivered frames per second, the payload rate, the
publish-to-receive latency and the relay's CPU and memory sampled each second.

Measured on one laptop (18 cores), release build, `wavix-relay --dev`, a
1.2 Mbit/s 24 fps video with a 2 s group of pictures plus 50 audio objects a
second per subscriber, a 30 s window, the load generator on the same machine:

| Subscribers | Delivered video | Relay CPU (mean / max, % of one core) | Relay memory (mean / max) | Payload out | Latency p50 / p95 / p99 |
| --- | --- | --- | --- | --- | --- |
| 50 | 24.0 fps, 99.99% | 151 / 188 | 46 / 52 MB | 61 Mbit/s | 4 / 7 / 36 ms |
| 100 | 24.0 fps | 312 / 334 | 68 / 76 MB | 123 Mbit/s | 7 / 25 / 70 ms |
| 250 | 24.0 fps (min 23.97), 100% received | 717 / 804 | 133 / 152 MB | 307 Mbit/s | 21 / 156 / 198 ms |

What it says for planning:

- **Egress per subscriber:** about 1.23 Mbit/s for this video and audio, so
  about 307 Mbit/s (about 38 MB/s, about 138 GB an hour) per relay at 250. Add
  about 5% for UDP and QUIC headers. Audio only is about 27 kbit/s per
  subscriber, 6.8 Mbit/s for 250.
- **CPU:** about 3% of a core per video subscriber, so a 250-listener video room
  wants 8 cores of a relay, and more headroom than that for a shared host. A 4
  vCPU machine does not carry 250 video listeners at this rate: split the room
  across relays, lower the bitrate or serve video to fewer people. The audio
  figure was not measured for CPU; it is far lower since the bytes are 45 times
  fewer.
- **Memory:** about 20 MB plus 0.5 MB per subscriber.
- **Fan-out is flat in latency until the CPU saturates:** the tail (p95, p99)
  grows first, as the relay's cores fill.

These are floors, not guarantees: the run is on loopback (no loss, no real
network), the load generator shares the CPU, and `--dev` does no token checks
or limit counting. It was not run against a production configuration.

### Raise the relay's limits first

A production relay (`--jwks`, `--audience`) refuses a big room unless you
raise, in its configuration:

- `max_sessions` (default 256): one session per listener, plus publishers.
- `connections_per_minute` (default 60 per source address): a school or an
  office behind one address hits it when a class joins at once.
- `max_kbps` / `WAVIX_RELAY_MAX_KBPS` (default 256 kbit/s per session): a video
  publisher needs 1500 or more, or a `lim.maxKbps` in its token.

Measure with your own limits and your own network before you promise a room
size.
