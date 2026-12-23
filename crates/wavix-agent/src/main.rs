//! The Wavix agent: serves the control API and runs voice sessions.

use std::sync::Arc;

use wavix_agent::brain;
use wavix_agent::config;
use wavix_agent::control::Control;
use wavix_agent::health;
use wavix_agent::link::{LinkOptions, RelayConnector};
use wavix_agent::manager::{Manager, NoSttFactory, RmsFactory, SttFactory, Transcribe, VadFactory};
use wavix_agent::session::{Options, SystemClock};
use wavix_agent::sink;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `wavix-agent health`: the container's probe of a running agent.
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|a| a == "health") {
        args.next();
        let env = |n: &str| std::env::var(n).ok();
        return match health::address(args, &env) {
            Ok(addr) => match health::check(addr).await {
                Ok(()) => Ok(()),
                Err(error) => {
                    eprintln!("unhealthy: {error}");
                    std::process::exit(1);
                }
            },
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(2);
            }
        };
    }
    let config = config::parse(args, &|n| std::env::var(n).ok())?;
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
    let stts: Arc<dyn SttFactory> = match &config.models_dir {
        #[cfg(feature = "parakeet")]
        Some(dir) => {
            // Fail at start, not at the first session.
            let model = wavix_agent::stt::Parakeet::load(dir)?;
            eprintln!(
                "wavix-agent: Parakeet TDT 0.6B v3 (int8) from {}",
                dir.display()
            );
            Arc::new(wavix_agent::manager::ParakeetFactory(model))
        }
        #[cfg(not(feature = "parakeet"))]
        Some(_) => anyhow::bail!("built without the parakeet feature; drop --models-dir"),
        None => {
            eprintln!("wavix-agent: no --models-dir, no speech to text (development only)");
            Arc::new(NoSttFactory)
        }
    };
    let voices = match &config.models_dir {
        #[cfg(any(feature = "piper", feature = "kokoro"))]
        Some(dir) => {
            // Fail at start: a missing model or espeak-ng is not found at
            // the first sentence.
            let voices =
                wavix_agent::tts::Voices::standard(dir, &config.espeak_ng.to_string_lossy())?;
            eprintln!("wavix-agent: voices {}", voices.describe().join(", "));
            voices
        }
        #[cfg(not(any(feature = "piper", feature = "kokoro")))]
        Some(_) => anyhow::bail!("built without a voice feature; drop --models-dir"),
        None => {
            eprintln!("wavix-agent: no --models-dir, replies are text only (development only)");
            wavix_agent::tts::Voices::new()
        }
    };
    let brains = brain::directory(
        &config.brains,
        brain::Limits::default(),
        &config.brain_plaintext_hosts,
    )?;
    for b in &config.brains {
        eprintln!(
            "wavix-agent: brain {} at {}",
            b.name,
            b.url.origin().ascii_serialization()
        );
        if b.secret_file.is_some()
            && brain::is_listed_plaintext_host(&b.url, &config.brain_plaintext_hosts)
        {
            eprintln!(
                "wavix-agent: brain {} gets its bearer over plain http to {} (private network)",
                b.name,
                b.url.host_str().unwrap_or_default()
            );
        }
    }
    let sinks = sink::directory(&config.sinks, &config.sink_plaintext_hosts)?;
    for s in &config.sinks {
        eprintln!(
            "wavix-agent: sink {} at {}",
            s.name,
            s.url.origin().ascii_serialization()
        );
        if s.secret_file.is_some()
            && brain::is_listed_plaintext_host(&s.url, &config.sink_plaintext_hosts)
        {
            eprintln!(
                "wavix-agent: sink {} gets its bearer over plain http to {} (private network)",
                s.name,
                s.url.host_str().unwrap_or_default()
            );
        }
    }
    if config.insecure_tls {
        eprintln!("wavix-agent: certificate verification is OFF (--insecure-tls)");
    }
    let connector = Arc::new(RelayConnector(LinkOptions {
        insecure_tls: config.insecure_tls,
        anonymous: config.anonymous,
        connect_timeout: config.relay_connect_timeout,
    }));
    let manager = Manager::new(
        config.max_sessions,
        connector.clone(),
        vads,
        stts,
        Arc::new(brains),
        voices,
        Arc::new(SystemClock::new()),
        Options::default(),
    )
    .with_transcribe(Transcribe {
        max: config.max_transcribe_sessions,
        connector,
        sinks,
    });
    let manager = Arc::new(manager);
    let app = Control::new(secret, config.allow_relay.clone(), manager.clone()).router();
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    eprintln!(
        "wavix-agent: control on http://{} (max {} sessions)",
        listener.local_addr()?,
        config.max_sessions
    );
    // Shutdown starts when the signal arrives, not once the server returns:
    // a request still in flight (a `POST /sessions` dialling the relay) keeps
    // `serve` from finishing, and must not delay stopping the live sessions.
    let (stop_serving, serving_stopped) = tokio::sync::oneshot::channel::<()>();
    let mut server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = serving_stopped.await;
            })
            .await
    });
    let mut server_done = false;
    // The server ending by itself (an accept error) is reported, but only
    // after the sessions are drained: their rooms are closed either way.
    let mut server_result = Ok(());
    tokio::select! {
        done = &mut server => {
            server_done = true;
            server_result = match done {
                Ok(result) => result.map_err(anyhow::Error::from),
                Err(joined) => Err(anyhow::Error::from(joined)),
            };
        }
        () = shutdown_signal() => {}
    }
    let _ = stop_serving.send(());
    // Sessions end on their own task: wait for them (bounded) so each room's
    // audio group is closed before the process goes.
    let left = manager.drain(std::time::Duration::from_secs(5)).await;
    if left > 0 {
        eprintln!("wavix-agent: {left} session(s) still running at exit");
    }
    // Let requests already answered finish writing, but never wait on a slow one.
    if !server_done {
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), &mut server).await;
    }
    server_result
}

/// Ctrl-C, or SIGTERM (what `docker stop` and a deploy send).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
