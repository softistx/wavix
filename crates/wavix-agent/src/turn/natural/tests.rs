//! A reply spoken with a natural voice over a fake provider, the local voice
//! behind it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, mpsc};
use wavix_proto::Event;

use super::super::speak::speak;
use super::super::{AbortOnDrop, AudioOut, Piece, Speech};
use crate::bargein::Progress;
use crate::publish::MediaClock;
use crate::tts::elevenlabs::fake::{Answer, Fake, KEY, pcm};
use crate::tts::{Language, Natural, Off, TextToSpeech};

/// The local voice: it remembers what it was asked to say.
#[derive(Default)]
struct Local(Mutex<Vec<String>>);

impl TextToSpeech for Local {
    fn name(&self) -> &'static str {
        "local"
    }
    fn language(&self) -> Language {
        Language::En
    }
    fn sample_rate(&self) -> u32 {
        22_050
    }
    fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        self.0.lock().unwrap().push(text.into());
        Ok(vec![0.1; 2_205])
    }
}

struct Reply {
    pieces: mpsc::Sender<Piece>,
    audio: mpsc::Receiver<AudioOut>,
    events: mpsc::Receiver<Event>,
    progress: Arc<Progress>,
    local: Arc<Local>,
    task: AbortOnDrop,
}

fn reply(natural: &Arc<Natural>) -> Reply {
    let (pieces, rx) = mpsc::channel(8);
    let (audio_tx, audio) = mpsc::channel(4096);
    let (events_tx, events) = mpsc::channel(64);
    let progress = Arc::new(Progress::default());
    let local = Arc::new(Local::default());
    let speech = Speech {
        tts: local.clone(),
        natural: Some(natural.clone()),
        audio: audio_tx,
        clock: Arc::new(MediaClock::new()),
        group: 1,
        // No pacing.
        lead: Duration::from_secs(3600),
        turn_end: Instant::now(),
        stt_final: Instant::now(),
        progress: progress.clone(),
        metrics: Arc::default(),
    };
    let task = AbortOnDrop(tokio::spawn(speak(rx, speech, events_tx, 1)));
    Reply {
        pieces,
        audio,
        events,
        progress,
        local,
        task,
    }
}

impl Reply {
    async fn say(&self, text: &str) {
        let now = Instant::now();
        let piece = Piece {
            text: text.into(),
            ready: now,
            first_delta: now,
        };
        self.pieces.send(piece).await.unwrap();
    }

    /// Lets the reply end; returns the local texts and the `voice` events.
    async fn done(mut self) -> (Vec<String>, Vec<Event>, u32) {
        drop(self.pieces);
        let mut objects = 0;
        while let Some(out) = self.audio.recv().await {
            if matches!(out, AudioOut::Object { .. }) {
                objects += 1;
            }
        }
        let mut voice = Vec::new();
        while let Some(event) = self.events.recv().await {
            assert!(!format!("{event:?}").contains(KEY));
            if matches!(event, Event::Voice { .. }) {
                voice.push(event);
            }
        }
        let local = self.local.0.lock().unwrap().clone();
        (local, voice, objects)
    }
}

fn natural(fake: &Fake) -> Arc<Natural> {
    let voice = fake.service().voice("v", None, Language::En);
    Arc::new(Natural::new(Some(voice)))
}

fn voice(natural: bool, characters: u64, reason: Option<Off>) -> Event {
    Event::Voice {
        natural,
        characters,
        reason: reason.map(|r| r.code().into()),
    }
}

/// 200 ms of audio.
fn audio() -> Answer {
    Answer::Audio(vec![pcm(4_800)])
}

#[tokio::test]
async fn audio_is_published_before_the_sentence_is_complete() {
    let release = Arc::new(Notify::new());
    let held = Answer::Held(pcm(4_800), pcm(4_800), release.clone());
    let fake = Fake::start(vec![held]).await;
    let natural = natural(&fake);
    let mut reply = reply(&natural);
    reply.say("Hello there.").await;
    let first = tokio::time::timeout(Duration::from_millis(300), reply.audio.recv()).await;
    assert!(matches!(first, Ok(Some(AudioOut::Object { .. }))));
    release.notify_one();
    let (local, events, objects) = reply.done().await;
    assert!(local.is_empty());
    assert_eq!(events, [voice(true, 12, None)]);
    // 400 ms in 20 ms frames, the first already taken.
    assert!((18..=21).contains(&objects), "{objects}");
}

