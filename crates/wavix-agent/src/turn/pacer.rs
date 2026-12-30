//! Real-time pacing of the agent's audio.

use std::time::Duration;

use crate::bargein::Progress;
use crate::publish::FRAME_MS;

/// Paces objects at real time, `lead` ahead of their playout. After an
/// underrun (the voice was slower than the audio) it starts again from now
/// instead of bursting to catch up.
pub(super) struct Pacer {
    lead: Duration,
    play0: Option<tokio::time::Instant>,
    sent: u32,
}

impl Pacer {
    pub(super) fn new(lead: Duration) -> Self {
        Self {
            lead,
            play0: None,
            sent: 0,
        }
    }

    pub(super) fn start(&mut self) {
        self.play0.get_or_insert(tokio::time::Instant::now());
    }

    /// Tells `progress` where playout stands (it moves after an underrun).
    pub(super) fn anchor(&self, progress: &Progress) {
        if let Some(play0) = self.play0 {
            progress.anchor(play0);
        }
    }

    pub(super) async fn wait(&mut self) {
        let now = tokio::time::Instant::now();
        let play0 = *self.play0.get_or_insert(now);
        let offset = Duration::from_millis(u64::from(self.sent) * FRAME_MS);
        let play_at = play0 + offset;
        self.sent += 1;
        if now > play_at {
            self.play0 = Some(now - offset);
            return;
        }
        let send_at = play_at.checked_sub(self.lead).unwrap_or(now);
        if send_at > now {
            tokio::time::sleep_until(send_at).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_pacer_sends_a_lead_ahead_then_in_real_time() {
        let mut pacer = Pacer::new(Duration::from_millis(100));
        let t0 = tokio::time::Instant::now();
        pacer.start();
        // The first five 20 ms frames fit in the lead and go at once.
        for _ in 0..5 {
            pacer.wait().await;
        }
        assert!(t0.elapsed() < Duration::from_millis(5));
        // The next ones are paced at 20 ms.
        for _ in 0..5 {
            pacer.wait().await;
        }
        let elapsed = t0.elapsed();
        assert!(
            elapsed >= Duration::from_millis(80) && elapsed <= Duration::from_millis(130),
            "{elapsed:?}"
        );
    }
}
