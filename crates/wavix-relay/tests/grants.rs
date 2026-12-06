//! The grants the guide tells an application to mint, against a real relay:
//! a broadcast is matched by its whole path, so `agent/*` (one segment under
//! `agent`) does not cover the broadcast named `agent`.

mod common;

use std::time::Duration;

use common::*;
use wavix_relay::limits::Limits;

fn open() -> Limits {
    Limits {
        max_kbps: 0,
        max_sessions_per_sub: 0,
        max_session_secs: 0,
        connections_per_minute: 0,
        max_sessions: 16,
    }
}

/// Publishes `broadcast` with the agent's grants and keeps writing frames to
/// its `audio` track, so a subscriber that is allowed to see it gets one.
async fn agent_publishing(
    h: &Harness,
    pubs: &[&str],
) -> (moq_tokio::Connection, tokio::task::JoinHandle<()>) {
    let url = h.url(&h.token_with("agent", pubs, &["u-1"]));
    let (session, broadcast, track) = publisher(&url, "agent").await.expect("agent connects");
    let writer = tokio::spawn(async move {
        let _keep = broadcast;
        loop {
            if let Ok(mut group) = track.append_group() {
                let _ = group.write_frame(moq_net::Timestamp::ZERO, b"hello".as_slice());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    (session, writer)
}

/// Whether a user holding `subs` receives a frame of the broadcast `agent`.
async fn hears_the_agent(h: &Harness, subs: &[&str]) -> bool {
    let url = h.url(&h.token_with("u-1", &["u-1"], subs));
    let origin = moq_tokio::origin::spawn();
    let consumer = origin.consume();
    let Ok(Ok(session)) = tokio::time::timeout(
        TIMEOUT,
        client()
            .with_subscriber(origin)
            .with_reconnect(false)
            .connect(url)
            .established(),
    )
    .await
    else {
        return false;
    };
    let heard = tokio::time::timeout(Duration::from_secs(4), async {
        let mut tries = 0;
        let broadcast = loop {
            match consumer.request_broadcast("agent").await {
                Ok(b) => break b,
                Err(_) if tries < 12 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(_) => return false,
            }
        };
        let Ok(track) = broadcast.track("audio") else {
            return false;
        };
        let Ok(mut track) = track.subscribe(None).await else {
            return false;
        };
        matches!(track.recv_group().await, Ok(Some(_)))
    })
    .await
    .unwrap_or(false);
    drop(session);
    heard
}

#[tokio::test]
async fn the_guides_grants_let_the_user_hear_the_agent() {
    let h = start(open()).await;
    // The guide's agent token: it publishes `agent` and subscribes to the user.
    let (_agent, _writer) = agent_publishing(&h, &["agent"]).await;
    // The guide's user token: it publishes its own broadcast, subscribes to `agent`.
    assert!(hears_the_agent(&h, &["agent"]).await);
}

#[tokio::test]
async fn a_pattern_under_agent_does_not_cover_the_broadcast_named_agent() {
    let h = start(open()).await;
    let (_agent, _writer) = agent_publishing(&h, &["agent"]).await;
    // The grant the guide used to give: no broadcast `agent` to be found.
    assert!(!hears_the_agent(&h, &["agent/*"]).await);
    // And an agent granted only `agent/*` cannot publish the broadcast.
    let h2 = start(open()).await;
    let (_agent, _writer) = agent_publishing(&h2, &["agent/*"]).await;
    assert!(!hears_the_agent(&h2, &["agent"]).await);
}
