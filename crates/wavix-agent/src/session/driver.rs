//! The loop of a session: what comes in from the room, the speech to text and
//! the clock, one handler per kind.

use std::sync::Arc;

use tokio::sync::Notify;
use wavix_proto::{AgentState, Event, TranscriptKind};

use super::audio::{feed, wire};
use super::{
    AloneTimer, Clock, EndReason, IDLE_FILL_AFTER_MS, Inbound, Link, Options, PREROLL_SAMPLES,
    Parts, SessionContext,
};
use crate::audio::Pipeline;
use crate::brain::BrainRequest;
use crate::metrics::Metrics;
use crate::publish::MediaClock;
use crate::reply::ReplySlot;
use crate::respond::Responder;
use crate::stt::{Output, SttWorker};
use crate::tts::Language;
use crate::vad::{Listener, VadEvent};

/// The state of a running session. The fields drop in this order: the reply,
/// the models, then the link to the room.
struct Session {
    /// The reply in flight, the user speech that may cut it, and what the next
    /// brain request says about a reply that was cut off.
    slot: ReplySlot,
    /// The audio before speech.
    preroll: Vec<f32>,
    /// The turn the user is in (counted from 1), whether the STT is being fed.
    turn: u32,
    feeding: bool,
    cancelled: bool,
    stt: SttWorker,
    listener: Listener,
    /// When the user's last turn ended, for the latency stages.
    turn_end: Option<std::time::Instant>,
    responder: Responder,
    context: SessionContext,
    user: String,
    metrics: Arc<Metrics>,
    alone: AloneTimer,
    /// The clock reading up to which the stream has been accounted for.
    accounted: u64,
    pipeline: Pipeline,
    clock: Arc<dyn Clock>,
    link: Link,
}

/// Runs the session until it ends. `stop` ends it from outside.
pub async fn run(
    link: Link,
    parts: Parts,
    clock: Arc<dyn Clock>,
    options: Options,
    stop: Arc<Notify>,
) -> EndReason {
    let Ok(pipeline) = Pipeline::new() else {
        return EndReason::VadFailed;
    };
    let mut session = Session::new(link, parts, pipeline, clock, options);
    let mut samples = Vec::new();
    let mut ticker = tokio::time::interval(options.tick);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let _ = session
        .link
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
            inbound = session.link.inbound.recv() => match inbound {
                None => return EndReason::LinkClosed,
                Some(inbound) => session.on_inbound(inbound, &mut samples),
            },
            Some(output) = session.stt.outputs.recv() => {
                if let Err(reason) = session.on_stt(output).await {
                    return reason;
                }
                continue;
            }
            _ = ticker.tick() => {
                if let Err(reason) = session.on_tick(&mut samples) {
                    return reason;
                }
            }
        }
        if samples.is_empty() {
            continue;
        }
        if let Err(reason) = session.on_samples(&samples).await {
            return reason;
        }
    }
}

impl Session {
    fn new(
        link: Link,
        parts: Parts,
        pipeline: Pipeline,
        clock: Arc<dyn Clock>,
        options: Options,
    ) -> Self {
        let Parts {
            vad,
            stt,
            brain,
            tts,
            context,
            user,
            metrics,
        } = parts;
        let responder = Responder {
            brain,
            tts,
            language: Language::from_tag(&context.language).unwrap_or(Language::En),
            media: Arc::new(MediaClock::new()),
            events: link.events.clone(),
            audio: link.audio.clone(),
            lead: options.audio_lead,
            metrics: metrics.clone(),
        };
        let listener = Listener::new(vad, options.rules);
        let stt = SttWorker::spawn(stt);
        Self {
            slot: ReplySlot::default(),
            preroll: Vec::new(),
            turn: 0,
            feeding: false,
            cancelled: false,
            stt,
            listener,
            turn_end: None,
            responder,
            context,
            user,
            metrics,
            alone: AloneTimer::new(options.alone_after, clock.now_ms()),
            accounted: clock.now_ms(),
            pipeline,
            clock,
            link,
        }
    }

    /// The user came, went or sent audio, which is decoded into `samples`.
    fn on_inbound(&mut self, inbound: Inbound, samples: &mut Vec<f32>) {
        match inbound {
            Inbound::UserJoined => {
                self.alone.user_joined();
                // A (re)joining sender has its own clock: new decoder,
                // new stream position.
                if let Ok(fresh) = Pipeline::new() {
                    self.pipeline = fresh;
                }
                self.accounted = self.clock.now_ms();
            }
            Inbound::UserLeft => self.alone.user_left(self.clock.now_ms()),
            Inbound::Frame(object) => {
                // A frame that does not decode is dropped; the stream goes on.
                let elapsed = (self.clock.now_ms().saturating_sub(self.accounted) as usize) * 48;
                if self
                    .pipeline
                    .push_bounded(&object, samples, elapsed)
                    .is_ok()
                {
                    self.accounted = self.clock.now_ms();
                }
            }
        }
    }

    fn on_tick(&mut self, samples: &mut Vec<f32>) -> Result<(), EndReason> {
        let now = self.clock.now_ms();
        if self.alone.expired(now) {
            return Err(EndReason::Alone);
        }
        // No frame for a while while the user was speaking: the sender
        // stopped (DTX, mute), so let the clock carry the stream on.
        if self.listener.is_speaking() && now.saturating_sub(self.accounted) >= IDLE_FILL_AFTER_MS {
            let ms = now - self.accounted;
            self.pipeline.silence((ms * 48) as usize, samples);
            self.accounted = now;
        }
        Ok(())
    }

