//! The control HTTP API: `POST /sessions`, `DELETE /sessions/:id`, `/health`
//! and `/metrics`.
//! The application's back end calls it with a bearer secret.

use std::sync::Arc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde_json::json;

use crate::manager::{Manager, StartError};
use crate::request::{StartBody, StartRequest};

/// Largest body `POST /sessions` takes.
const MAX_BODY: usize = 8 * 1024;

#[derive(Clone)]
pub struct Control {
    secret: Arc<str>,
    allowed_relays: Arc<[String]>,
    manager: Arc<Manager>,
}

impl Control {
    /// `secret` is the bearer secret read from its file by the caller.
    pub fn new(secret: String, allowed_relays: Vec<String>, manager: Arc<Manager>) -> Self {
        Self {
            secret: secret.into(),
            allowed_relays: allowed_relays.into(),
            manager,
        }
    }

    pub fn router(self) -> Router {
        Router::new()
            .route("/sessions", post(start))
            .route("/sessions/{id}", delete(stop))
            .route("/health", get(health))
            .route("/metrics", get(metrics))
            .layer(DefaultBodyLimit::max(MAX_BODY))
            .with_state(self)
    }
}

fn refuse(status: StatusCode, code: &str) -> Response {
    (status, axum::Json(json!({ "error": code }))).into_response()
}

/// Constant-time comparison of the presented bearer and the secret.
fn authorized(secret: &str, headers: &HeaderMap) -> bool {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some(presented) = value.strip_prefix("Bearer ") else {
        return false;
    };
    let (a, b) = (presented.as_bytes(), secret.as_bytes());
    // The length difference stays a `usize`: folded to a byte, two lengths
    // 256 apart would look equal. The scan covers the longer of the two, so
    // the time does not tell where they differ.
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

async fn health() -> &'static str {
    "ok"
}

/// Counters and histograms only: no session, room or user ever appears, so
/// the page needs no secret (it is for the operator's scraper on the same
/// network as the control API).
async fn metrics(State(control): State<Control>) -> Response {
    let body = control.manager.metrics().render(control.manager.active());
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
}

async fn start(
    State(control): State<Control>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !authorized(&control.secret, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Ok(body) = serde_json::from_slice::<StartBody>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "invalid-body");
    };
    let request = match StartRequest::parse(body, &control.allowed_relays) {
        Ok(request) => request,
        Err(invalid) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({ "error": "invalid-field", "field": invalid.0 })),
            )
                .into_response();
        }
    };
    match control.manager.start(request).await {
        Ok(id) => (StatusCode::CREATED, axum::Json(json!({ "id": id }))).into_response(),
        Err(StartError::Busy) => refuse(StatusCode::SERVICE_UNAVAILABLE, "busy"),
        Err(StartError::Connect(why)) => {
            eprintln!("wavix-agent: relay refused the session: {why}");
            refuse(StatusCode::BAD_GATEWAY, "relay-unreachable")
        }
        Err(StartError::Vad(_)) => refuse(StatusCode::SERVICE_UNAVAILABLE, "vad-unavailable"),
        Err(StartError::Stt(_)) => refuse(StatusCode::SERVICE_UNAVAILABLE, "stt-unavailable"),
        Err(StartError::UnknownBrain) => refuse(StatusCode::BAD_REQUEST, "unknown-brain"),
        Err(StartError::NoVoice) => refuse(StatusCode::BAD_REQUEST, "unsupported-language"),
    }
}

