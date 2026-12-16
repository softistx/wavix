//! The application closes a participant's sessions (ADR 0008): a real relay,
//! real QUIC sessions, and the admin endpoint on the ops port.

mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::*;
use wavix_proto::testkit::Key;
use wavix_relay::auth::unix_now;
use wavix_relay::limits::Limits;

fn base() -> Limits {
    Limits {
        max_kbps: 0,
        max_sessions_per_sub: 0,
        max_session_secs: 0,
        connections_per_minute: 0,
        max_sessions: 16,
    }
}

static JTI: AtomicU64 = AtomicU64::new(0);

fn claims(room: &str, sub: &str) -> serde_json::Value {
    let now = unix_now();
    serde_json::json!({
        "iss": "pilot", "aud": AUDIENCE, "iat": now, "exp": now + 30,
        "jti": format!("a-{}", JTI.fetch_add(1, Ordering::Relaxed)),
        "room": room, "sub": sub
    })
}

fn admin_token(h: &Harness, room: &str, sub: &str) -> String {
    h.key.sign_admin("k1", &claims(room, sub))
}

/// `(status, body)` of `POST /admin/close-participant` with `bearer`.
async fn post(h: &Harness, bearer: Option<&str>) -> (u16, String) {
    let mut request =
        reqwest::Client::new().post(format!("http://{}/admin/close-participant", h.ops));
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

#[tokio::test]
async fn it_closes_every_session_of_the_participant_and_only_those() {
    let h = start(base()).await;
    let (a1, ..) = publisher(&h.url(&h.token("u-1", None)), "u-1")
        .await
        .unwrap();
    let (a2, ..) = publisher(&h.url(&h.token("u-1", None)), "u-1")
        .await
        .unwrap();
    let (other, ..) = publisher(&h.url(&h.token("u-2", None)), "u-2")
        .await
        .unwrap();

    let (status, body) = post(&h, Some(&admin_token(&h, "r-1", "u-1"))).await;
    assert_eq!((status, body.as_str()), (200, r#"{"closed":2}"#));
    assert!(ends_within(&a1, Duration::from_secs(5)).await);
    assert!(ends_within(&a2, Duration::from_secs(5)).await);
    assert!(!ends_within(&other, Duration::from_millis(300)).await);
    assert_eq!(h.metrics.ended.get("admin"), 2);
    assert_eq!(h.metrics.admin.get("closed"), 1);
}

#[tokio::test]
async fn a_participant_with_no_session_is_a_success_of_zero() {
    let h = start(base()).await;
    let (status, body) = post(&h, Some(&admin_token(&h, "r-1", "nobody"))).await;
    assert_eq!((status, body.as_str()), (200, r#"{"closed":0}"#));
    // Another room's participant of the same name is not touched.
    let (live, ..) = publisher(&h.url(&h.token("u-1", None)), "u-1")
        .await
        .unwrap();
    let (status, body) = post(&h, Some(&admin_token(&h, "r-2", "u-1"))).await;
    assert_eq!((status, body.as_str()), (200, r#"{"closed":0}"#));
    assert!(!ends_within(&live, Duration::from_millis(300)).await);
}

#[tokio::test]
async fn a_token_is_refused_with_its_reason_and_counted() {
    let h = start(base()).await;
    let (live, ..) = publisher(&h.url(&h.token("u-1", None)), "u-1")
        .await
        .unwrap();
    let refused = async |token: Option<&str>, reason: &str| {
        let (status, body) = post(&h, token).await;
        assert_eq!(
            (status, body.as_str()),
            (401, format!(r#"{{"error":"{reason}"}}"#).as_str())
        );
        assert_eq!(h.metrics.admin.get(reason), 1, "{reason}");
    };

    refused(None, "no-token").await;
    let forged = Key::generate().sign_admin("k1", &claims("r-1", "u-1"));
    refused(Some(&forged), "bad-signature").await;
    let mut c = claims("r-1", "u-1");
    c["aud"] = "https://elsewhere".into();
    refused(Some(&h.key.sign_admin("k1", &c)), "wrong-audience").await;
    let mut c = claims("r-1", "u-1");
    c["iat"] = (unix_now() - 120).into();
    c["exp"] = (unix_now() - 60).into();
    refused(Some(&h.key.sign_admin("k1", &c)), "expired").await;
    let mut c = claims("r-1", "u-1");
    c["exp"] = (unix_now() + 600).into();
    refused(Some(&h.key.sign_admin("k1", &c)), "lifetime-too-long").await;
    // A session token is not an admin token.
    refused(Some(&h.token("u-1", None)), "bad-header").await;

    // A token that was accepted once is not accepted again.
    let once = admin_token(&h, "r-1", "u-1");
    assert_eq!(post(&h, Some(&once)).await.0, 200);
    refused(Some(&once), "replayed").await;

    // The refusals closed nothing; the one accepted request did.
    assert!(ends_within(&live, Duration::from_secs(5)).await);
    assert_eq!(h.metrics.ended.get("admin"), 1);
}

#[tokio::test]
async fn the_endpoint_is_a_post_and_is_in_the_metrics() {
    let h = start(base()).await;
    let text = h.get(h.ops, "/admin/close-participant").await;
    assert!(text.starts_with("HTTP/1.1 405"), "{text}");
    let metrics = h.get(h.ops, "/metrics").await;
    assert!(metrics.contains("wavix_relay_admin_requests_total{outcome=\"closed\"} 0"));
}
