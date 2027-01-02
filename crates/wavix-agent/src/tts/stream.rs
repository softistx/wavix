//! Audio that arrives while it is being made.

use tokio::sync::mpsc;

use crate::turn::AbortOnDrop;

/// Why a streamed sentence failed. It holds nothing the provider wrote, so it
/// can be logged as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    /// A refusal that will not go away by itself (the key, the quota, the
    /// voice): the session stops asking.
    pub lasting: bool,
    /// The provider was reached, so the text was sent to it.
    pub sent: bool,
    /// The HTTP status, when it answered.
    pub status: Option<u16>,
    /// What happened, in the agent's own words.
    pub what: &'static str,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(status) => write!(f, "{} (HTTP {status})", self.what),
            None => f.write_str(self.what),
        }
    }
}

impl std::error::Error for Failure {}

/// The chunks of one sentence, in order; dropped, the work that makes them is
/// aborted.
pub struct SpeechStream {
    chunks: mpsc::UnboundedReceiver<Result<Vec<f32>, Failure>>,
    _task: AbortOnDrop,
}

impl SpeechStream {
    /// `task` sends the chunks; it ends by closing the channel, after an
    /// `Err` when it failed.
    pub fn new(
        chunks: mpsc::UnboundedReceiver<Result<Vec<f32>, Failure>>,
        task: tokio::task::JoinHandle<()>,
    ) -> Self {
        Self {
            chunks,
            _task: AbortOnDrop(task),
        }
    }

    /// The next chunk; none: the sentence is complete.
    pub async fn next(&mut self) -> Option<Result<Vec<f32>, Failure>> {
        self.chunks.recv().await
    }
}
