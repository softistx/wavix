//! From the detector's edges to events, and audio to the speech to text.

use wavix_proto::{Event, SpeechPhase};

use crate::metrics::Metrics;
use crate::stt::SttWorker;
use crate::vad::VadEvent;

pub(super) fn wire(event: VadEvent) -> Event {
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
pub(super) fn feed(stt: &SttWorker, metrics: &Metrics, samples: Vec<f32>) -> bool {
    let accepted = stt.audio(samples);
    if !accepted {
        metrics.stt_dropped();
    }
    metrics.stt_backlog(stt.backlog_ms());
    accepted
}
