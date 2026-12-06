//! The Parakeet TDT 0.6B v3 adapter (int8 ONNX export, ONNX Runtime on the
//! CPU). Three graphs: a log-mel preprocessor, the FastConformer encoder and
//! the token-and-duration transducer's decoder with its joint network. The
//! decoding loop is the greedy one of NeMo's TDT decoder.
//!
//! The model is shared by every session (one copy in memory); a session holds
//! only its recogniser. Calls queue on one lock, which is what a CPU-bound
//! model would do anyway.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use ort::session::Session;
use ort::value::Tensor;

use super::{Recognizer, Token};
use crate::onnx::{environment, ort_err};

/// The files of the model, in the models folder (`scripts/fetch-models.sh`).
pub const MODEL_FILES: [&str; 4] = [
    "parakeet-tdt-0.6b-v3/nemo128.onnx",
    "parakeet-tdt-0.6b-v3/encoder-model.int8.onnx",
    "parakeet-tdt-0.6b-v3/decoder_joint-model.int8.onnx",
    "parakeet-tdt-0.6b-v3/vocab.txt",
];

/// Features per frame and encoder width of this export.
const ENCODER_DIM: usize = 1024;
const STATE_DIM: usize = 640;
/// Most tokens one encoder frame may emit.
const MAX_TOKENS_PER_FRAME: usize = 10;
/// The longest window one call takes (30 s): the encoder is quadratic.
const MAX_WINDOW: usize = 16_000 * 30;

struct Graphs {
    preprocessor: Session,
    encoder: Session,
    decoder: Session,
}

/// The loaded model.
pub struct Parakeet {
    graphs: Mutex<Graphs>,
    /// Piece text by token id; the last id is the blank.
    vocab: Vec<String>,
    blank: usize,
}

impl Parakeet {
    /// Loads the four files from `models_dir` (see [`MODEL_FILES`]).
    pub fn load(models_dir: &Path) -> anyhow::Result<Arc<Self>> {
        let [pre, enc, dec, vocab] = MODEL_FILES.map(|f| models_dir.join(f));
        let session = |path: &Path, threads: usize| -> anyhow::Result<Session> {
            Session::builder(environment()?)
                .map_err(ort_err)?
                .with_intra_threads(threads)
                .map_err(ort_err)?
                .commit_from_file(path)
                .map_err(ort_err)
                .with_context(|| format!("loading {}", path.display()))
        };
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
        let vocab = parse_vocab(
            &std::fs::read_to_string(&vocab)
                .with_context(|| format!("reading {}", vocab.display()))?,
        )?;
        let blank = vocab.len() - 1;
        Ok(Arc::new(Self {
            graphs: Mutex::new(Graphs {
                preprocessor: session(&pre, 1)?,
                encoder: session(&enc, threads)?,
                decoder: session(&dec, 1)?,
            }),
            vocab,
            blank,
        }))
    }

    fn transcribe(&self, window: &[f32]) -> anyhow::Result<Vec<Token>> {
        anyhow::ensure!(
            window.len() <= MAX_WINDOW,
            "a window of {} samples is too long",
            window.len()
        );
        let mut graphs = self.graphs.lock().expect("model lock");
        let n = window.len();
        let waveform = Tensor::from_array(([1usize, n], window.to_vec())).map_err(ort_err)?;
        let lens = Tensor::from_array(([1usize], vec![n as i64])).map_err(ort_err)?;
        let (features, feature_lens) = {
            let out = graphs
                .preprocessor
                .run(ort::inputs! { "waveforms" => waveform, "waveforms_lens" => lens })
                .map_err(ort_err)?;
            let (shape, data) = out["features"]
                .try_extract_tensor::<f32>()
                .map_err(ort_err)?;
            let (_, lens) = out["features_lens"]
                .try_extract_tensor::<i64>()
                .map_err(ort_err)?;
            (
                (
                    shape.iter().map(|d| *d as usize).collect::<Vec<_>>(),
                    data.to_vec(),
                ),
                lens.to_vec(),
            )
        };
        let (shape, data) = features;
        let signal = Tensor::from_array((shape, data)).map_err(ort_err)?;
        let length = Tensor::from_array(([1usize], feature_lens)).map_err(ort_err)?;
        let (frames, encoded) = {
            let out = graphs
                .encoder
                .run(ort::inputs! { "audio_signal" => signal, "length" => length })
                .map_err(ort_err)?;
            let (shape, data) = out["outputs"]
                .try_extract_tensor::<f32>()
                .map_err(ort_err)?;
            let (_, lens) = out["encoded_lengths"]
                .try_extract_tensor::<i64>()
                .map_err(ort_err)?;
            anyhow::ensure!(shape.len() == 3 && shape[1] as usize == ENCODER_DIM);
            let total = shape[2] as usize;
            let used = (lens[0] as usize).min(total);
            // [1, D, T] row-major: frame t of dimension d is at d * T + t.
            let mut by_frame = vec![0f32; used * ENCODER_DIM];
            for t in 0..used {
                for d in 0..ENCODER_DIM {
                    by_frame[t * ENCODER_DIM + d] = data[d * total + t];
                }
            }
            (used, by_frame)
        };
        self.greedy(&mut graphs.decoder, frames, &encoded)
    }

