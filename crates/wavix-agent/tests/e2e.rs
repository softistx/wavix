//! The agent in a room on a real in-process relay: a user publishes Opus
//! audio, the agent's `events` track reports what it hears.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Harness, publisher, start, subscriber_audio, subscriber_events};
use wavix_agent::link::{LinkOptions, RelayConnector};
use wavix_agent::manager::{Manager, RmsFactory, StartError};
use wavix_agent::request::{StartBody, StartRequest};
use wavix_agent::session::{Options, SystemClock};
use wavix_agent::testing::{encode_object_stream, noise, tone};
use wavix_proto::{AgentState, Event, SpeechPhase, TranscriptKind};
use wavix_relay::limits::Limits;

fn manager(max: usize) -> Manager {
    manager_with(max, wavix_agent::tts::Voices::new())
}

fn manager_with(max: usize, voices: wavix_agent::tts::Voices) -> Manager {
    Manager::new(
        max,
        Arc::new(RelayConnector(LinkOptions {
            insecure_tls: true,
            anonymous: false,
            ..LinkOptions::default()
        })),
        Arc::new(RmsFactory),
        Arc::new(wavix_agent::testing::ScriptedSttFactory(
            "bonjour",
            "bonjour le monde",
        )),
        wavix_agent::testing::one_brain(
            "main",
            wavix_agent::testing::ScriptedBrain {
                events: vec![
                    wavix_agent::brain::BrainEvent::Delta("Salut, ".into()),
                    wavix_agent::brain::BrainEvent::Delta("ça va ? Oui.".into()),
                    wavix_agent::brain::BrainEvent::Done,
                ],
                ..Default::default()
            },
        ),
        voices,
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
            user: Some("u-me".into()),
            listen: None,
            address: None,
            context_utterances: None,
            sink: None,
            brain: "main".into(),
            language: "fr".into(),
            natural_voice: None,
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
    let _track = pump.await.unwrap();

    // The turn is transcribed, goes to the scripted brain, and its text comes
    // back as reply events, in order, before the agent listens again.
    let mut seen = Vec::new();
    let mut replies: Vec<String> = Vec::new();
    let mut answered = false;
    while !(answered
        && matches!(
            seen.last(),
            Some(Event::State {
                state: AgentState::Listening
            })
        ))
    {
        let event = next(&mut events).await;
        if let Event::Reply { text, .. } = &event {
            replies.push(text.clone());
            answered = true;
        }
        seen.push(event);
    }
    let end = seen.iter().find_map(|e| match e {
        Event::Speech {
            phase: SpeechPhase::End,
            ms,
            turn,
        } => Some((*ms, *turn)),
        _ => None,
    });
    assert!(
        matches!(end, Some((ms, true)) if (600..=1_000).contains(&ms)),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|e| matches!(
            e,
            Event::Transcript { kind: TranscriptKind::Final, text, .. } if text == "bonjour le monde"
        )),
        "{seen:?}"
    );
    assert!(
        seen.contains(&Event::State {
            state: AgentState::Thinking
        }),
        "{seen:?}"
    );
    assert_eq!(replies.join(" "), "Salut, ça va ? Oui.");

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

#[tokio::test(flavor = "multi_thread")]
async fn the_spoken_reply_reaches_a_subscriber_as_opus_objects() {
    let h = start(Limits::default()).await;
    let voices = wavix_agent::tts::Voices::new().with(Arc::new(wavix_agent::testing::FakeTts {
        language: wavix_agent::tts::Language::Fr,
        rate: 24_000,
    }));
    let manager = manager_with(2, voices);
    let id = manager.start(request(&h)).await.expect("session starts");

    let (_viewer, mut audio) = subscriber_audio(&h.url(&h.token("u-view", None)), "agent").await;
    let (_user, _broadcast, track) = publisher(&h.url(&h.token("u-me", None)), "u-me")
        .await
        .expect("user connects");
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

    // "Salut, ça va ? Oui." is about 0.5 s of fake voice: a score of 20 ms frames.
    let mut got = Vec::new();
    while got.len() < 15 {
        let item = tokio::time::timeout(Duration::from_secs(10), audio.recv())
            .await
            .expect("no audio in 10 s")
            .expect("audio closed");
        got.push(item);
    }
    assert!(got.iter().all(|(_, len)| *len > 0), "{got:?}");
    for pair in got.windows(2) {
        assert_eq!(pair[1].0.sequence, pair[0].0.sequence.wrapping_add(1));
        assert_eq!(pair[1].0.timestamp, pair[0].0.timestamp.wrapping_add(960));
    }
    let _track = pump.await.unwrap();
    assert!(manager.stop(&id));
}
