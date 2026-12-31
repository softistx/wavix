//! Serving the control API, and stopping it.

use std::time::Duration;

use axum::Router;
use tokio::net::TcpListener;
use wavix_agent::manager::Manager;

/// Serves `app` until `shutdown` is requested, then drains the sessions.
pub async fn until_stopped(
    listener: TcpListener,
    app: Router,
    manager: &Manager,
    mut shutdown: Shutdown,
) -> anyhow::Result<()> {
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
        () = shutdown.requested() => {}
    }
    let _ = stop_serving.send(());
    // Sessions end on their own task: wait for them (bounded) so each room's
    // audio group is closed before the process goes.
    let left = manager.drain(Duration::from_secs(5)).await;
    if left > 0 {
        eprintln!("wavix-agent: {left} session(s) still running at exit");
    }
    // Let requests already answered finish writing, but never wait on a slow one.
    if !server_done {
        let _ = tokio::time::timeout(Duration::from_millis(500), &mut server).await;
    }
    server_result
}

/// Ctrl-C, or SIGTERM (what `docker stop` and a deploy send). Listening starts
/// when this is made, not when it is first awaited, so a signal that arrives
/// while the agent is still starting is kept and honoured once it serves.
pub struct Shutdown {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
}

impl Shutdown {
    #[cfg(unix)]
    pub fn listen() -> std::io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    #[cfg(not(unix))]
    pub fn listen() -> std::io::Result<Self> {
        Ok(Self {})
    }

    /// Waits for the first of the two.
    async fn requested(&mut self) {
        #[cfg(unix)]
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
    }
}
