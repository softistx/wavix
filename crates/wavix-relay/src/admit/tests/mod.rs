//! Admission specs; the fixture they share is here.

use std::sync::Arc;

use moq_auth::{Request, Transport};
use moq_net::stats::Registry;
use wavix_proto::Jwks;
use wavix_proto::testkit::{AUD, Key, NOW};

use super::Admitter;
use crate::auth::TokenAuth;
use crate::limits::{Cidr, Limits};
use crate::metrics::Metrics;

mod close;
mod decision;
mod monitor;

pub(super) const ROOM: &str = "/wavix/pilot/r-1";

pub(super) struct Fx {
    pub(super) key: Key,
}

impl Fx {
    pub(super) fn new() -> Self {
        Self {
            key: Key::generate(),
        }
    }

    pub(super) fn jwks(&self) -> Jwks {
        self.key.jwks("k1", "pilot")
    }

    /// A fresh token (its own `jti`) of participant `sub`.
    pub(super) fn token(&self, sub: &str, jti: &str) -> String {
        self.key.sign(
            "k1",
            &serde_json::json!({
                "iss": "pilot", "sub": sub, "aud": AUD, "iat": NOW, "exp": NOW + 60,
                "jti": jti, "room": "r-1", "pubs": [sub], "subs": ["agent/*"]
            }),
        )
    }

    /// A fresh token of `sub` for `room`.
    pub(super) fn token_in(&self, room: &str, sub: &str, jti: &str) -> String {
        self.key.sign(
            "k1",
            &serde_json::json!({
                "iss": "pilot", "sub": sub, "aud": AUD, "iat": NOW, "exp": NOW + 60,
                "jti": jti, "room": room, "pubs": [sub], "subs": ["agent"]
            }),
        )
    }

    pub(super) fn admitter(&self, limits: Limits) -> Arc<Admitter> {
        self.admitter_behind(limits, Vec::new())
    }

    pub(super) fn admitter_behind(&self, limits: Limits, proxies: Vec<Cidr>) -> Arc<Admitter> {
        let auth = TokenAuth::with_jwks(self.jwks(), AUD).limited(limits);
        Admitter::behind(
            Arc::new(auth),
            limits,
            proxies,
            Arc::new(Metrics::default()),
            Registry::default(),
        )
    }
}

pub(super) fn request(token: &str) -> Request {
    let mut r = Request::new("relay-1", Transport::Quic, ROOM);
    r.query = Some(format!("a=1&jwt={token}"));
    r
}

pub(super) fn open() -> Limits {
    Limits {
        connections_per_minute: 0,
        ..Limits::default()
    }
}
