//! Offline verification of a token against a [`Jwks`](crate::Jwks).

use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use crate::token::{Claims, MAX_LIFETIME_SECS, TOKEN_TYPE, TokenError};
use crate::token_jwks::{Jwks, PublicKey};

/// Longest token the verifier looks at.
const MAX_TOKEN_LEN: usize = 4096;
/// Leeway, in seconds, on both `iat` (clock ahead) and `exp` (clock behind).
pub const DEFAULT_SKEW_SECS: u64 = 5;

/// What the verifier needs besides the token.
#[derive(Debug, Clone)]
pub struct VerifyOptions {
    /// The relay's public origin; a token's `aud` must equal it.
    pub audience: String,
    /// Tolerated clock difference between the minting app and the relay.
    pub skew_secs: u64,
}

impl VerifyOptions {
    pub fn new(audience: impl Into<String>) -> Self {
        Self {
            audience: audience.into(),
            skew_secs: DEFAULT_SKEW_SECS,
        }
    }
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
}

/// Verifies `token` at unix time `now` and returns its claims.
///
/// Order: shape, header, key, signature, then claims (audience, issuer, time,
/// values), so nothing in the payload is trusted before the signature holds.
pub fn verify(
    token: &str,
    jwks: &Jwks,
    options: &VerifyOptions,
    now: u64,
) -> Result<Claims, TokenError> {
    let (payload, key) = open(token, jwks, TOKEN_TYPE)?;
    let claims: Claims =
        serde_json::from_slice(&payload).map_err(|e| TokenError::BadClaims(e.to_string()))?;
    if claims.aud != options.audience {
        return Err(TokenError::WrongAudience);
    }
    if claims.iss != key.app {
        return Err(TokenError::WrongIssuer);
    }
    check_times(claims.iat, claims.exp, options.skew_secs, now)?;
    claims.check_shape()?;
    Ok(claims)
}

/// Shape, header (`alg` EdDSA and the expected `typ`), key and signature of a
/// compact JWS; returns the payload bytes and the key that signed. Nothing in
/// the payload is read before the signature holds.
pub(crate) fn open<'a>(
    token: &str,
    jwks: &'a Jwks,
    typ: &str,
) -> Result<(Vec<u8>, &'a PublicKey), TokenError> {
    if token.len() > MAX_TOKEN_LEN {
        return Err(TokenError::Malformed);
    }
    let mut parts = token.split('.');
    let (Some(h), Some(p), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(TokenError::Malformed);
    };
    let decode = |part: &str| {
        URL_SAFE_NO_PAD
            .decode(part)
            .map_err(|_| TokenError::Malformed)
    };
    let header: Header = serde_json::from_slice(&decode(h)?).map_err(|_| TokenError::BadHeader)?;
    if header.alg != "EdDSA" || header.typ != typ {
        return Err(TokenError::BadHeader);
    }
    let key = jwks.get(&header.kid).ok_or(TokenError::UnknownKid)?;
    let signature = decode(s)?;
    UnparsedPublicKey::new(&ED25519, key.x)
        .verify(&token.as_bytes()[..h.len() + 1 + p.len()], &signature)
        .map_err(|_| TokenError::BadSignature)?;
    Ok((decode(p)?, key))
}

