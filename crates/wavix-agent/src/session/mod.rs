//! One session: the agent in a room, listening to one user.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;
use wavix_proto::Event;

use crate::brain::Brain;
use crate::metrics::Metrics;
use crate::stt::SpeechToText;
use crate::tts::{Natural, TextToSpeech};
use crate::turn::AudioOut;
use crate::vad::{TurnRules, Vad};

mod audio;
mod driver;
#[cfg(test)]
mod tests;

pub use driver::run;

/// A source of milliseconds, injected so tests move time by hand.
pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
}

/// The real clock: milliseconds since it was created.
pub struct SystemClock(std::time::Instant);

impl SystemClock {
    pub fn new() -> Self {
        Self(std::time::Instant::now())
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

/// What the link to the room tells the session.
#[derive(Debug)]
pub enum Inbound {
    /// One object of the user's `audio` track (header and Opus payload).
    Frame(Bytes),
    /// The user's audio is being received.
    UserJoined,
    /// The user's audio ended (or never came).
    UserLeft,
}

/// The room, as the session sees it. The channel closing means the relay
/// connection is gone.
pub struct Link {
    pub inbound: mpsc::Receiver<Inbound>,
    pub events: mpsc::Sender<Event>,
    /// The agent's `audio` track; none: the agent answers in text only.
    pub audio: Option<mpsc::Sender<AudioOut>>,
    /// Keeps the connection's tasks alive for as long as the link.
    pub guard: Box<dyn Send>,
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// `DELETE /sessions/:id`, or the agent shutting down.
    Stopped,
    /// No user for `alone_after`.
    Alone,
    /// The relay connection closed.
    LinkClosed,
    /// The detector failed.
    VadFailed,
}

impl EndReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Alone => "alone",
            Self::LinkClosed => "link-closed",
            Self::VadFailed => "vad-failed",
        }
    }
}

/// Who a session is, for the brain's requests.
#[derive(Clone, Debug)]
pub struct SessionContext {
    pub session: String,
    pub room: String,
    pub language: String,
}

/// The models and the brain a session runs on.
pub struct Parts {
    pub vad: Box<dyn Vad>,
    pub stt: Box<dyn SpeechToText>,
    pub brain: Arc<dyn Brain>,
    /// The voice of the session's language; none: replies are text only.
    pub tts: Option<Arc<dyn TextToSpeech>>,
    /// The natural voice asked for, in front of `tts`.
    pub natural: Option<Arc<Natural>>,
    pub context: SessionContext,
    /// The participant listened to, `u-<id>`.
    pub user: String,
    pub metrics: Arc<Metrics>,
}

/// Audio kept from before the detector fired, so the first word is not cut.
const PREROLL_SAMPLES: usize = 16_000 * 4 / 10;

/// Tunables of a session.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The agent leaves after this long without the user (architecture 5).
    pub alone_after: Duration,
    /// How often the session looks at the clock.
    pub tick: Duration,
    pub rules: TurnRules,
    /// How far ahead of real time the agent's audio is published.
    pub audio_lead: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            alone_after: Duration::from_secs(30),
            tick: Duration::from_millis(32),
            rules: TurnRules::default(),
            audio_lead: Duration::from_millis(120),
        }
    }
}

/// How long without a frame before the clock, not the sender, advances the
/// stream (a sender that stops sending in silence, or that muted).
const IDLE_FILL_AFTER_MS: u64 = 64;

/// Tracks how long the user has been away.
#[derive(Debug)]
pub struct AloneTimer {
    limit_ms: u64,
    since: Option<u64>,
}

impl AloneTimer {
    /// The user is not there yet at `now_ms`.
    pub fn new(limit: Duration, now_ms: u64) -> Self {
        Self {
            limit_ms: limit.as_millis() as u64,
            since: Some(now_ms),
        }
    }

    pub fn user_joined(&mut self) {
        self.since = None;
    }

    pub fn user_left(&mut self, now_ms: u64) {
        self.since.get_or_insert(now_ms);
    }

    pub fn expired(&self, now_ms: u64) -> bool {
        self.since
            .is_some_and(|s| now_ms.saturating_sub(s) >= self.limit_ms)
    }
}
