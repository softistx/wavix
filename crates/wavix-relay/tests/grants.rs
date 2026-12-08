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

/// `sub` publishes the broadcast `name` with the grants `pubs`/`subs` and keeps
/// writing frames to its `audio` track, so a subscriber that is allowed to see
/// it gets one.
async fn publishing(
    h: &Harness,
    sub: &str,
    pubs: &[&str],
    subs: &[&str],
    name: &str,
) -> (moq_tokio::Connection, tokio::task::JoinHandle<()>) {
    let url = h.url(&h.token_with(sub, pubs, subs));
    let (session, broadcast, track) = publisher(&url, name).await.expect("publisher connects");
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

/// The agent's token publishes the broadcast `agent` and subscribes to the user.
async fn agent_publishing(
    h: &Harness,
    pubs: &[&str],
) -> (moq_tokio::Connection, tokio::task::JoinHandle<()>) {
    publishing(h, "agent", pubs, &["u-1"], "agent").await
}

/// Whether `sub`, holding `pubs`/`subs`, receives a frame of the broadcast `name`.
async fn hears(h: &Harness, sub: &str, pubs: &[&str], subs: &[&str], name: &'static str) -> bool {
    let url = h.url(&h.token_with(sub, pubs, subs));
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
            match consumer.request_broadcast(name).await {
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

/// Whether a user holding `subs` receives a frame of the broadcast `agent`.
async fn hears_the_agent(h: &Harness, subs: &[&str]) -> bool {
    hears(h, "u-1", &["u-1"], subs, "agent").await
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

// One-to-one calls: `mintCallTokens` gives each person `pubs: [u-<me>]` and
// `subs: [u-<peer>]` in the room.

#[tokio::test]
async fn a_caller_hears_the_peer_they_are_granted() {
    let h = start(open()).await;
    let (_bob, _writer) = publishing(&h, "u-bob", &["u-bob"], &["u-alice"], "u-bob").await;
    assert!(hears(&h, "u-alice", &["u-alice"], &["u-bob"], "u-bob").await);
}

#[tokio::test]
async fn a_caller_cannot_publish_as_the_peer() {
    let h = start(open()).await;
    // Alice holds `pubs: [u-alice]` and tries to announce the broadcast `u-bob`.
    // Bob, who listens for `u-bob`, must not hear her.
    let (_alice, _writer) = publishing(&h, "u-alice", &["u-alice"], &["u-bob"], "u-bob").await;
    assert!(!hears(&h, "u-bob", &["u-bob"], &["u-bob"], "u-bob").await);
}

#[tokio::test]
async fn a_caller_cannot_subscribe_to_a_third_person() {
    let h = start(open()).await;
    let (_carol, _writer) = publishing(&h, "u-carol", &["u-carol"], &["u-alice"], "u-carol").await;
    // Control: a listener granted `u-carol` hears her.
    assert!(hears(&h, "u-dave", &["u-dave"], &["u-carol"], "u-carol").await);
    // Alice is granted `u-bob` only.
    assert!(!hears(&h, "u-alice", &["u-alice"], &["u-bob"], "u-carol").await);
}