#[tokio::test]
async fn an_interruption_drops_the_request_at_once() {
    let fake = Fake::start(vec![Answer::Stall(pcm(4_800))]).await;
    let natural = natural(&fake);
    let mut reply = reply(&natural);
    reply.say("A long sentence that is cut off.").await;
    assert!(reply.audio.recv().await.is_some());
    // Less than a whole sentence has arrived: not all of it counts as heard.
    let later = tokio::time::Instant::now() + Duration::from_secs(5);
    assert_ne!(
        reply.progress.heard_text(later),
        "A long sentence that is cut off."
    );
    drop(reply.task);
    tokio::time::timeout(Duration::from_millis(200), async {
        while fake.dropped() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the connection stayed open");
}

#[tokio::test]
async fn a_refusal_keeps_the_local_voice_for_the_session() {
    let quota = r#"{"detail":{"status":"quota_exceeded"}}"#;
    let fake = Fake::start(vec![Answer::Refuse(401, quota.into()), audio()]).await;
    let natural = natural(&fake);
    let first = reply(&natural);
    first.say("One.").await;
    first.say("Two.").await;
    let (local, events, objects) = first.done().await;
    assert_eq!(local, ["One.", "Two."]);
    assert!(objects > 0);
    assert_eq!(
        events,
        [voice(true, 4, None), voice(false, 4, Some(Off::Refused))]
    );
    // The next reply of the session does not ask either.
    let next = reply(&natural);
    next.say("Three.").await;
    assert_eq!(next.done().await.0, ["Three."]);
    assert_eq!(fake.requests(), 1);
}

#[tokio::test]
async fn a_transient_failure_is_said_locally_then_tried_again() {
    for failure in [Answer::Refuse(503, "{}".into()), Answer::Silent] {
        let fake = Fake::start(vec![failure, audio()]).await;
        let natural = natural(&fake);
        let reply = reply(&natural);
        reply.say("One.").await;
        reply.say("Two.").await;
        let (local, events, _) = reply.done().await;
        assert_eq!(local, ["One."]);
        assert_eq!(events, [voice(true, 4, None), voice(true, 8, None)]);
        assert_eq!(fake.requests(), 2);
    }
}

#[tokio::test]
async fn audio_already_played_is_not_said_again() {
    for failure in [Answer::Cut(pcm(4_800)), Answer::Stall(pcm(4_800))] {
        let fake = Fake::start(vec![failure]).await;
        let natural = natural(&fake);
        let reply = reply(&natural);
        reply.say("One.").await;
        let (local, _, objects) = reply.done().await;
        assert!(local.is_empty(), "{local:?}");
        assert!(objects > 0);
    }
}

#[tokio::test]
async fn once_stopped_nothing_more_is_sent() {
    let fake = Fake::start(vec![audio(), audio()]).await;
    let natural = natural(&fake);
    let first = reply(&natural);
    first.say("Été.").await;
    first.done().await;
    natural.turn_off(Off::Stopped);
    let next = reply(&natural);
    next.say("Two.").await;
    let (local, events, _) = next.done().await;
    assert_eq!(local, ["Two."]);
    assert_eq!(events, [voice(false, 4, Some(Off::Stopped))]);
    assert_eq!((fake.requests(), natural.characters()), (1, 4));
}

#[tokio::test]
async fn without_a_key_the_local_voice_speaks_and_says_why() {
    let natural = Arc::new(Natural::new(None));
    let reply = reply(&natural);
    reply.say("One.").await;
    reply.say("Two.").await;
    let (local, events, _) = reply.done().await;
    assert_eq!(local, ["One.", "Two."]);
    assert_eq!(events, [voice(false, 0, Some(Off::Unavailable))]);
}
