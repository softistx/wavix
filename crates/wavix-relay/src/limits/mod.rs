//! Operating limits: sessions per `sub`, a bitrate cap per session, a
//! connection rate per source address, and the pool of stats slots the
//! bitrate meter reads. Everything here is plain data and clocks passed in, so
//! each rule is tested without a network.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

mod addr;
mod cidr;
mod slots;
mod subs;

pub use addr::AddrLimiter;
pub use cidr::Cidr;
pub use slots::{Slot, Slots};
pub use subs::{AGENT_SUB, SubCounter, SubGuard, SubKey};

/// The limits an operator sets. `0` turns a limit off, except `max_sessions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Ceiling on a session's media rate, in kbit/s. A token's own
    /// `lim.maxKbps` can only lower it.
    pub max_kbps: u32,
    /// Live sessions one `sub` may hold at once.
    pub max_sessions_per_sub: u32,
    /// Ceiling on a session's length, in seconds. A token's own
    /// `lim.maxSeconds` can only shorten it.
    pub max_session_secs: u32,
    /// Sessions one source address may open per minute.
    pub connections_per_minute: u32,
    /// Live sessions on the whole relay (also the size of the stats slot pool).
    pub max_sessions: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_kbps: 256,
            max_sessions_per_sub: 4,
            max_session_secs: 7200,
            connections_per_minute: 60,
            max_sessions: 256,
        }
    }
}

impl Limits {
    /// A session's bitrate cap: the lower of the operator's ceiling and the
    /// token's own, `None` when neither sets one.
    pub fn kbps_cap(&self, token: Option<u32>) -> Option<u32> {
        let operator = (self.max_kbps > 0).then_some(self.max_kbps);
        let token = token.filter(|k| *k > 0);
        match (operator, token) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// A session's length: the shorter of the token's and the operator's.
    pub fn session_secs(&self, token_secs: u64) -> u64 {
        if self.max_session_secs == 0 {
            token_secs
        } else {
            token_secs.min(u64::from(self.max_session_secs))
        }
    }
}

/// How long a rate is averaged, and how long a session is observed before it
/// can be judged.
pub const WINDOW: Duration = Duration::from_secs(5);
const MIN_OBSERVED: Duration = Duration::from_secs(3);

/// Average media rate of one session, from cumulative byte counts sampled over
/// time. Over its cap for a whole window means the session is dropped.
pub struct Meter {
    cap_kbps: u32,
    samples: VecDeque<(Instant, u64)>,
}

impl Meter {
    pub fn new(cap_kbps: u32) -> Self {
        Self {
            cap_kbps,
            samples: VecDeque::new(),
        }
    }

    /// Records the session's cumulative bytes at `now`; `true` when its rate
    /// over the last window is above the cap.
    pub fn exceeded(&mut self, now: Instant, total_bytes: u64) -> bool {
        self.samples.push_back((now, total_bytes));
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > WINDOW)
        {
            self.samples.pop_front();
        }
        let Some(&(first_at, first_bytes)) = self.samples.front() else {
            return false;
        };
        let observed = now.duration_since(first_at);
        if observed < MIN_OBSERVED {
            return false;
        }
        let kbps =
            total_bytes.saturating_sub(first_bytes) as f64 * 8.0 / observed.as_secs_f64() / 1000.0;
        kbps > f64::from(self.cap_kbps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lower_of_operator_and_token_caps_the_rate() {
        let l = Limits::default();
        assert_eq!(l.kbps_cap(None), Some(256));
        assert_eq!(l.kbps_cap(Some(64)), Some(64));
        assert_eq!(l.kbps_cap(Some(9999)), Some(256));
        let open = Limits { max_kbps: 0, ..l };
        assert_eq!(open.kbps_cap(None), None);
        assert_eq!(open.kbps_cap(Some(64)), Some(64));
    }

    #[test]
    fn the_shorter_of_operator_and_token_ends_the_session() {
        let l = Limits {
            max_session_secs: 600,
            ..Limits::default()
        };
        assert_eq!(l.session_secs(7200), 600);
        assert_eq!(l.session_secs(60), 60);
        let open = Limits {
            max_session_secs: 0,
            ..l
        };
        assert_eq!(open.session_secs(7200), 7200);
    }

    #[test]
    fn a_session_over_its_cap_for_a_window_is_dropped() {
        // 64 kbit/s cap: 8 000 bytes a second.
        let mut meter = Meter::new(64);
        let t0 = Instant::now();
        let mut bytes = 0u64;
        let mut verdicts = Vec::new();
        for s in 0..=6u64 {
            bytes += 20_000; // 160 kbit/s
            verdicts.push(meter.exceeded(t0 + Duration::from_secs(s), bytes));
        }
        // Not judged before 3 s of observation, judged after.
        assert!(!verdicts[0] && !verdicts[1] && !verdicts[2]);
        assert!(verdicts[3] && verdicts[6]);
    }

    #[test]
    fn a_session_under_its_cap_is_left_alone() {
        let mut meter = Meter::new(64);
        let t0 = Instant::now();
        let mut bytes = 0u64;
        for s in 0..=30u64 {
            bytes += 4_000; // 32 kbit/s, a voice stream
            assert!(!meter.exceeded(t0 + Duration::from_secs(s), bytes));
        }
    }

    #[test]
    fn a_burst_inside_the_window_is_averaged_out() {
        let mut meter = Meter::new(64);
        let t0 = Instant::now();
        let mut bytes = 0u64;
        for s in 0..=4u64 {
            bytes += if s == 2 { 20_000 } else { 2_000 };
            assert!(!meter.exceeded(t0 + Duration::from_secs(s), bytes));
        }
    }
}
