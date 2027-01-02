//! Barge-in (architecture 8): the user talking over the agent's voice.
//!
//! Speech over a reply is only a candidate. It becomes a barge-in once it has
//! lasted [`MIN_SPEECH_MS`] and the speech to text has produced a non-empty
//! partial: a cough, a breath or a "mm" never gets one, so the voice goes on.
//! [`Progress`] follows what the reply said and how much of it has been
//! played, so the brain is told what the user actually heard.

use std::sync::Mutex;
use tokio::time::Instant;

/// Speech this long over a reply, with a transcript, is a barge-in.
/// Never below the detector's own turn minimum (300 ms), or a barge-in could
/// cut the voice and leave no turn to answer it.
pub const MIN_SPEECH_MS: u32 = 300;

/// User speech over a reply that is not yet known to be a barge-in.
#[derive(Debug, Default)]
pub struct Candidate {
    speech_ms: u32,
    transcribed: bool,
    confirmed: bool,
}

impl Candidate {
    pub fn new() -> Self {
        Self::default()
    }

    /// The detector's speech so far in this stretch: voiced windows only,
    /// the silence that ends it not counted.
    pub fn observe(&mut self, speech_ms: u32) {
        self.speech_ms = self.speech_ms.max(speech_ms);
    }

    /// The speech to text produced `text` for this turn.
    pub fn partial(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.transcribed = true;
        }
    }

    /// The speech ended as a turn and its final transcript has words: the
    /// user was talking, however short the first partial took.
    pub fn confirm(&mut self) {
        self.confirmed = true;
    }

    pub fn speech_ms(&self) -> u32 {
        self.speech_ms
    }

    /// Long enough and transcribed: the user is really talking.
    pub fn qualifies(&self) -> bool {
        self.confirmed || (self.transcribed && self.speech_ms() >= MIN_SPEECH_MS)
    }
}

/// What one reply has said and how much of it the user has had time to hear.
#[derive(Debug, Default)]
pub struct Progress {
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Said {
    text: String,
    ms: u32,
    /// While the audio is still arriving: how long the whole should be.
    estimate: Option<u32>,
}

#[derive(Debug, Default)]
struct Inner {
    /// Each spoken piece with the length of its audio so far.
    pieces: Vec<Said>,
    /// When the first audio of the reply plays (the pacer's anchor).
    play0: Option<Instant>,
}

impl Progress {
    /// A piece was synthesized: `ms` of audio for `text`.
    pub fn spoken(&self, text: &str, ms: u32) {
        self.add(text, ms, None);
    }

    /// A piece whose audio arrives in parts begins; `estimate` is a guess of
    /// its whole length.
    pub fn begin(&self, text: &str, estimate: u32) {
        self.add(text, 0, Some(estimate));
    }

    /// `ms` more of the piece begun last.
    pub fn grow(&self, ms: u32) {
        if let Some(said) = self.inner.lock().expect("progress lock").pieces.last_mut() {
            said.ms += ms;
        }
    }

    /// All of the piece begun last has arrived.
    pub fn complete(&self) {
        if let Some(said) = self.inner.lock().expect("progress lock").pieces.last_mut() {
            said.estimate = None;
        }
    }

    fn add(&self, text: &str, ms: u32, estimate: Option<u32>) {
        self.inner.lock().expect("progress lock").pieces.push(Said {
            text: text.to_string(),
            ms,
            estimate,
        });
    }

    /// Where playout of the reply stands: its first frame plays at `play0`.
    pub fn anchor(&self, play0: Instant) {
        self.inner.lock().expect("progress lock").play0 = Some(play0);
    }

    /// The reply's audio has begun.
    pub fn started(&self) -> bool {
        self.inner.lock().expect("progress lock").play0.is_some()
    }

    /// Milliseconds of the reply played by `now`, never more than was said.
    pub fn played_ms(&self, now: Instant) -> u32 {
        let inner = self.inner.lock().expect("progress lock");
        played(&inner, now)
    }

