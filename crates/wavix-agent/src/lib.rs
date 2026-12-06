//! The Wavix voice agent, v0: joins a room as a MoQ participant, listens to
//! the user (Opus decode, 16 kHz, voice activity detection, end of turn,
//! streaming speech to text), asks the application's brain for a reply and
//! publishes what it hears and says on its `events` track. Text to speech
//! arrives in a later slice.

pub mod audio;
pub mod brain;
pub mod config;
pub mod control;
pub mod link;
pub mod manager;
#[cfg(any(feature = "silero", feature = "parakeet"))]
mod onnx;
pub mod request;
pub mod session;
pub mod stt;
#[doc(hidden)]
pub mod testing;
pub mod turn;
pub mod vad;
