//! From the user's Opus objects to 16 kHz mono PCM for the voice activity
//! detector: header, decode, gap filling and resampling.

use opus_pure::OpusDecoder;
use wavix_proto::{HEADER_LEN, ObjectHeader, SAMPLE_RATE};

/// The rate the speech models take.
pub const MODEL_RATE: u32 = 16_000;
/// Opus is carried at 48 kHz: three input samples per model sample.
const RATIO: usize = (SAMPLE_RATE / MODEL_RATE) as usize;
/// The longest Opus frame is 120 ms.
const MAX_FRAME: usize = (SAMPLE_RATE as usize) * 120 / 1000;
/// The largest packet Opus defines.
const MAX_PACKET: usize = 1275;
/// A timestamp this far ahead of the expected one (10 ms) is a real gap (DTX,
/// loss, a muted mic); anything smaller is jitter.
const GAP_TOLERANCE: i64 = 480;
/// A frame this far behind (120 ms) is late beyond use and dropped. Smaller
/// lags are kept: the clock-driven idle fill can run slightly ahead of a
/// sender that resumes.
const STALE_AFTER: i64 = SAMPLE_RATE as i64 * 120 / 1000;
/// Gaps longer than this (30 s) are cut: the VAD has long since ended its turn.
const MAX_GAP: i64 = SAMPLE_RATE as i64 * 30;
/// After this many stale frames in a row (500 ms) the sender's clock is taken
/// to have restarted (a rejoin, a new sender) and the stream is re-based on it
/// instead of dropping everything for ever.
const RESYNC_AFTER_STALE: u32 = 25;
/// Slack added to the wall-clock bound of a gap (200 ms of jitter).
const WALL_SLACK: usize = SAMPLE_RATE as usize / 5;

/// Why an object could not be turned into audio.
#[derive(Debug, PartialEq, Eq)]
pub enum AudioError {
    /// Shorter than the header, empty payload or longer than Opus allows.
    Malformed,
    /// An older frame than one already played (reordered or repeated).
    Stale,
    /// The Opus payload did not decode.
    Decode,
}

/// A streaming low-pass FIR decimator, 48 kHz to 16 kHz.
pub struct Resampler {
    taps: Vec<f32>,
    history: Vec<f32>,
    phase: usize,
}

impl Default for Resampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Resampler {
    pub fn new() -> Self {
        const TAPS: usize = 63;
        // Cut-off 7.2 kHz of the 48 kHz stream, Hamming window, unit DC gain.
        let cutoff = 7_200.0 / SAMPLE_RATE as f64;
        let mid = (TAPS - 1) as f64 / 2.0;
        let pi = std::f64::consts::PI;
        let mut taps: Vec<f64> = (0..TAPS)
            .map(|i| {
                let x = i as f64 - mid;
                let sinc = if x == 0.0 {
                    2.0 * cutoff
                } else {
                    (2.0 * pi * cutoff * x).sin() / (pi * x)
                };
                let window = 0.54 - 0.46 * (2.0 * pi * i as f64 / (TAPS - 1) as f64).cos();
                sinc * window
            })
            .collect();
        let sum: f64 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= sum);
        Self {
            taps: taps.iter().map(|&t| t as f32).collect(),
            history: vec![0.0; TAPS - 1],
            phase: 0,
        }
    }

    /// Appends the 16 kHz samples of `input` (48 kHz) to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let lead = self.history.len();
        let mut buffer = Vec::with_capacity(lead + input.len());
        buffer.extend_from_slice(&self.history);
        buffer.extend_from_slice(input);
        for i in 0..input.len() {
            if (self.phase + i).is_multiple_of(RATIO) {
                let at = lead + i;
                let y: f32 = self
                    .taps
                    .iter()
                    .enumerate()
                    .map(|(k, t)| t * buffer[at - k])
                    .sum();
                out.push(y);
            }
        }
        self.phase = (self.phase + input.len()) % RATIO;
        self.history.copy_from_slice(&buffer[buffer.len() - lead..]);
    }
}

/// Decodes the objects of one user's `audio` track into 16 kHz PCM, keeping the
/// stream continuous: a gap in the timestamps (the sender's DTX, a loss, a
/// muted microphone) becomes silence, so the detector sees time pass.
pub struct Pipeline {
    decoder: OpusDecoder,
    resampler: Resampler,
    /// The 48 kHz timestamp the next frame should carry.
    expected: Option<u32>,
    /// Consecutive frames refused as stale.
    stale_run: u32,
    scratch: Vec<f32>,
}

