//! What the speech to text says, and the request to the brain.

use wavix_proto::{Event, TranscriptKind};

use super::Session;
use crate::brain::BrainRequest;
use crate::session::EndReason;
use crate::stt::Output;

impl Session {
    /// What the speech to text heard.
    pub(super) async fn on_stt(&mut self, output: Output) -> Result<(), EndReason> {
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
}
