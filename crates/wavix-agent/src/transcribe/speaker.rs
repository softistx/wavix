//! One speaker of a transcribe session: decode, detect the utterances, run the
//! speech to text, and hand each final text on with its times.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;

use super::delivery::Utterance;
use crate::audio::Pipeline;
use crate::metrics::Metrics;
use crate::session::{Clock, Options};
use crate::stt::SpeechToText;
use crate::stt::{Output, SttWorker};
use crate::vad::{Listener, Vad, VadEvent};

/// Audio kept from before the detector fired, so the first word is not cut.
const PREROLL_SAMPLES: usize = 16_000 * 4 / 10;
/// How long without a frame before the clock advances the stream.
const IDLE_FILL_AFTER_MS: u64 = 64;
/// Speech this long without a pause is cut into its own segment, so captions
/// keep coming while someone talks on.
const MAX_SEGMENT_MS: u64 = 30_000;

pub(super) struct Speaker {
    pub name: Arc<str>,
    pub clock: Arc<dyn Clock>,
    /// When the session started, on `clock`.
    pub started_ms: u64,
    pub options: Options,
    pub out: mpsc::Sender<Utterance>,
    pub metrics: Arc<Metrics>,
}

/// The utterance being heard and those still with the speech to text.
struct Turns {
    stt: SttWorker,
    current: u32,
    feeding: bool,
    /// `(start, end)` of each turn whose final text is awaited.
    spans: HashMap<u32, (u64, u64)>,
}

impl Turns {
    fn begin(&mut self, now: u64, audio: Vec<f32>, metrics: &Metrics) {
        self.current += 1;
        self.spans.insert(self.current, (now, now));
        self.stt.begin(self.current);
        self.feeding = true;
        self.feed(now, audio, metrics);
    }

    fn feed(&mut self, now: u64, audio: Vec<f32>, metrics: &Metrics) {
        let accepted = self.stt.audio(audio);
        metrics.stt_backlog(self.stt.backlog_ms());
        if !accepted {
            // Too far behind: end the utterance with what it has.
            metrics.stt_dropped();
            self.finish(now);
        }
    }

    fn finish(&mut self, now: u64) {
        if !self.feeding {
            return;
        }
        if let Some(span) = self.spans.get_mut(&self.current) {
            span.1 = now;
        }
        self.stt.finish();
        self.feeding = false;
    }

    /// Too short to be speech.
    fn cancel(&mut self) {
        self.spans.remove(&self.current);
        self.stt.cancel();
        self.feeding = false;
    }
}

fn deliver(speaker: &Speaker, spans: &mut HashMap<u32, (u64, u64)>, output: Output) {
    let (turn, text) = match output {
        Output::Partial { .. } => return,
        Output::Final { turn, text } => (turn, text),
        Output::Failed { turn } => {
            eprintln!("wavix-agent: speech to text failed on {}", speaker.name);
            if spans.remove(&turn).is_some() {
                speaker.metrics.segment_lost();
            }
            return;
        }
    };
    let Some((start, end)) = spans.remove(&turn) else {
        return;
    };
    let text = text.trim().to_string();
    if text.is_empty() {
        return;
    }
    let utterance = Utterance {
        speaker: speaker.name.clone(),
        text,
        start_ms: start.saturating_sub(speaker.started_ms),
        end_ms: end.saturating_sub(speaker.started_ms),
    };
    // A sink that fell this far behind must not stall the listening.
    if speaker.out.try_send(utterance).is_err() {
        speaker.metrics.segment_lost();
    }
}

/// Listens until `inbound` closes (the speaker left, or the session ends),
/// then waits for the texts still being worked out.
pub(super) async fn listen(
    speaker: Speaker,
    vad: Box<dyn Vad>,
    stt: Box<dyn SpeechToText>,
    mut inbound: mpsc::Receiver<Bytes>,
) {
    let Ok(mut pipeline) = Pipeline::new() else {
        return;
    };
    let mut listener = Listener::new(vad, speaker.options.rules);
    let mut turns = Turns {
        stt: SttWorker::spawn(stt),
        current: 0,
        feeding: false,
        spans: HashMap::new(),
    };
    let mut preroll: Vec<f32> = Vec::with_capacity(PREROLL_SAMPLES * 2);
    let mut samples: Vec<f32> = Vec::with_capacity(16_000);
    let mut accounted = speaker.clock.now_ms();
    let mut ticker = tokio::time::interval(speaker.options.tick);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        samples.clear();
        tokio::select! {
            object = inbound.recv() => {
                let Some(object) = object else { break };
                let elapsed = (speaker.clock.now_ms().saturating_sub(accounted) as usize) * 48;
                if pipeline.push_bounded(&object, &mut samples, elapsed).is_ok() {
                    accounted = speaker.clock.now_ms();
                }
            }
            Some(output) = turns.stt.outputs.recv() => {
                deliver(&speaker, &mut turns.spans, output);
                continue;
            }
            _ = ticker.tick() => {
                let now = speaker.clock.now_ms();
                if listener.is_speaking() && now.saturating_sub(accounted) >= IDLE_FILL_AFTER_MS {
                    pipeline.silence(((now - accounted) * 48) as usize, &mut samples);
                    accounted = now;
                }
            }
        }
        if samples.is_empty() {
            continue;
        }
        let Ok(edges) = listener.push(&samples) else {
            eprintln!("wavix-agent: voice detection failed on {}", speaker.name);
            break;
        };
        let now = speaker.clock.now_ms();
        let mut fed = false;
        for edge in edges {
            match edge {
                VadEvent::SpeechStart => {
                    let mut lead = std::mem::take(&mut preroll);
                    lead.extend_from_slice(&samples);
                    turns.begin(now, lead, &speaker.metrics);
                    fed = true;
                }
                VadEvent::SpeechEnd { turn: counts, .. } => {
                    if turns.feeding && !fed {
                        turns.feed(now, samples.clone(), &speaker.metrics);
                    }
                    fed = true;
                    if counts {
                        turns.finish(now);
                    } else if turns.feeding {
                        turns.cancel();
                    }
                }
            }
        }
        if turns.feeding && !fed {
            turns.feed(now, samples.clone(), &speaker.metrics);
            let long = turns
                .spans
                .get(&turns.current)
                .is_some_and(|(start, _)| now.saturating_sub(*start) >= MAX_SEGMENT_MS);
            if turns.feeding && long {
                turns.finish(now);
                turns.begin(now, Vec::new(), &speaker.metrics);
            }
        } else if !turns.feeding {
            preroll.extend_from_slice(&samples);
            if preroll.len() > PREROLL_SAMPLES {
                preroll.drain(..preroll.len() - PREROLL_SAMPLES);
            }
        }
    }

    turns.finish(speaker.clock.now_ms());
    let flush = async {
        while !turns.spans.is_empty() {
            let Some(output) = turns.stt.outputs.recv().await else {
                break;
            };
            deliver(&speaker, &mut turns.spans, output);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(3), flush).await;
    for _ in turns.spans.drain() {
        speaker.metrics.segment_lost();
    }
}
