//! The Kokoro adapter: Kokoro-82M v1.0 (hexgrad, Apache-2.0) as an int8 ONNX
//! export (onnx-community/Kokoro-82M-v1.0-ONNX), run on ONNX Runtime. The
//! voice is `af_heart`. Phonemes come from a separate `espeak-ng` process
//! (`phonemize`) and are rewritten to Kokoro's alphabet (the one of its
//! `misaki` phonemizer): `eɪ` becomes `A`, `oʊ` becomes `O`, and so on.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use anyhow::Context;
use ort::session::Session;
use ort::value::Tensor;

use super::phonemize::{EspeakCli, Phonemizer};
use super::{Language, TextToSpeech};
use crate::onnx::{environment, ort_err};

/// The files of the voice, in the models folder (`scripts/fetch-models.ts`).
pub const KOKORO_FILES: [&str; 3] = [
    "kokoro-82m-v1.0/model_quantized.onnx",
    "kokoro-82m-v1.0/tokenizer.json",
    "kokoro-82m-v1.0/voices/af_heart.bin",
];

/// Kokoro's output rate.
const SAMPLE_RATE: u32 = 24_000;
/// Most phoneme tokens one call takes (the voice file has a style per length).
const MAX_TOKENS: usize = 510;
/// Width of a style vector.
const STYLE_DIM: usize = 256;

/// The loaded voice.
pub struct Kokoro {
    session: Mutex<Session>,
    phonemizer: Box<dyn Phonemizer>,
    vocab: HashMap<char, i64>,
    /// `styles[n]` is the style for an utterance of `n` tokens.
    styles: Vec<f32>,
    speed: f32,
}

/// Espeak's IPA to Kokoro's symbols, applied in order.
const REWRITES: &[(&str, &str)] = &[
    ("e\u{26a}", "A"),
    ("a\u{26a}", "I"),
    ("\u{254}\u{26a}", "Y"),
    ("a\u{28a}", "W"),
    ("o\u{28a}", "O"),
    ("\u{259}\u{28a}", "Q"),
    ("d\u{292}", "\u{2a4}"),
    ("t\u{283}", "\u{2a7}"),
    ("r", "\u{279}"),
    ("\u{250}", "\u{259}"),
    ("x", "k"),
    ("\u{e7}", "k"),
];

/// Kokoro's alphabet from espeak's IPA, keeping only symbols it knows.
pub(crate) fn to_kokoro(ipa: &str, vocab: &HashMap<char, i64>) -> String {
    let mut s = ipa.to_string();
    for (from, to) in REWRITES {
        s = s.replace(from, to);
    }
    s.chars().filter(|c| vocab.contains_key(c)).collect()
}

impl Kokoro {
    /// Loads the voice from `models_dir` (see [`KOKORO_FILES`]); `espeak` is
    /// the `espeak-ng` program.
    pub fn load(models_dir: &Path, espeak: &str) -> anyhow::Result<Self> {
        let [model, tokenizer, voice] = KOKORO_FILES.map(|f| models_dir.join(f));
        let phonemizer = EspeakCli::new(espeak, "en-us");
        phonemizer.check()?;
        let vocab = parse_vocab(
            &std::fs::read_to_string(&tokenizer)
                .with_context(|| format!("reading {}", tokenizer.display()))?,
        )?;
        let styles = parse_styles(
            &std::fs::read(&voice).with_context(|| format!("reading {}", voice.display()))?,
        )?;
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
        Ok(Self {
            session: Mutex::new(session),
            phonemizer: Box::new(phonemizer),
            vocab,
            styles,
            speed: 1.0,
        })
    }

    fn run(&self, tokens: &[i64]) -> anyhow::Result<Vec<f32>> {
        let n = tokens.len();
        let mut ids = Vec::with_capacity(n + 2);
        ids.push(0);
        ids.extend_from_slice(tokens);
        ids.push(0);
        let style = &self.styles[n * STYLE_DIM..(n + 1) * STYLE_DIM];
        let ids = Tensor::from_array(([1usize, n + 2], ids)).map_err(ort_err)?;
        let style = Tensor::from_array(([1usize, STYLE_DIM], style.to_vec())).map_err(ort_err)?;
        let speed = Tensor::from_array(([1usize], vec![self.speed])).map_err(ort_err)?;
        let mut session = self.session.lock().expect("voice lock");
        let out = session
            .run(ort::inputs! { "input_ids" => ids, "style" => style, "speed" => speed })
            .map_err(ort_err)?;
        let (_, samples) = out["waveform"]
            .try_extract_tensor::<f32>()
            .map_err(ort_err)?;
        Ok(samples.to_vec())
    }
}

/// The vocabulary: `model.vocab` of the tokenizer file, symbol to id.
pub(crate) fn parse_vocab(json: &str) -> anyhow::Result<HashMap<char, i64>> {
    let v: serde_json::Value = serde_json::from_str(json).context("tokenizer.json")?;
    let map = v["model"]["vocab"].as_object().context("model.vocab")?;
    let mut vocab = HashMap::new();
    for (symbol, id) in map {
        let mut chars = symbol.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            vocab.insert(c, id.as_i64().context("vocab id")?);
        }
    }
    anyhow::ensure!(
        vocab.len() > 50,
        "the vocabulary has {} symbols",
        vocab.len()
    );
    Ok(vocab)
}

