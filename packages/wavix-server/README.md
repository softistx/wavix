# @softistx/wavix-server

Mints the short-lived tokens a Wavix relay checks. It runs on your application's
API, next to the session start: your API decides who may join which room, then
signs a token that says so. The relay verifies it offline with your public key.

## Install

```sh
bun add @softistx/wavix-server
```

No peers. It needs Node 20 or later, or Bun: the key work uses WebCrypto's
Ed25519, and the token and brain code use `Buffer` and web-standard
`Request` / `Response`.

## Mint a token

```ts
import { createMinter } from "@softistx/wavix-server";

const minter = await createMinter({
  keyFile: "/run/secrets/wavix-key.json", // JWK, mode 0600, never committed
  kid: "2026-12",
  app: "my-app",
  audience: "https://relay.example",
});

const token = await minter.mint({
  sub: "u-42",
  room: "conversation-7",
  pubs: ["u-42"], // broadcasts it may publish, relative to the room
  subs: ["agent"], // broadcasts it may subscribe to
  lim: { maxSeconds: 1800, maxKbps: 64 }, // optional: lower the relay's session caps
});
// The client dials https://relay.example/wavix/my-app/conversation-7?jwt=<token>

// A browser races WebTransport against a WebSocket: give it one token per
// transport (same grant, two jtis), so a late WebTransport admission cannot
// burn the token the WebSocket needs.
const tokens = await minter.mintForTransports({
  sub: "u-42",
  room: "conversation-7",
  pubs: ["u-42"],
  subs: ["agent"],
});
// -> { webtransport: "...", websocket: "..." }; hand both to Session.connect({ token: tokens })
```

## The brain port

The agent POSTs each turn to the application's brain and reads a
`text/event-stream` answer: `delta` events (`{ "text" }`), then `done`, or
`error` (`{ "code" }`). The package ships the request and event types
(`BrainRequest`, `BrainEvent`, `BrainHandler`), `sseFrame` to write one event,
`brainRequestProblem` to check a body, and a fake brain for tests and demos.

