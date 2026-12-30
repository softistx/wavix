//! Which metric a refusal and an ended lease are counted under.

use moq_auth::lease::Reason;

use super::Refusal;
use crate::metrics::Metrics;

impl Refusal {
    /// Counts the refusal under its reason.
    pub(super) fn count(&self, metrics: &Metrics) {
        match self {
            Refusal::Auth(r) => metrics.auth_refused.count(r),
            Refusal::Limit(r) => metrics.limit_refused.count(r),
        }
    }
}

/// The metric label for why a lease ended.
pub(super) fn end_label(reason: &Reason) -> &'static str {
    match reason {
        Reason::Expired => "duration",
        Reason::Dropped => "closed",
        Reason::Refused | Reason::Invalid => "other",
        Reason::Session(s) if s == "bitrate" => "bitrate",
        Reason::Session(s) if s == "shutdown" => "shutdown",
        Reason::Session(s) if s == "admin" => "admin",
        _ => "closed",
    }
}
