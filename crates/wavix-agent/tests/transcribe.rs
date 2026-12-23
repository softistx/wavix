//! A transcribe session against the real relay and a real HTTP sink: it hears
//! every speaker, publishes nothing, and posts each utterance once.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use wavix_agent::brain;
use wavix_agent::link::{LinkOptions, RelayConnector};
use wavix_agent::manager::{Manager, RmsFactory, StartError, Transcribe};
use wavix_agent::session::{EndReason, Options, SystemClock};
use wavix_agent::sink::{self, SinkConfig};
use wavix_agent::testing::{ScriptedSttFactory, encode_object_stream, noise, tone};
use wavix_agent::transcribe::{TranscribeBody, TranscribeRequest};
use wavix_agent::tts::Voices;
use wavix_relay::limits::Limits;

/// A sink that accepts every post and hands its body over.
async fn sink_server() -> (String, mpsc::UnboundedReceiver<Value>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/segments", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(n) = stream.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    got.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&got);
                    let Some((_, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    if let Ok(value) = serde_json::from_str::<Value>(body) {
                        let _ = tx.send(value);
                        break;
                    }
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n")
                    .await;
            });
        }
    });
    (url, rx)
}

fn manager(sink_url: &str, max: usize) -> Manager {
    let connector = Arc::new(RelayConnector(LinkOptions {
        insecure_tls: true,
        ..LinkOptions::default()
    }));
    let sinks = sink::directory(
        &[SinkConfig {
            name: "captions".into(),
            url: sink_url.parse().unwrap(),
            secret_file: None,
        }],
        &[],
    )
    .unwrap();
    Manager::new(
        1,
        connector.clone(),
        Arc::new(RmsFactory),
        Arc::new(ScriptedSttFactory("bon", "bonjour")),
        Arc::new(HashMap::<String, Arc<dyn brain::Brain>>::new()),
        Voices::new(),
        Arc::new(SystemClock::new()),
        Options::default(),
    )
    .with_transcribe(Transcribe {
        max,
        connector,
        sinks,
    })
}

/// A token that may publish nothing.
fn listener_token(h: &common::Harness) -> String {
    let now = wavix_relay::auth::unix_now();
    h.key.sign(
        "k1",
        &json!({
            "iss": "pilot", "sub": "agent", "aud": common::AUDIENCE, "iat": now,
            "exp": now + 30, "jti": format!("listen-{now}-{}", h.quic.port()),
            "room": "r-1", "pubs": [], "subs": ["*"]
        }),
    )
}

fn request(h: &common::Harness, listen: Value, sink: &str) -> TranscribeRequest {
    let body = TranscribeBody {
        mode: "transcribe".into(),
        token: listener_token(h),
        relay: format!("moql://127.0.0.1:{}/{}", h.quic.port(), common::ROOM_PATH),
        room: "r-1".into(),
        listen,
        sink: sink.into(),
        language: "auto".into(),
    };
    TranscribeRequest::parse(body, &[format!("127.0.0.1:{}", h.quic.port())]).unwrap()
}

/// Publishes one spoken utterance followed by silence, at real pace.
async fn speak(track: &moq_net::track::Producer) {
    let mut pcm = noise(1, 0.001, 24_000);
    pcm.extend(tone(48_000, 600.0, 0.5, 0.8));
    pcm.extend(noise(2, 0.001, 48_000));
    let mut group = track.append_group().unwrap();
    for object in encode_object_stream(&pcm, 0) {
        group
            .write_frame(moq_net::Timestamp::ZERO, object.as_slice())
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    group.finish().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn every_speaker_is_transcribed_to_the_sink_and_screens_are_skipped() {
    let h = common::start(Limits::default()).await;
    let (url, mut posts) = sink_server().await;
    let manager = manager(&url, 1);
    let id = manager
        .start_transcribe(request(&h, json!("all"), "captions"))
        .await
        .unwrap();

    let mut publishers = Vec::new();
    for name in ["u-ada", "u-bob", "u-bob-screen"] {
        let publisher = common::publisher(&h.url(&h.token(name, None)), name)
            .await
            .unwrap();
        publishers.push(publisher);
    }
    // The agent hears of the broadcasts a moment after they are announced.
    tokio::time::sleep(Duration::from_secs(1)).await;
    tokio::join!(
        speak(&publishers[0].2),
        speak(&publishers[1].2),
        speak(&publishers[2].2)
    );

    let mut segments = Vec::new();
    for _ in 0..2 {
        let next = tokio::time::timeout(common::TIMEOUT, posts.recv()).await;
        segments.push(next.expect("a segment").unwrap());
    }
    let mut speakers: Vec<&str> = segments
        .iter()
        .map(|s| s["speaker"].as_str().unwrap())
        .collect();
    speakers.sort_unstable();
    assert_eq!(speakers, ["u-ada", "u-bob"]);
    let mut numbers: Vec<u64> = segments
        .iter()
        .map(|s| s["segment"].as_u64().unwrap())
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, [1, 2]);
    for segment in &segments {
        assert_eq!(segment["session"], id.as_str());
        assert_eq!(segment["room"], "r-1");
        assert_eq!(segment["language"], "auto");
        assert_eq!(segment["text"], "bonjour");
        assert!(segment["endMs"].as_u64() > segment["startMs"].as_u64());
    }
    // The screen share was never followed.
    let more = tokio::time::timeout(Duration::from_secs(1), posts.recv()).await;
    assert!(more.is_err(), "{more:?}");

    assert!(manager.stop(&id));
    assert_eq!(manager.drain(common::TIMEOUT).await, 0);
    assert_eq!(manager.ended(), [(id, EndReason::Stopped)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listed_user_still_speaking_at_the_stop_is_posted() {
    let h = common::start(Limits::default()).await;
    let (url, mut posts) = sink_server().await;
    let manager = manager(&url, 1);
    let publisher = common::publisher(&h.url(&h.token("u-ada", None)), "u-ada")
        .await
        .unwrap();
    let id = manager
        .start_transcribe(request(&h, json!(["u-ada"]), "captions"))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;

    // Speech with no silence after it: only the stop ends the utterance.
    let mut group = publisher.2.append_group().unwrap();
    for object in encode_object_stream(&tone(48_000, 600.0, 0.5, 1.0), 0) {
        group
            .write_frame(moq_net::Timestamp::ZERO, object.as_slice())
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    manager.stop(&id);

    let next = tokio::time::timeout(common::TIMEOUT, posts.recv()).await;
    let segment = next.expect("a segment").unwrap();
    assert_eq!(segment["speaker"], "u-ada");
}

#[tokio::test(flavor = "multi_thread")]
async fn transcribe_sessions_have_their_own_cap_and_need_a_known_sink() {
    let h = common::start(Limits::default()).await;
    let manager = manager("http://127.0.0.1:9/segments", 1);
    let unknown = manager
        .start_transcribe(request(&h, json!("all"), "nope"))
        .await;
    assert!(matches!(unknown, Err(StartError::UnknownSink)));
    manager
        .start_transcribe(request(&h, json!("all"), "captions"))
        .await
        .unwrap();
    let full = manager
        .start_transcribe(request(&h, json!("all"), "captions"))
        .await;
    assert!(matches!(full, Err(StartError::Busy)));
    assert_eq!(manager.active_transcribe(), 1);
    manager.drain(common::TIMEOUT).await;
}
