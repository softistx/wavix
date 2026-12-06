//! Helpers for the agent's own specs and the integration tests: generated
//! audio, an Opus encoder that frames like a browser sender, a WAV reader and
//! a clock moved by hand. Not part of the agent's public surface.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use opus_pure::{Application, MAX_PACKET_BYTES, OpusEncoder};
use wavix_proto::ObjectHeader;

use crate::session::Clock;

/// One 20 ms Opus frame at 48 kHz.
pub const FRAME: usize = 960;

/// A sine of `freq` Hz, `amplitude` peak, `seconds` long, at `rate`.
pub fn tone(rate: u32, freq: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
    let n = (rate as f32 * seconds) as usize;
    (0..n)
        .map(|i| amplitude * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin())
        .collect()
}

/// Deterministic white noise of `amplitude` peak (a fixed linear congruential
/// generator, so a fixture never changes between runs).
pub fn noise(seed: u64, amplitude: f32, samples: usize) -> Vec<f32> {
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..samples)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let unit = ((state >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0;
            unit * amplitude
        })
        .collect()
}

/// Root mean square of a signal.
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Encodes 48 kHz mono PCM into audio-track objects (8-byte header and one
/// Opus packet per 20 ms), the first stamped `start_timestamp`. A trailing
/// partial frame is padded with silence.
pub fn encode_object_stream(pcm: &[f32], start_timestamp: u32) -> Vec<Vec<u8>> {
    let mut encoder = OpusEncoder::new(48_000, 1, Application::Voip).expect("opus encoder");
    encoder.bitrate_bps = 24_000;
    let mut packet = vec![0u8; MAX_PACKET_BYTES];
    pcm.chunks(FRAME)
        .enumerate()
        .map(|(i, chunk)| {
            let mut frame = chunk.to_vec();
            frame.resize(FRAME, 0.0);
            let n = encoder
                .encode(&frame, FRAME, &mut packet)
                .expect("opus encode");
            let header = ObjectHeader {
                sequence: (start_timestamp / FRAME as u32).wrapping_add(i as u32),
                timestamp: start_timestamp.wrapping_add((i * FRAME) as u32),
            };
            let mut object = header.encode().to_vec();
            object.extend_from_slice(&packet[..n]);
            object
        })
        .collect()
}

/// Reads a 16-bit mono PCM WAV file into floats, with its sample rate.
pub fn read_wav(bytes: &[u8]) -> anyhow::Result<(u32, Vec<f32>)> {
    anyhow::ensure!(
        bytes.len() > 44 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
        "not a WAV file"
    );
    let mut at = 12;
    let (mut rate, mut data) = (0u32, None);
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into()?) as usize;
        let body = bytes
            .get(at + 8..at + 8 + len)
            .ok_or_else(|| anyhow::anyhow!("truncated chunk"))?;
        if id == b"fmt " {
            let format = u16::from_le_bytes(body[0..2].try_into()?);
            let channels = u16::from_le_bytes(body[2..4].try_into()?);
            let bits = u16::from_le_bytes(body[14..16].try_into()?);
            anyhow::ensure!(
                format == 1 && channels == 1 && bits == 16,
                "need 16-bit mono PCM"
            );
            rate = u32::from_le_bytes(body[4..8].try_into()?);
        } else if id == b"data" {
            data = Some(body);
        }
        at += 8 + len + (len & 1);
    }
    let data = data.ok_or_else(|| anyhow::anyhow!("no data chunk"))?;
    let samples = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
        .collect();
    Ok((rate, samples))
}

/// Linear resample, for fixtures only (the agent's own path is
/// [`crate::audio::Resampler`]).
pub fn resample_linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to {
        return input.to_vec();
    }
    let n = (input.len() as u64 * to as u64 / from as u64) as usize;
    (0..n)
        .map(|i| {
            let pos = i as f64 * from as f64 / to as f64;
            let at = pos as usize;
            let frac = (pos - at as f64) as f32;
            let a = input[at.min(input.len() - 1)];
            let b = input[(at + 1).min(input.len() - 1)];
            a + (b - a) * frac
        })
        .collect()
}

/// A clock that moves only when told to.
#[derive(Default)]
pub struct ManualClock(AtomicU64);

impl ManualClock {
    pub fn advance(&self, by: Duration) {
        self.0.fetch_add(by.as_millis() as u64, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}
