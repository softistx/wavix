use super::{FRAME_SAMPLES, Vad};

/// A loudness gate: probability 1 above an RMS level, 0 below. It stands in
/// for the model in tests and when no model file is installed; it hears a
/// tone as speech, which Silero does not.
#[derive(Clone, Copy, Debug)]
pub struct RmsVad {
    pub level: f32,
}

impl Default for RmsVad {
    fn default() -> Self {
        Self { level: 0.05 }
    }
}

impl Vad for RmsVad {
    fn probability(&mut self, frame: &[f32]) -> anyhow::Result<f32> {
        anyhow::ensure!(
            frame.len() == FRAME_SAMPLES,
            "a window is {FRAME_SAMPLES} samples"
        );
        let power = frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32;
        Ok(if power.sqrt() >= self.level { 1.0 } else { 0.0 })
    }

    fn reset(&mut self) {}
}