A request names its `speaker`; in a run started with
[`listen` and `address`](../../crates/wavix-agent/README.md#voice-sessions-in-a-room)
it also carries `addressed` and `context`. `VoiceSessionStart` types the body
that starts a voice run:

```ts
import type { VoiceSessionStart } from "@softistx/wavix-server";

const start: VoiceSessionStart = {
  token,
  relay,
  room,
  listen: "all",
  address: { names: ["Marvin"], followUpMs: 8000 },
  contextUtterances: 10,
  brain: "main",
  language: "en",
};
```

A brain handler is an async generator; `sseFrame` turns its events into the
stream the agent reads:

```ts
import {
  type BrainEvent,
  type BrainHandler,
  type BrainRequest,
  brainRequestProblem,
  sseFrame,
} from "@softistx/wavix-server";

const brain: BrainHandler = async function* (request, signal) {
  if (signal.aborted) return; // the user talked over the previous reply
  yield { type: "delta", text: `You said: ${request.text}. ` };
  yield { type: "done" };
};

export async function handleTurn(request: Request): Promise<Response> {
  const body: unknown = await request.json();
  if (brainRequestProblem(body) !== null) return new Response(null, { status: 400 });
  const encoder = new TextEncoder();
  const events = brain(body as BrainRequest, request.signal);
  const stream = new ReadableStream<Uint8Array>({
    async start(controller) {
      try {
        for await (const event of events as AsyncIterable<BrainEvent>) {
          controller.enqueue(encoder.encode(sseFrame(event)));
        }
      } catch {
        controller.enqueue(encoder.encode(sseFrame({ type: "error", code: "model-failed" })));
      }
      controller.close();
    },
  });
  return new Response(stream, { headers: { "content-type": "text/event-stream" } });
}
```

`handleTurn` is a web-standard `(Request) => Promise<Response>`: it runs as is
under Bun, Deno, Hono and other `fetch`-style servers. On Node, mount it through
an adapter that speaks `Request` / `Response` (for example `@hono/node-server`'s
`serve({ fetch: handleTurn, port: 8788 })`); `createFakeBrain().handle` is the
same shape. For tests and demos:

```ts
import { createFakeBrain } from "@softistx/wavix-server";

const brain = createFakeBrain({ bearer: "…", reply: "Hello, how can I help?" });
Bun.serve({ port: 8788, fetch: (request) => brain.handle(request) });
```

Without `reply` it echoes what it heard; `errorCode` makes every turn fail
with that code; `deltaDelayMs` spaces the deltas; `brain.requests` and
`brain.aborted` tell what it received.

## The transcript sink

A transcribe session of the agent (`mode: "transcribe"`) listens to a room
without speaking, and POSTs each utterance to a sink your application serves.
Mint its token with `subs` for the speakers and an empty `pubs`: it publishes
nothing. With `listen: "all"`, `subs` is `["*"]` (`*` matches one whole
broadcast name, never a prefix such as `u-*`); with a list, name those ids.

```ts
const listener = await minter.mint({
  sub: "agent",
  room: "conversation-7",
  pubs: [],
  subs: ["*"],
});
```

```ts
import {
  type TranscriptSegment,
  transcriptSegmentProblem,
} from "@softistx/wavix-server";

// Your own: the sink's bearer, and where a segment is kept.
declare const sinkSecret: string;
declare const store: (segment: TranscriptSegment) => Promise<void>;

export async function segments(request: Request): Promise<Response> {
  if (request.headers.get("authorization") !== `Bearer ${sinkSecret}`) {
    return new Response(null, { status: 401 });
  }
  const body: unknown = await request.json();
  if (transcriptSegmentProblem(body) !== null) {
    return new Response(null, { status: 400 });
  }
  const segment = body as TranscriptSegment;
  // A post is retried: store it once per (session, segment).
  await store(segment);
  return new Response(null, { status: 204 });
}
```

The agent retries a 5xx, 408, 429 or an unreachable sink; any other status
drops the segment. `createFakeTranscriber({ bearer?, failures? })` is the same
handler for your specs: mount `handle`, then read `segments` (each kept once)
and `posts`.

## Mint a call's tokens

For a one-to-one call, `mintCallTokens` mints the pair of tokens one caller
needs. The room is `c-<callId>`; each person may publish only their own
broadcast (`u-<me>`) and subscribe only to the other's (`u-<peer>`), so neither
can speak as the other or listen in on a third person.

```ts
import { callRoom, mintCallTokens } from "@softistx/wavix-server";

// In your API, once per person and per connection attempt (a token is single use).
const tokens = await mintCallTokens(minter, {
  callId: "42",
  me: "alice",
  peer: "bob",
  lim: { maxKbps: 64 }, // optional
});
// tokens.token         -> { webtransport, websocket }
// tokens.room          -> "c-42" (same as callRoom("42"))
// tokens.self          -> "u-alice", tokens.peerBroadcast -> "u-bob"
```

Ids are 1 to 60 characters from `A-Z a-z 0-9 . _ : @ -`; `me` and `peer` must differ.

`screen: true` also lets the person publish `u-<me>-screen` (`tokens.screenSelf`,
return it as the `screen` of `useCall`'s credentials) and subscribe to
`u-<peer>-screen`. Mint both people with it. A user id may then not end in
`-screen`.
Ringing, accepting and declining stay in your application.

## Mint a room's tokens

For one or a few speakers and many listeners, `mintRoomTokens` mints one
person's tokens. The room is `r-<roomId>`. A listener (the default) gets a
listen-only grant with no publish right; a speaker (`publish: true`) may publish
only their own broadcast `u-<me>`. `listen` is `"all"` (default) or up to 32 user
ids.
`screen: true` also grants publishing `u-<me>-screen` (`tokens.screenSelf`);
`listenScreens` (default true) makes an explicit `listen` list cover each person's
screen too, which caps it at 16 ids. A user id may not end in `-screen`.

```ts
import { mintRoomTokens, roomName } from "@softistx/wavix-server";

const tokens = await mintRoomTokens(minter, {
  roomId: "42",
  me: "alice",
  publish: false, // listen-only
  listen: "all",
  lim: { maxKbps: 1500 }, // optional
});
// tokens.room -> "r-42" (roomName("42")), tokens.self -> undefined, tokens.listen -> ["*"]
```

To let a listener speak, mint a fresh token with `publish: true`. See
[large rooms](../../docs/guide/large-rooms.md).

## Key file

A JSON JWK `{ "kty": "OKP", "crv": "Ed25519", "d": "...", "x": "..." }` with
mode 0600. `createMinter` checks the mode, the shape, and that `d` yields `x`, so
a bad deployment fails at start. `generateKeyFile(path)` writes a new one.

## The relay's JWKS

`minter.jwks()` returns `{ keys: [publicJwk] }`; merge the entries of all your
keys into the file you mount in the relay (`--jwks`). Rotate by adding the new
key, switching `kid`, and removing the old key after 60 seconds.

## Rules

- A token lives 60 seconds by default and at most (`ttlSeconds`, 1 to 60) and
  names one room.
- `pubs` and `subs` are broadcast paths relative to the room. `*` is one
  segment and a last `**` any run: `agent`, `u-42`. A pattern matches
  the whole broadcast path: `agent/*` covers `agent/audio` but **not** the
  broadcast named `agent`.
- `lim` lowers the relay's caps for one session: `maxSeconds` (the relay's
  default is 2 h) and `maxKbps`; it can only lower them. The token itself only
  admits the connection.
- `mintForTransports` is for users and refuses `sub: "agent"` (`cannot mint a
  user token: "agent" is the agent's id`). The agent's own token is made with
  `mint({ sub: "agent", ... })`, which mints any `sub`: never pass a `sub` taken
  from client input.
- A token is single use (`jti`): mint a new one for every connection attempt, and
  use `mintForTransports` for a client that races WebTransport and WebSocket.

## Checking a token

`verifyToken` applies the relay's rules in TypeScript (the same order, the same
fixtures), for tests and tools. It does not check the room or replays: those
are the relay's, at admission. It throws a `TokenError` whose `reason` is the
label the relay counts:

