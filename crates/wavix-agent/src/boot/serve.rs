//! Serving the control API, and stopping it.

use std::time::Duration;

use axum::Router;
use tokio::net::TcpListener;
use wavix_agent::manager::Manager;

/// Serves `app` until a shutdown signal, then drains the sessions.
pub async fn until_stopped(
    listener: TcpListener,
    app: Router,
    manager: &Manager,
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
        () = shutdown_signal() => {}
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
