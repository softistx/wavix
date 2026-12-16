//! The Wavix relay: dev mode (`--dev`), token-checked production mode, or the
//! `health` probe of a running relay.

use std::sync::Arc;

use moq_relay::Relay;
use wavix_relay::config::Mode;
use wavix_relay::{admit, auth, config, events, health, metrics, ops};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The probe needs neither crypto nor a relay.
    let mode = config::parse_args(std::env::args().skip(1))?;
    if let Mode::Health { ops_bind } = mode {
        return match health::check(ops_bind).await {
            Ok(()) => Ok(()),
            Err(error) => {
                eprintln!("unhealthy: {error}");
                std::process::exit(1);
            }
        };
    }

    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("a crypto provider is already installed"))?;

    match mode {
        Mode::Health { .. } => unreachable!("handled above"),
        Mode::Dev { bind } => {
            eprintln!(
                "wavix-relay DEV MODE, anonymous access (wire {}): WebTransport on udp://{bind}, fingerprint on http://{bind}/certificate.sha256",
                wavix_proto::WIRE_VERSION
            );
            Relay::load(config::dev_config(bind)).await?.run().await
        }
        Mode::Production(p) => {
            let token_auth = Arc::new(auth::TokenAuth::load(
                p.jwks.clone(),
                p.audience.clone(),
                p.limits,
            )?);
            let mut relay =
                Relay::load(config::production_config(p.bind, p.web_bind, &p.tls)).await?;
            let admissions = relay
                .admissions()
                .ok_or_else(|| anyhow::anyhow!("the relay refused to hand over its admissions"))?;
            let admitter = admit::Admitter::behind(
                token_auth.clone(),
                p.limits,
                p.trusted_proxies.clone(),
                Arc::new(metrics::Metrics::default()),
                relay.cluster().stats.clone(),
            );
            if let Some(file) = &p.events_key {
                let signer = events::Signer::load(file)?;
                eprintln!(
                    "wavix-relay: posting session events, signed by key {:?}",
                    signer.kid()
                );
                admitter.send_events(events::Emitter::start(
                    signer,
                    events::Policy::default(),
                    admitter.metrics().clone(),
                )?);
            } else if token_auth.wants_events() {
                eprintln!(
                    "wavix-relay: WARNING a key names an events_url but no events key is set (--events-key): nothing is posted"
                );
            }
            tokio::spawn(admitter.clone().serve(admissions));
            token_auth.clone().watch_keys();
            let ops = ops::serve(p.ops_bind, admitter).await?;
            eprintln!(
                "wavix-relay (wire {}): tokens required, WebTransport on udp://{}, MoQ over WebSocket on tcp://{}, metrics on http://{ops}/metrics",
                wavix_proto::WIRE_VERSION,
                p.bind,
                p.web_bind.unwrap_or(p.bind)
            );
            relay.run().await
        }
    }
}
