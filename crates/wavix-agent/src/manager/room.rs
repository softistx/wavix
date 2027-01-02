//! Starting voice sessions that tell speakers apart. They take a place under
//! the same cap as any voice session.

use super::{Manager, StartError, record_end};
use crate::request::{Ear, StartRequest};
use crate::room::{RoomParts, RoomRules, run};
use crate::session::SessionContext;

impl Manager {
    pub(super) async fn start_room(&self, request: StartRequest) -> Result<String, StartError> {
        let sink = match &request.sink {
            None => None,
            Some(name) => Some(
                self.transcribe
                    .as_ref()
                    .and_then(|t| t.sinks.get(name).cloned())
                    .ok_or(StartError::UnknownSink)?,
            ),
        };
        let reservation = self.reserve(self.max, false)?;
        let id = reservation.id.clone();
        let super::Answerers {
            brain,
            tts,
            natural,
        } = self.answerers(&id, &request)?;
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
        let rules = RoomRules {
            address: request.address.clone(),
            context_utterances: request.context_utterances as usize,
            one_speaker: matches!(request.ear, Ear::User(_)),
        };
        let link = self
            .connector
            .connect_room(request)
            .await
            .map_err(|e| StartError::Connect(e.to_string()))?;
        let stop = self.stop_signal(&id);
        let parts = RoomParts {
            vads: self.vads.clone(),
            stts: self.stts.clone(),
            brain,
            tts,
            natural,
            sink,
            context,
            metrics: self.metrics.clone(),
        };
        let live = self.live.clone();
        let ended = self.ended.clone();
        let spoken = self.spoken.clone();
        let clock = self.clock.clone();
        let options = self.options;
        let task_id = id.clone();
        reservation.hand_over();
        tokio::spawn(async move {
            let reason = run(link, parts, rules, clock, options, stop).await;
            super::natural::finish(&live, &spoken, &task_id);
            record_end(&ended, task_id, reason);
        });
        Ok(id)
    }
}
