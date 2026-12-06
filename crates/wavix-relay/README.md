# wavix-relay

The Wavix relay: a thin wrapper around the `moq-relay` library that forwards
live Media over QUIC tracks between a browser and the voice agent and stores
nothing. In this slice it runs in **dev mode only**: a self-signed certificate
for `localhost`, no authentication, WebTransport on a configurable UDP port
(`--bind`, default `127.0.0.1:4443`) and the certificate fingerprint on
`http://<bind>/certificate.sha256` (TCP, same port) so a browser can trust it
for local work. Tokens and production TLS arrive in later slices.

```sh
cargo run -p wavix-relay -- --bind 127.0.0.1:4443
```
