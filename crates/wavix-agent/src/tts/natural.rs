//! The natural voice of one session: whether it is still used, and how many
//! characters were sent to its provider.

use std::sync::{Arc, Mutex};

use wavix_proto::Event;

use super::TextToSpeech;

/// Why a session speaks with its local voice instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    /// The application asked (`DELETE /sessions/{id}/natural-voice`).
    Stopped,
    /// The provider refused the key, the quota, the plan or the voice.
    Refused,
    /// The agent has no key.
    Unavailable,
}

impl Off {
    /// The `reason` of the `voice` event and of the control API.
    pub fn code(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Refused => "refused",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    off: Option<Off>,
    characters: u64,
}

struct Inner {
    now: State,
    /// What the last `voice` event said.
    told: State,
}

/// Shared by the session, which speaks, and the control API, which reads and
/// stops it.
pub struct Natural {
    voice: Option<Arc<dyn TextToSpeech>>,
    inner: Mutex<Inner>,
}

impl Natural {
    /// None: the agent has no key, the session keeps to its local voice.
    pub fn new(voice: Option<Arc<dyn TextToSpeech>>) -> Self {
        let off = voice.is_none().then_some(Off::Unavailable);
        Self {
            voice,
            inner: Mutex::new(Inner {
                now: State { off, characters: 0 },
                told: State {
                    off: None,
                    characters: 0,
                },
            }),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("natural voice lock")
    }

    /// The voice to use for the next sentence, if it still is.
    pub fn voice(&self) -> Option<Arc<dyn TextToSpeech>> {
        match self.inner().now.off {
            None => self.voice.clone(),
            Some(_) => None,
        }
    }

    /// Stops using it for the rest of the session; the first reason stays.
    pub fn turn_off(&self, why: Off) {
        self.inner().now.off.get_or_insert(why);
    }

    pub fn off(&self) -> Option<Off> {
        self.inner().now.off
    }

    /// Characters of text sent to the provider so far.
    pub fn characters(&self) -> u64 {
        self.inner().now.characters
    }

    /// `text` is about to be sent.
    pub fn count(&self, text: &str) {
        self.inner().now.characters += text.chars().count() as u64;
    }

    /// `text` never reached the provider after all.
    pub fn uncount(&self, text: &str) {
        let mut inner = self.inner();
        let characters = &mut inner.now.characters;
        *characters = characters.saturating_sub(text.chars().count() as u64);
    }

    /// The `voice` event to publish, when something changed since the last.
    pub fn news(&self) -> Option<Event> {
        let mut inner = self.inner();
        if inner.now == inner.told {
            return None;
        }
        inner.told = inner.now;
        Some(Event::Voice {
            natural: inner.now.off.is_none(),
            characters: inner.now.characters,
            reason: inner.now.off.map(|why| why.code().into()),
        })
    }
}