/// The voice file: little-endian f32, `[rows, 1, 256]`.
pub(crate) fn parse_styles(bytes: &[u8]) -> anyhow::Result<Vec<f32>> {
    anyhow::ensure!(
        !bytes.is_empty() && bytes.len().is_multiple_of(STYLE_DIM * 4),
        "the voice file is {} bytes, not rows of {STYLE_DIM} floats",
        bytes.len()
    );
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}

/// `tokens` in runs of at most `cap`, each cut at the last `space` token that
/// fits when there is one.
fn token_parts(tokens: &[i64], cap: usize, space: Option<i64>) -> Vec<&[i64]> {
    let mut parts = Vec::new();
    let mut rest = tokens;
    while !rest.is_empty() {
        if rest.len() <= cap {
            parts.push(rest);
            break;
        }
        let mut at = cap;
        if let Some(space) = space
            && let Some(i) = rest[..cap].iter().rposition(|&t| t == space)
            && i > 0
        {
            at = i;
        }
        parts.push(&rest[..at]);
        rest = &rest[at..];
        // The space that ended the part is not the next one's start.
        if let Some(space) = space
            && rest.first() == Some(&space)
        {
            rest = &rest[1..];
        }
    }
    parts
}

impl TextToSpeech for Kokoro {
    fn name(&self) -> &'static str {
        "kokoro"
    }

    fn language(&self) -> Language {
        Language::En
    }

    fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let ipa = self.phonemizer.phonemize(text)?;
        let phonemes = to_kokoro(&ipa, &self.vocab);
        let tokens: Vec<i64> = phonemes.chars().map(|c| self.vocab[&c]).collect();
        // The model takes at most MAX_TOKENS at once (and the voice file has
        // a style row per length): a longer piece is spoken in parts, never
        // cut, so every word of the text is said.
        let cap = MAX_TOKENS.min(self.styles.len() / STYLE_DIM - 1);
        let space = self.vocab.get(&' ').copied();
        let mut audio = Vec::new();
        for part in token_parts(&tokens, cap, space) {
            audio.extend(self.run(part)?);
        }
        Ok(audio)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab(symbols: &str) -> HashMap<char, i64> {
        symbols
            .chars()
            .enumerate()
            .map(|(i, c)| (c, i as i64))
            .collect()
    }

    #[test]
    fn a_long_piece_is_spoken_in_parts_with_no_token_lost() {
        let tokens: Vec<i64> = (0..1_300)
            .map(|i| if i % 7 == 6 { 0 } else { 1 + i % 5 })
            .collect();
        let parts = token_parts(&tokens, 510, Some(0));
        assert!(parts.len() >= 3);
        assert!(parts.iter().all(|p| !p.is_empty() && p.len() <= 510));
        let said: usize = parts.iter().map(|p| p.len()).sum();
        // Only the space at each cut is dropped.
        assert!(said + (parts.len() - 1) >= tokens.len() && said <= tokens.len());
        assert!(token_parts(&[1, 2, 3], 510, Some(0)) == vec![&[1i64, 2, 3][..]]);
        assert!(token_parts(&[], 510, Some(0)).is_empty());
    }

    #[test]
    fn espeak_diphthongs_become_kokoro_letters() {
        let v = vocab("AIYWOQ\u{2a4}\u{2a7}\u{279}h\u{259}l \u{2c8}\u{f0}\u{25b}");
        assert_eq!(
            to_kokoro("h\u{259}l\u{2c8}o\u{28a} \u{f0}\u{2c8}\u{25b}r", &v),
            "h\u{259}l\u{2c8}O \u{f0}\u{2c8}\u{25b}\u{279}"
        );
        assert_eq!(to_kokoro("a\u{26a}e\u{26a}", &v), "IA");
    }

    #[test]
    fn symbols_outside_the_vocabulary_are_dropped() {
        let v = vocab("ab ");
        assert_eq!(to_kokoro("a\u{303}b z", &v), "ab ");
    }

    #[test]
    fn the_vocabulary_reads_single_symbols_only() {
        let mut map = serde_json::Map::new();
        for i in 0..60 {
            map.insert(char::from_u32(0x61 + i).unwrap().to_string(), i.into());
        }
        map.insert("ab".into(), 99.into());
        let json = serde_json::json!({"model": {"vocab": map}}).to_string();
        let v = parse_vocab(&json).unwrap();
        assert_eq!(v.len(), 60);
        assert!(parse_vocab("{}").is_err());
    }

    #[test]
    fn the_voice_file_is_rows_of_floats() {
        let mut bytes = Vec::new();
        for i in 0..(STYLE_DIM * 2) {
            bytes.extend((i as f32).to_le_bytes());
        }
        let styles = parse_styles(&bytes).unwrap();
        assert_eq!(styles.len(), STYLE_DIM * 2);
        assert_eq!(styles[STYLE_DIM], STYLE_DIM as f32);
        assert!(parse_styles(&bytes[..10]).is_err());
        assert!(parse_styles(&[]).is_err());
    }
}
