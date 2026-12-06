//! Runs a [`Recognizer`] on overlapping windows of a growing turn.

use super::{FRAME_SAMPLES, Recognizer, SpeechToText, Token};

/// New audio decoded per window: 12 frames, 0.96 s (about 1.0 s).
pub const CHUNK_FRAMES: usize = 12;
/// Left context kept with each window: 6 frames, 0.48 s (about 0.5 s).
pub const CONTEXT_FRAMES: usize = 6;
/// Frames at the end of a window that are shown but not committed: 0.16 s.
pub const HOLDBACK_FRAMES: usize = 2;
/// A window shorter than this is padded with silence: the encoder needs a
/// few frames to say anything.
/// The longest turn re-decoded in one pass for its final text: 30 s, the
/// longest window the Parakeet adapter takes. Longer turns keep the stitched
/// text.
pub const MAX_FINAL: usize = 16_000 * 30;
const MIN_WINDOW: usize = FRAME_SAMPLES * 4;

pub struct ChunkedStt<R> {
    recognizer: R,
    /// Audio from frame `base` on.
    audio: Vec<f32>,
    base: usize,
    /// Tokens before this frame are committed.
    cursor: usize,
    /// Frames the last window covered.
    decoded_to: usize,
    committed: String,
    last_partial: String,
    /// The whole turn, kept (up to [`MAX_FINAL`]) so the final text can be one
    /// pass over all of it: windows cut words at their edges.
    turn: Vec<f32>,
    turn_overflow: bool,
    /// Seconds of audio received and of compute spent (windows and final), for the RTF.
    audio_s: f64,
    compute_s: f64,
}

impl<R: Recognizer> ChunkedStt<R> {
    pub fn new(recognizer: R) -> Self {
        Self {
            recognizer,
            audio: Vec::new(),
            base: 0,
            cursor: 0,
            decoded_to: 0,
            committed: String::new(),
            last_partial: String::new(),
            turn: Vec::new(),
            turn_overflow: false,
            audio_s: 0.0,
            compute_s: 0.0,
        }
    }

    /// Real-time factor so far: compute seconds per second of audio decoded.
    pub fn rtf(&self) -> Option<f64> {
        (self.audio_s > 0.0).then(|| self.compute_s / self.audio_s)
    }

    fn total_samples(&self) -> usize {
        self.base * FRAME_SAMPLES + self.audio.len()
    }

    /// The whole turn in one window: the final text.
    fn decode_turn(&mut self) -> anyhow::Result<String> {
        let mut window = std::mem::take(&mut self.turn);
        if window.len() < MIN_WINDOW {
            window.resize(MIN_WINDOW, 0.0);
        }
        let clock = std::time::Instant::now();
        let tokens = self.recognizer.recognize(&window)?;
        self.compute_s += clock.elapsed().as_secs_f64();
        Ok(clean(
            &tokens.iter().map(|t| t.text.as_str()).collect::<String>(),
        ))
    }

    /// Decodes up to `end` frames (the whole tail when `last`).
    fn decode(&mut self, end: usize, last: bool) -> anyhow::Result<String> {
        let start = self.cursor.saturating_sub(CONTEXT_FRAMES).max(self.base);
        let from = (start - self.base) * FRAME_SAMPLES;
        let to = if last {
            self.audio.len()
        } else {
            ((end - self.base) * FRAME_SAMPLES).min(self.audio.len())
        };
        let mut window = self.audio[from..to].to_vec();
        if window.len() < MIN_WINDOW {
            window.resize(MIN_WINDOW, 0.0);
        }
        let clock = std::time::Instant::now();
        let tokens = self.recognizer.recognize(&window)?;
        self.compute_s += clock.elapsed().as_secs_f64();

        let fresh: Vec<&Token> = tokens
            .iter()
            .filter(|t| start + t.frame >= self.cursor)
            .collect();
        // Commit whole words only: a word is final once another word has
        // started after it, so the last word before the holdback edge, which
        // may still be growing, waits for the next window and starts it.
        let cut = if last {
            fresh.len()
        } else {
            let edge = end.saturating_sub(HOLDBACK_FRAMES);
            let behind = fresh.iter().take_while(|t| start + t.frame < edge).count();
            fresh[..behind]
                .iter()
                .rposition(|t| t.text.starts_with(' '))
                .unwrap_or(0)
        };
        for token in &fresh[..cut] {
            self.committed.push_str(&token.text);
        }
        let tentative: String = fresh[cut..].iter().map(|t| t.text.as_str()).collect();
        if !last {
            match fresh.get(cut) {
                Some(first) => self.cursor = start + first.frame,
                // Nothing is held back (silence): the next window starts at
                // the edge of this one, minus its context.
                None => self.cursor = self.cursor.max(end.saturating_sub(HOLDBACK_FRAMES)),
            }
            self.decoded_to = end;
            // Audio older than the next window's context is never read again.
            let keep_from = self.cursor.saturating_sub(CONTEXT_FRAMES);
            if keep_from > self.base {
                self.audio.drain(..(keep_from - self.base) * FRAME_SAMPLES);
                self.base = keep_from;
            }
        }
        Ok(clean(&format!("{}{}", self.committed, tentative)))
    }
}

