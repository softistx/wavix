//! Starting transcribe-only sessions: their own cap, no brain and no voice.

use std::collections::HashMap;
use std::sync::Arc;

use super::{Manager, StartError, record_end};
use crate::session::SessionContext;
use crate::sink::Sink;
use crate::transcribe::session::{TranscribeParts, run};
use crate::transcribe::{TranscribeConnector, TranscribeRequest};

/// What transcribe sessions need beside the voice ones.
pub struct Transcribe {
    /// How many run at once, apart from the voice cap.
    pub max: usize,
    pub connector: Arc<dyn TranscribeConnector>,
    pub sinks: HashMap<String, Arc<dyn Sink>>,
}

impl Manager {
    /// Lets the manager run transcribe sessions; without it every sink is
    /// unknown.
    pub fn with_transcribe(mut self, transcribe: Transcribe) -> Self {
        self.transcribe = Some(transcribe);
        self
    }

    /// Joins the room to listen and returns the session's id.
    pub async fn start_transcribe(&self, request: TranscribeRequest) -> Result<String, StartError> {
        let transcribe = self.transcribe.as_ref().ok_or(StartError::UnknownSink)?;
        let sink = transcribe
            .sinks
            .get(&request.sink)
            .cloned()
            .ok_or(StartError::UnknownSink)?;
        let reservation = self.reserve(transcribe.max, true)?;
        let id = reservation.id.clone();
        // One of each up front: a model that cannot load refuses the start
        // instead of leaving a session that hears nobody.
        self.vads
            .make()
            .map_err(|e| StartError::Vad(e.to_string()))?;
        self.stts
            .make(&request.language)
            .map_err(|e| StartError::Stt(e.to_string()))?;
        let context = SessionContext {
            session: id.clone(),
            room: request.room.clone(),
            language: request.language.clone(),
        };
        let link = transcribe
            .connector
            .connect(request)
            .await
            .map_err(|e| StartError::Connect(e.to_string()))?;
        let stop = self.stop_signal(&id);
        let parts = TranscribeParts {
            vads: self.vads.clone(),
            stts: self.stts.clone(),
            sink,
            context,
            metrics: self.metrics.clone(),
        };
        let live = self.live.clone();
        let ended = self.ended.clone();
        let clock = self.clock.clone();
        let options = self.options;
        let task_id = id.clone();
        reservation.hand_over();
        tokio::spawn(async move {
            let reason = run(link, parts, clock, options, stop).await;
            live.lock().expect("sessions lock").remove(&task_id);
            record_end(&ended, task_id, reason);
        });
        Ok(id)
    }
}
