//! One session: the agent in a room, listening to one user.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{Notify, mpsc};
use wavix_proto::{AgentState, Event, SpeechPhase, TranscriptKind};

use crate::audio::Pipeline;
use crate::bargein::Progress;
use crate::brain::{Brain, BrainRequest};
use crate::metrics::Metrics;
use crate::publish::MediaClock;
use crate::reply::{ActiveReply, ReplySlot};
use crate::stt::{Output, SpeechToText, SttWorker};
use crate::tts::{Language, TextToSpeech};
use crate::turn::{AbortOnDrop, AudioOut, Speech, relay_reply};
use crate::vad::{Listener, TurnRules, Vad, VadEvent};

/// A source of milliseconds, injected so tests move time by hand.
pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
}

/// The real clock: milliseconds since it was created.
pub struct SystemClock(std::time::Instant);

impl SystemClock {
    pub fn new() -> Self {
        Self(std::time::Instant::now())
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

/// What the link to the room tells the session.
#[derive(Debug)]
pub enum Inbound {
    /// One object of the user's `audio` track (header and Opus payload).
    Frame(Bytes),
    /// The user's audio is being received.
    UserJoined,
    /// The user's audio ended (or never came).
    UserLeft,
}

/// The room, as the session sees it. The channel closing means the relay
/// connection is gone.
pub struct Link {
    pub inbound: mpsc::Receiver<Inbound>,
    pub events: mpsc::Sender<Event>,
    /// The agent's `audio` track; none: the agent answers in text only.
    pub audio: Option<mpsc::Sender<AudioOut>>,
    /// Keeps the connection's tasks alive for as long as the link.
    pub guard: Box<dyn Send>,
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// `DELETE /sessions/:id`, or the agent shutting down.
    Stopped,
    /// No user for `alone_after`.
    Alone,
    /// The relay connection closed.
    LinkClosed,
    /// The detector failed.
    VadFailed,
}

impl EndReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Alone => "alone",
            Self::LinkClosed => "link-closed",
            Self::VadFailed => "vad-failed",
        }
    }
}

/// Who a session is, for the brain's requests.
#[derive(Clone, Debug)]
pub struct SessionContext {
    pub session: String,
    pub room: String,
    pub language: String,
}

/// The models and the brain a session runs on.
pub struct Parts {
    pub vad: Box<dyn Vad>,
    pub stt: Box<dyn SpeechToText>,
    pub brain: Arc<dyn Brain>,
    /// The voice of the session's language; none: replies are text only.
    pub tts: Option<Arc<dyn TextToSpeech>>,
    pub context: SessionContext,
    pub metrics: Arc<Metrics>,
}

/// Audio kept from before the detector fired, so the first word is not cut.
const PREROLL_SAMPLES: usize = 16_000 * 4 / 10;

/// Tunables of a session.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The agent leaves after this long without the user (architecture 5).
    pub alone_after: Duration,
    /// How often the session looks at the clock.
    pub tick: Duration,
    pub rules: TurnRules,
    /// How far ahead of real time the agent's audio is published.
    pub audio_lead: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            alone_after: Duration::from_secs(30),
            tick: Duration::from_millis(32),
            rules: TurnRules::default(),
            audio_lead: Duration::from_millis(120),
        }
    }
}

/// How long without a frame before the clock, not the sender, advances the
/// stream (a sender that stops sending in silence, or that muted).
const IDLE_FILL_AFTER_MS: u64 = 64;

/// Tracks how long the user has been away.
#[derive(Debug)]
pub struct AloneTimer {
    limit_ms: u64,
    since: Option<u64>,
}

impl AloneTimer {
    /// The user is not there yet at `now_ms`.
    pub fn new(limit: Duration, now_ms: u64) -> Self {
        Self {
            limit_ms: limit.as_millis() as u64,
            since: Some(now_ms),
        }
    }

    pub fn user_joined(&mut self) {
        self.since = None;
    }

    pub fn user_left(&mut self, now_ms: u64) {
        self.since.get_or_insert(now_ms);
    }

    pub fn expired(&self, now_ms: u64) -> bool {
        self.since
            .is_some_and(|s| now_ms.saturating_sub(s) >= self.limit_ms)
    }
}

