//! The loop of a voice session that hears a room: each speaker has a listener
//! of its own, and only some of what they say is a turn.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::{Notify, mpsc};
use wavix_proto::{AgentState, Event, SpeechPhase, TranscriptKind};

use super::floor::Floor;
use crate::address::Address;
use crate::brain::{Brain, BrainRequest, ContextUtterance};
use crate::link::RoomLink;
use crate::manager::{SttFactory, VadFactory};
use crate::metrics::Metrics;
use crate::publish::MediaClock;
use crate::reply::ReplySlot;
use crate::respond::Responder;
use crate::session::{AloneTimer, Clock, EndReason, Inbound, Options, SessionContext};
use crate::sink::Sink;
use crate::transcribe::SpeakerInbound;
use crate::transcribe::delivery::{Delivery, FLUSH, Posting, Utterance};
use crate::transcribe::roster::{Models, Roster};
use crate::transcribe::speaker::{Heard, Out};
use crate::tts::{Language, Natural, TextToSpeech};

/// Reports from every listener waiting for the session.
const HEARD_QUEUE: usize = 1_024;

/// The models, the brain and the sink of one session.
pub struct RoomParts {
    pub vads: Arc<dyn VadFactory>,
    pub stts: Arc<dyn SttFactory>,
    pub brain: Arc<dyn Brain>,
    pub tts: Option<Arc<dyn TextToSpeech>>,
    pub natural: Option<Arc<Natural>>,
    /// Gets every final utterance, addressed or not.
    pub sink: Option<Arc<dyn Sink>>,
    pub context: SessionContext,
    pub metrics: Arc<Metrics>,
}

/// What makes an utterance a turn.
pub struct RoomRules {
    pub address: Option<Address>,
    pub context_utterances: usize,
    /// The session was started with `user`.
    pub one_speaker: bool,
}

/// What is known of one speaker's speech right now.
#[derive(Default)]
struct Live {
    speaking: bool,
    /// Set once this stretch lasted long enough to count.
    voiced_ms: u32,
    turn_end: Option<Instant>,
}

struct Room {
    floor: Floor,
    slot: ReplySlot,
    responder: Responder,
    context: SessionContext,
    /// Partial transcripts: one speaker whose every utterance is a turn.
    partials: bool,
    /// `speech` events: they name nobody, so only for one speaker.
    speech_events: bool,
    /// Events say who spoke.
    names_speakers: bool,
    turns: u32,
    live: HashMap<Arc<str>, Live>,
    sink: Option<mpsc::Sender<Utterance>>,
}