    /// What the speech to text heard.
    async fn on_stt(&mut self, output: Output) -> Result<(), EndReason> {
        match output {
            Output::Partial { turn: t, text } if t == self.turn && !self.cancelled => {
                self.slot.partial(&text);
                if self
                    .slot
                    .cut_off(&self.metrics, &self.link.events)
                    .await
                    .is_err()
                {
                    return Err(EndReason::LinkClosed);
                }
                let event = Event::Transcript {
                    kind: TranscriptKind::Partial,
                    turn: t,
                    text,
                    speaker: None,
                };
                if self.link.events.send(event).await.is_err() {
                    return Err(EndReason::LinkClosed);
                }
            }
            Output::Partial { .. } => {}
            Output::Final { turn: t, text } => return self.on_final(t, text).await,
            Output::Failed { turn: t } => {
                let _ = self
                    .link
                    .events
                    .send(Event::Error {
                        code: "stt-failed".into(),
                    })
                    .await;
                if t == self.turn {
                    self.feeding = false;
                }
            }
        }
        Ok(())
    }

    /// A final transcript: the user's turn, which goes to the brain.
    async fn on_final(&mut self, t: u32, text: String) -> Result<(), EndReason> {
        let text = text.trim().to_string();
        if t == self.turn {
            // A final with words is the user's turn: it
            // cuts the voice off, however late the partial.
            self.slot.confirm(&text);
            if self
                .slot
                .cut_off(&self.metrics, &self.link.events)
                .await
                .is_err()
            {
                return Err(EndReason::LinkClosed);
            }
            self.slot.forget_candidate();
        } else if !text.is_empty() && self.slot.speaking() {
            self.metrics.late_final();
            self.slot.confirm_earlier(&text);
            if self
                .slot
                .cut_off(&self.metrics, &self.link.events)
                .await
                .is_err()
            {
                return Err(EndReason::LinkClosed);
            }
        }
        if text.is_empty() {
            return Ok(());
        }
        // A reply still in flight is superseded: cut it like a
        // barge-in so this request says what was heard of it.
        if self
            .slot
            .cut_live(&self.metrics, &self.link.events)
            .await
            .is_err()
        {
            return Err(EndReason::LinkClosed);
        }
        let event = Event::Transcript {
            kind: TranscriptKind::Final,
            turn: t,
            text: text.clone(),
            speaker: None,
        };
        if self.link.events.send(event).await.is_err() {
            return Err(EndReason::LinkClosed);
        }
        let request = BrainRequest {
            session: self.context.session.clone(),
            room: self.context.room.clone(),
            turn: t,
            language: self.context.language.clone(),
            text,
            speaker: self.user.clone(),
            addressed: None,
            context: Vec::new(),
            interrupted: None,
        };
        if self
            .responder
            .answer(
                &mut self.slot,
                request,
                self.turn_end,
                self.listener.is_speaking(),
            )
            .await
            .is_err()
        {
            return Err(EndReason::LinkClosed);
        }
        Ok(())
    }

    /// Runs the detector over new audio and feeds the speech to text.
    async fn on_samples(&mut self, samples: &[f32]) -> Result<(), EndReason> {
        let Ok(edges) = self.listener.push(samples) else {
            let _ = self
                .link
                .events
                .send(Event::Error {
                    code: "vad-failed".into(),
                })
                .await;
            return Err(EndReason::VadFailed);
        };
        let mut fed = false;
        for edge in edges {
            match edge {
                VadEvent::SpeechStart => {
                    self.speech_start(samples);
                    fed = true;
                }
                VadEvent::SpeechEnd { speech_ms, turn } => {
                    self.speech_end(speech_ms, turn, samples, &mut fed);
                }
            }
            if self.link.events.send(wire(edge)).await.is_err() {
                return Err(EndReason::LinkClosed);
            }
        }
        self.keep(samples, fed);
        self.slot.observe(self.listener.speech_ms());
        if self
            .slot
            .cut_off(&self.metrics, &self.link.events)
            .await
            .is_err()
        {
            return Err(EndReason::LinkClosed);
        }
        Ok(())
    }

    fn speech_start(&mut self, samples: &[f32]) {
        self.slot.speech_start();
        self.turn += 1;
        self.cancelled = false;
        self.stt.begin(self.turn);
        let mut lead = std::mem::take(&mut self.preroll);
        lead.extend_from_slice(samples);
        let _ = feed(&self.stt, &self.metrics, lead);
        self.feeding = true;
    }

    fn speech_end(&mut self, speech_ms: u32, counts: bool, samples: &[f32], fed: &mut bool) {
        self.slot.observe(speech_ms);
        if self.feeding && !*fed {
            let _ = feed(&self.stt, &self.metrics, samples.to_vec());
        }
        *fed = true;
        if self.feeding && !counts {
            // A cough over the reply: the reply goes on.
            self.slot.forget_candidate();
        }
        if self.feeding && counts {
            self.turn_end = Some(std::time::Instant::now());
            self.stt.finish();
        } else if self.feeding {
            self.stt.cancel();
            self.cancelled = true;
        }
        self.feeding = false;
    }

    /// What the edges did not take: fed on in speech, else kept as preroll.
    fn keep(&mut self, samples: &[f32], fed: bool) {
        if self.feeding && !fed {
            if !feed(&self.stt, &self.metrics, samples.to_vec()) {
                // The model is too far behind: end the utterance here
                // with what it has (a forced final); the rest of the
                // speech is not fed, so no hole is left in the middle.
                self.turn_end = Some(std::time::Instant::now());
                self.stt.finish();
                self.feeding = false;
            }
        } else if !self.feeding {
            self.preroll.extend_from_slice(samples);
            if self.preroll.len() > PREROLL_SAMPLES {
                self.preroll.drain(..self.preroll.len() - PREROLL_SAMPLES);
            }
        }
    }
}
