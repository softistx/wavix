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

/// A speech-to-text that never hears anything.
pub struct SilentStt;

impl crate::stt::SpeechToText for SilentStt {
    fn push(&mut self, _: &[f32]) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn finish(&mut self) -> anyhow::Result<String> {
        Ok(String::new())
    }

    fn reset(&mut self) {}
}

/// A speech-to-text that hears `partial` after 0.5 s of audio and `done` at
/// the end of every turn, whatever the audio.
pub struct ScriptedStt {
    pub partial: &'static str,
    pub done: &'static str,
    heard: usize,
    sent: bool,
}

impl ScriptedStt {
    pub fn new(partial: &'static str, done: &'static str) -> Self {
        Self {
            partial,
            done,
            heard: 0,
            sent: false,
        }
    }
}

impl crate::stt::SpeechToText for ScriptedStt {
    fn push(&mut self, samples: &[f32]) -> anyhow::Result<Option<String>> {
        self.heard += samples.len();
        if self.heard >= 8_000 && !self.sent {
            self.sent = true;
            return Ok(Some(self.partial.to_string()));
        }
        Ok(None)
    }

    fn finish(&mut self) -> anyhow::Result<String> {
        self.reset();
        Ok(self.done.to_string())
    }

    fn reset(&mut self) {
        self.heard = 0;
        self.sent = false;
    }
}

/// A factory of [`ScriptedStt`].
pub struct ScriptedSttFactory(pub &'static str, pub &'static str);

impl crate::manager::SttFactory for ScriptedSttFactory {
    fn make(&self, _: &str) -> anyhow::Result<Box<dyn crate::stt::SpeechToText>> {
        Ok(Box::new(ScriptedStt::new(self.0, self.1)))
    }
}

/// A brain that answers every turn with the same events, and remembers what
/// it was asked. With `hang`, the answer never ends (a reply in flight).
#[derive(Clone, Default)]
pub struct ScriptedBrain {
    pub events: Vec<crate::brain::BrainEvent>,
    pub hang: bool,
    pub asked: std::sync::Arc<std::sync::Mutex<Vec<crate::brain::BrainRequest>>>,
    pub dropped: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

struct Guard(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl crate::brain::Brain for ScriptedBrain {
    fn turn(&self, request: crate::brain::BrainRequest) -> crate::brain::BrainStream {
        self.asked.lock().expect("asked").push(request);
        let (tx, rx) = tokio::sync::mpsc::channel(self.events.len() + 1);
        let events = self.events.clone();
        let hang = self.hang;
        let guard = Guard(self.dropped.clone());
        let task = tokio::spawn(async move {
            let _guard = guard;
            for event in events {
                let _ = tx.send(event).await;
            }
            if hang {
                std::future::pending::<()>().await;
            }
        });
        crate::brain::BrainStream::new(rx, Some(task))
    }
}

/// The directory holding one brain, by name.
pub fn one_brain(
    name: &str,
    brain: impl crate::brain::Brain,
) -> std::sync::Arc<dyn crate::brain::BrainDirectory> {
    let mut map: std::collections::HashMap<String, std::sync::Arc<dyn crate::brain::Brain>> =
        std::collections::HashMap::new();
    map.insert(name.to_string(), std::sync::Arc::new(brain));
    std::sync::Arc::new(map)
}

/// A voice with no model: a tone whose length follows the text (40 ms a
/// letter), at a chosen rate. For specs of what speaks, not of how it sounds.
pub struct FakeTts {
    pub language: crate::tts::Language,
    pub rate: u32,
}

impl crate::tts::TextToSpeech for FakeTts {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn language(&self) -> crate::tts::Language {
        self.language
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
        Ok(tone(self.rate, 440.0, 0.3, letters as f32 * 0.04))
    }
}