/// Runs the session until it ends. `stop` ends it from outside.
pub async fn run(
    mut link: RoomLink,
    parts: RoomParts,
    rules: RoomRules,
    clock: Arc<dyn Clock>,
    options: Options,
    stop: Arc<Notify>,
) -> EndReason {
    let started_ms = clock.now_ms();
    let language = parts.context.language.clone();
    let posting = parts.sink.map(|sink| {
        Posting::start(Delivery {
            sink,
            session: parts.context.session.clone(),
            room: parts.context.room.clone(),
            language: language.clone(),
            metrics: parts.metrics.clone(),
        })
    });
    let (out, mut heard) = mpsc::channel(HEARD_QUEUE);
    let models = Models {
        vads: parts.vads,
        stts: parts.stts,
        language: language.clone(),
        metrics: parts.metrics.clone(),
    };
    let mut speakers = Roster::new(models, clock.clone(), options, started_ms, Out::Live(out));
    let mut room = Room {
        partials: rules.one_speaker && rules.address.is_none(),
        speech_events: rules.one_speaker,
        names_speakers: !rules.one_speaker || rules.address.is_some(),
        floor: Floor::new(rules.address, rules.context_utterances),
        slot: ReplySlot::default(),
        responder: Responder {
            brain: parts.brain,
            tts: parts.tts,
            natural: parts.natural,
            language: Language::from_tag(&language).unwrap_or(Language::En),
            media: Arc::new(MediaClock::new()),
            events: link.events.clone(),
            audio: link.audio.clone(),
            lead: options.audio_lead,
            metrics: parts.metrics,
        },
        context: parts.context,
        turns: 0,
        live: HashMap::new(),
        sink: posting.as_ref().map(|p| p.utterances.clone()),
    };
    let mut alone = AloneTimer::new(options.alone_after, started_ms);
    let mut ticker = tokio::time::interval(options.tick);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let listening = Event::State {
        state: AgentState::Listening,
    };
    let _ = link.events.send(listening).await;

    let reason = loop {
        tokio::select! {
            biased;
            () = stop.notified() => break EndReason::Stopped,
            inbound = link.inbound.recv() => {
                let Some(SpeakerInbound { speaker, event }) = inbound else {
                    break EndReason::LinkClosed;
                };
                match event {
                    Inbound::UserJoined => speakers.join(speaker),
                    Inbound::UserLeft => {
                        speakers.leave(&speaker);
                        room.live.remove(&speaker);
                    }
                    Inbound::Frame(object) => speakers.frame(speaker, object),
                }
                if speakers.present.is_empty() {
                    alone.user_left(clock.now_ms());
                } else {
                    alone.user_joined();
                }
                while speakers.tasks.try_join_next().is_some() {}
            }
            Some(report) = heard.recv() => {
                let now_ms = clock.now_ms().saturating_sub(started_ms);
                if room.take(report, now_ms).await.is_err() {
                    break EndReason::LinkClosed;
                }
            }
            _ = ticker.tick() => {
                let now = clock.now_ms();
                if alone.expired(now) {
                    break EndReason::Alone;
                }
                room.floor.observe(room.slot.live(), now.saturating_sub(started_ms));
            }
        }
    };

    drop(link);
    let Room {
        slot, sink, live, ..
    } = room;
    drop((slot, live));
    if let Some(posting) = posting {
        let Roster {
            present,
            tasks,
            out,
            ..
        } = speakers;
        drop((present, out));
        flush(posting, sink, heard, tasks).await;
    }
    reason
}

/// Posts what the listeners were still working out when the session ended.
async fn flush(
    posting: Posting,
    sink: Option<mpsc::Sender<Utterance>>,
    mut heard: mpsc::Receiver<Heard>,
    // Aborts the listeners if it drops first.
    _tasks: tokio::task::JoinSet<()>,
) {
    let Posting {
        utterances,
        give_up,
        task: mut delivery,
    } = posting;
    let done = async {
        while let Some(report) = heard.recv().await {
            if let (Heard::Final { utterance, .. }, Some(sink)) = (report, &sink)
                && !utterance.text.is_empty()
            {
                let _ = sink.try_send(utterance);
            }
        }
        drop((sink, utterances));
        let _ = (&mut delivery).await;
    };
    if tokio::time::timeout(FLUSH, done).await.is_err() {
        // It counts what it leaves unsent.
        let _ = give_up.send(());
        let _ = delivery.await;
        eprintln!("wavix-agent: a voice session ended with segments unsent");
    }
}

impl Room {
    /// One report of one listener. Err: the events channel closed.
    async fn take(&mut self, report: Heard, now_ms: u64) -> Result<(), ()> {
        match report {
            Heard::Started(speaker) => {
                if self.floor.is_answering(&speaker) {
                    self.slot.speech_start();
                }
                let live = self.live.entry(speaker).or_default();
                live.speaking = true;
                live.voiced_ms = 0;
                self.speech(SpeechPhase::Start, 0, false).await?;
            }
            Heard::Voiced { speaker, speech_ms } => {
                if self.floor.is_answering(&speaker) {
                    self.slot.observe(speech_ms);
                    self.cut_off().await?;
                }
                self.live.entry(speaker).or_default().voiced_ms = speech_ms;
            }
            Heard::Partial { speaker, text } => {
                if self.floor.is_answering(&speaker) {
                    self.slot.partial(&text);
                } else if self.floor.names_agent(&text) {
                    // Somebody else calls the agent: that cuts in at once.
                    self.slot.confirm_earlier(&text);
                }
                self.cut_off().await?;
                if self.partials {
                    let event =
                        self.transcript(TranscriptKind::Partial, self.turns + 1, text, None);
                    self.send(event).await?;
                }
            }
            Heard::Ended {
                speaker,
                speech_ms,
                turn,
            } => {
                if self.floor.is_answering(&speaker) {
                    self.slot.observe(speech_ms);
                    self.cut_off().await?;
                    if !turn {
                        // A cough over the reply: the reply goes on.
                        self.slot.forget_candidate();
                    }
                }
                let live = self.live.entry(speaker).or_default();
                live.speaking = false;
                live.voiced_ms = 0;
                if turn {
                    live.turn_end = Some(Instant::now());
                }
                self.speech(SpeechPhase::End, speech_ms, turn).await?;
            }
            Heard::Final { utterance, current } => {
                self.heard(utterance, current, now_ms).await?;
            }
            Heard::Failed => {
                let code = "stt-failed".into();
                self.send(Event::Error { code }).await?;
            }
        }
        Ok(())
    }

