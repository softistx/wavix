//! The brain port (architecture 7.3): `POST <brain URL>` with the turn's
//! text, answered by `text/event-stream` of `delta`, then `done` or `error`.
//!
//! The URL is operator configuration, found by the name a session start gives;
//! a session cannot point the agent anywhere else. The bearer comes from a
//! file and is never printed. Redirects are refused (the bearer would follow
//! them), bodies and events are capped, and every wait has a deadline. A
//! failure is a stable code: the brain's own words never leave this module.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::mpsc;

mod endpoint;
mod http;
mod sse;

pub(crate) use endpoint::{check_endpoint_url, read_bearer_of};
pub use endpoint::{is_listed_plaintext_host, read_bearer};
pub use http::{BrainConfig, HttpBrain, directory};
pub use sse::SseParser;

/// What the agent sends for one turn.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BrainRequest {
    pub session: String,
    pub room: String,
    pub turn: u32,
    pub language: String,
    pub text: String,
    /// Who said it, `u-<id>`.
    pub speaker: String,
    /// The configured name the utterance was addressed to. Absent in a
    /// follow-up, or when the session has no `address`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addressed: Option<String>,
    /// What was said before this turn, by anyone, oldest first. Only when the
    /// start asked for `contextUtterances`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<ContextUtterance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<Interrupted>,
}

/// One earlier utterance, timed from the start of the session.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUtterance {
    pub speaker: String,
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// The reply the user cut off, as far as they heard it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Interrupted {
    pub turn: u32,
    #[serde(rename = "heardText")]
    pub heard_text: String,
}

/// What comes back, in order, ending with `Done` or `Error`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrainEvent {
    Delta(String),
    Done,
    /// A stable code: the brain's own (`error` event) or the agent's
    /// (`brain-timeout`, `brain-redirect`, …).
    Error(String),
}

/// A turn in flight. Dropping it aborts the request.
pub struct BrainStream {
    pub events: mpsc::Receiver<BrainEvent>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl BrainStream {
    pub fn new(
        events: mpsc::Receiver<BrainEvent>,
        task: Option<tokio::task::JoinHandle<()>>,
    ) -> Self {
        Self { events, task }
    }
}

impl Drop for BrainStream {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// The application's brain, as the session sees it.
pub trait Brain: Send + Sync + 'static {
    fn turn(&self, request: BrainRequest) -> BrainStream;
}

/// The brains an operator configured, by name.
pub trait BrainDirectory: Send + Sync + 'static {
    fn get(&self, name: &str) -> Option<Arc<dyn Brain>>;
}

impl BrainDirectory for HashMap<String, Arc<dyn Brain>> {
    fn get(&self, name: &str) -> Option<Arc<dyn Brain>> {
        HashMap::get(self, name).cloned()
    }
}

/// The agent's own error codes.
pub mod code {
    pub const UNREACHABLE: &str = "brain-unreachable";
    pub const TIMEOUT: &str = "brain-timeout";
    pub const REDIRECT: &str = "brain-redirect";
    pub const STATUS: &str = "brain-status";
    pub const OVERSIZED: &str = "brain-oversized";
    pub const PROTOCOL: &str = "brain-protocol";
    /// The brain sent an `error` event whose code is not a plain identifier.
    pub const FAILED: &str = "brain-failed";
    /// The stream ended without `done` or `error`.
    pub const TRUNCATED: &str = "brain-truncated";
}

/// Deadlines and caps of one brain turn.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub connect: Duration,
    /// From sending the request to the response headers.
    pub first_byte: Duration,
    /// Longest silence between two chunks of the answer.
    pub idle: Duration,
    /// The whole turn.
    pub total: Duration,
    /// Bytes of the whole answer.
    pub max_body: usize,
    /// Bytes of one line of the stream.
    pub max_line: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(3),
            first_byte: Duration::from_secs(10),
            idle: Duration::from_secs(15),
            total: Duration::from_secs(120),
            max_body: 256 * 1024,
            max_line: 16 * 1024,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_body_uses_the_wire_names() {
        let body = serde_json::to_value(BrainRequest {
            session: "s-1".into(),
            room: "r".into(),
            turn: 3,
            language: "fr".into(),
            text: "salut".into(),
            speaker: "u-ada".into(),
            addressed: None,
            context: Vec::new(),
            interrupted: Some(Interrupted {
                turn: 2,
                heard_text: "Bon".into(),
            }),
        })
        .unwrap();
        assert_eq!(body["interrupted"]["heardText"], "Bon");
        assert_eq!(body["turn"], 3);
    }
}
