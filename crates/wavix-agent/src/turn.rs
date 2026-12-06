//! One reply: the brain's deltas become `reply` events, a sentence at a time
//! (architecture 7.4: the first clause early, then whole sentences).

use tokio::sync::mpsc;
use wavix_proto::{AgentState, Event};

use crate::brain::{BrainEvent, BrainStream};

/// Words after which the first piece is cut even without punctuation.
const FIRST_PIECE_WORDS: usize = 8;

/// Cuts streamed text into the pieces the agent speaks.
#[derive(Debug, Default)]
pub struct SentenceSplitter {
    buffer: String,
    emitted: usize,
}

impl SentenceSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a delta; returns the pieces it completed.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.buffer.push_str(delta);
        let mut out = Vec::new();
        while let Some(end) = self.cut() {
            let piece: String = self.buffer.drain(..end).collect();
            let piece = piece.trim();
            if !piece.is_empty() {
                out.push(piece.to_string());
                self.emitted += 1;
            }
        }
        out
    }

    /// The text left at the end of the answer.
    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buffer);
        let rest = rest.trim();
        (!rest.is_empty()).then(|| {
            self.emitted += 1;
            rest.to_string()
        })
    }

    /// Byte index where the next piece ends, when the buffer holds one. A
    /// boundary needs the character after it, so `3.5` and `Dr.` mid-stream
    /// wait for what follows.
    fn cut(&self) -> Option<usize> {
        let first = self.emitted == 0;
        let mut words = 0;
        let mut in_word = false;
        let mut chars = self.buffer.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            let next = chars.peek().map(|(_, n)| *n);
            let end = i + c.len_utf8();
            if c.is_whitespace() {
                if in_word {
                    words += 1;
                    in_word = false;
                    if first && words >= FIRST_PIECE_WORDS {
                        return Some(end);
                    }
                }
                if c == '\n' && self.buffer[..i].chars().any(|x| !x.is_whitespace()) {
                    return Some(end);
                }
                continue;
            }
            in_word = true;
            let stop = matches!(c, '.' | '!' | '?' | '\u{2026}');
            let clause = first && matches!(c, ',' | ';' | ':' | '\u{2014}' | '\u{2013}');
            if (stop || clause) && next.is_some_and(char::is_whitespace) {
                return Some(end);
            }
        }
        None
    }
}

/// Reads the brain's answer to the end and turns it into events on the
/// `events` track: `reply` per piece, then `listening` again. A failure is
/// an `error` event with its code only.
pub async fn relay_reply(mut stream: BrainStream, turn: u32, events: mpsc::Sender<Event>) {
    let mut splitter = SentenceSplitter::new();
    let mut sentence = 0u32;
    let send = async |event: Event| events.send(event).await.is_ok();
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
                for piece in splitter.push(&text) {
                    let reply = Event::Reply {
                        turn,
                        sentence,
                        text: piece,
                    };
                    sentence += 1;
                    if !send(reply).await {
                        return;
                    }
                }
            }
            BrainEvent::Done => {
                if let Some(piece) = splitter.finish() {
                    send(Event::Reply {
                        turn,
                        sentence,
                        text: piece,
                    })
                    .await;
                }
                break;
            }
            BrainEvent::Error(code) => {
                eprintln!("wavix-agent: brain error on turn {turn}: {code}");
                send(Event::Error { code }).await;
                break;
            }
        }
    }
    send(Event::State {
        state: AgentState::Listening,
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(deltas: &[&str]) -> Vec<String> {
        let mut s = SentenceSplitter::new();
        let mut out: Vec<String> = deltas.iter().flat_map(|d| s.push(d)).collect();
        out.extend(s.finish());
        out
    }

    #[test]
    fn the_first_piece_ends_at_a_comma_then_whole_sentences() {
        assert_eq!(
            all(&[
                "Bien sûr, je peux ",
                "t'aider. Voici la ",
                "réponse ! Et la suite"
            ]),
            [
                "Bien sûr,",
                "je peux t'aider.",
                "Voici la réponse !",
                "Et la suite"
            ]
        );
    }

    #[test]
    fn the_first_piece_is_cut_after_eight_words_without_punctuation() {
        assert_eq!(
            all(&["one two three four five six seven eight nine ten."]),
            ["one two three four five six seven eight", "nine ten."]
        );
    }

    #[test]
    fn later_commas_do_not_cut() {
        assert_eq!(
            all(&["Hello. A, b, c. Done"]),
            ["Hello.", "A, b, c.", "Done"]
        );
    }

    #[test]
    fn decimals_and_abbreviation_free_text_wait_for_the_next_character() {
        let mut s = SentenceSplitter::new();
        assert!(s.push("It costs 3.").is_empty());
        assert!(s.push("5 euros").is_empty());
        assert_eq!(s.push(". Next"), ["It costs 3.5 euros."]);
        assert_eq!(s.finish().as_deref(), Some("Next"));
        assert_eq!(s.finish(), None);
    }
}
