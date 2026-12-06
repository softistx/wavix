//! The Piper adapter: a VITS voice exported to ONNX (rhasspy/piper-voices),
//! run on ONNX Runtime. Piper's own runtime (MIT; its phonemizer is the GPL
//! part, which we do not link) is replaced by the code below and a separate
//! `espeak-ng` process (`phonemize`).
//!
//! Voice: `fr_FR-siwis-medium`, trained on the SIWIS French speech dataset
//! (University of Edinburgh, CC BY 4.0). Attribution is in
//! `crates/wavix-agent/fixtures/README.md`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use anyhow::Context;
use ort::session::Session;
use ort::value::Tensor;

use super::phonemize::{EspeakCli, Phonemizer};
use super::{Language, TextToSpeech};
use crate::onnx::{environment, ort_err};

/// The files of the voice, in the models folder (`scripts/fetch-models.sh`).
pub const PIPER_FILES: [&str; 2] = [
    "piper/fr_FR-siwis-medium.onnx",
    "piper/fr_FR-siwis-medium.onnx.json",
];

/// The loaded voice.
pub struct Piper {
    session: Mutex<Session>,
    phonemizer: Box<dyn Phonemizer>,
    config: VoiceConfig,
    has_speaker_input: bool,
}

/// What the voice's JSON says that the adapter uses.
#[derive(Debug)]
pub(crate) struct VoiceConfig {
    pub sample_rate: u32,
    pub noise_scale: f32,
    pub length_scale: f32,
    pub noise_w: f32,
    pub ids: HashMap<char, Vec<i64>>,
}

const BOS: char = '^';
const EOS: char = '$';
const PAD: char = '_';

impl VoiceConfig {
    pub(crate) fn parse(json: &str) -> anyhow::Result<Self> {
        let v: serde_json::Value = serde_json::from_str(json).context("voice config")?;
        let sample_rate = v["audio"]["sample_rate"]
            .as_u64()
            .context("audio.sample_rate")? as u32;
        let scale =
            |name: &str, default: f32| v["inference"][name].as_f64().map_or(default, |x| x as f32);
        let map = v["phoneme_id_map"].as_object().context("phoneme_id_map")?;
        let mut ids = HashMap::new();
        for (symbol, list) in map {
            let mut chars = symbol.chars();
            // Multi-character keys (`aɪ`) are digraphs the phonemizer emits
            // as two code points; per code point they are covered already.
            let (Some(c), None) = (chars.next(), chars.next()) else {
                continue;
            };
            let list = list
                .as_array()
                .context("phoneme_id_map entry")?
                .iter()
                .map(|n| n.as_i64().context("phoneme id"))
                .collect::<anyhow::Result<Vec<_>>>()?;
            ids.insert(c, list);
        }
        for needed in [BOS, EOS, PAD] {
            anyhow::ensure!(ids.contains_key(&needed), "phoneme_id_map lacks {needed:?}");
        }
        Ok(Self {
            sample_rate,
            noise_scale: scale("noise_scale", 0.667),
            length_scale: scale("length_scale", 1.0),
            noise_w: scale("noise_w", 0.8),
            ids,
        })
    }

    /// The model's input ids for IPA `phonemes`: BOS, then each phoneme
    /// followed by a pad, then EOS. A symbol the voice does not know is
    /// skipped, as Piper does.
    pub(crate) fn ids(&self, phonemes: &str) -> Vec<i64> {
        let mut out = self.ids[&BOS].clone();
        out.extend(&self.ids[&PAD]);
        for c in phonemes.chars() {
            if let Some(list) = self.ids.get(&c) {
                out.extend(list);
                out.extend(&self.ids[&PAD]);
            }
        }
        out.extend(&self.ids[&EOS]);
        out
    }
}

