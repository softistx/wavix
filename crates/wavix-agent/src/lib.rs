//! The Wavix voice agent, v0 skeleton: joins a room as a MoQ participant,
//! listens to the user (Opus decode, 16 kHz, voice activity detection, end of
//! turn) and publishes what it hears on its `events` track. Speech to text,
//! the brain port and text to speech arrive in later slices.

pub mod audio;
pub mod config;
pub mod control;
pub mod link;
pub mod manager;
pub mod request;
pub mod session;
#[doc(hidden)]
pub mod testing;
pub mod vad;
