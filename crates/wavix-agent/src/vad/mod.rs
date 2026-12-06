//! Voice activity detection: the `Vad` port and the end-of-turn rule.
//!
//! A `Vad` turns 32 ms of 16 kHz audio into a speech probability; the
//! [`TurnDetector`] turns the probabilities into `SpeechStart` and `SpeechEnd`
//! (architecture 7.2). The pipeline never names an adapter.

mod rms;
#[cfg(feature = "silero")]
mod silero;

pub use rms::RmsVad;
#[cfg(feature = "silero")]
pub use silero::SileroVad;

use crate::audio::MODEL_RATE;

/// Samples in one detector window: 32 ms at 16 kHz.
pub const FRAME_SAMPLES: usize = 512;
/// One window, in milliseconds.
pub const FRAME_MS: u32 = (FRAME_SAMPLES as u32 * 1000) / MODEL_RATE;

/// A speech probability per window.
pub trait Vad: Send {
    /// Probability in `0..=1` that `frame` (exactly [`FRAME_SAMPLES`] samples
    /// of 16 kHz mono, in `-1..=1`) holds speech. The adapter keeps whatever
    /// state its model needs between calls.
    fn probability(&mut self, frame: &[f32]) -> anyhow::Result<f32>;

    /// Forgets the state of the previous stream.
    fn reset(&mut self);
}

/// What the end-of-turn rule decided about the stream so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VadEvent {
    SpeechStart,
    /// Speech ended after `speech_ms`; `turn` when it was long enough to count.
    SpeechEnd {
        speech_ms: u32,
        turn: bool,
    },
}

/// The end-of-turn rule's numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurnRules {
    /// A window at or above this probability starts speech.
    pub start_threshold: f32,
    /// Once speaking, a window below this counts as silence (hysteresis).
    pub stop_threshold: f32,
    /// Silence that ends speech: 200 ms.
    pub silence_ms: u32,
    /// Speech that makes an end a turn: 300 ms.
    pub min_speech_ms: u32,
}

impl Default for TurnRules {
    fn default() -> Self {
        Self {
            start_threshold: 0.5,
            stop_threshold: 0.35,
            silence_ms: 200,
            min_speech_ms: 300,
        }
    }
}

/// Turns window probabilities into speech edges.
#[derive(Debug)]
pub struct TurnDetector {
    rules: TurnRules,
    /// Windows from the start of speech through the last speech window.
    speech_windows: u32,
    /// Silent windows since the last speech window.
    silent_windows: u32,
    speaking: bool,
}

impl TurnDetector {
    pub fn new(rules: TurnRules) -> Self {
        Self {
            rules,
            speech_windows: 0,
            silent_windows: 0,
            speaking: false,
        }
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Speech heard so far in the current stretch, silent tail not counted.
    pub fn speech_ms(&self) -> u32 {
        if self.speaking {
            self.speech_windows * FRAME_MS
        } else {
            0
        }
    }

    /// Feeds the probability of the next window.
    pub fn feed(&mut self, probability: f32) -> Option<VadEvent> {
        if !self.speaking {
            if probability >= self.rules.start_threshold {
                self.speaking = true;
                self.speech_windows = 1;
                self.silent_windows = 0;
                return Some(VadEvent::SpeechStart);
            }
            return None;
        }
        if probability >= self.rules.stop_threshold {
            // Speech, or a dip the hysteresis bridges.
            self.speech_windows += self.silent_windows + 1;
            self.silent_windows = 0;
            return None;
        }
        self.silent_windows += 1;
        if self.silent_windows * FRAME_MS >= self.rules.silence_ms {
            let speech_ms = self.speech_windows * FRAME_MS;
            self.speaking = false;
            self.speech_windows = 0;
            self.silent_windows = 0;
            return Some(VadEvent::SpeechEnd {
                speech_ms,
                turn: speech_ms >= self.rules.min_speech_ms,
            });
        }
        None
    }
}

/// Windows a stream of samples into detector frames and runs the rule.
pub struct Listener {
    vad: Box<dyn Vad>,
    detector: TurnDetector,
    pending: Vec<f32>,
}

impl Listener {
    pub fn new(vad: Box<dyn Vad>, rules: TurnRules) -> Self {
        Self {
            vad,
            detector: TurnDetector::new(rules),
            pending: Vec::with_capacity(FRAME_SAMPLES * 2),
        }
    }

