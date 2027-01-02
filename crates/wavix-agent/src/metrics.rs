//! Prometheus text for `/metrics` (architecture 11): what the agent measures
//! of its own work. Counters and histograms are plain atomics with fixed
//! labels, so a scrape never allocates per session and no label comes from a
//! user or a brain.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::brain::code;

/// The latency stages of a reply, in the order of the `latency` event
/// (architecture 9). `total` is the first audio, counted from the end of turn.
pub const STAGES: &[&str] = &[
    "stt_final",
    "brain_first_delta",
    "first_clause",
    "tts_first_audio",
    "first_frame_sent",
    "total",
];

/// The brain error codes the agent labels; any other is `other`.
pub const BRAIN_CODES: &[&str] = &[
    code::UNREACHABLE,
    code::TIMEOUT,
    code::REDIRECT,
    code::STATUS,
    code::OVERSIZED,
    code::PROTOCOL,
    code::FAILED,
    code::TRUNCATED,
    "other",
];

/// Upper bounds, in milliseconds, of the latency histograms.
pub const BUCKETS_MS: &[u32] = &[
    10, 25, 50, 100, 150, 200, 300, 400, 550, 800, 1200, 2000, 5000,
];

/// A cumulative histogram of milliseconds.
pub struct Histogram {
    buckets: Vec<AtomicU64>,
    sum: AtomicU64,
    count: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            buckets: BUCKETS_MS.iter().map(|_| AtomicU64::new(0)).collect(),
            sum: AtomicU64::new(0),
            count: AtomicU64::new(0),
        }
    }
}

