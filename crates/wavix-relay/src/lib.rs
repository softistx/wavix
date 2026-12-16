//! The Wavix relay as a library, so its integration tests can start a real
//! relay in-process. The binary (`main.rs`) is a thin shell over it.

pub mod admit;
pub mod auth;
pub mod config;
pub mod events;
pub mod health;
pub mod limits;
pub mod metrics;
pub mod ops;
