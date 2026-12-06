# @softistx/wavix-server

Mints the short-lived tokens a Wavix relay checks. It runs on your application's
API, next to the session start: your API decides who may join which room, then
signs a token that says so. The relay verifies it offline with your public key.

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
`error` (`{ "code" }`). The package ships the request and event types and a
fake brain for tests and demos:

```ts
import { createFakeBrain } from "@softistx/wavix-server";

const brain = createFakeBrain({ bearer: "…", reply: "Hello, how can I help?" });
Bun.serve({ port: 8788, fetch: (request) => brain.handle(request) });
```

Without `reply` it echoes what it heard; `errorCode` makes every turn fail
with that code; `brain.requests` and `brain.aborted` tell what it received.

## Key file

A JSON JWK `{ "kty": "OKP", "crv": "Ed25519", "d": "...", "x": "..." }` with
mode 0600. `createMinter` checks the mode, the shape, and that `d` yields `x`, so
a bad deployment fails at start. `generateKeyFile(path)` writes a new one.

## The relay's JWKS

`minter.jwks()` returns `{ keys: [publicJwk] }`; merge the entries of all your
keys into the file you mount in the relay (`--jwks`). Rotate by adding the new
key, switching `kid`, and removing the old key after 60 seconds.

## Rules

- A token lives 60 seconds at most (`ttlSeconds` 1 to 60) and names one room.
- `pubs` and `subs` are broadcast paths relative to the room. `*` is one
  segment and a last `**` any run: `agent`, `u-42`. A pattern matches
  the whole broadcast path: `agent/*` covers `agent/audio` but **not** the
  broadcast named `agent`.
- `lim.maxSeconds` bounds the session (default 2 h); the token itself only
  admits the connection.
- A token is single use (`jti`): mint a new one for every connection attempt, and
  use `mintForTransports` for a client that races WebTransport and WebSocket.
- `verifyToken` applies the relay's rules in TypeScript, for tests and tools.

## Next

[Add a voice agent to your app](../../docs/guide/add-a-voice-agent.md) walks
through minting, starting the agent, the brain endpoint and the React hook;
[troubleshooting](../../docs/troubleshooting.md) lists every refusal reason.
