# 0003. Ed25519 tokens, 60 seconds, verified offline by the relay

- Status: accepted (2026-12-06)

## Context

The relay must refuse anyone the application did not admit, without calling
the application on every connection, and without holding a secret that could
mint tokens.

## Decision

- Tokens are compact JWS with `alg: EdDSA` (Ed25519, RFC 8037), `typ: wavix+jwt`,
  a `kid`, and the claims `iss`, `sub`, `aud`, `iat`, `exp` (at most 60 s after
  `iat`), `jti`, `room`, `pubs`, `subs` and optional `lim`.
- The application's API mints them with `@softistx/wavix-server` from a private
  key file. The relay verifies them with public keys from a mounted JWKS file
  (reloaded on change), with no network call.
- A token admits a session at setup; the session's length is bounded by `lim`
  (default 2 h), not by the token.

## Consequences

- A leaked relay or agent image holds nothing that can mint.
- Rotation is add-then-switch by `kid`; revocation is removing a public key.
- Any JOSE library can mint, so a non-Bun application can still use the relay.
