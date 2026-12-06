//! Speech to text: the `SpeechToText` port and the chunked driver that turns
//! an offline model into partial and final transcripts (architecture 7.1).
//!
//! A model that transcribes a whole clip (Parakeet) becomes a streaming one by
//! being run on overlapping windows: about 1.0 s of new audio per window with
//! about 0.5 s of left context. Tokens that fall in the context are dropped
//! (already committed); tokens in the last [`HOLDBACK_FRAMES`] are shown but
//! not committed, since the end of a window cuts a word short. At the end of
//! the turn only the audio since the last window is left to decode.

mod chunked;
#[cfg(feature = "parakeet")]
mod parakeet;
mod worker;

pub use chunked::ChunkedStt;
#[cfg(feature = "parakeet")]
pub use parakeet::{MODEL_FILES, Parakeet, ParakeetRecognizer};
pub use worker::{Output, SttWorker};

/// Samples in one encoder frame: 80 ms at 16 kHz.
pub const FRAME_SAMPLES: usize = 1_280;

/// A piece of text the model placed on encoder frame `frame` of its window.
/// A piece that starts a word carries its leading space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub frame: usize,
    pub text: String,
}

/// Streaming speech to text for one turn at a time.
pub trait SpeechToText: Send {
    /// Feeds 16 kHz mono samples; returns the transcript so far when it
    /// changed since the last call.
    fn push(&mut self, samples: &[f32]) -> anyhow::Result<Option<String>>;

    /// Ends the turn: the final transcript. The next `push` starts a new turn.
    fn finish(&mut self) -> anyhow::Result<String>;

    /// Drops the turn in progress without a transcript.
    fn reset(&mut self);
}

/// An offline model that transcribes one window of audio.
pub trait Recognizer: Send {
    /// The model's name in logs and metrics (`wavix_agent_rtf{model}`).
    fn name(&self) -> &'static str {
        "stt"
    }

    /// Tokens of `window` (16 kHz mono), with the encoder frame of each,
    /// counted from the start of the window.
    fn recognize(&mut self, window: &[f32]) -> anyhow::Result<Vec<Token>>;
}

/// The window the model sees on one call and its real-time factor, logged as
/// `wavix_agent_rtf` (architecture 11).
pub fn log_rtf(model: &str, audio_s: f64, compute_s: f64) {
    if audio_s > 0.0 {
        eprintln!(
            "wavix_agent_rtf{{model=\"{model}\"}} {:.3}",
            compute_s / audio_s
        );
    }
}

/// Words of `text`, lowercased, without punctuation (for the word error rate).
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(|w| w.replace('\'', " "))
        .flat_map(|w| w.split(' ').map(str::to_string).collect::<Vec<_>>())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Word error rate of `hypothesis` against `reference`: word edit distance
/// over the reference length.
pub fn wer(reference: &str, hypothesis: &str) -> f64 {
    let (r, h) = (words(reference), words(hypothesis));
    if r.is_empty() {
        return if h.is_empty() { 0.0 } else { 1.0 };
    }
    let mut row: Vec<usize> = (0..=h.len()).collect();
    for (i, rw) in r.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, hw) in h.iter().enumerate() {
            let cost = usize::from(rw != hw);
            let next = (prev + cost).min(row[j] + 1).min(row[j + 1] + 1);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[h.len()] as f64 / r.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wer_counts_substitutions_insertions_and_deletions() {
        assert_eq!(wer("the cat sat", "The cat sat."), 0.0);
        assert!((wer("the cat sat", "the dog sat") - 1.0 / 3.0).abs() < 1e-9);
        assert!((wer("the cat sat", "the cat") - 1.0 / 3.0).abs() < 1e-9);
        assert!((wer("the cat", "the big cat") - 0.5).abs() < 1e-9);
        assert_eq!(wer("", ""), 0.0);
    }

    #[test]
    fn words_split_apostrophes_so_the_two_spellings_agree() {
        assert_eq!(words("Aujourd'hui, c'est"), ["aujourd", "hui", "c", "est"]);
    }
}