    /// Greedy TDT decoding: per frame, the joint gives a token and how many
    /// frames to skip; a blank or a skip of zero moves on.
    fn greedy(
        &self,
        decoder: &mut Session,
        frames: usize,
        encoded: &[f32],
    ) -> anyhow::Result<Vec<Token>> {
        let vocab = self.vocab.len();
        let mut state1 = vec![0f32; 2 * STATE_DIM];
        let mut state2 = vec![0f32; 2 * STATE_DIM];
        let mut last = self.blank as i32;
        let mut tokens = Vec::new();
        let mut t = 0;
        while t < frames {
            let mut emitted = 0;
            loop {
                let frame = encoded[t * ENCODER_DIM..(t + 1) * ENCODER_DIM].to_vec();
                let out = decoder
                    .run(ort::inputs! {
                        "encoder_outputs" => Tensor::from_array(([1usize, ENCODER_DIM, 1], frame)).map_err(ort_err)?,
                        "targets" => Tensor::from_array(([1usize, 1], vec![last])).map_err(ort_err)?,
                        "target_length" => Tensor::from_array(([1usize], vec![1i32])).map_err(ort_err)?,
                        "input_states_1" => Tensor::from_array(([2usize, 1, STATE_DIM], state1.clone())).map_err(ort_err)?,
                        "input_states_2" => Tensor::from_array(([2usize, 1, STATE_DIM], state2.clone())).map_err(ort_err)?,
                    })
                    .map_err(ort_err)?;
                let (_, logits) = out["outputs"]
                    .try_extract_tensor::<f32>()
                    .map_err(ort_err)?;
                anyhow::ensure!(logits.len() > vocab, "unexpected joint output size");
                let token = argmax(&logits[..vocab]);
                let skip = argmax(&logits[vocab..]);
                if token != self.blank {
                    let (_, s1) = out["output_states_1"]
                        .try_extract_tensor::<f32>()
                        .map_err(ort_err)?;
                    let (_, s2) = out["output_states_2"]
                        .try_extract_tensor::<f32>()
                        .map_err(ort_err)?;
                    state1.copy_from_slice(s1);
                    state2.copy_from_slice(s2);
                    last = token as i32;
                    emitted += 1;
                    tokens.push(Token {
                        frame: t,
                        text: self.vocab[token].replace('\u{2581}', " "),
                    });
                }
                if skip > 0 {
                    t += skip;
                    break;
                }
                if token == self.blank || emitted >= MAX_TOKENS_PER_FRAME {
                    t += 1;
                    break;
                }
            }
        }
        Ok(tokens)
    }

    /// A recogniser for one session, over this shared model.
    pub fn recognizer(self: &Arc<Self>) -> ParakeetRecognizer {
        ParakeetRecognizer(self.clone())
    }
}

pub struct ParakeetRecognizer(Arc<Parakeet>);

impl Recognizer for ParakeetRecognizer {
    fn name(&self) -> &'static str {
        "parakeet-tdt-0.6b-v3-int8"
    }

    fn recognize(&mut self, window: &[f32]) -> anyhow::Result<Vec<Token>> {
        self.0.transcribe(window)
    }
}

fn argmax(values: &[f32]) -> usize {
    values
        .iter()
        .enumerate()
        .fold((0, f32::NEG_INFINITY), |best, (i, v)| {
            if *v > best.1 { (i, *v) } else { best }
        })
        .0
}

/// `vocab.txt`: one `<piece> <id>` per line, ids from 0, the blank last.
fn parse_vocab(text: &str) -> anyhow::Result<Vec<String>> {
    let mut vocab: Vec<String> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let (piece, id) = line
            .rsplit_once(' ')
            .with_context(|| format!("vocab line {}", n + 1))?;
        let id: usize = id
            .parse()
            .with_context(|| format!("vocab line {}: id", n + 1))?;
        anyhow::ensure!(
            id == vocab.len(),
            "vocab ids are not consecutive at line {}",
            n + 1
        );
        vocab.push(piece.to_string());
    }
    anyhow::ensure!(vocab.len() > 1, "empty vocabulary");
    Ok(vocab)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vocabulary_is_read_by_consecutive_ids() {
        let v = parse_vocab("<unk> 0\n\u{2581}the 1\n<blk> 2\n").unwrap();
        assert_eq!(v, ["<unk>", "\u{2581}the", "<blk>"]);
        assert!(parse_vocab("a 0\nb 2\n").is_err());
        assert!(parse_vocab("").is_err());
    }

    #[test]
    fn argmax_takes_the_first_largest() {
        assert_eq!(argmax(&[0.1, 0.9, 0.9, 0.2]), 1);
    }
}