impl Pipeline {
    pub fn new() -> anyhow::Result<Self> {
        let decoder = OpusDecoder::new(SAMPLE_RATE as i32, 1)
            .map_err(|e| anyhow::anyhow!("opus decoder: {e}"))?;
        Ok(Self {
            decoder,
            resampler: Resampler::new(),
            expected: None,
            stale_run: 0,
            scratch: vec![0.0; MAX_FRAME],
        })
    }

    /// Decodes one object (header and Opus payload) and appends its 16 kHz
    /// samples, after the silence of any gap before it, to `out`.
    pub fn push_object(&mut self, object: &[u8], out: &mut Vec<f32>) -> Result<(), AudioError> {
        self.push_bounded(object, out, MAX_GAP as usize)
    }

    /// Like [`push_object`](Self::push_object), but a gap is filled with at
    /// most `elapsed` samples (48 kHz) of silence plus a little slack: the
    /// time that really passed since the last frame. A timestamp that jumps
    /// further than that is not silence, the sender's clock moved, so the
    /// stream is re-based on it without feeding the detector the difference.
    pub fn push_bounded(
        &mut self,
        object: &[u8],
        out: &mut Vec<f32>,
        elapsed: usize,
    ) -> Result<(), AudioError> {
        if object.len() <= HEADER_LEN || object.len() - HEADER_LEN > MAX_PACKET {
            return Err(AudioError::Malformed);
        }
        let (header, payload) = ObjectHeader::decode(object).map_err(|_| AudioError::Malformed)?;
        if let Some(expected) = self.expected {
            let delta = i64::from(header.timestamp.wrapping_sub(expected) as i32);
            if delta < -STALE_AFTER {
                self.stale_run += 1;
                if self.stale_run < RESYNC_AFTER_STALE {
                    return Err(AudioError::Stale);
                }
                // The sender's clock restarted: start over on this frame.
                self.expected = None;
            } else if delta > GAP_TOLERANCE {
                let bound = elapsed.saturating_add(WALL_SLACK).min(MAX_GAP as usize);
                if delta as usize > bound {
                    // Not a silence that could have happened: a jump.
                    self.expected = None;
                } else {
                    self.silence(delta as usize, out);
                }
            }
        }
        let decoded = self
            .decoder
            .decode(payload, MAX_FRAME, &mut self.scratch)
            .map_err(|_| AudioError::Decode)?;
        self.resampler.process(&self.scratch[..decoded], out);
        self.expected = Some(header.timestamp.wrapping_add(decoded as u32));
        self.stale_run = 0;
        Ok(())
    }

