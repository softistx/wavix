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

| Flag | Meaning |
| ---- | ------- |
| `--jwks <file>` | public keys (JWKS, `OKP`/`Ed25519`, one `kid` and `app` per key); required |
| `--audience <origin>` | the `aud` every token must carry; required |
| `--tls-cert`, `--tls-key` | the certificate, or `--tls-self-signed` for a local trial |
| `--bind <addr:port>` | QUIC (UDP) and HTTP (TCP) address |
| `--ops-bind <addr:port>` | optional operations listener; `/wavix/metrics` counts refusals |

Without `--dev`, a missing `--jwks` or `--audience` stops the relay. The JWKS
file is checked every 2 s and reloaded when it changes; a file that no longer
parses keeps the previous keys and logs why. Removing a key revokes its tokens.

A token is refused (and counted by reason in
`wavix_relay_refused_total{reason=...}`) when it is missing, malformed, signed by
an unknown `kid` or another key, issued for another audience or by an app other
than its key's, expired (5 s of clock skew allowed), not yet valid, valid for
more than 60 s, shaped wrongly, presented for a path other than
`wavix/<iss>/<room>`, or a replay of a `jti` already admitted. The session is
then scoped to the token's `pubs` and `subs` under that path, and ends after
`lim.maxSeconds`. `lim.maxKbps` is carried but not enforced in v0.
