//! Dev-mode relay entry point.

mod config;

use moq_relay::Relay;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("a crypto provider is already installed"))?;

    let bind = config::bind_from_args(std::env::args().skip(1))?;
    eprintln!(
        "wavix-relay (dev mode, wire {}): WebTransport on udp://{bind}, fingerprint on http://{bind}/certificate.sha256",
        wavix_proto::WIRE_VERSION
    );
    Relay::load(config::dev_config(bind)).await?.run().await
}
