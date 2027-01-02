//! The room loop, with scripted models and channels for a relay.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, mpsc};
use wavix_proto::{Event, TranscriptKind};

use super::{RoomParts, RoomRules, run};
use crate::address::Address;
use crate::link::RoomLink;
use crate::manager::{SttFactory, VadFactory};
use crate::metrics::Metrics;
use crate::session::{EndReason, Inbound, Options, SessionContext};
use crate::sink::{PostError, Segment, Sink};
use crate::stt::SpeechToText;
use crate::testing::{ManualClock, ScriptedBrain, ScriptedStt, encode_object_stream, noise, tone};
use crate::transcribe::SpeakerInbound;
use crate::vad::{RmsVad, Vad};

struct Vads;

impl VadFactory for Vads {
    fn make(&self) -> anyhow::Result<Box<dyn Vad>> {
        Ok(Box::new(RmsVad::default()))
    }
}

/// Each listener takes the next words, in the order the speakers join.
struct Words(Mutex<VecDeque<&'static str>>);

impl SttFactory for Words {
    fn make(&self, _: &str) -> anyhow::Result<Box<dyn SpeechToText>> {
        let words = self.0.lock().unwrap().pop_front().unwrap_or_default();
        Ok(Box::new(ScriptedStt::new(words, words)))
    }
}

#[derive(Default)]
struct Posted(Mutex<Vec<String>>);

impl Sink for Posted {
    fn post(
        &self,
        segment: Segment,
    ) -> Pin<Box<dyn Future<Output = Result<(), PostError>> + Send>> {
        self.0.lock().unwrap().push(segment.speaker);
        Box::pin(async { Ok(()) })
    }
}

struct Rig {
    inbound: mpsc::Sender<SpeakerInbound>,
    events: mpsc::Receiver<Event>,
    clock: Arc<ManualClock>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<EndReason>,
    brain: ScriptedBrain,
    sink: Arc<Posted>,
    sent: u32,
}

fn rig(address: bool, hang: bool, words: &[&'static str]) -> Rig {
    let (inbound_tx, inbound) = mpsc::channel(1_024);
    let (events_tx, events) = mpsc::channel(512);
    let clock = Arc::new(ManualClock::default());
    let stop = Arc::new(Notify::new());
    let brain = ScriptedBrain {
        hang,
        ..Default::default()
    };
    let sink = Arc::new(Posted::default());
    let link = RoomLink {
        inbound,
        events: events_tx,
        audio: None,
        guard: Box::new(()),
    };
    let parts = RoomParts {
        vads: Arc::new(Vads),
        stts: Arc::new(Words(Mutex::new(words.iter().copied().collect()))),
        brain: Arc::new(brain.clone()),
        tts: None,
        natural: None,
        sink: Some(sink.clone()),
        context: SessionContext {
            session: "s-1".into(),
            room: "room".into(),
            language: "en".into(),
        },
        metrics: Arc::new(Metrics::default()),
    };
    let rules = RoomRules {
        address: address.then(|| Address {
            names: vec!["Marvin".into()],
            follow_up_ms: 0,
        }),
        context_utterances: 5,
        one_speaker: false,
    };
    let options = Options {
        tick: Duration::from_millis(5),
        ..Options::default()
    };
    let task = tokio::spawn(run(
        link,
        parts,
        rules,
        clock.clone(),
        options,
        stop.clone(),
    ));
    Rig {
        inbound: inbound_tx,
        events,
        clock,
        stop,
        task,
        brain,
        sink,
        sent: 0,
    }
}

impl Rig {
    async fn tell(&self, speaker: &str, event: Inbound) {
        let speaker = speaker.into();
        self.inbound
            .send(SpeakerInbound { speaker, event })
            .await
            .unwrap();
    }

    /// One stretch of speech, then enough silence to end it.
    async fn says(&mut self, speaker: &str) {
        let mut pcm = tone(48_000, 600.0, 0.5, 0.8);
        pcm.extend(noise(7, 0.001, 48_000 * 8 / 10));
        self.sent += 200_000;
        for object in encode_object_stream(&pcm, self.sent) {
            self.tell(speaker, Inbound::Frame(object.into())).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    fn seen(&mut self) -> Vec<Event> {
        std::iter::from_fn(|| self.events.try_recv().ok()).collect()
    }

    async fn end(self) -> EndReason {
        self.stop.notify_one();
        self.task.await.unwrap()
    }
}

#[tokio::test]
async fn only_an_utterance_naming_the_agent_reaches_the_brain() {
    let mut rig = rig(true, false, &["what a day", "Marvin, the time?"]);
    rig.tell("u-bob", Inbound::UserJoined).await;
    rig.tell("u-ada", Inbound::UserJoined).await;
    rig.says("u-bob").await;
    let quiet = rig.seen();
    assert!(
        quiet.iter().all(|e| matches!(
            e,
            Event::State {
                state: wavix_proto::AgentState::Listening
            }
        )),
        "{quiet:?}"
    );
    rig.says("u-ada").await;
    let seen = rig.seen();
    assert!(seen.iter().any(|e| matches!(
        e,
        Event::Transcript {
            kind: TranscriptKind::Final,
            turn: 1,
            speaker: Some(s),
            ..
        } if s == "u-ada"
    )));
    assert!(!seen.iter().any(|e| matches!(e, Event::Speech { .. })));
    {
        let asked = rig.brain.asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].speaker, "u-ada");
        assert_eq!(asked[0].addressed.as_deref(), Some("Marvin"));
        assert_eq!(asked[0].context.len(), 1);
        assert_eq!(asked[0].context[0].speaker, "u-bob");
    }
    assert_eq!(*rig.sink.0.lock().unwrap(), ["u-bob", "u-ada"]);
    assert_eq!(rig.end().await, EndReason::Stopped);
}

#[tokio::test]
async fn only_the_speaker_being_answered_cuts_a_reply() {
    let mut rig = rig(false, true, &["hello", "me too"]);
    rig.tell("u-ada", Inbound::UserJoined).await;
    rig.tell("u-bob", Inbound::UserJoined).await;
    rig.says("u-ada").await;
    rig.says("u-bob").await;
    assert_eq!(rig.brain.asked.lock().unwrap().len(), 1);
    rig.says("u-ada").await;
    {
        let asked = rig.brain.asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        assert!(asked[1].interrupted.is_some());
    }
    rig.end().await;
}

#[tokio::test]
async fn naming_the_agent_cuts_a_reply_to_somebody_else() {
    let mut rig = rig(true, true, &["Marvin, hello", "Marvin, me now"]);
    rig.tell("u-ada", Inbound::UserJoined).await;
    rig.tell("u-bob", Inbound::UserJoined).await;
    rig.says("u-ada").await;
    rig.says("u-bob").await;
    {
        let asked = rig.brain.asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[1].speaker, "u-bob");
        assert!(asked[1].interrupted.is_some(), "the first reply was cut");
    }
    rig.end().await;
}

#[tokio::test]
async fn it_leaves_once_nobody_has_been_in_the_room_for_a_while() {
    let rig = rig(true, false, &[]);
    rig.tell("u-ada", Inbound::UserJoined).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    rig.clock.advance(Duration::from_secs(60));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!rig.task.is_finished(), "someone is there");
    rig.tell("u-ada", Inbound::UserLeft).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    rig.clock.advance(Duration::from_secs(31));
    let reason = tokio::time::timeout(Duration::from_secs(5), rig.task).await;
    assert_eq!(reason.unwrap().unwrap(), EndReason::Alone);
}
