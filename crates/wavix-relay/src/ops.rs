//! The operations port: `/metrics` (Prometheus text) and `/health`, on a
//! plain-HTTP TCP listener meant for the host's loopback or the internal
//! compose network, never for the internet.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::http::header;
use axum::routing::get;
use tokio::net::TcpListener;

use crate::admit::Admitter;

const METRICS_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

pub fn router(admitter: Arc<Admitter>) -> Router {
    Router::new()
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
