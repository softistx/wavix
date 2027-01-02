//! From a voice's samples to the agent's `audio` track: resample to 48 kHz,
//! encode Opus (VoIP, 20 ms frames, 24 kbit/s) and stamp each object with
//! the header of `wavix-proto` (architecture 6).

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use bytes::Bytes;
use opus_pure::{Application, MAX_PACKET_BYTES, OpusEncoder};
use wavix_proto::{ObjectHeader, SAMPLE_RATE};

/// Samples in one 20 ms frame at 48 kHz.
pub const FRAME: usize = (SAMPLE_RATE as usize) / 50;
/// Milliseconds one frame lasts.
pub const FRAME_MS: u64 = 20;
/// Taps each side of a sample in the interpolation kernel.
const HALF_TAPS: i64 = 16;

/// Raises a stream to 48 kHz with a windowed-sinc interpolator, chunk by
/// chunk. Nothing is lost at the seams: the samples a chunk needs from its
/// neighbours are kept until they arrive.
pub struct Upsampler {
    from: u64,
    to: u64,
    input: Vec<f32>,
    /// Absolute index of `input[0]`.
    base: i64,
    /// Output samples produced so far.
    produced: u64,
}

impl Upsampler {
    pub fn new(from: u32) -> Self {
        Self {
            from: u64::from(from),
            to: u64::from(SAMPLE_RATE),
            input: Vec::new(),
            base: 0,
            produced: 0,
        }
    }

    fn at(&self, index: i64) -> f32 {
        let i = index - self.base;
        if i < 0 {
            0.0
        } else {
            self.input.get(i as usize).copied().unwrap_or(0.0)
        }
    }

    fn kernel(distance: f64) -> f64 {
        let x = std::f64::consts::PI * distance;
        let sinc = if distance.abs() < 1e-9 {
            1.0
        } else {
            x.sin() / x
        };
        // A Hann window over the taps.
        let w = 0.5 * (1.0 + (std::f64::consts::PI * distance / HALF_TAPS as f64).cos());
        sinc * w
    }

    fn drain(&mut self, last: i64, out: &mut Vec<f32>) {
        loop {
            let num = self.produced * self.from;
            let idx = (num / self.to) as i64;
            if idx + HALF_TAPS > last {
                break;
            }
            let frac = (num % self.to) as f64 / self.to as f64;
            let mut acc = 0.0f64;
            for k in (idx - HALF_TAPS + 1)..=(idx + HALF_TAPS) {
                acc += f64::from(self.at(k)) * Self::kernel(idx as f64 + frac - k as f64);
            }
            out.push(acc as f32);
            self.produced += 1;
        }
        // Forget what no later output can reach.
        let next = ((self.produced * self.from) / self.to) as i64 - HALF_TAPS;
        if next > self.base {
            let drop = ((next - self.base) as usize).min(self.input.len());
            self.input.drain(..drop);
            self.base += drop as i64;
        }
    }

    /// Adds samples; appends the 48 kHz samples that are ready to `out`.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        if self.from == self.to {
            out.extend_from_slice(samples);
            return;
        }
        self.input.extend_from_slice(samples);
        let last = self.base + self.input.len() as i64 - 1;
        self.drain(last, out);
    }

    /// The end of the stream: the tail, as if silence followed.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if self.from == self.to {
            return;
        }
        let end = self.base + self.input.len() as i64;
        let pad = HALF_TAPS as usize + 1;
        self.input.resize(self.input.len() + pad, 0.0);
        // Only outputs inside the real signal.
        let limit = (end as u64 * self.to).div_ceil(self.from);
        let mut tail = Vec::new();
        self.drain(end + HALF_TAPS, &mut tail);
        let already = self.produced - tail.len() as u64;
        let keep = limit.saturating_sub(already) as usize;
        tail.truncate(keep);
        out.extend(tail);
    }
}

/// Media time of the agent's audio, shared by the replies of a session so the
/// header's sequence and timestamp keep counting across them. A reply that
/// starts after a silence is stamped at the wall clock, not right after the
/// last one.
pub struct MediaClock {
    origin: Instant,
    next: AtomicU32,
}

impl Default for MediaClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            next: AtomicU32::new(0),
        }
    }

    /// The frame number a reply starting now begins at.
    pub fn begin(&self) -> u32 {
        let now = (self.origin.elapsed().as_millis() as u64 / FRAME_MS) as u32;
        now.max(self.next.load(Ordering::SeqCst))
    }

    /// A reply ended; the next one starts no earlier than `next_frame`.
    pub fn end(&self, next_frame: u32) {
        self.next.fetch_max(next_frame, Ordering::SeqCst);
    }
}

/// Samples in, audio-track objects out, for one reply.
pub struct Encoder {
    up: Upsampler,
    opus: OpusEncoder,
    pending: Vec<f32>,
    frame: u32,
    packet: Vec<u8>,
}

impl Encoder {
    /// `rate` is the voice's sample rate; the first object is frame
    /// `first_frame` of the media clock.
    pub fn new(rate: u32, first_frame: u32) -> anyhow::Result<Self> {
        let mut opus = OpusEncoder::new(SAMPLE_RATE as i32, 1, Application::Voip)
            .map_err(|e| anyhow::anyhow!("opus encoder: {e:?}"))?;
        opus.bitrate_bps = 24_000;
        // ADR 0001: DTX (a TOC-only packet through silence) and in-band FEC,
        // with the small loss estimate FEC needs to be worth its bits.
        opus.use_dtx = true;
        opus.use_inband_fec = true;
        opus.packet_loss_perc = 5;
        Ok(Self {
            up: Upsampler::new(rate),
            opus,
            pending: Vec::new(),
            frame: first_frame,
            packet: vec![0u8; MAX_PACKET_BYTES],
        })
    }