    pub fn is_speaking(&self) -> bool {
        self.detector.is_speaking()
    }

    /// Speech heard so far in the current stretch (see `TurnDetector`).
    pub fn speech_ms(&self) -> u32 {
        self.detector.speech_ms()
    }

    /// Feeds 16 kHz samples; returns the edges found, in order.
    pub fn push(&mut self, samples: &[f32]) -> anyhow::Result<Vec<VadEvent>> {
        self.pending.extend_from_slice(samples);
        let mut events = Vec::new();
        let mut used = 0;
        while self.pending.len() - used >= FRAME_SAMPLES {
            let frame = &self.pending[used..used + FRAME_SAMPLES];
            let probability = self.vad.probability(frame)?;
            events.extend(self.detector.feed(probability));
            used += FRAME_SAMPLES;
        }
        self.pending.drain(..used);
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(det: &mut TurnDetector, probs: &[f32]) -> Vec<VadEvent> {
        probs.iter().filter_map(|p| det.feed(*p)).collect()
    }

    fn rep(p: f32, n: usize) -> Vec<f32> {
        vec![p; n]
    }

    #[test]
    fn a_turn_ends_200_ms_after_at_least_300_ms_of_speech() {
        let mut d = TurnDetector::new(TurnRules::default());
        // 10 windows (320 ms) of speech; 7 silent windows (224 ms) end it, 6 (192 ms) do not.
        let mut probs = rep(0.9, 10);
        probs.extend(rep(0.0, 6));
        assert_eq!(run(&mut d, &probs), vec![VadEvent::SpeechStart]);
        assert!(d.is_speaking(), "192 ms of silence is not 200 ms");
        assert_eq!(
            d.feed(0.0),
            Some(VadEvent::SpeechEnd {
                speech_ms: 320,
                turn: true
            })
        );
        assert!(!d.is_speaking());
    }

    #[test]
    fn speech_under_300_ms_ends_without_being_a_turn() {
        let mut d = TurnDetector::new(TurnRules::default());
        let mut probs = rep(0.9, 9); // 288 ms
        probs.extend(rep(0.0, 7));
        assert_eq!(
            run(&mut d, &probs),
            vec![
                VadEvent::SpeechStart,
                VadEvent::SpeechEnd {
                    speech_ms: 288,
                    turn: false
                }
            ]
        );
    }

    #[test]
    fn a_short_pause_inside_speech_is_bridged() {
        let mut d = TurnDetector::new(TurnRules::default());
        let mut probs = rep(0.9, 6);
        probs.extend(rep(0.1, 5)); // 160 ms of silence
        probs.extend(rep(0.9, 6));
        probs.extend(rep(0.1, 7));
        assert_eq!(
            run(&mut d, &probs),
            vec![
                VadEvent::SpeechStart,
                VadEvent::SpeechEnd {
                    speech_ms: 17 * FRAME_MS,
                    turn: true
                }
            ]
        );
    }

    #[test]
    fn hysteresis_keeps_a_wavering_voice_in_speech() {
        let mut d = TurnDetector::new(TurnRules::default());
        // 0.4 starts nothing, but once speaking it is not silence (>= 0.35).
        assert!(run(&mut d, &rep(0.4, 20)).is_empty());
        run(&mut d, &rep(0.9, 2));
        assert!(run(&mut d, &rep(0.4, 20)).is_empty());
        assert!(d.is_speaking());
    }

    #[test]
    fn listener_windows_samples_across_pushes() {
        let mut l = Listener::new(Box::new(RmsVad::default()), TurnRules::default());
        let loud = vec![0.5f32; 700]; // one full window and a bit
        assert!(l.push(&loud[..300]).unwrap().is_empty());
        assert_eq!(l.push(&loud[300..]).unwrap(), vec![VadEvent::SpeechStart]);
    }
}
