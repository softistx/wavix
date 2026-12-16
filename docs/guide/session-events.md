# Know who is in a room

The relay tells your application when a session opens and when it closes. You
use it for presence ("who is in the class"), for attendance, and to notice a
person who dropped. The relay posts a small signed JSON message to a URL you
configure; your API checks the signature with `verifyRelayEvent` and updates
its own records.

Nothing here is needed to make media work. Without a configured URL the relay
posts nothing.

## The event

Every event is one JSON object:

```json
{
  "type": "session.closed",
  "room": "class-1",
  "participant": "u-42",
  "sessionId": "5b1f0c9e7a3d4e2f8c6b0a1d9e3f7c42",
  "at": "2027-01-15T08:00:00Z",
  "reason": "LEFT"
}
```

| Field | Meaning |
| --- | --- |
| `type` | `session.opened` when the relay admits the session, `session.closed` when it ends |
| `room` | the token's `room` claim |
| `participant` | the token's `sub` claim (see below) |
| `sessionId` | 32 hex characters, the same on the opened and the closed event of one session |
| `at` | when the relay saw it, RFC 3339 in UTC |
| `reason` | `session.closed` only: `LEFT`, `DROPPED` or `CLOSED` |

`reason` is one of:

- `LEFT`: the session ended on the participant's side (the client closed it, or
  the connection ended).
- `DROPPED`: the relay refused to keep it going: the token's lifetime ran out,
  a limit refused it, or the relay found it invalid while running.
- `CLOSED`: the relay ended it on purpose: the bitrate cap was exceeded, or the
  relay is shutting down.

The relay cannot tell a person who pressed "leave" from a network that died:
both reach it as a closed connection and both report `LEFT`. If you need the
difference, have the client tell your API before it leaves, and treat a
`session.closed` with no such message as a lost connection.

### Why `participant` is the token's `sub`

A participant could be named by the broadcast it publishes, or by the `sub` your
API put in its token. Wavix uses `sub`:

- It is the identity **your API minted**, so it is the one you can look up. The
  relay did not invent it and the client did not choose it.
- It exists for every session. A session may publish several broadcasts, or
  none (someone who only listens, or a viewer in a one-to-many room), so a
  broadcast name cannot name the session.
- It is checked: the relay admits only a token your key signed.

The voice agent's own sessions report the participant `agent`.

## Configure the relay

Two things: where to post, and the key that signs.

**The URL**: an optional `events_url` on the application's key entry in the JWKS
file. It lives beside the key because the same entry says which application a
token belongs to (`app`), so the events of each application go to that
application. It must be an `http://` or `https://` URL; the relay refuses to
start with anything else.

```json
{
  "keys": [
    {
      "kty": "OKP",
      "crv": "Ed25519",
      "kid": "app-1",
      "app": "https://api.example",
      "x": "<public key>",
      "events_url": "https://api.example/wavix/events"
    }
  ]
}
```

**The relay's signing key**: a private Ed25519 key file the relay signs with,
set with `--events-key <file>`, `WAVIX_RELAY_EVENTS_KEY`, or `events_key` in
the TOML file. It is the same JSON format as your application's key file
(`generateKeyFile` writes one), mode `0600`. It is a different key from the one
your application mints with: the relay holds only this one, never your minting
key (the relay's images carry no minting key).

```ts
import { generateKeyFile } from "@softistx/wavix-server";

// once, on the relay's host
await generateKeyFile("/etc/wavix/events-key.json");
```

Give your API the public half (`x` and `kid`) of that file.

A key entry that names an `events_url` while no events key is set makes the
relay log a warning at start: it cannot sign, so it posts nothing.

## Receive them

Read the body as text, then verify before you parse:

```ts
import { verifyRelayEvent } from "@softistx/wavix-server";

const relayKey = process.env.WAVIX_RELAY_EVENTS_PUBLIC_KEY!; // base64url `x`

export async function POST(request: Request): Promise<Response> {
  const body = await request.text();
  let event;
  try {
    event = await verifyRelayEvent(body, request.headers, relayKey);
  } catch {
    return new Response(null, { status: 401 });
  }
  if (event.type === "session.opened") {
    await markPresent(event.room, event.participant, event.sessionId);
  } else {
    await markAbsent(event.room, event.participant, event.sessionId, event.reason);
  }
  return new Response(null, { status: 204 });
}
```

Answer `2xx` once you have stored the event. `verifyRelayEvent` throws a
`RelayEventError` whose `reason` is `missing-header`, `unknown-key`,
`bad-signature`, `stale-timestamp` or `malformed`.

To rotate the relay's events key, pass an array of public keys
(`[{ kid, x }, ...]`); the one whose `kid` matches the `wavix-key-id` header is
used.

### The signature

The relay sends `POST` with `content-type: application/json` and three headers:

| Header | Value |
| --- | --- |
| `wavix-key-id` | the `kid` of the relay's events key |
| `wavix-timestamp` | unix seconds, set again on every attempt |
| `wavix-signature` | base64url (no padding) Ed25519 signature of `"<timestamp>.<raw body>"` |

Verify the signature over the exact bytes received, then compare the timestamp
with your clock: `verifyRelayEvent` refuses a timestamp more than 300 seconds
away (pass `toleranceSeconds` to change it). The timestamp is inside the signed
text, so a replayed message with a fresh timestamp does not verify.

### Delivery guarantees

Delivery is **at least once**, and **not ordered**.

- The relay hands each event to a bounded queue off the media path and returns
  at once. Media never waits for your API.
- It retries a network error, a `5xx`, `408` and `429` up to 10 times, from 1
  second doubling to 60 seconds, with jitter. Any other `4xx` is final and is not
  retried. Each attempt has a 5-second timeout and follows no redirect.
- A slow or retried `session.opened` can arrive after its `session.closed`. Key
  your records by `sessionId` and `type`, make the handler idempotent, and let a
  closed record win over an opened one.
- If your API is down so long that the queue (1024 events) fills, the relay drops
  the newest events and counts them in `wavix_relay_events_total{outcome="dropped"}`.
- On a clean relay shutdown the `session.closed` events of the sessions it
  ends may not be delivered before the process exits. Treat a session you
  never saw close, in a room whose relay restarted, as closed.

Watch `wavix_relay_events_total{outcome}` (`delivered`, `retried`, `failed`,
`dropped`) to see it work.

## Try it locally

The relay's test suite includes a stub application that checks the signature;
`crates/wavix-proto/fixtures/relay-event.json` holds a signed example (a
throwaway key, public half only) that both the Rust and the TypeScript tests
verify, so you can check your own receiver against it.

See also [troubleshooting](../troubleshooting.md#session-events) and
[ADR 0007](../adr/0007-session-events-to-the-application.md).
