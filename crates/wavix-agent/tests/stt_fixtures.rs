//! Speech to text on fixture clips (`fixtures/README.md`): synthetic English
//! and French speech. The chunked driver is always checked with a fake
//! recognizer; Parakeet runs when `scripts/fetch-models.ts` has fetched it,
//! and says so when it did not.

use wavix_agent::stt::{ChunkedStt, FRAME_SAMPLES, Recognizer, SpeechToText, Token, wer};
use wavix_agent::testing::read_wav;

fn clip(wav: &[u8]) -> Vec<f32> {
    let (rate, pcm) = read_wav(wav).expect("fixture");
    assert_eq!(rate, 16_000);
    pcm
}

/// Hears one word per second of audio, whatever the window.
struct Seconds;

impl Recognizer for Seconds {
    fn recognize(&mut self, window: &[f32]) -> anyhow::Result<Vec<Token>> {
        // The test audio carries its own clock: sample i holds i / 1e6.
        let first = (window[0] * 1_000_000.0).round() as usize;
        let start = first.div_ceil(16_000);
        let end = (first + window.len()) / 16_000 + 1;
        Ok((start..end)
            .map(|s| Token {
                frame: (s * 16_000).saturating_sub(first) / FRAME_SAMPLES,
                text: format!(" w{s}"),
            })
            .filter(|t| t.frame * FRAME_SAMPLES < window.len())
            .collect())
    }
}

#[test]
fn a_fake_recognizer_streams_partials_and_one_final_over_a_fixture_length_clip() {
    let (_, en) = read_wav(include_bytes!("../fixtures/stt/en.wav")).unwrap();
    let total = en.len();
    let audio: Vec<f32> = (0..total).map(|i| i as f32 / 1_000_000.0).collect();
    let mut stt = ChunkedStt::new(Seconds);
    let mut partials = 0;
    for chunk in audio.chunks(1_600) {
        partials += usize::from(stt.push(chunk).unwrap().is_some());
    }
    let last = stt.finish().unwrap();
    let seconds = total / 16_000 + 1;
    assert!(partials >= 3, "{partials}");
    assert_eq!(last.split_whitespace().count(), seconds, "{last}");
    assert_eq!(last.split_whitespace().next(), Some("w0"));
}

#[cfg(feature = "parakeet")]
mod parakeet {
    use super::*;
    use wavix_agent::stt::Parakeet;

    const EN: &[u8] = include_bytes!("../fixtures/stt/en.wav");
    const FR: &[u8] = include_bytes!("../fixtures/stt/fr.wav");

    fn model() -> Option<std::sync::Arc<Parakeet>> {
        let dir = std::env::var_os("WAVIX_MODELS_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models")
            });
        if !wavix_agent::stt::MODEL_FILES
            .iter()
            .all(|f| dir.join(f).exists())
        {
            eprintln!(
                "SKIPPED: the Parakeet files are absent from {}; run scripts/fetch-models.ts to run the speech-to-text specs",
                dir.display()
            );
            return None;
        }
        Some(Parakeet::load(&dir).expect("model loads"))
    }

    /// Streams `pcm` as the network would (uneven pushes) and returns the
    /// partials and the final text.
    fn stream(model: &std::sync::Arc<Parakeet>, pcm: &[f32]) -> (Vec<String>, String) {
        let mut stt = ChunkedStt::new(model.recognizer());
        let mut partials = Vec::new();
        for chunk in pcm.chunks(1_333) {
            if let Some(p) = stt.push(chunk).expect("push") {
                partials.push(p);
            }
        }
        (partials, stt.finish().expect("finish"))
    }

    fn check(name: &str, wav: &[u8], reference: &str, bound: f64) {
        let Some(model) = model() else { return };
        let pcm = clip(wav);
        let (partials, text) = stream(&model, &pcm);
        let score = wer(reference, &text);
        // The same clip decoded as one window, for comparison.
        let mut whole = ChunkedStt::new(model.recognizer());
        whole.push(&pcm).expect("push");
        let one_shot = whole.finish().expect("finish");
        eprintln!(
            "{name}: wer {score:.3} streamed, {:.3} one window\n  streamed: {text}\n  one window: {one_shot}",
            wer(reference, &one_shot)
        );
        // Partials are stitched from short windows and may be rough (a cut
        // word, a doubled one); the final is one pass over the turn. Measured
        // 0.000 on both clips for the final; the bound leaves room for model
        // and runtime changes. The partial bound is loose on purpose.
        assert!(partials.len() >= 2, "{name}: partials {partials:?}");
        let rough = wer(reference, partials.last().unwrap());
        eprintln!(
            "{name}: last partial wer {rough:.3}: {}",
            partials.last().unwrap()
        );
        assert!(rough <= 0.7, "{name}: last partial wer {rough:.3}");
        assert!(score <= bound, "{name}: wer {score:.3} > {bound}: {text}");
    }

    #[test]
    fn parakeet_transcribes_the_english_clip() {
        check(
            "en",
            EN,
            include_str!("../fixtures/stt/en.txt").trim(),
            0.10,
        );
    }

    #[test]
    fn parakeet_transcribes_the_french_clip() {
        check(
            "fr",
            FR,
            include_str!("../fixtures/stt/fr.txt").trim(),
            0.10,
        );
    }
}
