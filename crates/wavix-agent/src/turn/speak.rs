//! Synthesizes a reply's pieces and publishes them, paced.

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::mpsc;
use wavix_proto::{AgentState, Event};

use super::pacer::Pacer;
use super::{AudioOut, Piece, Speech};
use crate::bargein::{Progress, audio_ms};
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

/// Synthesizes the pieces in order and publishes them, paced.
pub(super) async fn speak(
    mut pieces: mpsc::Receiver<Piece>,
    speech: Speech,
    events: mpsc::Sender<Event>,
    turn: u32,
) {
    let Speech {
        tts,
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
    let rate = tts.sample_rate();
    let Ok(mut encoder) = Encoder::new(rate, clock.begin()) else {
        let _ = events
            .send(Event::Error {
                code: "tts-failed".into(),
            })
            .await;
        return;
    };
    let mut pacer = Pacer::new(lead);
    let mut announced = false;
    while let Some(piece) = pieces.recv().await {
        if !piece.text.chars().any(char::is_alphanumeric) {
            continue;
        }
        let Some(samples) = synthesize(&tts, &piece.text, turn, &events).await else {
            continue;
        };
        let synthesized = Instant::now();
        progress.spoken(&piece.text, audio_ms(samples.len(), rate));
        let mut objects = Vec::new();
        if encoder.push(&samples, &mut objects).is_err() {
            let _ = events
                .send(Event::Error {
                    code: "tts-failed".into(),
                })
                .await;
            return;
        }
        if !objects.is_empty() && !announced {
            announced = true;
            let sent = Instant::now();
            pacer.start();
            pacer.anchor(&progress);
            let stages = stages(turn_end, stt_final, &piece, synthesized, sent);
            metrics.stages(&stages);
            if announce(&events, turn, &stages).await.is_err() {
                return;
            }
        }
        if publish(objects, &mut pacer, &progress, &audio, group)
            .await
            .is_err()
        {
            return;
        }
    }
    let mut tail = Vec::new();
    if encoder.finish(&mut tail).is_ok()
        && publish(tail, &mut pacer, &progress, &audio, group)
            .await
            .is_err()
    {
        return;
    }
    clock.end(encoder.next_frame());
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

/// Publishes the objects, paced. Fails when the room left.
async fn publish(
    objects: Vec<Bytes>,
    pacer: &mut Pacer,
    progress: &Progress,
    audio: &mpsc::Sender<AudioOut>,
    group: u64,
) -> Result<(), mpsc::error::SendError<AudioOut>> {
    for object in objects {
        pacer.wait().await;
        pacer.anchor(progress);
        audio.send(AudioOut::Object { group, object }).await?;
    }
    Ok(())
}
