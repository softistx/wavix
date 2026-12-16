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
    /// Where the relay posts this application's session events (`http` or
    /// `https`); `None` posts nothing.
    pub events_url: Option<String>,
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
    /// An `events_url` that is not an absolute `http` or `https` URL.
    BadEventsUrl {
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
            Self::BadEventsUrl { kid } => {
                write!(
                    f,
                    "key {kid:?} has an events_url that is not an http(s) URL"
                )
            }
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
    events_url: Option<String>,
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
            let events_url = match key.events_url {
                None => None,
                Some(url) if is_http_url(&url) => Some(url),
                Some(_) => return Err(JwksError::BadEventsUrl { kid }),
            };
            let public = PublicKey { app, x, events_url };
            if keys.insert(kid.clone(), public).is_some() {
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

    /// Where to post the events of sessions whose token `iss` is `app`: the
    /// `events_url` of the first key (by `kid`) of that application that has
    /// one.
    pub fn events_url(&self, app: &str) -> Option<&str> {
        self.keys
            .iter()
            .filter(|(_, k)| k.app == app)
            .filter_map(|(kid, k)| k.events_url.as_deref().map(|u| (kid, u)))
            .min_by_key(|(kid, _)| *kid)
            .map(|(_, url)| url)
    }

    /// Whether any key names an events URL.
    pub fn has_events(&self) -> bool {
        self.keys.values().any(|k| k.events_url.is_some())
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// An absolute `http(s)` URL with a host and no whitespace or control byte.
fn is_http_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/'))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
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

    #[test]
    fn events_urls_are_read_per_application() {
        let key = |kid: &str, app: &str, extra: &str| {
            format!(
                r#"{{"kty":"OKP","crv":"Ed25519","x":"{X}","kid":"{kid}","app":"{app}"{extra}}}"#
            )
        };
        let set = format!(
            "{},{},{}",
            key("k2", "a", r#","events_url":"https://a.example/hook""#),
            key("k1", "a", ""),
            key("k3", "b", "")
        );
        let jwks = Jwks::parse(&doc(&set)).unwrap();
        assert_eq!(jwks.events_url("a"), Some("https://a.example/hook"));
        assert_eq!(jwks.events_url("b"), None);
        assert_eq!(jwks.events_url("c"), None);
        assert!(jwks.has_events());
    }

    #[test]
    fn a_bad_events_url_is_refused() {
        for url in [
            "ftp://x",
            "https://",
            "https:///p",
            "x.example",
            "https://a b",
        ] {
            let key = format!(
                r#"{{"kty":"OKP","crv":"Ed25519","x":"{X}","kid":"k1","app":"a","events_url":"{url}"}}"#
            );
            assert_eq!(
                Jwks::parse(&doc(&key)),
                Err(JwksError::BadEventsUrl { kid: "k1".into() }),
                "{url}"
            );
        }
    }
}
