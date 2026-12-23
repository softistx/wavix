//! The Wavix voice agent, v0: joins a room as a MoQ participant, listens to
//! the user (Opus decode, 16 kHz, voice activity detection, end of turn,
//! streaming speech to text), asks the application's brain for a reply and
//! publishes what it hears and says on its `events` track, and speaks the
//! reply: text to speech (Piper, Kokoro), Opus, on its `audio` track.

pub mod address;
pub mod audio;
pub mod bargein;
pub mod brain;
pub mod config;
pub mod control;
pub mod health;
pub mod link;
pub mod manager;
pub mod metrics;
#[cfg(any(
    feature = "silero",
    feature = "parakeet",
    feature = "piper",
    feature = "kokoro"
))]
mod onnx;
pub mod publish;
mod reply;
pub mod request;
mod respond;
pub mod room;
pub mod session;
pub mod sink;
pub mod split;
pub mod stt;
#[doc(hidden)]
pub mod testing;
pub mod transcribe;
pub mod tts;
pub mod turn;
pub mod vad;