    /// The samples pushed from now on are at `rate`: a reply may mix two
    /// voices.
    pub fn set_rate(&mut self, rate: u32) {
        if self.up.from != u64::from(rate) {
            self.up.finish(&mut self.pending);
            self.up = Upsampler::new(rate);
        }
    }

    /// The frame the next object will carry.
    pub fn next_frame(&self) -> u32 {
        self.frame
    }

    fn encode_ready(&mut self, flush: bool, out: &mut Vec<Bytes>) -> anyhow::Result<()> {
        if flush && !self.pending.is_empty() {
            let pad = (FRAME - self.pending.len() % FRAME) % FRAME;
            self.pending.resize(self.pending.len() + pad, 0.0);
        }
        let whole = self.pending.len() / FRAME * FRAME;
        for chunk in self.pending[..whole].chunks(FRAME) {
            let n = self
                .opus
                .encode(chunk, FRAME, &mut self.packet)
                .map_err(|e| anyhow::anyhow!("opus encode: {e:?}"))?;
            let header = ObjectHeader {
                sequence: self.frame,
                timestamp: self.frame.wrapping_mul(FRAME as u32),
            };
            let mut object = header.encode().to_vec();
            object.extend_from_slice(&self.packet[..n]);
            out.push(Bytes::from(object));
            self.frame = self.frame.wrapping_add(1);
        }
        self.pending.drain(..whole);
        Ok(())
    }

    /// Adds samples at the voice's rate; appends the objects that are whole.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<Bytes>) -> anyhow::Result<()> {
        self.up.push(samples, &mut self.pending);
        self.encode_ready(false, out)
    }

    /// The end of the reply: the last objects, the final frame padded with
    /// silence.
    pub fn finish(&mut self, out: &mut Vec<Bytes>) -> anyhow::Result<()> {
        self.up.finish(&mut self.pending);
        self.encode_ready(true, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{rms, tone};

    fn upsample(rate: u32, input: &[f32], chunk: usize) -> Vec<f32> {
        let mut up = Upsampler::new(rate);
        let mut out = Vec::new();
        for c in input.chunks(chunk) {
            up.push(c, &mut out);
        }
        up.finish(&mut out);
        out
    }

    #[test]
    fn silence_is_sent_as_dtx_packets_and_speech_is_not() {
        let payload = |samples: &[f32]| {
            let mut encoder = Encoder::new(24_000, 0).unwrap();
            let mut out = Vec::new();
            encoder.push(samples, &mut out).unwrap();
            encoder.finish(&mut out).unwrap();
            out.iter().map(|o| o.len() - 8).collect::<Vec<_>>()
        };
        let silent = payload(&vec![0.0; 24_000]);
        assert!(silent.iter().any(|&n| n <= 2), "DTX packets: {silent:?}");
        let voiced = payload(&tone(24_000, 300.0, 0.4, 1.0));
        assert!(
            voiced.iter().all(|&n| n > 2),
            "no DTX in speech: {voiced:?}"
        );
    }

    #[test]
    fn the_output_has_the_duration_of_the_input() {
        for rate in [22_050u32, 24_000, 16_000] {
            let input = tone(rate, 440.0, 0.5, 1.0);
            let out = upsample(rate, &input, 1_000);
            let expected = input.len() as f64 * 48_000.0 / f64::from(rate);
            assert!(
                (out.len() as f64 - expected).abs() <= 2.0,
                "{rate}: {} vs {expected}",
                out.len()
            );
        }
    }

    #[test]
    fn chunking_does_not_change_the_samples() {
        let input = tone(22_050, 300.0, 0.5, 0.5);
        let whole = upsample(22_050, &input, input.len());
        let chunked = upsample(22_050, &input, 333);
        assert_eq!(whole.len(), chunked.len());
        for (a, b) in whole.iter().zip(&chunked) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn a_tone_keeps_its_level_and_frequency() {
        let input = tone(24_000, 1_000.0, 0.5, 0.5);
        let out = upsample(24_000, &input, 480);
        let middle = &out[4_000..out.len() - 4_000];
        let level = rms(middle);
        assert!((level - 0.5 / 2f32.sqrt()).abs() < 0.02, "rms {level}");
        // Zero crossings: 2 per period, 1 kHz over the middle stretch.
        let crossings = middle
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count();
        let seconds = middle.len() as f32 / 48_000.0;
        assert!(
            (crossings as f32 / seconds - 1_000.0).abs() < 20.0,
            "{crossings}"
        );
    }

    #[test]
    fn the_same_rate_passes_through() {
        let input = tone(48_000, 200.0, 0.3, 0.1);
        assert_eq!(upsample(48_000, &input, 700), input);
    }

    #[test]
    fn the_encoder_stamps_continuous_headers_and_pads_the_last_frame() {
        let mut enc = Encoder::new(24_000, 10).unwrap();
        let mut objects = Vec::new();
        // 250 ms: 12.5 frames.
        enc.push(&tone(24_000, 400.0, 0.4, 0.25), &mut objects)
            .unwrap();
        enc.finish(&mut objects).unwrap();
        assert_eq!(objects.len(), 13);
        for (i, object) in objects.iter().enumerate() {
            let header = ObjectHeader::decode(object).unwrap().0;
            assert_eq!(header.sequence, 10 + i as u32);
            assert_eq!(header.timestamp, (10 + i as u32) * 960);
        }
        assert_eq!(enc.next_frame(), 23);
    }

    #[test]
    fn the_media_clock_never_goes_back() {
        let clock = MediaClock::new();
        clock.end(5_000);
        assert_eq!(clock.begin(), 5_000);
        clock.end(10);
        assert_eq!(clock.begin(), 5_000);
    }
}