    /// What the user heard by `now`: the pieces played in full, and the words
    /// of the piece playing in proportion to how much of it has played.
    pub fn heard_text(&self, now: Instant) -> String {
        let inner = self.inner.lock().expect("progress lock");
        heard(&inner, played(&inner, now))
    }
}

fn played(inner: &Inner, now: Instant) -> u32 {
    let Some(play0) = inner.play0 else { return 0 };
    let total: u32 = inner.pieces.iter().map(|said| said.ms).sum();
    let elapsed = now.saturating_duration_since(play0);
    u32::try_from(elapsed.as_millis()).map_or(total, |ms| ms.min(total))
}

fn heard(inner: &Inner, played_ms: u32) -> String {
    let mut out = String::new();
    let mut at = 0u32;
    for Said { text, ms, estimate } in &inner.pieces {
        let end = at + ms;
        if estimate.is_none() && end <= played_ms {
            push(&mut out, text);
        } else if played_ms > at && *ms > 0 {
            let words: Vec<&str> = text.split_whitespace().collect();
            let whole = estimate.map_or(*ms, |guess| guess.max(*ms));
            let share = f64::from((played_ms - at).min(*ms)) / f64::from(whole);
            let keep = (words.len() as f64 * share).floor() as usize;
            if keep > 0 {
                push(&mut out, &words[..keep].join(" "));
            }
            break;
        } else {
            break;
        }
        at = end;
    }
    out
}

fn push(out: &mut String, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(text);
}

/// Length of `samples` at `rate`, in milliseconds.
pub fn audio_ms(samples: usize, rate: u32) -> u32 {
    if rate == 0 {
        return 0;
    }
    (samples as u64 * 1000 / u64::from(rate)) as u32
}

/// `now` minus `ago`, for the specs.
#[cfg(test)]
fn before(now: Instant, ago: std::time::Duration) -> Instant {
    now - ago
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_candidate_needs_300_ms_and_a_transcript() {
        let mut c = Candidate::new();
        c.observe(250);
        c.partial("hello");
        assert!(!c.qualifies(), "250 ms is a cough");
        c.observe(310);
        assert!(c.qualifies());
        let mut quiet = Candidate::new();
        quiet.observe(900);
        quiet.partial("   ");
        assert!(!quiet.qualifies(), "no words, no barge-in");
    }

    fn progress() -> (Progress, Instant) {
        let p = Progress::default();
        // Three sentences of 1 s each.
        p.spoken("The first sentence is here.", 1000);
        p.spoken("Then comes a second one now.", 1000);
        p.spoken("And a third to end.", 1000);
        let now = Instant::now();
        p.anchor(now);
        (p, now)
    }

    #[test]
    fn heard_text_keeps_the_sentences_played_in_full() {
        let (p, t0) = progress();
        let at = |ms| t0 + Duration::from_millis(ms);
        assert_eq!(p.heard_text(at(0)), "");
        assert_eq!(p.heard_text(at(1000)), "The first sentence is here.");
        assert_eq!(
            p.heard_text(at(2000)),
            "The first sentence is here. Then comes a second one now."
        );
    }

    #[test]
    fn heard_text_cuts_the_sentence_in_progress_at_a_word() {
        let (p, t0) = progress();
        // Half of the second sentence (6 words): 3 words.
        assert_eq!(
            p.heard_text(t0 + Duration::from_millis(1500)),
            "The first sentence is here. Then comes a"
        );
        // 10 % of it is less than one word: dropped.
        assert_eq!(
            p.heard_text(t0 + Duration::from_millis(1100)),
            "The first sentence is here."
        );
        // 10 % into the first sentence: nothing yet.
        assert_eq!(p.heard_text(t0 + Duration::from_millis(100)), "");
    }

    #[test]
    fn played_ms_is_capped_by_what_was_said() {
        let (p, t0) = progress();
        assert_eq!(p.played_ms(t0 + Duration::from_millis(1234)), 1234);
        assert_eq!(p.played_ms(t0 + Duration::from_secs(60)), 3000);
        assert_eq!(p.played_ms(before(t0, Duration::from_millis(5))), 0);
        assert_eq!(Progress::default().played_ms(t0), 0);
        assert!(!Progress::default().started());
        assert!(p.started());
    }

    #[test]
    fn audio_ms_converts_samples() {
        assert_eq!(audio_ms(24_000, 24_000), 1000);
        assert_eq!(audio_ms(1, 0), 0);
    }
}