impl Piper {
    /// Loads the voice from `models_dir` (see [`PIPER_FILES`]); `espeak` is
    /// the `espeak-ng` program.
    pub fn load(models_dir: &Path, espeak: &str) -> anyhow::Result<Self> {
        let [model, config] = PIPER_FILES.map(|f| models_dir.join(f));
        let json = std::fs::read_to_string(&config)
            .with_context(|| format!("reading {}", config.display()))?;
        let voice: serde_json::Value = serde_json::from_str(&json)?;
        let espeak_voice = voice["espeak"]["voice"]
            .as_str()
            .unwrap_or("fr")
            .to_string();
        let phonemizer = EspeakCli::new(espeak, espeak_voice);
        phonemizer.check()?;
        let config = VoiceConfig::parse(&json)?;
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
        let session = Session::builder(environment()?)
            .map_err(ort_err)?
            .with_intra_threads(threads)
            .map_err(ort_err)?
            // On macOS the default picks the CoreML provider, which crashes
            // on the voices' convolutions once the output is long enough.
            .with_auto_device(ort::session::builder::AutoDevicePolicy::PreferCPU)
            .map_err(ort_err)?
            .commit_from_file(&model)
            .map_err(ort_err)
            .with_context(|| format!("loading {}", model.display()))?;
        let has_speaker_input = session.inputs().iter().any(|i| i.name() == "sid");
        Ok(Self {
            session: Mutex::new(session),
            phonemizer: Box::new(phonemizer),
            config,
            has_speaker_input,
        })
    }

    fn run(&self, ids: Vec<i64>) -> anyhow::Result<Vec<f32>> {
        let n = ids.len();
        let input = Tensor::from_array(([1usize, n], ids)).map_err(ort_err)?;
        let lengths = Tensor::from_array(([1usize], vec![n as i64])).map_err(ort_err)?;
        let scales = Tensor::from_array((
            [3usize],
            vec![
                self.config.noise_scale,
                self.config.length_scale,
                self.config.noise_w,
            ],
        ))
        .map_err(ort_err)?;
        let mut session = self.session.lock().expect("voice lock");
        let out = if self.has_speaker_input {
            let sid = Tensor::from_array(([1usize], vec![0i64])).map_err(ort_err)?;
            session.run(ort::inputs! {
                "input" => input, "input_lengths" => lengths, "scales" => scales, "sid" => sid
            })
        } else {
            session.run(ort::inputs! {
                "input" => input, "input_lengths" => lengths, "scales" => scales
            })
        }
        .map_err(ort_err)?;
        let (_, samples) = out[0].try_extract_tensor::<f32>().map_err(ort_err)?;
        Ok(samples.to_vec())
    }
}

impl TextToSpeech for Piper {
    fn name(&self) -> &'static str {
        "piper"
    }

    fn language(&self) -> Language {
        Language::Fr
    }

    fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let phonemes = self.phonemizer.phonemize(text)?;
        if phonemes.is_empty() {
            return Ok(Vec::new());
        }
        self.run(self.config.ids(&phonemes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"{
        "audio": {"sample_rate": 22050},
        "inference": {"noise_scale": 0.5, "length_scale": 1.0, "noise_w": 0.333},
        "phoneme_id_map": {"_": [0], "^": [1], "$": [2], " ": [3], "a": [14], "b": [15], "aɪ": [99], ",": [5]}
    }"#;

    #[test]
    fn the_voice_config_gives_rate_scales_and_ids() {
        let c = VoiceConfig::parse(CONFIG).unwrap();
        assert_eq!(c.sample_rate, 22_050);
        assert_eq!(
            (c.noise_scale, c.length_scale, c.noise_w),
            (0.5, 1.0, 0.333)
        );
        assert_eq!(c.ids.len(), 7, "the digraph key is left out");
    }

    #[test]
    fn ids_are_bos_pad_then_each_phoneme_and_a_pad_then_eos() {
        let c = VoiceConfig::parse(CONFIG).unwrap();
        assert_eq!(c.ids("ab,"), [1, 0, 14, 0, 15, 0, 5, 0, 2]);
    }

    #[test]
    fn unknown_phonemes_are_skipped() {
        let c = VoiceConfig::parse(CONFIG).unwrap();
        assert_eq!(c.ids("aÿb"), [1, 0, 14, 0, 15, 0, 2]);
        assert_eq!(c.ids(""), [1, 0, 2]);
    }

    #[test]
    fn a_config_without_the_marks_is_refused() {
        let bad = r#"{"audio":{"sample_rate":1},"phoneme_id_map":{"a":[1]}}"#;
        assert!(VoiceConfig::parse(bad).is_err());
    }
}
