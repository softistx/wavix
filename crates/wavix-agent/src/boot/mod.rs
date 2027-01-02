//! The binary's start-up: from the arguments to a serving agent.

use std::collections::HashMap;
use std::sync::Arc;

use wavix_agent::brain::Brain;
use wavix_agent::config::{self, Config};
use wavix_agent::control::Control;
use wavix_agent::link::{LinkOptions, RelayConnector};
use wavix_agent::manager::{Manager, Transcribe};
use wavix_agent::session::{Options, SystemClock};
use wavix_agent::sink::Sink;

mod endpoints;
mod models;
pub mod probe;
mod serve;

/// Loads everything the configuration names, then serves until stopped.
pub async fn run(args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    // First: a stop asked for at any point of the start-up must not kill the process.
    let shutdown = serve::Shutdown::listen()?;
    let config = config::parse(args, &|n| std::env::var(n).ok())?;
    let secret = config::read_secret(&config.secret_file)?;
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("a crypto provider is already installed"))?;

    let models = models::load(&config)?;
    let brains = endpoints::brains(&config)?;
    let sinks = endpoints::sinks(&config)?;
    if config.insecure_tls {
        eprintln!("wavix-agent: certificate verification is OFF (--insecure-tls)");
    }
    let manager = Arc::new(manager(&config, models, brains, sinks));
    let app = Control::new(secret, config.allow_relay.clone(), manager.clone()).router();
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    eprintln!(
        "wavix-agent: control on http://{} (max {} sessions)",
        listener.local_addr()?,
        config.max_sessions
    );
    serve::until_stopped(listener, app, &manager, shutdown).await
}

/// The sessions, voice and transcribe, over one connection to the relay.
fn manager(
    config: &Config,
    models: models::Models,
    brains: HashMap<String, Arc<dyn Brain>>,
    sinks: HashMap<String, Arc<dyn Sink>>,
) -> Manager {
    let connector = Arc::new(RelayConnector(LinkOptions {
        insecure_tls: config.insecure_tls,
        anonymous: config.anonymous,
        connect_timeout: config.relay_connect_timeout,
    }));
    Manager::new(
        config.max_sessions,
        connector.clone(),
        models.vads,
        models.stts,
        Arc::new(brains),
        models.voices,
        Arc::new(SystemClock::new()),
        Options::default(),
    )
    .with_elevenlabs(models.elevenlabs)
    .with_transcribe(Transcribe {
        max: config.max_transcribe_sessions,
        connector,
        sinks,
    })
}
