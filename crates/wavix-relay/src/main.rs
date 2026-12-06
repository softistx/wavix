//! The Wavix relay: dev mode (`--dev`) or token-checked production mode.

mod auth;
mod config;

use std::sync::Arc;

use axum::routing::get;
use config::Mode;
use moq_relay::Relay;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("a crypto provider is already installed"))?;

    match config::parse_args(std::env::args().skip(1))? {
        Mode::Dev { bind } => {
            eprintln!(
                "wavix-relay DEV MODE, anonymous access (wire {}): WebTransport on udp://{bind}, fingerprint on http://{bind}/certificate.sha256",
                wavix_proto::WIRE_VERSION
            );
            Relay::load(config::dev_config(bind)).await?.run().await
        }
        Mode::Production {
            bind,
            jwks,
            audience,
            tls,
            web_bind,
            ops_bind,
        } => {
            let token_auth = Arc::new(auth::TokenAuth::load(jwks, audience)?);
            let mut config = config::production_config(bind, web_bind, &tls);
            if let Some(ops) = ops_bind {
                config.internal.listen = Some(ops);
            }
            let mut relay = Relay::load(config).await?;
            let admissions = relay
                .admissions()
                .ok_or_else(|| anyhow::anyhow!("the relay refused to hand over its admissions"))?;
            tokio::spawn(token_auth.clone().serve(admissions));
            token_auth.clone().watch_keys();
            if ops_bind.is_some() {
                let refusals = token_auth.clone();
                let routes = relay.internal().routes().route(
                    "/wavix/metrics",
                    get(move || {
                        let refusals = refusals.clone();
                        async move { refusals.refusals.render() }
                    }),
                );
                relay = relay.with_internal(routes);
            }
            eprintln!(
                "wavix-relay (wire {}): tokens required, WebTransport on udp://{bind}, MoQ over WebSocket on tcp://{}",
                wavix_proto::WIRE_VERSION,
                web_bind.unwrap_or(bind)
            );
            relay.run().await
        }
    }
}
