//! The operations port: `/metrics` (Prometheus text) and `/health`, on a
//! plain-HTTP TCP listener meant for the host's loopback or the internal
//! compose network, never for the internet.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use tokio::net::TcpListener;

use crate::admit::Admitter;
use crate::auth::unix_now;

const METRICS_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// The path the application posts to, to close a participant's sessions.
pub const CLOSE_PARTICIPANT_PATH: &str = "/admin/close-participant";

/// `POST /admin/close-participant` with `Authorization: Bearer <admin token>`
/// (ADR 0008). `200 {"closed":n}`; `401 {"error":"<reason>"}` on a refusal.
async fn close_participant(State(admitter): State<Arc<Admitter>>, headers: HeaderMap) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .trim();
    // The admin token is verified offline and the call never blocks: closing
    // only signals the sessions' own tasks.
    match admitter.admin_close(token, unix_now()) {
        Ok(closed) => (
            [(header::CONTENT_TYPE, "application/json")],
            format!("{{\"closed\":{closed}}}"),
        )
            .into_response(),
        Err(reason) => (
            StatusCode::UNAUTHORIZED,
            [(header::CONTENT_TYPE, "application/json")],
            format!("{{\"error\":\"{reason}\"}}"),
        )
            .into_response(),
    }
}

pub fn router(admitter: Arc<Admitter>) -> Router {
    let admin = Router::new()
        .route(CLOSE_PARTICIPANT_PATH, post(close_participant))
        .with_state(admitter.clone());
    Router::new()
        .merge(admin)
        .route("/health", get(|| async { "ok\n" }))
        .route(
            "/metrics",
            get(move || {
                let admitter = admitter.clone();
                async move {
                    (
                        [(header::CONTENT_TYPE, METRICS_TYPE)],
                        admitter.metrics().render(&admitter.traffic()),
                    )
                }
            }),
        )
}

/// Binds the listener now (so a taken port fails the start) and serves it in
/// the background; returns the bound address.
pub async fn serve(addr: SocketAddr, admitter: Arc<Admitter>) -> anyhow::Result<SocketAddr> {
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router(admitter)).await {
            eprintln!("wavix-relay: the ops listener stopped: {error}");
        }
    });
    Ok(bound)
}
