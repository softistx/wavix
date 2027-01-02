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

use crate::bargein::Progress;
use crate::brain::{BrainEvent, BrainStream};
use crate::metrics::Metrics;
use crate::publish::MediaClock;
use crate::split::SentenceSplitter;
use crate::tts::{Language, Natural, TextToSpeech};

mod natural;
mod pacer;
mod speak;

use speak::speak;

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

/// How a reply is spoken.
pub struct Speech {
    pub tts: Arc<dyn TextToSpeech>,
    /// The natural voice the session asked for; `tts` stands behind it.
    pub natural: Option<Arc<Natural>>,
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

/// The task that speaks, and the way to give it pieces.
type Speaker = Option<(mpsc::Sender<Piece>, AbortOnDrop)>;

/// Gives the voice, when there is one, a piece that is ready now.
async fn hand_over(speaker: &Speaker, text: String, first_delta: Option<Instant>) {
    if let Some((tx, _)) = speaker {
        let now = Instant::now();
        let _ = tx
            .send(Piece {
                text,
                ready: now,
                first_delta: first_delta.unwrap_or(now),
            })
            .await;
    }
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
    let mut speaker: Speaker = speech.map(|speech| {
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
                    hand_over(&speaker, piece, Some(delta_at)).await;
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
                    hand_over(&speaker, piece, first_delta).await;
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
