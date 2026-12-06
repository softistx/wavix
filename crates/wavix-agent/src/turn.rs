//! One reply: the brain's deltas become `reply` events, a sentence at a time
//! (architecture 7.4: the first clause early, then whole sentences), and,
//! when the agent has a voice, speech on the `audio` track (architecture 7.5):
//! each piece is synthesized, resampled, encoded and published as soon as it
//! is cut, paced a little ahead of real time.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::mpsc;
use wavix_proto::{AgentState, Event};

use crate::bargein::{Progress, audio_ms};
use crate::brain::{BrainEvent, BrainStream};
use crate::metrics::Metrics;
use crate::publish::{Encoder, FRAME_MS, MediaClock};
use crate::split::SentenceSplitter;
use crate::tts::{Language, TextToSpeech};

/// What the link publishes on the agent's `audio` track.
#[derive(Debug)]
pub enum AudioOut {
    /// One object (header and Opus packet) of the group `group`; a group is
    /// one reply.
    Object { group: u64, object: Bytes },
    /// The reply is over: the group is closed.
    End { group: u64 },
}

/// Stops a task when dropped.
pub(crate) struct AbortOnDrop(pub tokio::task::JoinHandle<()>);

impl AbortOnDrop {
    pub fn running(&self) -> bool {
        !self.0.is_finished()
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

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

/// How a reply is spoken.
pub struct Speech {
    pub tts: Arc<dyn TextToSpeech>,
    pub audio: mpsc::Sender<AudioOut>,
    pub clock: Arc<MediaClock>,
    /// The audio group of this reply.
    pub group: u64,
    /// How far ahead of real time objects are published.
    pub lead: Duration,
    /// When the user's end of turn was heard, and when the transcript was
    /// final: the start of the latency stages.
    pub turn_end: Instant,
    pub stt_final: Instant,
    /// What the reply says and how far it has played, for a barge-in.
    pub progress: Arc<Progress>,
    pub metrics: Arc<Metrics>,
}

/// A piece of text to speak, with when it came to be.
struct Piece {
    text: String,
    ready: Instant,
    first_delta: Instant,
}

/// Reads the brain's answer to the end and turns it into events on the
/// `events` track: `reply` per piece, then `listening` again. With a voice,
/// the pieces are also spoken, and the end waits for the last of the audio to
/// be published. A failure is an `error` event with its code only.
pub async fn relay_reply(
    mut stream: BrainStream,
    turn: u32,
    language: Language,
    events: mpsc::Sender<Event>,
    speech: Option<Speech>,
    metrics: Arc<Metrics>,
) {
    let mut splitter = SentenceSplitter::new(language);
    let mut sentence = 0u32;
    let send = async |event: Event| events.send(event).await.is_ok();
    let mut first_delta: Option<Instant> = None;
    // The speaker runs beside the reader, so a slow voice never holds the
    // brain's stream; it stops with this future.
    let mut speaker: Option<(mpsc::Sender<Piece>, AbortOnDrop)> = speech.map(|speech| {
        let (tx, rx) = mpsc::channel(32);
        let task = tokio::spawn(speak(rx, speech, events.clone(), turn));
        (tx, AbortOnDrop(task))
    });
    loop {
        let Some(event) = stream.events.recv().await else {
            // The client task ended without a verdict: abnormal.
            send(Event::Error {
                code: crate::brain::code::TRUNCATED.into(),
            })
            .await;
            break;
        };
        match event {
            BrainEvent::Delta(text) => {
                let delta_at = *first_delta.get_or_insert_with(Instant::now);
                for piece in splitter.push(&text) {
                    let reply = Event::Reply {
                        turn,
                        sentence,
                        text: piece.clone(),
                    };
                    sentence += 1;
                    if !send(reply).await {
                        return;
                    }
                    if let Some((tx, _)) = &speaker {
                        let _ = tx
                            .send(Piece {
                                text: piece,
                                ready: Instant::now(),
                                first_delta: delta_at,
                            })
                            .await;
                    }
                }
            }
            BrainEvent::Done => {
                if let Some(piece) = splitter.finish() {
                    send(Event::Reply {
                        turn,
                        sentence,
                        text: piece.clone(),
                    })
                    .await;
                    if let Some((tx, _)) = &speaker {
                        let now = Instant::now();
                        let _ = tx
                            .send(Piece {
                                text: piece,
                                ready: now,
                                first_delta: first_delta.unwrap_or(now),
                            })
                            .await;
                    }
                }
                break;
            }
            BrainEvent::Error(code) => {
                eprintln!("wavix-agent: brain error on turn {turn}: {code}");
                metrics.brain_error(&code);
                send(Event::Error { code }).await;
                break;
            }
        }
    }
    // Let the voice finish what it was given.
    if let Some((tx, task)) = speaker.take() {
        drop(tx);
        let mut task = task;
        let _ = (&mut task.0).await;
    }
    send(Event::State {
        state: AgentState::Listening,
    })
    .await;
}

/// Synthesizes the pieces in order and publishes them, paced.
async fn speak(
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
        let voice = tts.clone();
        let text = piece.text.clone();
        let samples = match tokio::task::spawn_blocking(move || voice.synthesize(&text)).await {
            Ok(Ok(samples)) => samples,
            Ok(Err(e)) => {
                eprintln!("wavix-agent: {} failed on turn {turn}: {e:#}", tts.name());
                let _ = events
                    .send(Event::Error {
                        code: "tts-failed".into(),
                    })
                    .await;
                continue;
            }
            Err(_) => continue,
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
            let ms = |a: Instant, b: Instant| b.saturating_duration_since(a).as_millis() as u32;
            let stages = [
                ("stt_final", ms(turn_end, stt_final)),
                ("brain_first_delta", ms(stt_final, piece.first_delta)),
                ("first_clause", ms(piece.first_delta, piece.ready)),
                ("tts_first_audio", ms(piece.ready, synthesized)),
                ("first_frame_sent", ms(synthesized, sent)),
                ("total", ms(turn_end, sent)),
            ];
            metrics.stages(&stages);
            let latency = Event::Latency {
                turn,
                stages: stages.iter().map(|(k, v)| ((*k).to_string(), *v)).collect(),
            };
            if events
                .send(Event::State {
                    state: AgentState::Speaking,
                })
                .await
                .is_err()
                || events.send(latency).await.is_err()
            {
                return;
            }
        }
        for object in objects {
            pacer.wait().await;
            pacer.anchor(&progress);
            if audio
                .send(AudioOut::Object { group, object })
                .await
                .is_err()
            {
                return;
            }
        }
    }
    let mut tail = Vec::new();
    if encoder.finish(&mut tail).is_ok() {
        for object in tail {
            pacer.wait().await;
            pacer.anchor(&progress);
            if audio
                .send(AudioOut::Object { group, object })
                .await
                .is_err()
            {
                return;
            }
        }
    }
    clock.end(encoder.next_frame());
}

/// Paces objects at real time, `lead` ahead of their playout. After an
/// underrun (the voice was slower than the audio) it starts again from now
/// instead of bursting to catch up.
struct Pacer {
    lead: Duration,
    play0: Option<tokio::time::Instant>,
    sent: u32,
}

impl Pacer {
    fn new(lead: Duration) -> Self {
        Self {
            lead,
            play0: None,
            sent: 0,
        }
    }