/// Trims and collapses the spaces the pieces carry.
fn clean(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl<R: Recognizer> SpeechToText for ChunkedStt<R> {
    fn push(&mut self, samples: &[f32]) -> anyhow::Result<Option<String>> {
        self.audio.extend_from_slice(samples);
        self.audio_s += samples.len() as f64 / 16_000.0;
        if self.turn.len() + samples.len() <= MAX_FINAL {
            self.turn.extend_from_slice(samples);
        } else {
            self.turn_overflow = true;
        }
        let ready = self.total_samples() / FRAME_SAMPLES;
        if ready < self.decoded_to + CHUNK_FRAMES {
            return Ok(None);
        }
        let text = self.decode(ready, false)?;
        if text.is_empty() || text == self.last_partial {
            return Ok(None);
        }
        self.last_partial.clone_from(&text);
        Ok(Some(text))
    }

    fn finish(&mut self) -> anyhow::Result<String> {
        let text = if self.audio.is_empty() {
            clean(&self.committed)
        } else if !self.turn_overflow {
            self.decode_turn()?
        } else {
            self.decode(0, true)?
        };
        super::log_rtf(self.recognizer.name(), self.audio_s, self.compute_s);
        self.reset();
        Ok(text)
    }

    fn reset(&mut self) {
        self.audio.clear();
        self.base = 0;
        self.cursor = 0;
        self.decoded_to = 0;
        self.committed.clear();
        self.last_partial.clear();
        self.turn.clear();
        self.turn_overflow = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model that "hears" one word per second of the whole stream: its
    /// words are placed on the frame where they start, whatever the window.
    struct Words {
        words: Vec<&'static str>,
        /// The absolute frame the stream's first sample is on, found by length
        /// of audio seen (the fake counts samples it was given in total).
        seen: usize,
        windows: Vec<usize>,
    }

    impl Recognizer for Words {
        fn recognize(&mut self, window: &[f32]) -> anyhow::Result<Vec<Token>> {
            // The test's audio encodes absolute time: sample i holds i / 1e6.
            let first = (window[0] * 1_000_000.0).round() as usize;
            self.windows.push(window.len());
            self.seen += 1;
            let mut out = Vec::new();
            for (n, w) in self.words.iter().enumerate() {
                let abs_frame = n * 13; // one word each ~1.04 s
                let at = abs_frame * FRAME_SAMPLES;
                if at >= first && at < first + window.len() {
                    out.push(Token {
                        frame: (at - first) / FRAME_SAMPLES,
                        text: format!(" {w}"),
                    });
                }
            }
            Ok(out)
        }
    }

    fn stamped(from: usize, to: usize) -> Vec<f32> {
        (from..to).map(|i| i as f32 / 1_000_000.0).collect()
    }

    #[test]
    fn partials_grow_and_the_final_has_every_word_once() {
        let rec = Words {
            words: vec!["one", "two", "three", "four", "five"],
            seen: 0,
            windows: vec![],
        };
        let mut stt = ChunkedStt::new(rec);
        let total = 6 * 16_000;
        let mut partials = Vec::new();
        let mut at = 0;
        while at < total {
            let next = (at + 3_000).min(total);
            if let Some(p) = stt.push(&stamped(at, next)).unwrap() {
                partials.push(p);
            }
            at = next;
        }
        let last = stt.finish().unwrap();
        assert_eq!(last, "one two three four five");
        assert!(partials.len() >= 3, "{partials:?}");
        for pair in partials.windows(2) {
            assert!(pair[1].starts_with(&pair[0][..pair[0].len().min(3)]));
            assert!(pair[1].len() >= pair[0].len(), "{partials:?}");
        }
        assert!(last.starts_with(partials.last().unwrap().as_str()));
    }

    #[test]
    fn windows_are_about_a_second_of_new_audio_with_half_a_second_of_context() {
        let rec = Words {
            words: vec![],
            seen: 0,
            windows: vec![],
        };
        let mut stt = ChunkedStt::new(rec);
        for at in (0..5 * 16_000).step_by(3_000) {
            stt.push(&stamped(at, (at + 3_000).min(5 * 16_000)))
                .unwrap();
        }
        let sizes = stt.recognizer.windows.clone();
        // The first window has no context; later ones add 6 frames.
        assert!(
            (CHUNK_FRAMES * FRAME_SAMPLES..(CHUNK_FRAMES + 3) * FRAME_SAMPLES).contains(&sizes[0]),
            "{sizes:?}"
        );
        assert!(stt.rtf().is_some());
        assert!(
            sizes.iter().all(
                |s| *s <= (CHUNK_FRAMES + CONTEXT_FRAMES + HOLDBACK_FRAMES + 3) * FRAME_SAMPLES
            ),
            "{sizes:?}"
        );
    }

    #[test]
    fn a_turn_shorter_than_a_chunk_is_decoded_at_the_end_only() {
        let rec = Words {
            words: vec!["hi"],
            seen: 0,
            windows: vec![],
        };
        let mut stt = ChunkedStt::new(rec);
        assert_eq!(stt.push(&stamped(0, 8_000)).unwrap(), None);
        assert_eq!(stt.finish().unwrap(), "hi");
        // The next turn starts clean.
        assert_eq!(stt.finish().unwrap(), "");
    }

    #[test]
    fn reset_drops_the_turn() {
        let rec = Words {
            words: vec!["hi"],
            seen: 0,
            windows: vec![],
        };
        let mut stt = ChunkedStt::new(rec);
        stt.push(&stamped(0, 20_000)).unwrap();
        stt.reset();
        assert_eq!(stt.finish().unwrap(), "");
    }
}