/// The lifetime and clock checks every Wavix JWS shares.
pub(crate) fn check_times(iat: u64, exp: u64, skew: u64, now: u64) -> Result<(), TokenError> {
    if exp <= iat {
        return Err(TokenError::BadClaims("exp before iat".into()));
    }
    if exp - iat > MAX_LIFETIME_SECS {
        return Err(TokenError::LifetimeTooLong);
    }
    if iat > now.saturating_add(skew) {
        return Err(TokenError::NotYetValid);
    }
    if now > exp.saturating_add(skew) {
        return Err(TokenError::Expired);
    }
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub mod testkit {
    //! Tokens signed with a key generated per test; nothing is stored. Behind
    //! the `test-support` feature so the relay's tests can mint tokens; never
    //! enable it in a production build.
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    pub struct Key {
        pair: Ed25519KeyPair,
    }

    impl Key {
        pub fn generate() -> Self {
            Self {
                pair: Ed25519KeyPair::generate().unwrap(),
            }
        }

        /// The public key as a JWKS document.
        pub fn jwks_json(&self, kid: &str, app: &str) -> String {
            let x = URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref());
            format!(
                r#"{{"keys":[{{"kty":"OKP","crv":"Ed25519","x":"{x}","kid":"{kid}","app":"{app}"}}]}}"#
            )
        }

        /// Like [`Self::jwks_json`], with the URL the relay posts events to.
        pub fn jwks_json_with_events(&self, kid: &str, app: &str, events_url: &str) -> String {
            let x = URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref());
            format!(
                r#"{{"keys":[{{"kty":"OKP","crv":"Ed25519","x":"{x}","kid":"{kid}","app":"{app}","events_url":"{events_url}"}}]}}"#
            )
        }

        pub fn jwks(&self, kid: &str, app: &str) -> Jwks {
            Jwks::parse(&self.jwks_json(kid, app)).unwrap()
        }

        pub fn sign(&self, kid: &str, claims: &serde_json::Value) -> String {
            let header = serde_json::json!({ "alg": "EdDSA", "typ": TOKEN_TYPE, "kid": kid });
            self.sign_with_header(&header, claims)
        }

        /// An admin token (typ `wavix-admin+jwt`) with these claims.
        pub fn sign_admin(&self, kid: &str, claims: &serde_json::Value) -> String {
            let header = serde_json::json!({
                "alg": "EdDSA", "typ": crate::ADMIN_TOKEN_TYPE, "kid": kid
            });
            self.sign_with_header(&header, claims)
        }

        pub fn sign_with_header(
            &self,
            header: &serde_json::Value,
            claims: &serde_json::Value,
        ) -> String {
            let h = URL_SAFE_NO_PAD.encode(header.to_string());
            let p = URL_SAFE_NO_PAD.encode(claims.to_string());
            let sig = self.pair.sign(format!("{h}.{p}").as_bytes());
            format!("{h}.{p}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
        }
    }

    pub const NOW: u64 = 1_800_000_000;
    pub const AUD: &str = "https://relay.example";

    pub fn claims(iat: u64, exp: u64) -> serde_json::Value {
        serde_json::json!({
            "iss": "pilot", "sub": "u-1", "aud": AUD, "iat": iat, "exp": exp, "jti": "j-1",
            "room": "r-1", "pubs": ["u-1"], "subs": ["agent/*"]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;

    fn opts() -> VerifyOptions {
        VerifyOptions::new(AUD)
    }

    #[test]
    fn accepts_a_fresh_token() {
        let key = Key::generate();
        let token = key.sign("k1", &claims(NOW, NOW + 60));
        let got = verify(&token, &key.jwks("k1", "pilot"), &opts(), NOW).unwrap();
        assert_eq!(got.root_path(), "wavix/pilot/r-1");
        assert_eq!(got.session_secs(), 7_200);
    }

    #[test]
    fn lifetime_is_capped_at_60_seconds() {
        let key = Key::generate();
        let jwks = key.jwks("k1", "pilot");
        let at60 = key.sign("k1", &claims(NOW, NOW + 60));
        let at61 = key.sign("k1", &claims(NOW, NOW + 61));
        assert!(verify(&at60, &jwks, &opts(), NOW).is_ok());
        assert_eq!(
            verify(&at61, &jwks, &opts(), NOW),
            Err(TokenError::LifetimeTooLong)
        );
        let backwards = key.sign("k1", &claims(NOW, NOW));
        assert!(matches!(
            verify(&backwards, &jwks, &opts(), NOW),
            Err(TokenError::BadClaims(_))
        ));
    }

    #[test]
    fn expiry_is_enforced_with_skew() {
        let key = Key::generate();
        let jwks = key.jwks("k1", "pilot");
        let token = key.sign("k1", &claims(NOW, NOW + 60));
        let skew = opts().skew_secs;
        assert!(verify(&token, &jwks, &opts(), NOW + 60 + skew).is_ok());
        assert_eq!(
            verify(&token, &jwks, &opts(), NOW + 61 + skew),
            Err(TokenError::Expired)
        );
    }

    #[test]
    fn clock_skew_on_iat_is_bounded() {
        let key = Key::generate();
        let jwks = key.jwks("k1", "pilot");
        let skew = opts().skew_secs;
        // The app's clock is ahead of the relay's: iat in the relay's future.
        let ahead = key.sign("k1", &claims(NOW + skew, NOW + skew + 60));
        assert!(verify(&ahead, &jwks, &opts(), NOW).is_ok());
        let too_far = key.sign("k1", &claims(NOW + skew + 1, NOW + skew + 61));
        assert_eq!(
            verify(&too_far, &jwks, &opts(), NOW),
            Err(TokenError::NotYetValid)
        );
    }

    #[test]
    fn a_wrong_key_is_refused() {
        let signer = Key::generate();
        let other = Key::generate();
        let token = signer.sign("k1", &claims(NOW, NOW + 60));
        assert_eq!(
            verify(&token, &other.jwks("k1", "pilot"), &opts(), NOW),
            Err(TokenError::BadSignature)
        );
        assert_eq!(
            verify(&token, &signer.jwks("k2", "pilot"), &opts(), NOW),
            Err(TokenError::UnknownKid)
        );
    }

    #[test]
    fn a_tampered_token_is_refused() {
        let key = Key::generate();
        let jwks = key.jwks("k1", "pilot");
        let token = key.sign("k1", &claims(NOW, NOW + 60));
        let mut parts: Vec<&str> = token.split('.').collect();
        let forged =
            URL_SAFE_NO_PAD.encode(claims(NOW, NOW + 60).to_string().replace("u-1", "u-2"));
        parts[1] = &forged;
        assert_eq!(
            verify(&parts.join("."), &jwks, &opts(), NOW),
            Err(TokenError::BadSignature)
        );
        assert_eq!(
            verify("a.b", &jwks, &opts(), NOW),
            Err(TokenError::Malformed)
        );
        assert_eq!(
            verify(&format!("{token}.x"), &jwks, &opts(), NOW),
            Err(TokenError::Malformed)
        );
    }

    #[test]
    fn audience_issuer_and_header_are_checked() {
        let key = Key::generate();
        let jwks = key.jwks("k1", "pilot");
        let token = key.sign("k1", &claims(NOW, NOW + 60));
        assert_eq!(
            verify(&token, &jwks, &VerifyOptions::new("https://elsewhere"), NOW),
            Err(TokenError::WrongAudience)
        );
        assert_eq!(
            verify(&token, &key.jwks("k1", "other-app"), &opts(), NOW),
            Err(TokenError::WrongIssuer)
        );
        let none = serde_json::json!({ "alg": "none", "typ": TOKEN_TYPE, "kid": "k1" });
        let unsigned = key.sign_with_header(&none, &claims(NOW, NOW + 60));
        assert_eq!(
            verify(&unsigned, &jwks, &opts(), NOW),
            Err(TokenError::BadHeader)
        );
    }

    #[test]
    fn claim_values_are_checked() {
        let key = Key::generate();
        let jwks = key.jwks("k1", "pilot");
        for (field, value) in [
            ("room", serde_json::json!("a/../b")),
            ("pubs", serde_json::json!(["a/**/b"])),
            ("jti", serde_json::json!("")),
            ("subs", serde_json::json!([])),
        ] {
            let mut c = claims(NOW, NOW + 60);
            c[field] = value;
            if field == "subs" {
                c["pubs"] = serde_json::json!([]);
            }
            let token = key.sign("k1", &c);
            assert!(
                matches!(
                    verify(&token, &jwks, &opts(), NOW),
                    Err(TokenError::BadClaims(_))
                ),
                "{field}"
            );
        }
    }
}