fn wire(event: VadEvent) -> Event {
    match event {
        VadEvent::SpeechStart => Event::Speech {
            phase: SpeechPhase::Start,
            ms: 0,
            turn: false,
        },
        VadEvent::SpeechEnd { speech_ms, turn } => Event::Speech {
            phase: SpeechPhase::End,
            ms: speech_ms,
            turn,
        },
    }
}

/// Hands audio to the speech to text, counting what it was too far behind to take.
/// False when the audio was dropped: the caller ends the utterance there
/// instead of leaving a silent hole in the middle of it.
fn feed(stt: &SttWorker, metrics: &Metrics, samples: Vec<f32>) -> bool {
    let accepted = stt.audio(samples);
    if !accepted {
        metrics.stt_dropped();
    }
    metrics.stt_backlog(stt.backlog_ms());
    accepted
}

/// Runs the session until it ends. `stop` ends it from outside.
pub async fn run(
    mut link: Link,
    parts: Parts,
    clock: Arc<dyn Clock>,
    options: Options,
    stop: Arc<Notify>,
) -> EndReason {
    let Ok(mut pipeline) = Pipeline::new() else {
        return EndReason::VadFailed;
    };
    let Parts {
        vad,
        stt,
        brain,
        tts,
        context,
        metrics,
    } = parts;
    let language = Language::from_tag(&context.language).unwrap_or(Language::En);
    let media = Arc::new(MediaClock::new());
    // When the user's last turn ended, for the latency stages.
    let mut turn_end: Option<std::time::Instant> = None;
    let mut listener = Listener::new(vad, options.rules);
    let mut stt = SttWorker::spawn(stt);
    // The turn the user is in (counted from 1), whether the STT is being fed,
    // the audio before speech, and the brain's reply in flight.
    let mut turn = 0u32;
    let mut feeding = false;
    let mut cancelled = false;
    let mut preroll: Vec<f32> = Vec::new();
    // The reply in flight, the user speech that may cut it, and what the next
    // brain request says about a reply that was cut off.
    let mut slot = ReplySlot::default();
    let mut alone = AloneTimer::new(options.alone_after, clock.now_ms());
    let mut samples = Vec::new();
    // The clock reading up to which the stream has been accounted for.
    let mut accounted = clock.now_ms();
    let mut ticker = tokio::time::interval(options.tick);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let _ = link
        .events
        .send(Event::State {
            state: AgentState::Listening,
        })
        .await;

    loop {
        samples.clear();
        tokio::select! {
            biased;
            () = stop.notified() => return EndReason::Stopped,
            inbound = link.inbound.recv() => match inbound {
                None => return EndReason::LinkClosed,
                Some(Inbound::UserJoined) => {
                    alone.user_joined();
                    // A (re)joining sender has its own clock: new decoder,
                    // new stream position.
                    if let Ok(fresh) = Pipeline::new() {
                        pipeline = fresh;
                    }
                    accounted = clock.now_ms();
                }
                Some(Inbound::UserLeft) => alone.user_left(clock.now_ms()),
                Some(Inbound::Frame(object)) => {
                    // A frame that does not decode is dropped; the stream goes on.
                    let elapsed = (clock.now_ms().saturating_sub(accounted) as usize) * 48;
                    if pipeline.push_bounded(&object, &mut samples, elapsed).is_ok() {
                        accounted = clock.now_ms();
                    }
                }
            },
            Some(output) = stt.outputs.recv() => {
                match output {
                    Output::Partial { turn: t, text } if t == turn && !cancelled => {
                        slot.partial(&text);
                        if slot.cut_off(&metrics, &link.events).await.is_err() {
                            return EndReason::LinkClosed;
                        }
                        let event = Event::Transcript { kind: TranscriptKind::Partial, turn: t, text };
                        if link.events.send(event).await.is_err() {
                            return EndReason::LinkClosed;
                        }
                    }
                    Output::Partial { .. } => {}
                    Output::Final { turn: t, text } => {
                        let text = text.trim().to_string();
                        if t == turn {
                            // A final with words is the user's turn: it
                            // cuts the voice off, however late the partial.
                            slot.confirm(&text);
                            if slot.cut_off(&metrics, &link.events).await.is_err() {
                                return EndReason::LinkClosed;
                            }
                            slot.forget_candidate();
                        } else if !text.is_empty() && slot.speaking() {
                            metrics.late_final();
                            slot.confirm_earlier(&text);
                            if slot.cut_off(&metrics, &link.events).await.is_err() {
                                return EndReason::LinkClosed;
                            }
                        }
                        if text.is_empty() {
                            continue;
                        }
                        // A reply still in flight is superseded: cut it like a
                        // barge-in so this request says what was heard of it.
                        if slot.cut_live(&metrics, &link.events).await.is_err() {
                            return EndReason::LinkClosed;
                        }
                        let event = Event::Transcript { kind: TranscriptKind::Final, turn: t, text: text.clone() };
                        if link.events.send(event).await.is_err() {
                            return EndReason::LinkClosed;
                        }
                        let thinking = Event::State { state: AgentState::Thinking };
                        if link.events.send(thinking).await.is_err() {
                            return EndReason::LinkClosed;
                        }
                        let request = BrainRequest {
                            session: context.session.clone(),
                            room: context.room.clone(),
                            turn: t,
                            language: context.language.clone(),
                            text,
                            interrupted: slot.take_interrupted(),
                        };
                        let stream = brain.turn(request);
                        let group = slot.next_group();
                        let now = std::time::Instant::now();
                        let progress = Arc::new(Progress::default());
                        let speech = match (&tts, &link.audio) {
                            (Some(tts), Some(audio)) => Some(Speech {
                                tts: tts.clone(),
                                audio: audio.clone(),
                                clock: media.clone(),
                                group,
                                lead: options.audio_lead,
                                turn_end: turn_end.unwrap_or(now),
                                stt_final: now,
                                progress: progress.clone(),
                                metrics: metrics.clone(),
                            }),
                            _ => None,
                        };
                        slot.start(ActiveReply {
                            task: AbortOnDrop(tokio::spawn(relay_reply(
                                stream, t, language, link.events.clone(), speech, metrics.clone(),
                            ))),
                            progress,
                            turn: t,
                            group,
                        }, listener.is_speaking());
                    }
                    Output::Failed { turn: t } => {
                        let _ = link.events.send(Event::Error { code: "stt-failed".into() }).await;
                        if t == turn {
                            feeding = false;
                        }
                    }
                }
                continue;
            }
            _ = ticker.tick() => {
                let now = clock.now_ms();
                if alone.expired(now) {
                    return EndReason::Alone;
                }
                // No frame for a while while the user was speaking: the sender
                // stopped (DTX, mute), so let the clock carry the stream on.
                if listener.is_speaking() && now.saturating_sub(accounted) >= IDLE_FILL_AFTER_MS {
                    let ms = now - accounted;
                    pipeline.silence((ms * 48) as usize, &mut samples);
                    accounted = now;
                }
            }
        }
        if samples.is_empty() {
            continue;
        }
        match listener.push(&samples) {
            Ok(edges) => {
                let mut fed = false;
                for edge in edges {
                    match edge {
                        VadEvent::SpeechStart => {
                            slot.speech_start();
                            turn += 1;
                            cancelled = false;
                            stt.begin(turn);
                            let mut lead = std::mem::take(&mut preroll);
                            lead.extend_from_slice(&samples);
                            let _ = feed(&stt, &metrics, lead);
                            feeding = true;
                            fed = true;
                        }
                        VadEvent::SpeechEnd {
                            speech_ms,
                            turn: counts,
                        } => {
                            slot.observe(speech_ms);
                            if feeding && !fed {
                                let _ = feed(&stt, &metrics, samples.clone());
                            }
                            fed = true;
                            if feeding && !counts {
                                // A cough over the reply: the reply goes on.
                                slot.forget_candidate();
                            }
                            if feeding && counts {
                                turn_end = Some(std::time::Instant::now());
                                stt.finish();
                            } else if feeding {
                                stt.cancel();
                                cancelled = true;
                            }
                            feeding = false;
                        }
                    }
                    if link.events.send(wire(edge)).await.is_err() {
                        return EndReason::LinkClosed;
                    }
                }
                if feeding && !fed {
                    if !feed(&stt, &metrics, samples.clone()) {
                        // The model is too far behind: end the utterance here
                        // with what it has (a forced final); the rest of the
                        // speech is not fed, so no hole is left in the middle.
                        turn_end = Some(std::time::Instant::now());
                        stt.finish();
                        feeding = false;
                    }
                } else if !feeding {
                    preroll.extend_from_slice(&samples);
                    if preroll.len() > PREROLL_SAMPLES {
                        preroll.drain(..preroll.len() - PREROLL_SAMPLES);
                    }
                }
                slot.observe(listener.speech_ms());
                if slot.cut_off(&metrics, &link.events).await.is_err() {
                    return EndReason::LinkClosed;
                }
            }
            Err(_) => {
                let _ = link
                    .events
                    .send(Event::Error {
                        code: "vad-failed".into(),
                    })
                    .await;
                return EndReason::VadFailed;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BrainEvent;
    use crate::testing::{
        ManualClock, ScriptedBrain, ScriptedStt, encode_object_stream, noise, tone,
    };
    use crate::vad::RmsVad;
    use std::sync::atomic::{AtomicBool, Ordering};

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
            context: SessionContext {
                session: "s-1".into(),
                room: "room".into(),
                language: "en".into(),
            },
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

    #[tokio::test]
    async fn it_starts_listening_and_reports_speech_edges() {
        let mut rig = rig();
        assert_eq!(
            rig.next().await,
            Event::State {
                state: AgentState::Listening
            }
        );
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        // 0.6 s of tone (loud for the RMS gate), then 0.4 s of quiet noise.
        let mut pcm = tone(48_000, 600.0, 0.5, 0.6);
        pcm.extend(noise(7, 0.001, 48_000 * 4 / 10));
        rig.send(&pcm, 0).await;
        assert_eq!(
            rig.next().await,
            Event::Speech {
                phase: SpeechPhase::Start,
                ms: 0,
                turn: false
            }
        );
        match rig.next().await {
            Event::Speech {
                phase: SpeechPhase::End,
                ms,
                turn,
            } => {
                assert!(turn && (500..=700).contains(&ms), "{ms}");
            }
            other => panic!("{other:?}"),
        }
        rig.stop.notify_one();
        assert_eq!(rig.task.await.unwrap(), EndReason::Stopped);
    }

    #[tokio::test]
    async fn a_sender_that_stops_is_ended_by_the_clock() {
        let mut rig = rig();
        rig.next().await;
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        rig.send(&tone(48_000, 600.0, 0.5, 0.5), 0).await;
        assert!(matches!(
            rig.next().await,
            Event::Speech {
                phase: SpeechPhase::Start,
                ..
            }
        ));
        settle().await;
        // Nothing else arrives (DTX); a second of clock time passes.
        rig.clock.advance(Duration::from_millis(1_000));
        match rig.next().await {
            Event::Speech {
                phase: SpeechPhase::End,
                turn: true,
                ..
            } => {}
            other => panic!("{other:?}"),
        }
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn a_user_who_leaves_and_rejoins_with_a_restarted_clock_is_heard_again() {
        let mut rig = rig();
        rig.next().await;
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        // The first stay: well into the sender's clock.
        let mut pcm = tone(48_000, 600.0, 0.5, 0.8);
        pcm.extend(noise(7, 0.001, 48_000 * 6 / 10));
        rig.send(&pcm, 5_000_000).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::Speech {
                    phase: SpeechPhase::End,
                    ..
                }
            )
        })
        .await;
        rig.inbound.send(Inbound::UserLeft).await.unwrap();
        // Back, with a clock that restarts at zero.
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        rig.send(&pcm, 0).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::Speech {
                    phase: SpeechPhase::Start,
                    ..
                }
            )
        })
        .await;
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn a_fake_vad_drives_the_events_without_any_audio_model() {
        struct Scripted(Arc<AtomicBool>);
        impl Vad for Scripted {
            fn probability(&mut self, _: &[f32]) -> anyhow::Result<f32> {
                Ok(if self.0.load(Ordering::SeqCst) {
                    0.9
                } else {
                    0.0
                })
            }
            fn reset(&mut self) {}
        }
        let speaking = Arc::new(AtomicBool::new(true));
        let mut rig = rig_with(Box::new(Scripted(speaking.clone())));
        rig.next().await;
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        // Any audio will do: the fake says "speech" for 0.4 s, then "silence".
        let pcm = tone(48_000, 300.0, 0.01, 0.4);
        rig.send(&pcm, 0).await;
        assert!(matches!(
            rig.next().await,
            Event::Speech {
                phase: SpeechPhase::Start,
                ..
            }
        ));
        speaking.store(false, Ordering::SeqCst);
        rig.send(&pcm, 19_200).await;
        assert!(matches!(
            rig.next().await,
            Event::Speech {
                phase: SpeechPhase::End,
                turn: true,
                ..
            }
        ));
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn the_agent_leaves_after_30_seconds_alone() {
        let rig = rig();
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        settle().await;
        rig.inbound.send(Inbound::UserLeft).await.unwrap();
        settle().await;
        rig.clock.advance(Duration::from_millis(29_900));
        settle().await;
        assert!(!rig.task.is_finished(), "left at 29.9 s");
        rig.clock.advance(Duration::from_millis(200));
        let reason = tokio::time::timeout(Duration::from_secs(2), rig.task)
            .await
            .expect("still there at 30.1 s")
            .unwrap();
        assert_eq!(reason, EndReason::Alone);
    }

    #[tokio::test]
    async fn a_user_who_never_comes_is_waited_for_30_seconds_only() {
        let rig = rig();
        settle().await;
        rig.clock.advance(Duration::from_secs(31));
        let reason = tokio::time::timeout(Duration::from_secs(2), rig.task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reason, EndReason::Alone);
    }

    #[tokio::test]
    async fn a_user_who_comes_back_resets_the_wait() {
        let rig = rig();
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        rig.inbound.send(Inbound::UserLeft).await.unwrap();
        settle().await;
        rig.clock.advance(Duration::from_secs(20));
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        settle().await;
        rig.clock.advance(Duration::from_secs(20));
        settle().await;
        assert!(!rig.task.is_finished());
        rig.stop.notify_one();
        assert_eq!(rig.task.await.unwrap(), EndReason::Stopped);
    }

    #[tokio::test]
    async fn a_closed_link_ends_the_session() {
        let rig = rig();
        drop(rig.inbound);
        assert_eq!(rig.task.await.unwrap(), EndReason::LinkClosed);
    }

    #[test]
    fn the_alone_timer_is_pure() {
        let mut t = AloneTimer::new(Duration::from_secs(30), 1_000);
        assert!(!t.expired(30_999));
        assert!(t.expired(31_000));
        t.user_joined();
        assert!(!t.expired(1_000_000));
        t.user_left(5_000);
        t.user_left(9_000); // a second "left" does not restart the wait
        assert!(t.expired(35_000));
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

    #[tokio::test]
    async fn a_turn_is_transcribed_sent_to_the_brain_and_its_reply_relayed() {
        let brain = ScriptedBrain {
            events: vec![
                BrainEvent::Delta("Hello there, ".into()),
                BrainEvent::Delta("how can I help?".into()),
                BrainEvent::Done,
            ],
            ..Default::default()
        };
        let asked = brain.asked.clone();
        let mut rig = rig_full(
            Box::new(RmsVad::default()),
            Box::new(ScriptedStt::new("hel", "hello")),
            brain,
        );
        speak_one_turn(&rig).await;
        let seen = until(&mut rig, |e| matches!(e, Event::Reply { .. })).await;
        let seen2 = until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Listening
                }
            )
        })
        .await;
        let all: Vec<_> = seen.into_iter().chain(seen2).collect();
        let has = |want: &Event| all.contains(want);
        assert!(
            has(&Event::Transcript {
                kind: TranscriptKind::Partial,
                turn: 1,
                text: "hel".into()
            }),
            "{all:?}"
        );
        assert!(
            has(&Event::Transcript {
                kind: TranscriptKind::Final,
                turn: 1,
                text: "hello".into()
            }),
            "{all:?}"
        );
        assert!(
            has(&Event::State {
                state: AgentState::Thinking
            }),
            "{all:?}"
        );
        let replies: Vec<_> = all
            .iter()
            .filter_map(|e| match e {
                Event::Reply { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(replies.concat().replace(' ', ""), "Hellothere,howcanIhelp?");
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].text, "hello");
        assert_eq!(asked[0].turn, 1);
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn a_reply_is_spoken_as_opus_objects_with_its_latency_stages() {
        let brain = ScriptedBrain {
            events: vec![
                BrainEvent::Delta("Hello there. ".into()),
                BrainEvent::Delta("How can I help you today?".into()),
                BrainEvent::Done,
            ],
            ..Default::default()
        };
        let voice: Arc<dyn TextToSpeech> = Arc::new(crate::testing::FakeTts {
            language: Language::En,
            rate: 24_000,
        });
        let (mut rig, mut audio) = rig_voiced(
            Box::new(RmsVad::default()),
            Box::new(ScriptedStt::new("hel", "hello")),
            brain,
            Some(voice),
        );
        speak_one_turn(&rig).await;
        let mut seen = until(&mut rig, |e| matches!(e, Event::Reply { .. })).await;
        seen.extend(
            until(&mut rig, |e| {
                matches!(
                    e,
                    Event::State {
                        state: AgentState::Listening
                    }
                )
            })
            .await,
        );
        assert!(
            seen.contains(&Event::State {
                state: AgentState::Speaking
            }),
            "{seen:?}"
        );
        let stages = seen.iter().find_map(|e| match e {
            Event::Latency { stages, .. } => Some(stages),
            _ => None,
        });
        let stages = stages.expect("a latency event");
        assert!(stages.contains_key("tts_first_audio"), "{stages:?}");
        assert_eq!(rig.metrics.stage_count("total"), 1);
        assert_eq!(rig.metrics.stage_count("stt_final"), 1);
        let mut objects = Vec::new();
        let mut ended = false;
        while let Ok(out) = audio.try_recv() {
            match out {
                AudioOut::Object { object, .. } => objects.push(object),
                AudioOut::End { .. } => ended = true,
            }
        }
        assert!(ended, "the reply's group is ended");
        // "Hello there." and "How can I help you today?": 30 letters, 40 ms
        // each, about 1.2 s of speech, 20 ms a frame.
        assert!(
            (50..=75).contains(&objects.len()),
            "{} objects",
            objects.len()
        );
        let first = wavix_proto::ObjectHeader::decode(&objects[0])
            .unwrap()
            .0
            .sequence;
        for (next, object) in (first..).zip(&objects) {
            let (header, packet) = wavix_proto::ObjectHeader::decode(object).unwrap();
            assert_eq!(header.sequence, next);
            assert!(!packet.is_empty());
        }
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn an_empty_final_never_reaches_the_brain() {
        let brain = ScriptedBrain::default();
        let asked = brain.asked.clone();
        let mut rig = rig_full(
            Box::new(RmsVad::default()),
            Box::new(ScriptedStt::new("", "  ")),
            brain,
        );
        speak_one_turn(&rig).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::Speech {
                    phase: SpeechPhase::End,
                    ..
                }
            )
        })
        .await;
        settle().await;
        settle().await;
        assert!(asked.lock().unwrap().is_empty());
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn speaking_over_a_reply_aborts_the_brain_request() {
        let brain = ScriptedBrain {
            hang: true,
            ..Default::default()
        };
        let dropped = brain.dropped.clone();
        let asked = brain.asked.clone();
        let mut rig = rig_full(
            Box::new(RmsVad::default()),
            Box::new(ScriptedStt::new("a", "hello")),
            brain,
        );
        speak_one_turn(&rig).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Thinking
                }
            )
        })
        .await;
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
        // The user speaks again over the pending reply.
        rig.send(&tone(48_000, 600.0, 0.5, 0.8), 96_000).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::Speech {
                    phase: SpeechPhase::Start,
                    ..
                }
            )
        })
        .await;
        // The reply is dropped once the speech qualifies (300 ms and words),
        // not at the first sound.
        until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Listening
                }
            )
        })
        .await;
        settle().await;
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert_eq!(asked.lock().unwrap().len(), 1);
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn a_cough_while_the_reply_is_thinking_does_not_drop_it() {
        let brain = ScriptedBrain {
            hang: true,
            ..Default::default()
        };
        let dropped = brain.dropped.clone();
        let mut rig = rig_full(
            Box::new(RmsVad::default()),
            Box::new(ScriptedStt::new("a", "hello")),
            brain,
        );
        speak_one_turn(&rig).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Thinking
                }
            )
        })
        .await;
        // 0.2 s of loud noise, then silence: speech, but never a turn.
        let mut cough = tone(48_000, 600.0, 0.5, 0.2);
        cough.extend(noise(7, 0.001, 48_000 * 6 / 10));
        rig.send(&cough, 96_000).await;
        let seen = until(&mut rig, |e| {
            matches!(
                e,
                Event::Speech {
                    phase: SpeechPhase::End,
                    ..
                }
            )
        })
        .await;
        settle().await;
        settle().await;
        assert!(
            !seen.iter().any(|e| matches!(
                e,
                Event::State {
                    state: AgentState::Listening
                }
            )),
            "{seen:?}"
        );
        assert_eq!(dropped.load(Ordering::SeqCst), 0, "the reply was dropped");
        // Qualified speech (a turn with words) over the same reply cuts it.
        rig.send(&utterance(), 200_000).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Listening
                }
            )
        })
        .await;
        settle().await;
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        rig.stop.notify_one();
    }

    /// 0.8 s of speech and the silence that ends the turn.
    fn utterance() -> Vec<f32> {
        let mut pcm = tone(48_000, 600.0, 0.5, 0.8);
        pcm.extend(noise(7, 0.001, 48_000 * 6 / 10));
        pcm
    }

    const SENTENCES: &str = "Alpha beta gamma delta epsilon. \
        Zeta eta theta iota kappa lambda. Mu nu xi omicron pi.";

    /// A session mid-reply: the user's first turn is answered by three
    /// sentences of about 1.0, 1.1 and 0.6 s, paced like the real agent.
    async fn speaking_rig() -> (Rig, mpsc::Receiver<AudioOut>, ScriptedBrain) {
        let brain = ScriptedBrain {
            events: vec![BrainEvent::Delta(SENTENCES.into()), BrainEvent::Done],
            ..Default::default()
        };
        let voice: Arc<dyn TextToSpeech> = Arc::new(crate::testing::FakeTts {
            language: Language::En,
            rate: 24_000,
        });
        let (mut rig, audio) = rig_paced(
            Box::new(RmsVad::default()),
            Box::new(ScriptedStt::new("hel", "hello")),
            brain.clone(),
            Some(voice),
            Duration::from_millis(120),
        );
        speak_one_turn(&rig).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Speaking
                }
            )
        })
        .await;
        (rig, audio, brain)
    }

    #[tokio::test]
    async fn real_speech_over_the_voice_interrupts_it_and_the_brain_hears_what_was_played() {
        let (mut rig, mut audio, brain) = speaking_rig().await;
        // About 1.6 s into the reply: the first sentence is over, the second
        // is half played.
        tokio::time::sleep(Duration::from_millis(1_600)).await;
        rig.send(&utterance(), 200_000).await;
        let seen = until(&mut rig, |e| matches!(e, Event::Interrupted { .. })).await;
        let Some(Event::Interrupted {
            group_id,
            played_ms,
        }) = seen.last().cloned()
        else {
            unreachable!()
        };
        assert_eq!(group_id, 1);
        assert!((1_450..=2_200).contains(&played_ms), "{played_ms}");
        assert_eq!(
            rig.next().await,
            Event::State {
                state: AgentState::Listening
            }
        );
        assert_eq!(rig.metrics.barge_ins(), 1);
        // The group is ended and nothing more of it is sent: the full reply
        // is 2.7 s, 135 frames.
        settle().await;
        let mut objects = 0;
        let mut ended = false;
        while let Ok(out) = audio.try_recv() {
            match out {
                AudioOut::Object { group: 1, .. } => objects += 1,
                AudioOut::End { group: 1 } => ended = true,
                _ => {}
            }
        }
        assert!(ended, "the group is ended");
        assert!((70..=125).contains(&objects), "{objects} frames of 135");
        // The user's next turn reaches the brain with what was heard: the
        // first sentence, and the second cut at a word.
        let seen = until(&mut rig, |e| matches!(e, Event::Reply { .. })).await;
        assert!(
            seen.iter().any(|e| matches!(
                e,
                Event::Transcript {
                    kind: TranscriptKind::Final,
                    ..
                }
            )),
            "{seen:?}"
        );
        let asked = brain.asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        let said = asked[1].interrupted.clone().expect("interrupted");
        assert_eq!(said.turn, 1);
        assert!(
            said.heard_text
                .starts_with("Alpha beta gamma delta epsilon."),
            "{}",
            said.heard_text
        );
        assert!(!said.heard_text.contains("lambda"), "{}", said.heard_text);
        assert!(!said.heard_text.contains("Mu"), "{}", said.heard_text);
        assert!(asked[0].interrupted.is_none());
        drop(asked);
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn speech_a_pause_and_speech_again_over_the_voice_is_one_barge_in() {
        let (mut rig, _audio, brain) = speaking_rig().await;
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        // Speech, a pause that ends the first stretch, speech again, all
        // before the first final can be answered: the voice is cut once.
        let mut pcm = tone(48_000, 600.0, 0.5, 0.7);
        pcm.extend(noise(7, 0.001, 48_000 * 25 / 100));
        pcm.extend(tone(48_000, 600.0, 0.5, 0.7));
        pcm.extend(noise(9, 0.001, 48_000 * 6 / 10));
        rig.send(&pcm, 200_000).await;
        let seen = until(&mut rig, |e| matches!(e, Event::Interrupted { .. })).await;
        assert!(matches!(
            seen.last(),
            Some(Event::Interrupted { group_id: 1, .. })
        ));
        until(&mut rig, |e| matches!(e, Event::Reply { .. })).await;
        assert_eq!(rig.metrics.barge_ins(), 1);
        let asked = brain.asked.lock().unwrap();
        assert!(asked.len() >= 2);
        assert!(asked[1].interrupted.is_some(), "the brain is told");
        assert_eq!(
            rig.metrics.late_finals(),
            1,
            "the cut came from the first turn's final, after the second stretch began"
        );
        drop(asked);
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn a_cough_over_the_voice_is_ignored() {
        let (mut rig, mut audio, brain) = speaking_rig().await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        // 0.2 s of noise loud enough for the detector, then silence.
        let mut cough = tone(48_000, 600.0, 0.5, 0.2);
        cough.extend(noise(7, 0.001, 48_000 * 6 / 10));
        rig.send(&cough, 200_000).await;
        // The reply goes on to its end: no `interrupted`, listening after.
        let seen = until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Listening
                }
            )
        })
        .await;
        assert!(
            !seen.iter().any(|e| matches!(e, Event::Interrupted { .. })),
            "{seen:?}"
        );
        assert_eq!(rig.metrics.barge_ins(), 0);
        let mut objects = 0;
        while let Ok(out) = audio.try_recv() {
            if matches!(out, AudioOut::Object { .. }) {
                objects += 1;
            }
        }
        assert!(objects >= 130, "{objects} of 135 frames");
        assert_eq!(brain.asked.lock().unwrap().len(), 1, "a cough is no turn");
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn speech_over_the_voice_with_no_words_is_not_a_barge_in() {
        let brain = ScriptedBrain {
            events: vec![BrainEvent::Delta(SENTENCES.into()), BrainEvent::Done],
            ..Default::default()
        };
        let voice: Arc<dyn TextToSpeech> = Arc::new(crate::testing::FakeTts {
            language: Language::En,
            rate: 24_000,
        });
        // The first turn has words; the second one (a hum) never does, so
        // the speech to text never produces a partial for it.
        struct Hum(u32);
        impl SpeechToText for Hum {
            fn push(&mut self, samples: &[f32]) -> anyhow::Result<Option<String>> {
                Ok((self.0 == 1 && samples.len() > 100).then(|| "x".to_string()))
            }
            fn finish(&mut self) -> anyhow::Result<String> {
                self.0 += 1;
                Ok(if self.0 == 2 { "hello" } else { "" }.to_string())
            }
            fn reset(&mut self) {}
        }
        let (mut rig, _audio) = rig_paced(
            Box::new(RmsVad::default()),
            Box::new(Hum(1)),
            brain,
            Some(voice),
            Duration::from_millis(120),
        );
        speak_one_turn(&rig).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Speaking
                }
            )
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        rig.send(&tone(48_000, 600.0, 0.5, 0.8), 200_000).await;
        let seen = until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Listening
                }
            )
        })
        .await;
        assert!(
            !seen.iter().any(|e| matches!(e, Event::Interrupted { .. })),
            "{seen:?}"
        );
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn speaking_over_the_thinking_brain_tells_the_next_request() {
        let brain = ScriptedBrain {
            hang: true,
            ..Default::default()
        };
        let asked = brain.asked.clone();
        let mut rig = rig_full(
            Box::new(RmsVad::default()),
            Box::new(ScriptedStt::new("a", "hello")),
            brain,
        );
        speak_one_turn(&rig).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::State {
                    state: AgentState::Thinking
                }
            )
        })
        .await;
        rig.send(&utterance(), 96_000).await;
        until(&mut rig, |e| {
            matches!(
                e,
                Event::Transcript {
                    kind: TranscriptKind::Final,
                    turn: 2,
                    ..
                }
            )
        })
        .await;
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        let said = asked[1].interrupted.clone().expect("interrupted");
        assert_eq!((said.turn, said.heard_text.as_str()), (1, ""));
        assert_eq!(rig.metrics.barge_ins(), 0, "nothing was heard to cut");
        drop(asked);
        rig.stop.notify_one();
    }
}
