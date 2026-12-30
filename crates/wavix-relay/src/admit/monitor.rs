//! The bitrate monitor: ends the sessions that stay above their cap.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use moq_net::stats::{Registry, Role};
use tokio::sync::oneshot;

use super::Admitter;
use crate::limits::Meter;

/// How often the bitrate of every live session is looked at.
const SAMPLE_EVERY: Duration = Duration::from_secs(1);

/// A session the bitrate monitor watches.
pub(super) struct Watched {
    pub(super) meter: Meter,
    pub(super) kill: Option<oneshot::Sender<()>>,
}

impl Admitter {
    /// Samples the bytes each watched session published and ends the ones
    /// that kept above their cap for a whole window.
    pub(super) async fn monitor(self: Arc<Self>) {
        let mut tick = tokio::time::interval(SAMPLE_EVERY);
        loop {
            tick.tick().await;
            if self.watched.lock().expect("watched lock").is_empty() {
                continue;
            }
            let ingress = ingress_by_tier(&self.stats);
            self.judge(&ingress, Instant::now());
        }
    }

    /// One pass over the watched sessions with their cumulative ingress bytes.
    pub(super) fn judge(&self, ingress: &HashMap<String, u64>, now: Instant) {
        let mut watched = self.watched.lock().expect("watched lock");
        for (tier, w) in watched.iter_mut() {
            let total = ingress.get(tier).copied().unwrap_or(0);
            if w.meter.exceeded(now, total)
                && let Some(kill) = w.kill.take()
            {
                eprintln!("wavix-relay: dropping a session over its bitrate cap ({tier})");
                let _ = kill.send(());
            }
        }
    }
}

/// Cumulative payload bytes each tier received from its session.
fn ingress_by_tier(stats: &Registry) -> HashMap<String, u64> {
    let mut by_tier = HashMap::new();
    for (tier, role, traffic) in stats.snapshot().traffic() {
        if role == Role::Subscriber {
            by_tier.insert(tier.as_str().to_string(), traffic.bytes);
        }
    }
    by_tier
}
