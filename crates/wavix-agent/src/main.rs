//! The Wavix agent: serves the control API and runs voice sessions.

use std::sync::Arc;

use wavix_agent::config;
use wavix_agent::control::Control;
use wavix_agent::link::{LinkOptions, RelayConnector};
use wavix_agent::manager::{Manager, RmsFactory, VadFactory};
use wavix_agent::session::{Options, SystemClock};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = config::parse(std::env::args().skip(1), &|n| std::env::var(n).ok())?;
    let secret = config::read_secret(&config.secret_file)?;
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("a crypto provider is already installed"))?;

    let vads: Arc<dyn VadFactory> = match &config.models_dir {
        #[cfg(feature = "silero")]
        Some(dir) => {
            let path = dir.join("silero_vad.onnx");
            // Fail at start, not at the first session.
            wavix_agent::vad::SileroVad::load(&path)?;
            eprintln!("wavix-agent: Silero VAD from {}", path.display());
            Arc::new(wavix_agent::manager::SileroFactory { path })
        }
        #[cfg(not(feature = "silero"))]
        Some(_) => anyhow::bail!("built without the silero feature; drop --models-dir"),
        None => {
            eprintln!("wavix-agent: no --models-dir, using the loudness gate (development only)");
            Arc::new(RmsFactory)
        }
    };
    if config.insecure_tls {
        eprintln!("wavix-agent: certificate verification is OFF (--insecure-tls)");
    }
    let manager = Arc::new(Manager::new(
        config.max_sessions,
        Arc::new(RelayConnector(LinkOptions {
            insecure_tls: config.insecure_tls,
            anonymous: config.anonymous,
        })),
        vads,
        Arc::new(SystemClock::new()),
        Options::default(),
    ));
    let app = Control::new(secret, config.allow_relay.clone(), manager.clone()).router();
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    eprintln!(
        "wavix-agent: control on http://{} (max {} sessions)",
        listener.local_addr()?,
        config.max_sessions
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    manager.stop_all();
    Ok(())
}
