//! New audio: the detector's edges, and what the speech to text is fed.

use wavix_proto::Event;

use super::Session;
use crate::session::audio::{feed, wire};
use crate::session::{EndReason, PREROLL_SAMPLES};
use crate::vad::VadEvent;

impl Session {
    /// Runs the detector over new audio and feeds the speech to text.
    pub(super) async fn on_samples(&mut self, samples: &[f32]) -> Result<(), EndReason> {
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
