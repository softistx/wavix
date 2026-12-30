use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use moq_net::stats::Registry;
use wavix_proto::Jwks;
use wavix_proto::testkit::{AUD, NOW};

use super::super::Admitter;
use super::{Fx, open, request};
use crate::auth::TokenAuth;
use crate::events::Emitter;
use crate::metrics::Metrics;

/// A stub application that keeps the bodies of the events posted to it.
async fn stub_application() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    use axum::extract::State;
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    async fn hook(State(seen): State<Arc<Mutex<Vec<serde_json::Value>>>>, body: String) {
        seen.lock()
            .unwrap()
            .push(serde_json::from_str(&body).unwrap());
    }
    let app = axum::Router::new()
        .route("/hook", axum::routing::post(hook))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/hook"), seen)
}

fn admin(fx: &Fx, room: &str, sub: &str, jti: &str) -> String {
    fx.key.sign_admin(
        "k1",
        &serde_json::json!({
            "iss": "pilot", "aud": AUD, "iat": NOW, "exp": NOW + 60,
            "jti": jti, "room": room, "sub": sub
        }),
    )
}

#[tokio::test]
async fn closing_a_participant_ends_its_sessions_and_posts_closed() {
    use aws_lc_rs::encoding::AsBigEndian;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    let fx = Fx::new();
    let (url, seen) = stub_application().await;
    let jwks = Jwks::parse(&fx.key.jwks_json_with_events("k1", "pilot", &url)).unwrap();
    let limits = open();
    let a = Admitter::behind(
        Arc::new(TokenAuth::with_jwks(jwks, AUD).limited(limits)),
        limits,
        Vec::new(),
        Arc::new(Metrics::default()),
        Registry::default(),
    );
    let pair = Ed25519KeyPair::generate().unwrap();
    let seed = pair.seed().unwrap();
    let signer = crate::events::Signer::from_parts(
        seed.as_be_bytes().unwrap().as_ref(),
        pair.public_key().as_ref(),
        "relay-1",
    )
    .unwrap();
    a.send_events(Emitter::start(signer, Default::default(), a.metrics().clone()).unwrap());
    let now = Instant::now();
    let mut leases = Vec::new();
    for (sub, jti) in [("u-1", "j-1"), ("u-1", "j-2"), ("u-2", "j-3")] {
        let admitted = a
            .check(&request(&fx.token(sub, jti)), NOW, now)
            .unwrap_or_else(|r| panic!("{r:?}"));
        leases.push((sub, a.start(admitted)));
    }

    // Another room's `u-1` is not touched.
    assert_eq!(a.admin_close(&admin(&fx, "r-9", "u-1", "a-0"), NOW), Ok(0));
    // A bad token closes nothing and says why.
    assert_eq!(a.admin_close("x.y.z", NOW), Err("malformed"));
    assert_eq!(a.admin_close("", NOW), Err("no-token"));

    let token = admin(&fx, "r-1", "u-1", "a-1");
    assert_eq!(a.admin_close(&token, NOW), Ok(2));
    // The same token again is a replay, not a second close.
    assert_eq!(a.admin_close(&token, NOW), Err("replayed"));
    // Nothing is left to close, and that is a success.
    assert_eq!(a.admin_close(&admin(&fx, "r-1", "u-1", "a-2"), NOW), Ok(0));

    for (sub, lease) in &leases {
        let ended = tokio::time::timeout(Duration::from_millis(300), lease.closed()).await;
        assert_eq!(ended.is_ok(), *sub == "u-1", "{sub}");
    }
    assert_eq!(a.metrics().ended.get("admin"), 2);

    // Two opened for each of u-1's sessions and u-2's, two closed with CLOSED.
    for _ in 0..400 {
        if seen.lock().unwrap().len() >= 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let events = seen.lock().unwrap().clone();
    let closed: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "session.closed")
        .collect();
    assert_eq!(closed.len(), 2, "{events:?}");
    for e in closed {
        assert_eq!(
            (e["participant"].as_str(), e["reason"].as_str()),
            (Some("u-1"), Some("CLOSED"))
        );
    }
}