```ts
import { createMinter, TokenError, verifyToken } from "@softistx/wavix-server";

declare const minter: Awaited<ReturnType<typeof createMinter>>;
declare const token: string;

try {
  const claims = await verifyToken(token, {
    jwks: minter.jwks(),
    audience: "https://relay.example",
    now: Math.floor(Date.now() / 1000),
  });
  console.log(claims.sub, claims.room);
} catch (error) {
  if (error instanceof TokenError) console.warn(error.reason); // "expired", "bad-signature", ...
}
```

`reason` is one of `malformed`, `bad-header`, `unknown-kid`, `bad-signature`,
`wrong-audience`, `wrong-issuer`, `expired`, `not-yet-valid`,
`lifetime-too-long`, `bad-claims` ([what each means](../../docs/troubleshooting.md)).

## Receiving session events

The relay posts a signed `session.opened` / `session.closed` to your API.
`verifyRelayEvent` checks the signature and the timestamp and returns the typed
event; it throws a `RelayEventError` (`reason`: `missing-header`, `unknown-key`,
`bad-signature`, `stale-timestamp`, `malformed`) otherwise:

```ts
import { verifyRelayEvent } from "@softistx/wavix-server";

export async function POST(request: Request): Promise<Response> {
  const event = await verifyRelayEvent(
    await request.text(),
    request.headers,
    process.env.WAVIX_RELAY_EVENTS_PUBLIC_KEY!,
  );
  console.log(event.type, event.room, event.participant);
  return new Response(null, { status: 204 });
}
```

See [Know who is in a room](../../docs/guide/session-events.md).

## Closing a participant's sessions

`closeParticipant` ends every live session of a participant in a room, through
the relay's ops listener, with a 60-second admin token your minter signs with
the key it already holds. It returns the number closed (`0` when there is none)
and throws a `CloseParticipantError` otherwise:

```ts
import { closeParticipant } from "@softistx/wavix-server";

const closed = await closeParticipant({
  minter,
  relayUrl: "http://relay.internal:9100",
  room: "class-12",
  participant: "u-42",
});
```

Each ended session posts `session.closed` with reason `CLOSED`. Stop minting
tokens for the person first: closing does not block a new join. See
[Closing a participant's sessions](../../docs/guide/session-events.md#closing-a-participants-sessions).

## Exports

| Export | What it is |
| --- | --- |
| `createMinter`, `Minter`, `MinterOptions`, `MintInput`, `PublicJwk`, `TransportTokens` | mint tokens and publish the public key |
| `mintCallTokens`, `callRoom`, `CallTokenInput`, `CallTokens` | the tokens for one side of a one-to-one call |
| `mintRoomTokens`, `roomName`, `RoomTokenInput`, `RoomTokens` | the tokens for one person of a large room |
| `generateKeyFile` | write a new private key file (mode 0600, never overwrites) |
| `verifyToken`, `VerifyOptions`, `DEFAULT_SKEW_SECONDS`, `TokenError`, `RefusalReason` | check a token as the relay does |
| `verifyRelayEvent`, `RelayEvent`, `SessionOpened`, `SessionClosed`, `SessionEndReason`, `RelayEventError`, `DEFAULT_TOLERANCE_SECONDS` | check a session event the relay posted |
| `closeParticipant`, `CloseParticipantError`, `CloseParticipantOptions`, `CloseParticipantErrorReason`, `CLOSE_PARTICIPANT_PATH`, `DEFAULT_CLOSE_TIMEOUT_MS`, `AdminClaims`, `AdminInput`, `ADMIN_TOKEN_TYPE`, `Minter.mintAdmin` | close a participant's sessions from your API |
| `Claims`, `Limits`, `MAX_LIFETIME_SECONDS`, `TOKEN_TYPE`, `rootPath` | the token's shape and the path a client dials |
| `pathMatches`, `anyMatches`, `isValidPath`, `isValidPattern` | the `pubs` / `subs` pattern rules |
| `BrainRequest`, `BrainEvent`, `BrainHandler`, `BrainInterruption`, `sseFrame`, `brainRequestProblem` | the brain port |
| `VoiceSessionStart`, `VoiceSessionEar`, `VoiceAddress`, `BrainContextUtterance` | the start body of a voice run and a brain request's context |
| `VoiceSessionStart`, `VoiceAddress`, `BrainContextUtterance` | The voice run start body, and a brain request's context. |
| `createFakeBrain`, `FakeBrain`, `FakeBrainOptions` | a brain for tests and demos |
| `TranscriptSegment`, `transcriptSegmentProblem` | the transcript sink |
| `createFakeTranscriber`, `FakeTranscriber`, `FakeTranscriberOptions` | a transcript sink for tests and demos |

## Next

[Add a voice agent to your app](../../docs/guide/add-a-voice-agent.md) walks
through minting, starting the agent, the brain endpoint and the React hook;
[troubleshooting](../../docs/troubleshooting.md) lists every refusal reason.
