# wavix-proto

The wire types Wavix's Rust crates share: the negotiated moq-lite wire
identifier, the 8-byte header in front of every Opus object (a 32-bit sequence
and a 48 kHz timestamp) and the JSON `events` track messages. A test pins the
wire identifier to the one `moq-net` negotiates, so a dependency bump that
changes it fails loudly. The TypeScript client mirrors these types and reads the
same JSON fixtures under `fixtures/`.

## Tokens

`Claims`, `Jwks` and `verify` implement the session token of the architecture
(section 4): a compact EdDSA JWS checked against a JWKS of `OKP`/`Ed25519` keys
by `kid`, with the audience, issuer, 60 s lifetime cap and clock skew checks, and
the `pubs`/`subs` path patterns (`*` one segment, `**` a run). The relay uses it
offline; `fixtures/tokens.json` (public key only, signed once by a discarded
throwaway key, regenerated with `bun run fixtures`) is read by the Rust and the
TypeScript conformance tests alike.
