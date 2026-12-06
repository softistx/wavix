//! The detectors on fixture audio: generated tone and noise, and the
//! synthetic speech clip (`fixtures/README.md`). The loudness gate always
//! runs; the Silero model runs when `scripts/fetch-models.sh` has fetched it,
//! and says so when it did not.

use wavix_agent::testing::{noise, read_wav, resample_linear, tone};
use wavix_agent::vad::{Listener, RmsVad, TurnRules, Vad, VadEvent};

const SPEECH: &[u8] = include_bytes!("../fixtures/speech-synthetic.wav");

fn speech_16k() -> Vec<f32> {
    let (rate, pcm) = read_wav(SPEECH).expect("fixture");
    assert_eq!(rate, 16_000);
    pcm
}

fn edges(vad: Box<dyn Vad>, pcm: &[f32]) -> Vec<VadEvent> {
    let mut listener = Listener::new(vad, TurnRules::default());
    let mut all = Vec::new();
    // Uneven pushes, as the network delivers them.
    for chunk in pcm.chunks(1_333) {
        all.extend(listener.push(chunk).expect("vad"));
    }
    all
}

fn turns(events: &[VadEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, VadEvent::SpeechEnd { turn: true, .. }))
        .count()
}

#[test]
fn the_loudness_gate_hears_the_speech_clip_as_two_turns() {
    let events = edges(Box::new(RmsVad::default()), &speech_16k());
    assert_eq!(turns(&events), 2, "{events:?}");
}

#[test]
fn the_loudness_gate_ignores_quiet_noise_and_hears_a_tone() {
    assert!(edges(Box::new(RmsVad::default()), &noise(3, 0.004, 16_000 * 3)).is_empty());
    let events = edges(Box::new(RmsVad::default()), &tone(16_000, 440.0, 0.4, 1.0));
    assert!(
        matches!(events.first(), Some(VadEvent::SpeechStart)),
        "{events:?}"
    );
}

#[cfg(feature = "silero")]
mod silero {
    use super::*;
    use wavix_agent::vad::SileroVad;

    fn model() -> Option<Box<dyn Vad>> {
        let dir = std::env::var_os("WAVIX_MODELS_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models")
            });
        let path = dir.join("silero_vad.onnx");
        if !path.exists() {
            eprintln!(
                "SKIPPED: {} is absent; run scripts/fetch-models.sh to run the Silero specs",
                path.display()
            );
            return None;
        }
        Some(Box::new(SileroVad::load(&path).expect("model loads")))
    }

    #[test]
    fn silero_finds_the_two_phrases_of_the_synthetic_clip() {
        let Some(vad) = model() else { return };
        let events = edges(vad, &speech_16k());
        assert_eq!(turns(&events), 2, "{events:?}");
        // The first phrase starts after 0.6 s of silence and ends before 2.5 s.
        let VadEvent::SpeechEnd { speech_ms, .. } = events[1] else {
            panic!("{events:?}")
        };
        assert!((800..=1_800).contains(&speech_ms), "{speech_ms}");
    }

    #[test]
    fn silero_ignores_silence_and_noise() {
        let Some(vad) = model() else { return };
        assert!(edges(vad, &noise(5, 0.01, 16_000 * 3)).is_empty());
        let Some(vad) = model() else { return };
        assert!(edges(vad, &vec![0.0; 16_000 * 2]).is_empty());
    }

    #[test]
    fn silero_does_not_call_a_pure_tone_speech() {
        let Some(vad) = model() else { return };
        assert!(edges(vad, &tone(16_000, 1_000.0, 0.4, 2.0)).is_empty());
    }

    #[test]
    fn silero_reads_the_clip_after_a_48k_round_trip_too() {
        let Some(vad) = model() else { return };
        // Through the agent's own path: 48 kHz, Opus, decode, 16 kHz.
        let up = resample_linear(&speech_16k(), 16_000, 48_000);
        let objects = wavix_agent::testing::encode_object_stream(&up, 0);
        let mut pipeline = wavix_agent::audio::Pipeline::new().unwrap();
        let mut pcm = Vec::new();
        for o in &objects {
            pipeline.push_object(o, &mut pcm).unwrap();
        }
        assert_eq!(turns(&edges(vad, &pcm)), 2);
    }
}
