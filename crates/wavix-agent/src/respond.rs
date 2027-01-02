//! Starting a reply: ask the brain, and relay what it answers to the events
//! and, with a voice, to the audio track.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use wavix_proto::{AgentState, Event};

use crate::bargein::Progress;
use crate::brain::{Brain, BrainRequest};
use crate::metrics::Metrics;
use crate::publish::MediaClock;
use crate::reply::{ActiveReply, ReplySlot};
use crate::tts::{Language, Natural, TextToSpeech};
use crate::turn::{AbortOnDrop, AudioOut, Speech, relay_reply};

/// What answers a turn, for the whole session.
pub(crate) struct Responder {
    pub brain: Arc<dyn Brain>,
    /// None: replies are text only.
    pub tts: Option<Arc<dyn TextToSpeech>>,
    /// The natural voice the session asked for, in front of `tts`.
    pub natural: Option<Arc<Natural>>,
    pub language: Language,
    pub media: Arc<MediaClock>,
    pub events: mpsc::Sender<Event>,
    pub audio: Option<mpsc::Sender<AudioOut>>,
    /// How far ahead of real time the audio is published.
    pub lead: Duration,
    pub metrics: Arc<Metrics>,
}

impl Responder {
    /// Puts the reply to `request` in the slot. The reply it replaces must
    /// already have been cut; the request is told what was heard of it.
    /// `turn_end`: when the speech ended. `user_speaking`: its speaker is
    /// talking again. Err: the events channel closed.
    pub async fn answer(
        &self,
        slot: &mut ReplySlot,
        mut request: BrainRequest,
        turn_end: Option<Instant>,
        user_speaking: bool,
    ) -> Result<(), ()> {
        let thinking = Event::State {
            state: AgentState::Thinking,
        };
        self.events.send(thinking).await.map_err(|_| ())?;
        request.interrupted = slot.take_interrupted();
        let turn = request.turn;
        let stream = self.brain.turn(request);
        let group = slot.next_group();
        let now = Instant::now();
        let progress = Arc::new(Progress::default());
        let speech = match (&self.tts, &self.audio) {
            (Some(tts), Some(audio)) => Some(Speech {
                tts: tts.clone(),
                natural: self.natural.clone(),
                audio: audio.clone(),
                clock: self.media.clone(),
                group,
                lead: self.lead,
                turn_end: turn_end.unwrap_or(now),
                stt_final: now,
                progress: progress.clone(),
                metrics: self.metrics.clone(),
            }),
            _ => None,
        };
        let task = tokio::spawn(relay_reply(
            stream,
            turn,
            self.language,
            self.events.clone(),
            speech,
            self.metrics.clone(),
        ));
        slot.start(
            ActiveReply {
                task: AbortOnDrop(task),
                progress,
                turn,
                group,
            },
            user_speaking,
        );
        Ok(())
    }
}
