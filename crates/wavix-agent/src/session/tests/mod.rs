mod barge_in;
mod lifecycle;
mod turns;

use super::*;
use crate::brain::BrainEvent;
use crate::testing::{ManualClock, ScriptedBrain, ScriptedStt, encode_object_stream, noise, tone};
use crate::tts::Language;
use crate::vad::RmsVad;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;
use wavix_proto::{AgentState, SpeechPhase, TranscriptKind};

struct Rig {
    metrics: Arc<Metrics>,
    inbound: mpsc::Sender<Inbound>,
    events: mpsc::Receiver<Event>,
    clock: Arc<ManualClock>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<EndReason>,
}

fn rig() -> Rig {
    rig_with(Box::new(RmsVad::default()))
}

fn rig_with(vad: Box<dyn Vad>) -> Rig {
    rig_full(
        vad,
        Box::new(crate::testing::SilentStt),
        ScriptedBrain::default(),
    )
}

fn rig_full(vad: Box<dyn Vad>, stt: Box<dyn SpeechToText>, brain: ScriptedBrain) -> Rig {
    rig_voiced(vad, stt, brain, None).0
}

fn rig_voiced(
    vad: Box<dyn Vad>,
    stt: Box<dyn SpeechToText>,
    brain: ScriptedBrain,
    tts: Option<Arc<dyn TextToSpeech>>,
) -> (Rig, mpsc::Receiver<AudioOut>) {
    // No pacing: the spec reads the objects as they come.
    rig_paced(vad, stt, brain, tts, Duration::from_secs(3600))
}

fn rig_paced(
    vad: Box<dyn Vad>,
    stt: Box<dyn SpeechToText>,
    brain: ScriptedBrain,
    tts: Option<Arc<dyn TextToSpeech>>,
    audio_lead: Duration,
) -> (Rig, mpsc::Receiver<AudioOut>) {
    let (audio_tx, audio_rx) = mpsc::channel(4096);
    let (inbound_tx, inbound) = mpsc::channel(512);
    let (events_tx, events) = mpsc::channel(512);
    let clock = Arc::new(ManualClock::default());
    let stop = Arc::new(Notify::new());
    let link = Link {
        inbound,
        events: events_tx,
        audio: tts.as_ref().map(|_| audio_tx),
        guard: Box::new(()),
    };
    let options = Options {
        tick: Duration::from_millis(5),
        audio_lead,
        ..Options::default()
    };
    let metrics = Arc::new(Metrics::default());
    let parts = Parts {
        metrics: metrics.clone(),
        vad,
        stt,
        brain: Arc::new(brain),
        tts,
        natural: None,
        context: SessionContext {
            session: "s-1".into(),
            room: "room".into(),
            language: "en".into(),
        },
        user: "u-ada".into(),
    };
    let task = tokio::spawn(run(link, parts, clock.clone(), options, stop.clone()));
    (
        Rig {
            metrics,
            inbound: inbound_tx,
            events,
            clock,
            stop,
            task,
        },
        audio_rx,
    )
}

impl Rig {
    async fn send(&self, pcm: &[f32], start: u32) {
        for object in encode_object_stream(pcm, start) {
            self.inbound
                .send(Inbound::Frame(object.into()))
                .await
                .unwrap();
        }
    }

    async fn next(&mut self) -> Event {
        tokio::time::timeout(Duration::from_secs(5), self.events.recv())
            .await
            .expect("no event in 5 s")
            .expect("events closed")
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(60)).await;
}

async fn speak_one_turn(rig: &Rig) {
    rig.inbound.send(Inbound::UserJoined).await.unwrap();
    let mut pcm = tone(48_000, 600.0, 0.5, 0.8);
    pcm.extend(noise(7, 0.001, 48_000 * 6 / 10));
    rig.send(&pcm, 0).await;
}

/// Events up to and including the first one `f` accepts.
async fn until<F: Fn(&Event) -> bool>(rig: &mut Rig, f: F) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let event = rig.next().await;
        let done = f(&event);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

/// 0.8 s of speech and the silence that ends the turn.
fn utterance() -> Vec<f32> {
    let mut pcm = tone(48_000, 600.0, 0.5, 0.8);
    pcm.extend(noise(7, 0.001, 48_000 * 6 / 10));
    pcm
}
