//! A session's natural voice: `GET /sessions/{id}` reads it, `DELETE
//! /sessions/{id}/natural-voice` stops it.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::{Control, authorized, refuse};

pub(super) async fn status(
    State(control): State<Control>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !authorized(&control.secret, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Some((ended, status)) = control.manager.voice_status(&id) else {
        return refuse(StatusCode::NOT_FOUND, "no-such-session");
    };
    let voice = status.map(|s| {
        let mut voice = json!({ "active": s.active, "characters": s.characters });
        if let Some(why) = s.reason {
            voice["reason"] = why.code().into();
        }
        voice
    });
    axum::Json(json!({ "naturalVoice": voice, "ended": ended })).into_response()
}

pub(super) async fn stop(
    State(control): State<Control>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !authorized(&control.secret, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    match control.manager.stop_natural_voice(&id) {
        Some(characters) => axum::Json(json!({ "characters": characters })).into_response(),
        None => refuse(StatusCode::NOT_FOUND, "no-such-session"),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::super::tests::{SECRET, app};
    use super::*;

    async fn call(
        router: &axum::Router,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {SECRET}"))
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or_default();
        (status, body)
    }

    #[tokio::test]
    async fn the_natural_voice_is_read_stopped_and_kept_after_the_session() {
        let (router, manager) = app(2);
        let mut start = json!({
            "token": "a.b.c", "relay": "https://relay.test/wavix/pilot/r-1",
            "room": "r-1", "user": "u-1", "brain": "main", "language": "fr",
        });
        start["naturalVoice"] = json!({ "voiceId": "v-1" });
        let (status, body) = call(&router, "POST", "/sessions", Some(start)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let path = format!("/sessions/{}", body["id"].as_str().unwrap());

        // This agent has no key.
        let (_, body) = call(&router, "GET", &path, None).await;
        assert_eq!(
            body,
            json!({ "ended": false, "naturalVoice":
                { "active": false, "characters": 0, "reason": "unavailable" } })
        );
        let stop = format!("{path}/natural-voice");
        let (status, body) = call(&router, "DELETE", &stop, None).await;
        assert_eq!((status, body), (StatusCode::OK, json!({ "characters": 0 })));

        call(&router, "DELETE", &path, None).await;
        while manager.active() > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let (status, body) = call(&router, "GET", &path, None).await;
        assert_eq!((status, &body["ended"]), (StatusCode::OK, &json!(true)));
        assert_eq!(body["naturalVoice"]["characters"], 0);

        for (method, path) in [
            ("GET", "/sessions/s-9"),
            ("DELETE", "/sessions/s-9/natural-voice"),
        ] {
            let (status, _) = call(&router, method, path, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let bare = Request::builder()
                .method(method)
                .uri(path)
                .body(Body::empty())
                .unwrap();
            let refused = router.clone().oneshot(bare).await.unwrap();
            assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        }
    }
}
