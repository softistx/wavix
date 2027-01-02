//! The loop of a session: what comes in from the room, the speech to text and
//! the clock, one handler per kind.

use std::sync::Arc;

use tokio::sync::Notify;
use wavix_proto::{AgentState, Event};

use super::{
    AloneTimer, Clock, EndReason, IDLE_FILL_AFTER_MS, Inbound, Link, Options, Parts, SessionContext,
};
use crate::audio::Pipeline;
use crate::metrics::Metrics;
use crate::publish::MediaClock;
use crate::reply::ReplySlot;
use crate::respond::Responder;
use crate::stt::SttWorker;
use crate::tts::Language;
use crate::vad::Listener;

mod speech;
mod transcript;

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
            natural,
            context,
            user,
            metrics,
        } = parts;
        let responder = Responder {
            brain,
            tts,
            natural,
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
}
