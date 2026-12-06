//! The real voices (Piper French, Kokoro English): each sentence is
//! synthesized, resampled to 16 kHz and read back by Parakeet; the word error
//! rate bounds how intelligible the voice is. Runs when
//! `scripts/fetch-models.ts` has fetched the models and `espeak-ng` is
//! installed; says so and skips otherwise.

#![cfg(all(feature = "parakeet", feature = "piper", feature = "kokoro"))]

use std::path::PathBuf;
use std::time::Instant;

use wavix_agent::stt::{ChunkedStt, MODEL_FILES, Parakeet, SpeechToText, wer};
use wavix_agent::testing::resample_linear;
use wavix_agent::tts::{KOKORO_FILES, Kokoro, PIPER_FILES, Piper, TextToSpeech};

fn models_dir() -> PathBuf {
    std::env::var_os("WAVIX_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models"))
}

fn espeak() -> bool {
    std::process::Command::new("espeak-ng")
        .arg("--version")
        .output()
        .is_ok()
}

fn available(files: &[&str]) -> Option<PathBuf> {
    let dir = models_dir();
    if !files.iter().all(|f| dir.join(f).exists())
        || !MODEL_FILES.iter().all(|f| dir.join(f).exists())
    {
        eprintln!(
            "SKIPPED: model files are absent from {}; run scripts/fetch-models.ts",
            dir.display()
        );
        return None;
    }
    if !espeak() {
        eprintln!("SKIPPED: espeak-ng is not installed");
        return None;
    }
    Some(dir)
}

fn read_back(dir: &std::path::Path, voice: &dyn TextToSpeech, text: &str) -> (String, f64, f64) {
    let started = Instant::now();
    let pcm = voice.synthesize(text).expect("synthesis");
    let compute = started.elapsed().as_secs_f64();
    let seconds = pcm.len() as f64 / f64::from(voice.sample_rate());
    assert!(seconds > 0.5, "{} gave {seconds:.2} s", voice.name());
    let pcm16 = resample_linear(&pcm, voice.sample_rate(), 16_000);
    let parakeet = Parakeet::load(dir).expect("parakeet");
    let mut stt = ChunkedStt::new(parakeet.recognizer());
    stt.push(&pcm16).expect("push");
    (stt.finish().expect("finish"), seconds, compute)
}

fn check(files: &[&str], load: impl Fn(&std::path::Path) -> Box<dyn TextToSpeech>, text: &str) {
    let Some(dir) = available(files) else { return };
    let voice = load(&dir);
    let (heard, seconds, compute) = read_back(&dir, voice.as_ref(), text);
    let score = wer(text, &heard);
    eprintln!(
        "{}: {seconds:.1} s of speech in {compute:.2} s (rtf {:.2}), wer {score:.3}\n  said: {text}\n  heard: {heard}",
        voice.name(),
        compute / seconds
    );
    assert!(score <= 0.2, "{}: wer {score:.3}: {heard}", voice.name());
}

#[test]
fn piper_speaks_intelligible_french() {
    check(
        &PIPER_FILES,
        |d| Box::new(Piper::load(d, "espeak-ng").expect("piper")),
        "Bonjour, je suis votre assistant. Comment puis-je vous aider aujourd'hui ?",
    );
}

#[test]
fn kokoro_speaks_intelligible_english() {
    check(
        &KOKORO_FILES,
        |d| Box::new(Kokoro::load(d, "espeak-ng").expect("kokoro")),
        "Hello, I am your assistant. How can I help you today?",
    );
}
