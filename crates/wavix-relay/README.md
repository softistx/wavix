# wavix-relay

The Wavix relay: a thin wrapper around the `moq-relay` library that forwards
live Media over QUIC tracks between a browser and the voice agent and stores
nothing. It runs in one of two modes, and never starts open by omission.

## Dev mode

`--dev` is the explicit anonymous mode: a self-signed certificate for
`localhost`, no authentication, WebTransport on a configurable UDP port
(`--bind`, default `127.0.0.1:4443`) and the certificate fingerprint on
`http://<bind>/certificate.sha256` (TCP, same port) so a browser can trust it
for local work.

```sh
cargo run -p wavix-relay -- --dev
```

## Production mode

Every session needs an Ed25519 token minted by `@softistx/wavix-server`
(architecture section 4). The relay verifies it offline, once, when the session
is set up: from the SETUP token or the `jwt` query parameter.

```sh
wavix-relay --jwks /etc/wavix/jwks.json --audience https://relay.example \
  --tls-cert /etc/wavix/cert.pem --tls-key /etc/wavix/key.pem \
  --bind 0.0.0.0:443 --ops-bind 127.0.0.1:9100
```

Without `--dev`, a missing `--jwks`, `--audience` or certificate choice stops
the relay.

### Configuration

Settings are layered, the last one given wins: built-in defaults, a TOML file
(`--config <file>` or `WAVIX_RELAY_CONFIG`), `WAVIX_RELAY_<NAME>` environment
variables, then flags. An unknown key in the file is an error.

| Flag | Environment | File key | Meaning |
| ---- | ----------- | -------- | ------- |
| `--jwks <file>` | `WAVIX_RELAY_JWKS` | `jwks` | public keys (JWKS, `OKP`/`Ed25519`, one `kid` and `app` per key); required |
| `--audience <origin>` | `WAVIX_RELAY_AUDIENCE` | `audience` | the `aud` every token must carry; required |
| `--tls-cert`, `--tls-key` | `WAVIX_RELAY_TLS_CERT`, `_TLS_KEY` | `[tls] cert`, `key` | the certificate and its key (PEM), or `--tls-self-signed` / `[tls] self_signed = true` for a local trial |
| `--bind <addr:port>` | `WAVIX_RELAY_BIND` | `bind` | QUIC (UDP) and, unless `--web-bind` is given, HTTP / WebSocket (TCP) address |
| `--web-bind <addr:port>` | `WAVIX_RELAY_WEB_BIND` | `web_bind` | TCP address of the plain HTTP listener that serves MoQ over WebSocket (the fallback) |
| `--events-key <file>` | `WAVIX_RELAY_EVENTS_KEY` | `events_key` | the relay's private Ed25519 key (mode 0600) that signs session events; events go to each key entry's `events_url` ([guide](../../docs/guide/session-events.md)) |
| `--ops-bind <addr:port>` | `WAVIX_RELAY_OPS_BIND` | `ops_bind` | operations listener (`/metrics`, `/health`); default `127.0.0.1:9100` |

```toml
# relay.toml
jwks = "/etc/wavix/jwks.json"
audience = "https://relay.example"
bind = "0.0.0.0:443"

[tls]
cert = "/etc/wavix/tls/fullchain.pem"
key = "/etc/wavix/tls/privkey.pem"

[limits]
max_kbps = 64
max_sessions_per_sub = 2
```

### Certificate renewal

The certificate and key files are watched: a renewed pair is served by new
connections without a restart (a deploy hook only has to rewrite both files).
Established sessions keep their connection. The served fingerprint at
`/certificate.sha256` follows the new certificate.

### Limits

Each limit is a flag, an environment variable and a `[limits]` key (`0` turns
a limit off, except `max_sessions`).

| Flag | Default | What it does |
| ---- | ------- | ------------ |
| `--max-kbps` | 256 | ceiling on the media a session publishes, averaged over 5 s; a token's `lim.maxKbps` can only lower it. A session over it is closed (`sessions_ended{reason="bitrate"}`) |
| `--max-sessions-per-sub` | 4 | live sessions one participant (`iss` and `sub`) may hold; the next is refused (`limit_refused{reason="too-many-sessions"}`). The agent (`sub` `agent`) is the same participant in every room, so it is counted per room |
| `--max-session-secs` | 7200 | session length; a token's `lim.maxSeconds` can only shorten it (`sessions_ended{reason="duration"}`) |
| `--connections-per-minute` | 60 | sessions one source address may open per minute (`limit_refused{reason="rate-limited"}`) |
| `--max-sessions` | 256 | live sessions on the relay (`limit_refused{reason="relay-full"}`) |
| `--trusted-proxy` | none | an IP or CIDR range, repeatable (`WAVIX_RELAY_TRUSTED_PROXIES`, comma separated; `trusted_proxies = [...]` in the file): WebSocket sessions from it skip the per-address rate (see below) |

