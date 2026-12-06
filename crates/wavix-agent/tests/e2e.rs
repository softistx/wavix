//! The agent in a room on a real in-process relay: a user publishes Opus
//! audio, the agent's `events` track reports what it hears.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Harness, publisher, start, subscriber_events};
use wavix_agent::link::{LinkOptions, RelayConnector};
use wavix_agent::manager::{Manager, RmsFactory, StartError};
use wavix_agent::request::{StartBody, StartRequest};
use wavix_agent::session::{Options, SystemClock};
use wavix_agent::testing::{encode_object_stream, noise, tone};
use wavix_proto::{AgentState, Event, SpeechPhase};
use wavix_relay::limits::Limits;

fn manager(max: usize) -> Manager {
    Manager::new(
        max,
        Arc::new(RelayConnector(LinkOptions {
            insecure_tls: true,
            anonymous: false,
        })),
        Arc::new(RmsFactory),
        Arc::new(SystemClock::new()),
        Options::default(),
    )
}

fn request(h: &Harness) -> StartRequest {
    let relay = format!("moql://127.0.0.1:{}/{}", h.quic.port(), common::ROOM_PATH);
    StartRequest::parse(
        StartBody {
            token: h.token("agent", None),
            relay,
            room: "r-1".into(),
            user: "u-me".into(),
            brain: "main".into(),
            language: "fr".into(),
        },
        &[format!("127.0.0.1:{}", h.quic.port())],
    )
    .expect("request")
}

async fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Event>) -> Event {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("no event in 10 s")
        .expect("events closed")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_reports_listening_and_the_edges_of_a_spoken_turn() {
    let h = start(Limits::default()).await;
    let manager = manager(2);
    let id = manager.start(request(&h)).await.expect("session starts");

    let (_viewer, mut events) = subscriber_events(&h.url(&h.token("u-view", None)), "agent").await;
    let (_user, _broadcast, track) = publisher(&h.url(&h.token("u-me", None)), "u-me")
        .await
        .expect("user connects");

    // 0.8 s of tone (the loudness gate calls it speech), then 0.6 s of quiet.
    let mut pcm = tone(48_000, 600.0, 0.5, 0.8);
    pcm.extend(noise(9, 0.001, 48_000 * 6 / 10));
    let objects = encode_object_stream(&pcm, 0);
    let pump = tokio::spawn(async move {
        for object in objects {
            if let Ok(mut group) = track.append_group() {
                let _ = group.write_frame(moq_net::Timestamp::ZERO, object.as_slice());
                let _ = group.finish();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        track
    });

    assert_eq!(
        next(&mut events).await,
        Event::State {
            state: AgentState::Listening
        }
    );
    assert_eq!(
        next(&mut events).await,
        Event::Speech {
            phase: SpeechPhase::Start,
            ms: 0,
            turn: false
        }
    );
    match next(&mut events).await {
        Event::Speech {
            phase: SpeechPhase::End,
            ms,
            turn,
        } => {
            assert!(turn && (600..=1_000).contains(&ms), "{ms}");
        }
        other => panic!("{other:?}"),
    }
    let _track = pump.await.unwrap();

    assert!(manager.stop(&id));
    for _ in 0..100 {
        if manager.active() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(manager.active(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_the_relay_refuses_does_not_leave_a_session_behind() {
    let h = start(Limits::default()).await;
    let manager = manager(1);
    let mut bad = request(&h);
    bad.token = "not.a.token".into();
    assert!(matches!(
        manager.start(bad).await,
        Err(StartError::Connect(_))
    ));
    assert_eq!(manager.active(), 0);
    // The slot is free again for a good request.
    manager.start(request(&h)).await.expect("good request");
    assert_eq!(manager.active(), 1);
    manager.stop_all();
}