    /// Appends `samples` (at 48 kHz) of silence, as if the sender had sent it.
    pub fn silence(&mut self, samples: usize, out: &mut Vec<f32>) {
        let zeros = vec![0.0f32; samples];
        self.resampler.process(&zeros, out);
        if let Some(expected) = self.expected.as_mut() {
            *expected = expected.wrapping_add(samples as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{encode_object_stream, rms, tone};

    #[test]
    fn resampling_keeps_a_voice_band_tone_and_removes_a_high_one() {
        let mut keep = Vec::new();
        Resampler::new().process(&tone(48_000, 1_000.0, 0.5, 0.5), &mut keep);
        let mut cut = Vec::new();
        Resampler::new().process(&tone(48_000, 12_000.0, 0.5, 0.5), &mut cut);
        assert_eq!(keep.len(), 8_000);
        // Skip the filter's start-up; a 0.5 amplitude sine has RMS 0.354.
        assert!(
            (rms(&keep[400..]) - 0.354).abs() < 0.02,
            "{}",
            rms(&keep[400..])
        );
        assert!(rms(&cut[400..]) < 0.02, "{}", rms(&cut[400..]));
    }

    #[test]
    fn resampling_in_pieces_equals_resampling_at_once() {
        let input = tone(48_000, 440.0, 0.4, 0.3);
        let mut whole = Vec::new();
        Resampler::new().process(&input, &mut whole);
        let mut pieces = Vec::new();
        let mut r = Resampler::new();
        for chunk in input.chunks(961) {
            r.process(chunk, &mut pieces);
        }
        assert_eq!(whole.len(), pieces.len());
        for (a, b) in whole.iter().zip(&pieces) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn opus_objects_decode_to_the_same_tone_at_16_khz() {
        let pcm = tone(48_000, 800.0, 0.5, 1.0);
        let objects = encode_object_stream(&pcm, 0);
        let mut pipeline = Pipeline::new().unwrap();
        let mut out = Vec::new();
        for o in &objects {
            pipeline.push_object(o, &mut out).unwrap();
        }
        assert!(out.len() >= 15_000, "{}", out.len());
        assert!((rms(&out[4_000..12_000]) - 0.354).abs() < 0.05);
    }

    #[test]
    fn a_gap_in_timestamps_becomes_silence() {
        let pcm = tone(48_000, 800.0, 0.5, 0.2);
        let first = encode_object_stream(&pcm, 0);
        // The same audio again, one second after the first ended (the sender's DTX).
        let later = encode_object_stream(&pcm, 9_600 + 48_000);
        let mut pipeline = Pipeline::new().unwrap();
        let mut out = Vec::new();
        for o in first.iter().chain(&later) {
            pipeline.push_object(o, &mut out).unwrap();
        }
        // 0.2 s + 1 s of silence + 0.2 s, at 16 kHz.
        assert!((out.len() as i64 - 22_400).abs() < 400, "{}", out.len());
        assert!(rms(&out[4_000..14_000]) < 0.02);
    }

    #[test]
    fn short_stale_and_garbage_objects_are_refused() {
        let mut p = Pipeline::new().unwrap();
        let mut out = Vec::new();
        assert_eq!(p.push_object(&[0; 4], &mut out), Err(AudioError::Malformed));
        assert_eq!(p.push_object(&[0; 8], &mut out), Err(AudioError::Malformed));
        let objects = encode_object_stream(&tone(48_000, 500.0, 0.3, 0.4), 100_000);
        p.push_object(&objects[10], &mut out).unwrap();
        assert_eq!(p.push_object(&objects[0], &mut out), Err(AudioError::Stale));
        // A frame only a little behind is kept.
        p.push_object(&objects[9], &mut out).unwrap();
    }

    #[test]
    fn a_rejoining_sender_whose_clock_restarted_is_heard_again() {
        let mut p = Pipeline::new().unwrap();
        let mut out = Vec::new();
        for o in &encode_object_stream(&tone(48_000, 500.0, 0.3, 2.0), 1_000_000) {
            p.push_object(o, &mut out).unwrap();
        }
        // The same user comes back with a clock that restarts near zero.
        let again = encode_object_stream(&tone(48_000, 500.0, 0.3, 1.0), 0);
        let mut refused = 0;
        let before = out.len();
        for o in &again {
            if p.push_object(o, &mut out).is_err() {
                refused += 1;
            }
        }
        assert!(refused < 30, "{refused} frames lost before the resync");
        assert!(out.len() - before > 7_000, "{}", out.len() - before);
    }

    #[test]
    fn a_timestamp_jump_is_not_filled_with_silence_the_clock_did_not_see() {
        let mut p = Pipeline::new().unwrap();
        let mut out = Vec::new();
        let first = encode_object_stream(&tone(48_000, 500.0, 0.3, 0.1), 0);
        for o in &first {
            p.push_bounded(o, &mut out, 0).unwrap();
        }
        // 20 s ahead, 20 ms after the last frame in real time.
        let jumped = encode_object_stream(&tone(48_000, 500.0, 0.3, 0.1), 48_000 * 20);
        let before = out.len();
        for o in &jumped {
            p.push_bounded(o, &mut out, 960).unwrap();
        }
        assert!(out.len() - before < 3_000, "{}", out.len() - before);
    }

    #[test]
    fn a_real_pause_within_the_elapsed_time_is_still_silence() {
        let mut p = Pipeline::new().unwrap();
        let mut out = Vec::new();
        for o in &encode_object_stream(&tone(48_000, 500.0, 0.3, 0.2), 0) {
            p.push_bounded(o, &mut out, 0).unwrap();
        }
        let later = encode_object_stream(&tone(48_000, 500.0, 0.3, 0.2), 9_600 + 48_000);
        for o in &later {
            p.push_bounded(o, &mut out, 48_000).unwrap();
        }
        assert!((out.len() as i64 - 22_400).abs() < 400, "{}", out.len());
    }
}
