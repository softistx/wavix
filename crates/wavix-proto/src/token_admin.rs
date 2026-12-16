//! The token the application presents to the relay's admin endpoint: a
//! short-lived EdDSA JWS signed with the same key as its session tokens, told
//! apart from them by its `typ` (ADR 0008).

use serde::{Deserialize, Serialize};

use crate::token::{TokenError, id_ok};
use crate::token_jwks::Jwks;
use crate::token_path;
use crate::token_verify::{VerifyOptions, check_times, open};

/// The JWS `typ` header of an admin token. A session token is refused where an
/// admin token is expected, and the other way round.
pub const ADMIN_TOKEN_TYPE: &str = "wavix-admin+jwt";

/// Closes every live session of `sub` in `room` for the application `iss`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminClaims {
    /// The application id; must equal the signing key's `app`.
    pub iss: String,
    /// The relay's public origin, as in a session token.
    pub aud: String,
    pub iat: u64,
    pub exp: u64,
    /// Random id; the relay refuses a second use.
    pub jti: String,
    pub room: String,
    /// The participant whose sessions to close: the `sub` the application
    /// minted.
    pub sub: String,
}

/// Verifies an admin token at unix time `now`: the same order and the same
/// 60-second lifetime cap as [`verify`](crate::verify), with `typ`
/// [`ADMIN_TOKEN_TYPE`].
pub fn verify_admin(
    token: &str,
    jwks: &Jwks,
    options: &VerifyOptions,
    now: u64,
) -> Result<AdminClaims, TokenError> {
    let (payload, key) = open(token, jwks, ADMIN_TOKEN_TYPE)?;
    let claims: AdminClaims =
        serde_json::from_slice(&payload).map_err(|e| TokenError::BadClaims(e.to_string()))?;
    if claims.aud != options.audience {
        return Err(TokenError::WrongAudience);
    }
    if claims.iss != key.app {
        return Err(TokenError::WrongIssuer);
    }
    check_times(claims.iat, claims.exp, options.skew_secs, now)?;
    let bad = |what: &str| Err(TokenError::BadClaims(what.to_string()));
    if !id_ok(&claims.sub) {
        return bad("sub");
    }
    if !id_ok(&claims.jti) || claims.jti.len() > 64 {
        return bad("jti");
    }
    if token_path::validate_path(&claims.room).is_err() {
        return bad("room");
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{AUD, Key, NOW, claims as session_claims};

    fn claims(room: &str) -> serde_json::Value {
        serde_json::json!({
            "iss": "pilot", "aud": AUD, "iat": NOW, "exp": NOW + 60,
            "jti": "a-1", "room": room, "sub": "u-1"
        })
    }

    fn opts() -> VerifyOptions {
        VerifyOptions::new(AUD)
    }

    #[test]
    fn accepts_an_admin_token() {
        let key = Key::generate();
        let token = key.sign_admin("k1", &claims("r-1"));
        let got = verify_admin(&token, &key.jwks("k1", "pilot"), &opts(), NOW).unwrap();
        assert_eq!((got.room.as_str(), got.sub.as_str()), ("r-1", "u-1"));
    }

    #[test]
    fn a_session_token_is_not_an_admin_token_and_the_other_way_round() {
        let key = Key::generate();
        let jwks = key.jwks("k1", "pilot");
        let session = key.sign("k1", &session_claims(NOW, NOW + 60));
        assert_eq!(
            verify_admin(&session, &jwks, &opts(), NOW),
            Err(TokenError::BadHeader)
        );
        let admin = key.sign_admin("k1", &claims("r-1"));
        assert_eq!(
            crate::verify(&admin, &jwks, &opts(), NOW),
            Err(TokenError::BadHeader)
        );
    }

    #[test]
    fn signature_audience_issuer_time_and_values_are_checked() {
        let key = Key::generate();
        let jwks = key.jwks("k1", "pilot");
        let other = Key::generate();
        let forged = other.sign_admin("k1", &claims("r-1"));
        assert_eq!(
            verify_admin(&forged, &jwks, &opts(), NOW),
            Err(TokenError::BadSignature)
        );
        let token = key.sign_admin("k1", &claims("r-1"));
        assert_eq!(
            verify_admin(&token, &jwks, &VerifyOptions::new("https://elsewhere"), NOW),
            Err(TokenError::WrongAudience)
        );
        assert_eq!(
            verify_admin(&token, &key.jwks("k1", "other-app"), &opts(), NOW),
            Err(TokenError::WrongIssuer)
        );
        assert_eq!(
            verify_admin(&token, &jwks, &opts(), NOW + 200),
            Err(TokenError::Expired)
        );
        let mut long = claims("r-1");
        long["exp"] = serde_json::json!(NOW + 61);
        assert_eq!(
            verify_admin(&key.sign_admin("k1", &long), &jwks, &opts(), NOW),
            Err(TokenError::LifetimeTooLong)
        );
        for (field, value) in [("room", "a/../b"), ("sub", ""), ("jti", "")] {
            let mut c = claims("r-1");
            c[field] = serde_json::json!(value);
            assert!(
                matches!(
                    verify_admin(&key.sign_admin("k1", &c), &jwks, &opts(), NOW),
                    Err(TokenError::BadClaims(_))
                ),
                "{field}"
            );
        }
    }
}