impl Histogram {
    pub fn observe(&self, ms: u32) {
        for (bound, bucket) in BUCKETS_MS.iter().zip(&self.buckets) {
            if ms <= *bound {
                bucket.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.sum.fetch_add(u64::from(ms), Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    fn render(&self, out: &mut String, name: &str, labels: &str) {
        let sep = if labels.is_empty() { "" } else { "," };
        for (bound, bucket) in BUCKETS_MS.iter().zip(&self.buckets) {
            out.push_str(&format!(
                "{name}_bucket{{{labels}{sep}le=\"{bound}\"}} {}\n",
                bucket.load(Ordering::Relaxed)
            ));
        }
        let count = self.count.load(Ordering::Relaxed);
        out.push_str(&format!(
            "{name}_bucket{{{labels}{sep}le=\"+Inf\"}} {count}\n"
        ));
        let braces = if labels.is_empty() {
            String::new()
        } else {
            format!("{{{labels}}}")
        };
        out.push_str(&format!(
            "{name}_sum{braces} {}\n{name}_count{braces} {count}\n",
            self.sum.load(Ordering::Relaxed)
        ));
    }
}

/// Everything the agent counts itself.
pub struct Metrics {
    stages: Vec<Histogram>,
    first_audio: Histogram,
    barge_in: AtomicU64,
    late_final: AtomicU64,
    stt_dropped: AtomicU64,
    segments_posted: AtomicU64,
    segments_lost: AtomicU64,
    speakers_refused: AtomicU64,
    stt_backlog_max_ms: AtomicU64,
    brain_errors: Vec<AtomicU64>,
    natural_failed: AtomicU64,
    natural_refused: AtomicU64,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            stages: STAGES.iter().map(|_| Histogram::default()).collect(),
            first_audio: Histogram::default(),
            barge_in: AtomicU64::new(0),
            late_final: AtomicU64::new(0),
            stt_dropped: AtomicU64::new(0),
            segments_posted: AtomicU64::new(0),
            segments_lost: AtomicU64::new(0),
            speakers_refused: AtomicU64::new(0),
            stt_backlog_max_ms: AtomicU64::new(0),
            brain_errors: BRAIN_CODES.iter().map(|_| AtomicU64::new(0)).collect(),
            natural_failed: AtomicU64::new(0),
            natural_refused: AtomicU64::new(0),
        }
    }
}

impl Metrics {
    /// One reply's stages (the `latency` event's), in milliseconds.
    pub fn stages(&self, stages: &[(&str, u32)]) {
        for (name, ms) in stages {
            if let Some(i) = STAGES.iter().position(|s| s == name) {
                self.stages[i].observe(*ms);
            }
            if *name == "total" {
                self.first_audio.observe(*ms);
            }
        }
    }

    pub fn barge_in(&self) {
        self.barge_in.fetch_add(1, Ordering::Relaxed);
    }

    /// A barge-in came from the final of an earlier turn (the partial never
    /// qualified it in time). Not exported: a check that the path was taken.
    pub fn late_final(&self) {
        self.late_final.fetch_add(1, Ordering::Relaxed);
    }

    pub fn late_finals(&self) -> u64 {
        self.late_final.load(Ordering::Relaxed)
    }

    pub fn barge_ins(&self) -> u64 {
        self.barge_in.load(Ordering::Relaxed)
    }

    /// Audio the speech to text was too far behind to take, and dropped.
    pub fn stt_dropped(&self) {
        self.stt_dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// A transcript segment the sink accepted.
    pub fn segment_posted(&self) {
        self.segments_posted.fetch_add(1, Ordering::Relaxed);
    }

    pub fn segments_posted_total(&self) -> u64 {
        self.segments_posted.load(Ordering::Relaxed)
    }

    /// A transcript segment given up on (refused, or the queue was full).
    pub fn segment_lost(&self) {
        self.segments_lost.fetch_add(1, Ordering::Relaxed);
    }

    pub fn segments_lost_total(&self) -> u64 {
        self.segments_lost.load(Ordering::Relaxed)
    }

    /// A speaker left out because the session already follows its maximum.
    pub fn speaker_refused(&self) {
        self.speakers_refused.fetch_add(1, Ordering::Relaxed);
    }

    pub fn stt_drops(&self) -> u64 {
        self.stt_dropped.load(Ordering::Relaxed)
    }

    /// How far behind the speech to text was at one moment (ms of audio);
    /// the largest value seen is exported.
    pub fn stt_backlog(&self, ms: u64) {
        self.stt_backlog_max_ms.fetch_max(ms, Ordering::Relaxed);
    }

    /// A sentence the natural voice did not finish; `lasting`: the session
    /// gave it up.
    pub fn natural_failure(&self, lasting: bool) {
        let counter = if lasting {
            &self.natural_refused
        } else {
            &self.natural_failed
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn brain_error(&self, code: &str) {
        let i = BRAIN_CODES
            .iter()
            .position(|c| *c == code)
            .unwrap_or(BRAIN_CODES.len() - 1);
        self.brain_errors[i].fetch_add(1, Ordering::Relaxed);
    }

    pub fn brain_errors(&self, code: &str) -> u64 {
        BRAIN_CODES
            .iter()
            .position(|c| *c == code)
            .map_or(0, |i| self.brain_errors[i].load(Ordering::Relaxed))
    }

    pub fn stage_count(&self, stage: &str) -> u64 {
        STAGES
            .iter()
            .position(|s| *s == stage)
            .map_or(0, |i| self.stages[i].count())
    }

    /// The Prometheus text exposition; `sessions` is the live session count.
    pub fn render(&self, sessions: usize) -> String {
        let mut out = String::new();
        out.push_str("# HELP wavix_agent_sessions Sessions running now.\n");
        out.push_str("# TYPE wavix_agent_sessions gauge\n");
        out.push_str(&format!("wavix_agent_sessions {sessions}\n"));
        out.push_str(
            "# HELP wavix_agent_stage_ms Milliseconds per stage of a reply, from the end of turn.\n",
        );
        out.push_str("# TYPE wavix_agent_stage_ms histogram\n");
        for (stage, h) in STAGES.iter().zip(&self.stages) {
            h.render(
                &mut out,
                "wavix_agent_stage_ms",
                &format!("stage=\"{stage}\""),
            );
        }
        out.push_str(
            "# HELP wavix_agent_first_audio_ms Milliseconds from the end of turn to the first audio frame sent.\n",
        );
        out.push_str("# TYPE wavix_agent_first_audio_ms histogram\n");
        self.first_audio
            .render(&mut out, "wavix_agent_first_audio_ms", "");
        out.push_str("# HELP wavix_agent_barge_in_total Replies the user cut off by speaking.\n");
        out.push_str("# TYPE wavix_agent_barge_in_total counter\n");
        out.push_str(&format!(
            "wavix_agent_barge_in_total {}\n",
            self.barge_in.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP wavix_agent_stt_dropped_total Audio chunks dropped because the speech to text was too far behind.\n",
        );
        out.push_str("# TYPE wavix_agent_stt_dropped_total counter\n");
        out.push_str(&format!(
            "wavix_agent_stt_dropped_total {}\n",
            self.stt_dropped.load(Ordering::Relaxed)
        ));
        for (name, help, counter) in [
            (
                "wavix_agent_segments_posted_total",
                "Transcript segments the sink accepted.",
                &self.segments_posted,
            ),
            (
                "wavix_agent_segments_lost_total",
                "Transcript segments given up on.",
                &self.segments_lost,
            ),
            (
                "wavix_agent_speakers_refused_total",
                "Speakers left out of a transcribe session that was full.",
                &self.speakers_refused,
            ),
        ] {
            out.push_str(&format!(
                "# HELP {name} {help}\n# TYPE {name} counter\n{name} {}\n",
                counter.load(Ordering::Relaxed)
            ));
        }
        out.push_str(
            "# HELP wavix_agent_stt_backlog_max_ms Largest backlog of audio the speech to text had, in milliseconds.\n",
        );
        out.push_str("# TYPE wavix_agent_stt_backlog_max_ms gauge\n");
        out.push_str(&format!(
            "wavix_agent_stt_backlog_max_ms {}\n",
            self.stt_backlog_max_ms.load(Ordering::Relaxed)
        ));
        out.push_str(
            "# HELP wavix_agent_natural_voice_failures_total Sentences the natural voice did not finish.\n",
        );
        out.push_str("# TYPE wavix_agent_natural_voice_failures_total counter\n");
        for (kind, n) in [
            ("transient", &self.natural_failed),
            ("refused", &self.natural_refused),
        ] {
            out.push_str(&format!(
                "wavix_agent_natural_voice_failures_total{{kind=\"{kind}\"}} {}\n",
                n.load(Ordering::Relaxed)
            ));
        }
        out.push_str("# HELP wavix_agent_brain_errors_total Brain turns that ended in an error.\n");
        out.push_str("# TYPE wavix_agent_brain_errors_total counter\n");
        for (code, n) in BRAIN_CODES.iter().zip(&self.brain_errors) {
            out.push_str(&format!(
                "wavix_agent_brain_errors_total{{code=\"{code}\"}} {}\n",
                n.load(Ordering::Relaxed)
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_lands_in_every_stage_and_the_first_audio_histogram() {
        let m = Metrics::default();
        m.stages(&[("stt_final", 40), ("total", 700), ("unknown", 1)]);
        let text = m.render(2);
        assert!(text.contains("wavix_agent_sessions 2\n"));
        assert!(text.contains("wavix_agent_stage_ms_bucket{stage=\"stt_final\",le=\"50\"} 1\n"));
        assert!(text.contains("wavix_agent_stage_ms_bucket{stage=\"stt_final\",le=\"25\"} 0\n"));
        assert!(text.contains("wavix_agent_stage_ms_count{stage=\"total\"} 1\n"));
        assert!(text.contains("wavix_agent_first_audio_ms_bucket{le=\"800\"} 1\n"));
        assert!(text.contains("wavix_agent_first_audio_ms_bucket{le=\"550\"} 0\n"));
        assert!(text.contains("wavix_agent_first_audio_ms_sum 700\n"));
        assert!(!text.contains("unknown"));
    }

    #[test]
    fn counters_count_and_unknown_brain_codes_are_other() {
        let m = Metrics::default();
        m.barge_in();
        m.barge_in();
        m.brain_error(code::TIMEOUT);
        m.brain_error("some-custom-code");
        assert_eq!(m.barge_ins(), 2);
        assert_eq!(m.brain_errors(code::TIMEOUT), 1);
        assert_eq!(m.brain_errors("other"), 1);
        let text = m.render(0);
        assert!(text.contains("wavix_agent_barge_in_total 2\n"));
        assert!(text.contains("wavix_agent_brain_errors_total{code=\"brain-timeout\"} 1\n"));
        assert!(!text.contains("some-custom-code"));
    }
}
