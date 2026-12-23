//! Transcribe-only sessions: the agent listens to several speakers of a room,
//! publishes nothing, and posts each final utterance to a sink. No brain, no
//! voice, no barge-in.

mod delivery;
pub mod link;
pub mod request;
mod roster;
pub mod session;
mod speaker;

pub use link::{SpeakerInbound, TranscribeConnector, TranscribeLink};
pub use request::{Listen, TranscribeBody, TranscribeRequest};

/// Speakers one session follows at once: each costs a detector and a thread.
pub const MAX_SPEAKERS: usize = 16;