    /// A stretch of speech has its text: it may be a turn.
    async fn heard(&mut self, utterance: Utterance, current: bool, now_ms: u64) -> Result<(), ()> {
        let speaker = utterance.speaker.clone();
        if current && self.floor.is_answering(&speaker) {
            self.slot.confirm(&utterance.text);
            self.cut_off().await?;
            self.slot.forget_candidate();
        } else if self.floor.is_answering(&speaker)
            && !utterance.text.is_empty()
            && self.slot.speaking()
        {
            self.responder.metrics.late_final();
            self.slot.confirm_earlier(&utterance.text);
            self.cut_off().await?;
        }
        if utterance.text.is_empty() {
            return Ok(());
        }
        if let Some(sink) = &self.sink
            && sink.try_send(utterance.clone()).is_err()
        {
            self.responder.metrics.segment_lost();
        }
        let reply_live = self.slot.live();
        self.floor.observe(reply_live, now_ms);
        let said = ContextUtterance {
            speaker: speaker.to_string(),
            text: utterance.text.clone(),
            start_ms: utterance.start_ms,
            end_ms: utterance.end_ms,
        };
        let Some(turn) = self.floor.hear(&speaker, said, reply_live) else {
            return Ok(());
        };
        // A reply still in flight is superseded: cut it like a barge-in so
        // this request says what was heard of it.
        self.slot
            .cut_live(&self.responder.metrics, &self.responder.events)
            .await?;
        self.turns += 1;
        let name = self.names_speakers.then(|| speaker.to_string());
        let event = self.transcript(
            TranscriptKind::Final,
            self.turns,
            utterance.text.clone(),
            name,
        );
        self.send(event).await?;
        let request = BrainRequest {
            session: self.context.session.clone(),
            room: self.context.room.clone(),
            turn: self.turns,
            language: self.context.language.clone(),
            text: utterance.text,
            speaker: speaker.to_string(),
            addressed: turn.addressed,
            context: turn.context,
            interrupted: None,
        };
        let live = self.live.entry(speaker).or_default();
        let (turn_end, speaking, voiced_ms) = (live.turn_end, live.speaking, live.voiced_ms);
        self.responder
            .answer(&mut self.slot, request, turn_end, speaking)
            .await?;
        // Already talking again for long enough, before the reply existed.
        self.slot.observe(voiced_ms);
        Ok(())
    }

    async fn speech(&self, phase: SpeechPhase, ms: u32, turn: bool) -> Result<(), ()> {
        if !self.speech_events {
            return Ok(());
        }
        self.send(Event::Speech { phase, ms, turn }).await
    }

    fn transcript(
        &self,
        kind: TranscriptKind,
        turn: u32,
        text: String,
        speaker: Option<String>,
    ) -> Event {
        Event::Transcript {
            kind,
            turn,
            text,
            speaker,
        }
    }

    async fn send(&self, event: Event) -> Result<(), ()> {
        self.responder.events.send(event).await.map_err(|_| ())
    }

    async fn cut_off(&mut self) -> Result<(), ()> {
        self.slot
            .cut_off(&self.responder.metrics, &self.responder.events)
            .await
    }
}