**Sizing for video.** The default of 256 kbit/s fits audio. A one-to-one call
with video sends about 1.2 Mbit/s of picture on top of the voice, so a relay
that serves it needs `WAVIX_RELAY_MAX_KBPS=1500` (or more) and tokens whose
`lim.maxKbps` is not lower. The default is unchanged; raise it only where
video is offered.

**Behind a proxy.** The relay sees the peer address of the TCP connection, and
the `moq-relay` library does not hand it the `X-Forwarded-For` header. Behind a
TLS-terminating proxy or tunnel every WebSocket client therefore shows up with
the proxy's address and would share one `--connections-per-minute` bucket.
List the proxy with `--trusted-proxy` (for example the Docker bridge range,
`172.18.0.0/16`): WebSocket sessions from it are not counted per address. They
are still bound by the token, the sessions-per-participant cap and
`--max-sessions`. WebTransport sessions come straight from the client and are
always counted per address.

A token is burnt (`replayed` on a second use) only once the session is
admitted: a session refused by a limit leaves its token usable for a retry.

The bitrate cap counts bytes received from the publisher; what a session
receives is not capped. QUIC address validation (Retry) is not a setting of the
`moq-relay` library the relay builds on, so it is not exposed here: the
per-address connection rate is the guard against floods meanwhile.

### Operations: `/metrics`, `/health`, `health`

The ops listener serves Prometheus text on `/metrics`, `ok` on `/health` and
`POST /admin/close-participant`, with which the application closes a
participant's sessions (a signed `wavix-admin+jwt` bearer token verified against
the JWKS, [ADR 0008](../../docs/adr/0008-close-a-participants-sessions.md)).
Bind it to the loopback or an internal network, never a public address; route
it to the application over a private network.

| Metric | Labels |
| ------ | ------ |
| `wavix_relay_sessions` | `transport` (`webtransport`, `websocket`, `other`) |
| `wavix_relay_auth_refused_total` | `reason` (`no-token`, `malformed`, `bad-header`, `unknown-kid`, `bad-signature`, `wrong-audience`, `wrong-issuer`, `expired`, `not-yet-valid`, `lifetime-too-long`, `bad-claims`, `wrong-room`, `replayed`) |
| `wavix_relay_limit_refused_total` | `reason` (`rate-limited`, `too-many-sessions`, `relay-full`) |
| `wavix_relay_sessions_ended_total` | `reason` (`closed`, `duration`, `bitrate`, `shutdown`, `admin`, `other`) |
| `wavix_relay_bytes_total` | `direction` (`in` from publishers, `out` to subscribers) |
| `wavix_relay_admin_requests_total` | `outcome` (`closed`, and the token refusals plus `replayed`) |
| `wavix_relay_events_total` | `outcome` (`delivered`, `retried`, `failed`, `dropped`) |
| `wavix_relay_objects_dropped_total` | none (frames skipped past a subscriber's latency budget) |

`wavix-relay health [--config <file>] [--ops-bind <addr:port>]` probes a
running relay's `/health` and exits 0 or 1; the image's `HEALTHCHECK` runs it
(the image has no shell or `curl`).

### Image and deployment

```sh
docker build -f crates/wavix-relay/Dockerfile -t wavix-relay .
```

There is no published image yet: build it from the Dockerfile.

The image is multi-stage, pinned by digest, runs as a non-root user and
configures itself from `WAVIX_RELAY_*`. `deploy/compose.yaml` runs it with
resource limits, a read-only root, UDP 443 published, the WebSocket port on the
loopback for a tunnel, read-only certificate and JWKS mounts, and the DNS-01
notes for issuing the certificate.

### WebSocket fallback

The browser client races WebTransport (UDP) against MoQ over a WebSocket (TCP)
and keeps the first to connect. The relay serves the WebSocket on its HTTP
listener (`web.ws`, on by default and pinned by a test), and admits it with the
same token check, on the `jwt` query parameter of the upgrade request. The
listener speaks plain HTTP: a TLS-terminating proxy or tunnel on TCP 443
forwards `wss://` to it. Give it its own address with `--web-bind` when the
proxy and the relay do not share the QUIC address, for example
`--bind 0.0.0.0:443 --web-bind 0.0.0.0:8080`.

A `jti` is admitted once, so the client dials each transport with its own token
(`mintForTransports` in `@softistx/wavix-server`): a WebTransport session
admitted late cannot burn the token of a WebSocket that already won.

The JWKS file is checked every 2 s and reloaded when it changes; a file that no
longer parses keeps the previous keys and logs why. Removing a key revokes its
tokens.

A token is refused (and counted by reason in
`wavix_relay_auth_refused_total{reason=...}`) when it is missing, malformed,
signed by an unknown `kid` or another key, issued for another audience or by an
app other than its key's, expired (5 s of clock skew allowed), not yet valid,
valid for more than 60 s, shaped wrongly, presented for a path other than
`wavix/<iss>/<room>`, or a replay of a `jti` already admitted. The session is
then scoped to the token's `pubs` and `subs` under that path.

## Troubleshooting

Every refusal reason of `wavix_relay_auth_refused_total`, the limits above and
the start-up errors are explained in
[troubleshooting](../../docs/troubleshooting.md).