async fn stop(
    State(control): State<Control>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !authorized(&control.secret, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if control.manager.stop(&id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        refuse(StatusCode::NOT_FOUND, "no-such-session")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::{Connector, VadFactory};
    use crate::session::{Link, Options, SystemClock};
    use crate::testing::ManualClock;
    use crate::vad::{RmsVad, Vad};
    use axum::body::Body;
    use axum::http::Request;
    use std::future::Future;
    use std::pin::Pin;
    use tower::ServiceExt;

    /// A connector that always succeeds with a link nobody talks to.
    struct Quiet;
    impl Connector for Quiet {
        fn connect(
            &self,
            _: StartRequest,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<Link>> + Send>> {
            Box::pin(async {
                let (_tx, inbound) = tokio::sync::mpsc::channel(1);
                let (events, _rx) = tokio::sync::mpsc::channel(1);
                // Keep both ends alive for the session's life.
                std::mem::forget(_tx);
                std::mem::forget(_rx);
                Ok(Link {
                    inbound,
                    events,
                    audio: None,
                    guard: Box::new(()),
                })
            })
        }
    }
    struct Rms;
    impl VadFactory for Rms {
        fn make(&self) -> anyhow::Result<Box<dyn Vad>> {
            Ok(Box::new(RmsVad::default()))
        }
    }

    const SECRET: &str = "s3cret-for-tests";

    #[test]
    fn a_bearer_256_bytes_longer_than_the_secret_is_refused_and_the_secret_accepted() {
        let mut headers = HeaderMap::new();
        let long = format!("{}{}", SECRET, "a".repeat(256));
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {long}").parse().unwrap(),
        );
        assert!(!authorized(SECRET, &headers));
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {SECRET}").parse().unwrap(),
        );
        assert!(authorized(SECRET, &headers));
    }

    fn app(max: usize) -> (Router, Arc<Manager>) {
        let manager = Arc::new(Manager::new(
            max,
            Arc::new(Quiet),
            Arc::new(Rms),
            Arc::new(crate::manager::NoSttFactory),
            crate::testing::one_brain("main", crate::testing::ScriptedBrain::default()),
            crate::tts::Voices::new(),
            Arc::new(ManualClock::default()),
            Options::default(),
        ));
        let _ = SystemClock::new();
        let control = Control::new(SECRET.into(), vec!["relay.test".into()], manager.clone());
        (control.router(), manager)
    }

    fn body(room: &str) -> String {
        json!({
            "token": "a.b.c",
            "relay": format!("https://relay.test/wavix/pilot/{room}"),
            "room": room, "user": "u-1", "brain": "main", "language": "fr"
        })
        .to_string()
    }

    fn post_req(token: Option<&str>, payload: String) -> Request<Body> {
        let mut r = Request::post("/sessions").header("content-type", "application/json");
        if let Some(t) = token {
            r = r.header("authorization", format!("Bearer {t}"));
        }
        r.body(Body::from(payload)).unwrap()
    }

    async fn id_of(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[tokio::test]
    async fn a_session_starts_and_stops() {
        let (app, manager) = app(2);
        let r = app
            .clone()
            .oneshot(post_req(Some(SECRET), body("r-1")))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
        let id = id_of(r).await;
        assert_eq!(manager.active(), 1);

        let del = Request::delete(format!("/sessions/{id}"))
            .header("authorization", format!("Bearer {SECRET}"))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(del).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        for _ in 0..100 {
            if manager.active() == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(manager.active(), 0);
        assert_eq!(manager.ended()[0].1, crate::session::EndReason::Stopped);

        let again = Request::delete(format!("/sessions/{id}"))
            .header("authorization", format!("Bearer {SECRET}"))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.oneshot(again).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn above_the_cap_the_answer_is_busy_and_a_freed_slot_is_reused() {
        let (app, _m) = app(2);
        let mut ids = Vec::new();
        for room in ["r-1", "r-2"] {
            let r = app
                .clone()
                .oneshot(post_req(Some(SECRET), body(room)))
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::CREATED);
            ids.push(id_of(r).await);
        }
        let r = app
            .clone()
            .oneshot(post_req(Some(SECRET), body("r-3")))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        assert_eq!(&bytes[..], br#"{"error":"busy"}"#);

        let del = Request::delete(format!("/sessions/{}", ids[0]))
            .header("authorization", format!("Bearer {SECRET}"))
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(del).await.unwrap();
        let mut ok = false;
        for _ in 0..100 {
            let r = app
                .clone()
                .oneshot(post_req(Some(SECRET), body("r-3")))
                .await
                .unwrap();
            if r.status() == StatusCode::CREATED {
                ok = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(ok, "the freed slot was never reused");
    }

    #[tokio::test]
    async fn a_missing_or_wrong_secret_is_refused_before_anything_else() {
        let (app, manager) = app(1);
        for token in [None, Some("wrong"), Some("")] {
            let r = app
                .clone()
                .oneshot(post_req(token, body("r-1")))
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        }
        let del = Request::delete("/sessions/s-1")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.oneshot(del).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(manager.active(), 0);
    }

    #[tokio::test]
    async fn metrics_are_prometheus_text_without_a_secret() {
        let (app, manager) = app(1);
        manager.metrics().barge_in();
        let r = app
            .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.contains("wavix_agent_sessions 0\n"), "{text}");
        assert!(text.contains("wavix_agent_barge_in_total 1\n"), "{text}");
        assert!(text.contains("wavix_agent_stage_ms_bucket{stage=\"total\",le=\"550\"} 0\n"));
    }

    #[tokio::test]
    async fn bad_bodies_are_400_and_name_the_field() {
        let (app, _m) = app(1);
        let r = app
            .clone()
            .oneshot(post_req(Some(SECRET), "{".into()))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let evil = body("r-1").replace("relay.test", "evil.test");
        let r = app
            .clone()
            .oneshot(post_req(Some(SECRET), evil))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains(r#""field":"relay""#));
        let huge = "x".repeat(MAX_BODY + 1);
        let r = app.oneshot(post_req(Some(SECRET), huge)).await.unwrap();
        assert_eq!(r.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn the_bearer_check_is_exact() {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, "Bearer abc".parse().unwrap());
        assert!(authorized("abc", &h));
        assert!(!authorized("abcd", &h));
        assert!(!authorized("ab", &h));
    }
}