    fn start(&mut self) {
        self.play0.get_or_insert(tokio::time::Instant::now());
    }

    /// Tells `progress` where playout stands (it moves after an underrun).
    fn anchor(&self, progress: &Progress) {
        if let Some(play0) = self.play0 {
            progress.anchor(play0);
        }
    }

    async fn wait(&mut self) {
        let now = tokio::time::Instant::now();
        let play0 = *self.play0.get_or_insert(now);
        let offset = Duration::from_millis(u64::from(self.sent) * FRAME_MS);
        let play_at = play0 + offset;
        self.sent += 1;
        if now > play_at {
            self.play0 = Some(now - offset);
            return;
        }
        let send_at = play_at.checked_sub(self.lead).unwrap_or(now);
        if send_at > now {
            tokio::time::sleep_until(send_at).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BrainStream;

    fn stream(events: Vec<BrainEvent>) -> BrainStream {
        let (tx, rx) = mpsc::channel(events.len() + 1);
        for e in events {
            tx.try_send(e).unwrap();
        }
        BrainStream::new(rx, None)
    }

    #[tokio::test]
    async fn pieces_become_replies_then_listening() {
        let (tx, mut rx) = mpsc::channel(16);
        relay_reply(
            stream(vec![
                BrainEvent::Delta("Hi, there. Bye".into()),
                BrainEvent::Done,
            ]),
            4,
            Language::En,
            tx,
            None,
            Arc::default(),
        )
        .await;
        let mut texts = Vec::new();
        let mut last = None;
        while let Ok(e) = rx.try_recv() {
            if let Event::Reply { text, .. } = &e {
                texts.push(text.clone());
            }
            last = Some(e);
        }
        assert_eq!(texts, ["Hi,", "there.", "Bye"]);
        assert_eq!(
            last,
            Some(Event::State {
                state: AgentState::Listening
            })
        );
    }

    #[tokio::test]
    async fn a_brain_error_is_an_error_event_then_listening() {
        let (tx, mut rx) = mpsc::channel(16);
        relay_reply(
            stream(vec![BrainEvent::Error("brain-failed".into())]),
            1,
            Language::Fr,
            tx,
            None,
            Arc::default(),
        )
        .await;
        assert_eq!(
            rx.try_recv().unwrap(),
            Event::Error {
                code: "brain-failed".into()
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_pacer_sends_a_lead_ahead_then_in_real_time() {
        let mut pacer = Pacer::new(Duration::from_millis(100));
        let t0 = tokio::time::Instant::now();
        pacer.start();
        // The first five 20 ms frames fit in the lead and go at once.
        for _ in 0..5 {
            pacer.wait().await;
        }
        assert!(t0.elapsed() < Duration::from_millis(5));
        // The next ones are paced at 20 ms.
        for _ in 0..5 {
            pacer.wait().await;
        }
        let elapsed = t0.elapsed();
        assert!(
            elapsed >= Duration::from_millis(80) && elapsed <= Duration::from_millis(130),
            "{elapsed:?}"
        );
    }
}
