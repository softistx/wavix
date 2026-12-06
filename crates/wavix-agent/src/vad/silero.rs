//! The Silero VAD (v5) adapter over ONNX Runtime on the CPU.
//!
//! The model takes `[1, 64 + 512]` samples (the last 64 of the previous window
//! as context), a `[2, 1, 128]` recurrent state and the sample rate, and
//! returns the speech probability and the next state.

use std::path::Path;
use std::sync::OnceLock;

use anyhow::Context;
use ort::session::Session;
use ort::value::Tensor;

use super::{FRAME_SAMPLES, Vad};
use crate::audio::MODEL_RATE;

const CONTEXT: usize = 64;
const STATE: usize = 2 * 128;

/// ONNX Runtime allows one environment per process.
fn environment() -> anyhow::Result<&'static ort::environment::Environment> {
    static ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| ort::init().build().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| anyhow::anyhow!("onnx runtime: {e}"))
}

fn ort_err(e: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("onnx runtime: {e}")
}

pub struct SileroVad {
    session: Session,
    state: Vec<f32>,
    context: Vec<f32>,
}

impl SileroVad {
    /// Loads the model file (see `scripts/fetch-models.sh`).
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let session = Session::builder(environment()?)
            .map_err(ort_err)?
            .with_intra_threads(1)
            .map_err(ort_err)?
            .commit_from_file(path)
            .map_err(ort_err)
            .with_context(|| format!("loading the VAD model {}", path.display()))?;
        Ok(Self {
            session,
            state: vec![0.0; STATE],
            context: vec![0.0; CONTEXT],
        })
    }
}

impl Vad for SileroVad {
    fn probability(&mut self, frame: &[f32]) -> anyhow::Result<f32> {
        anyhow::ensure!(
            frame.len() == FRAME_SAMPLES,
            "a window is {FRAME_SAMPLES} samples"
        );
        let mut input = Vec::with_capacity(CONTEXT + FRAME_SAMPLES);
        input.extend_from_slice(&self.context);
        input.extend_from_slice(frame);
        self.context
            .copy_from_slice(&frame[FRAME_SAMPLES - CONTEXT..]);

        let input =
            Tensor::from_array(([1usize, CONTEXT + FRAME_SAMPLES], input)).map_err(ort_err)?;
        let state = Tensor::from_array(([2usize, 1, 128], self.state.clone())).map_err(ort_err)?;
        let rate = Tensor::from_array(([1usize], vec![i64::from(MODEL_RATE)])).map_err(ort_err)?;
        let outputs = self
            .session
            .run(ort::inputs! { "input" => input, "state" => state, "sr" => rate })
            .map_err(ort_err)?;
        let (_, probability) = outputs["output"]
            .try_extract_tensor::<f32>()
            .map_err(ort_err)?;
        let (_, next) = outputs["stateN"]
            .try_extract_tensor::<f32>()
            .map_err(ort_err)?;
        anyhow::ensure!(
            next.len() == STATE,
            "unexpected VAD state size {}",
            next.len()
        );
        self.state.copy_from_slice(next);
        probability
            .first()
            .copied()
            .context("the VAD returned no probability")
    }

    fn reset(&mut self) {
        self.state.fill(0.0);
        self.context.fill(0.0);
    }
}
