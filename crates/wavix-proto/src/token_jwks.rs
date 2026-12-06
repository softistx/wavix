//! The relay's public keys: a JWKS of Ed25519 (`OKP`) keys, one per `kid`,
//! each bound to the application (`app`) allowed to sign with it.

use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

/// One public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    /// The application id; a token's `iss` must equal it.
    pub app: String,
    /// The raw 32-byte Ed25519 public key.
    pub x: [u8; 32],
}

/// Why a JWKS file is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JwksError {
    Json(String),
    /// A key that is not `{ kty: "OKP", crv: "Ed25519" }` with a 32-byte `x`.
    BadKey {
        kid: String,
    },
    MissingKid,
    MissingApp {
        kid: String,
    },
    DuplicateKid(String),
    Empty,
}

impl std::fmt::Display for JwksError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(e) => write!(f, "not a JWKS document: {e}"),
            Self::BadKey { kid } => write!(f, "key {kid:?} is not an Ed25519 OKP public key"),
            Self::MissingKid => write!(f, "a key has no kid"),
            Self::MissingApp { kid } => write!(f, "key {kid:?} has no app"),
            Self::DuplicateKid(kid) => write!(f, "kid {kid:?} appears twice"),
            Self::Empty => write!(f, "the JWKS holds no key"),
        }
    }
}

impl std::error::Error for JwksError {}

#[derive(Deserialize)]
struct RawSet {
    keys: Vec<RawKey>,
}

#[derive(Deserialize)]
struct RawKey {
    kty: Option<String>,
    crv: Option<String>,
    x: Option<String>,
    kid: Option<String>,
    app: Option<String>,
    /// A private key in a public file is a deployment mistake: refuse it.
    d: Option<String>,
}

/// The keys the relay trusts, by `kid`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Jwks {
    keys: HashMap<String, PublicKey>,
}

impl Jwks {
    /// Parses and checks a JWKS document. A key carrying a private part, or an
    /// empty set, is refused.
    pub fn parse(text: &str) -> Result<Self, JwksError> {
        let raw: RawSet = serde_json::from_str(text).map_err(|e| JwksError::Json(e.to_string()))?;
        let mut keys = HashMap::new();
        for key in raw.keys {
            let kid = key
                .kid
                .filter(|k| !k.is_empty())
                .ok_or(JwksError::MissingKid)?;
            let bad = || JwksError::BadKey { kid: kid.clone() };
            if key.d.is_some()
                || key.kty.as_deref() != Some("OKP")
                || key.crv.as_deref() != Some("Ed25519")
            {
                return Err(bad());
            }
            let bytes = URL_SAFE_NO_PAD
                .decode(key.x.ok_or_else(bad)?)
                .map_err(|_| bad())?;
            let x: [u8; 32] = bytes.try_into().map_err(|_| bad())?;
            let app = key
                .app
                .filter(|a| !a.is_empty())
                .ok_or_else(|| JwksError::MissingApp { kid: kid.clone() })?;
            if keys.insert(kid.clone(), PublicKey { app, x }).is_some() {
                return Err(JwksError::DuplicateKid(kid));
            }
        }
        if keys.is_empty() {
            return Err(JwksError::Empty);
        }
        Ok(Self { keys })
    }

    pub fn get(&self, kid: &str) -> Option<&PublicKey> {
        self.keys.get(kid)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn doc(key: &str) -> String {
        format!(r#"{{"keys":[{key}]}}"#)
    }

    #[test]
    fn parses_a_key() {
        let jwks = Jwks::parse(&doc(&format!(
            r#"{{"kty":"OKP","crv":"Ed25519","x":"{X}","kid":"k1","app":"pilot"}}"#
        )))
        .unwrap();
        assert_eq!(jwks.get("k1").unwrap().app, "pilot");
        assert!(jwks.get("k2").is_none());
    }

    #[test]
    fn refuses_bad_sets() {
        let ok = format!(r#""kty":"OKP","crv":"Ed25519","x":"{X}","kid":"k1","app":"a""#);
        assert!(Jwks::parse(&doc(&format!("{{{ok},\"d\":\"AA\"}}"))).is_err());
        assert!(Jwks::parse(&doc(&format!("{{{ok}}},{{{ok}}}"))).is_err());
        assert_eq!(Jwks::parse(&doc("")), Err(JwksError::Empty));
        assert!(Jwks::parse(&doc(r#"{"kty":"RSA","kid":"k","app":"a"}"#)).is_err());
        assert!(
            Jwks::parse(&doc(&format!(
                r#"{{"kty":"OKP","crv":"Ed25519","x":"{X}","kid":"k"}}"#
            )))
            .is_err()
        );
        assert!(
            Jwks::parse(&doc(
                r#"{"kty":"OKP","crv":"Ed25519","x":"AA","kid":"k","app":"a"}"#
            ))
            .is_err()
        );
        assert!(Jwks::parse("nope").is_err());
    }
}
