//! Synthesizes a reply's pieces and publishes them, paced.

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::mpsc;
use wavix_proto::{AgentState, Event};

use super::natural::{self, Said};
use super::pacer::Pacer;
use super::{AudioOut, Piece, Speech};
use crate::bargein::{Progress, audio_ms};
use crate::metrics::Metrics;
use crate::publish::Encoder;
use crate::tts::TextToSpeech;

/// Closes the reply's audio group when the speaker ends, however it ends
/// (the user cut the reply off, the room went away).
struct CloseGroup {
    audio: mpsc::Sender<AudioOut>,
    group: u64,
}

impl Drop for CloseGroup {
    fn drop(&mut self) {
        let _ = self.audio.try_send(AudioOut::End { group: self.group });
    }
}

/// The reply can go no further: the room left or the encoder failed.
pub(super) struct Over;

/// Where one reply's audio goes: encoded, paced, published.
pub(super) struct Output {
    encoder: Encoder,
    pacer: Pacer,
    announced: bool,
    audio: mpsc::Sender<AudioOut>,
    group: u64,
    pub(super) events: mpsc::Sender<Event>,
    pub(super) turn: u32,
    turn_end: Instant,
    stt_final: Instant,
    pub(super) progress: Arc<Progress>,
    pub(super) metrics: Arc<Metrics>,
}

impl Output {
    async fn failed(&self) -> Over {
        let _ = self
            .events
            .send(Event::Error {
                code: "tts-failed".into(),
            })
            .await;
        Over
    }

    /// Publishes `samples` of `piece`'s audio, at `rate`.
    pub(super) async fn play(
        &mut self,
        samples: &[f32],
        rate: u32,
        piece: &Piece,
    ) -> Result<(), Over> {
        let synthesized = Instant::now();
        let mut objects = Vec::new();
        self.encoder.set_rate(rate);
        if self.encoder.push(samples, &mut objects).is_err() {
            return Err(self.failed().await);
        }
        if !objects.is_empty() && !self.announced {
            self.announced = true;
            let sent = Instant::now();
            self.pacer.start();
            self.pacer.anchor(&self.progress);
            let stages = stages(self.turn_end, self.stt_final, piece, synthesized, sent);
            self.metrics.stages(&stages);
            announce(&self.events, self.turn, &stages)
                .await
                .map_err(|_| Over)?;
        }
        self.publish(objects).await
    }

    /// Publishes the objects, paced.
    async fn publish(&mut self, objects: Vec<Bytes>) -> Result<(), Over> {
        for object in objects {
            self.pacer.wait().await;
            self.pacer.anchor(&self.progress);
            let group = self.group;
            self.audio
                .send(AudioOut::Object { group, object })
                .await
                .map_err(|_| Over)?;
        }
        Ok(())
    }

    /// A whole piece in the local voice.
    async fn local(&mut self, tts: &Arc<dyn TextToSpeech>, piece: &Piece) -> Result<(), Over> {
        let Some(samples) = synthesize(tts, &piece.text, self.turn, &self.events).await else {
            return Ok(());
        };
        let rate = tts.sample_rate();
        self.progress
            .spoken(&piece.text, audio_ms(samples.len(), rate));
        self.play(&samples, rate, piece).await
    }
}

/// Synthesizes the pieces in order and publishes them, paced.
pub(super) async fn speak(
    mut pieces: mpsc::Receiver<Piece>,
    speech: Speech,
    events: mpsc::Sender<Event>,
    turn: u32,
) {
    let Speech {
        tts,
        natural,
        audio,
        clock,
        group,
        lead,
        turn_end,
        stt_final,
        progress,
        metrics,
    } = speech;
    let _close = CloseGroup {
        audio: audio.clone(),
        group,
    };
    let Ok(encoder) = Encoder::new(tts.sample_rate(), clock.begin()) else {
        let _ = events
            .send(Event::Error {
                code: "tts-failed".into(),
            })
            .await;
        return;
    };
    let mut output = Output {
        encoder,
        pacer: Pacer::new(lead),
        announced: false,
        audio,
        group,
        events,
        turn,
        turn_end,
        stt_final,
        progress,
        metrics,
    };
    while let Some(piece) = pieces.recv().await {
        if !piece.text.chars().any(char::is_alphanumeric) {
            continue;
        }
        if let Some(natural) = &natural {
            match natural::say(&mut output, natural, &piece).await {
                Ok(Said::Done) => continue,
                Ok(Said::Nothing) => {}
                Err(Over) => return,
            }
        }
        if output.local(&tts, &piece).await.is_err() {
            return;
        }
    }
    let mut tail = Vec::new();
    if output.encoder.finish(&mut tail).is_ok() && output.publish(tail).await.is_err() {
        return;
    }
    clock.end(output.encoder.next_frame());
}

/// The piece's samples off the async threads; none when the voice failed.
async fn synthesize(
    tts: &Arc<dyn TextToSpeech>,
    text: &str,
    turn: u32,
    events: &mpsc::Sender<Event>,
) -> Option<Vec<f32>> {
    let voice = tts.clone();
    let text = text.to_string();
    match tokio::task::spawn_blocking(move || voice.synthesize(&text)).await {
        Ok(Ok(samples)) => Some(samples),
        Ok(Err(e)) => {
            eprintln!("wavix-agent: {} failed on turn {turn}: {e:#}", tts.name());
            let _ = events
                .send(Event::Error {
                    code: "tts-failed".into(),
                })
                .await;
            None
        }
        Err(_) => None,
    }
}

/// The latency stages of a reply, known when its first frame is about to go.
fn stages(
    turn_end: Instant,
    stt_final: Instant,
    piece: &Piece,
    synthesized: Instant,
    sent: Instant,
) -> [(&'static str, u32); 6] {
    let ms = |a: Instant, b: Instant| b.saturating_duration_since(a).as_millis() as u32;
    [
        ("stt_final", ms(turn_end, stt_final)),
        ("brain_first_delta", ms(stt_final, piece.first_delta)),
        ("first_clause", ms(piece.first_delta, piece.ready)),
        ("tts_first_audio", ms(piece.ready, synthesized)),
        ("first_frame_sent", ms(synthesized, sent)),
        ("total", ms(turn_end, sent)),
    ]
}

/// Says the agent is speaking, then how long it took. Fails when the room left.
async fn announce(
    events: &mpsc::Sender<Event>,
    turn: u32,
    stages: &[(&str, u32)],
) -> Result<(), mpsc::error::SendError<Event>> {
    let latency = Event::Latency {
        turn,
        stages: stages.iter().map(|(k, v)| ((*k).to_string(), *v)).collect(),
    };
    events
        .send(Event::State {
            state: AgentState::Speaking,
        })
        .await?;
    events.send(latency).await
}
