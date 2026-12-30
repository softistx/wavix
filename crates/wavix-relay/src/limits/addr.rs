//! The connection rate per source address.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A token bucket per source address: `per_minute` admissions, refilled
/// evenly. Idle addresses are forgotten.
pub struct AddrLimiter {
    per_minute: u32,
    state: Mutex<Buckets>,
}

#[derive(Default)]
struct Buckets {
    by_ip: HashMap<IpAddr, (f64, Instant)>,
    last_sweep: Option<Instant>,
}

/// How often the idle addresses are forgotten, once there are many.
const SWEEP_EVERY: Duration = Duration::from_secs(30);
/// Addresses held before the sweep starts to run.
const SWEEP_ABOVE: usize = 4096;

impl AddrLimiter {
    pub fn new(per_minute: u32) -> Self {
        Self {
            per_minute,
            state: Mutex::default(),
        }
    }

    #[cfg(test)]
    fn tracked(&self) -> usize {
        self.state.lock().expect("addr limiter lock").by_ip.len()
    }

    /// Whether `ip` may open a session at `now`.
    pub fn allow(&self, ip: IpAddr, now: Instant) -> bool {
        if self.per_minute == 0 {
            return true;
        }
        let capacity = f64::from(self.per_minute);
        let rate = capacity / 60.0;
        let mut state = self.state.lock().expect("addr limiter lock");
        // Forgetting idle addresses walks the whole map, so it runs at most
        // every SWEEP_EVERY, not on every admission past the threshold.
        if state.by_ip.len() > SWEEP_ABOVE
            && state
                .last_sweep
                .is_none_or(|at| now.saturating_duration_since(at) >= SWEEP_EVERY)
        {
            state.last_sweep = Some(now);
            // An address idle long enough to be full again is the default.
            state.by_ip.retain(|_, (tokens, at)| {
                *tokens + now.saturating_duration_since(*at).as_secs_f64() * rate < capacity
            });
        }
        let (tokens, at) = state.by_ip.entry(ip).or_insert((capacity, now));
        let elapsed = now.saturating_duration_since(*at).as_secs_f64();
        *tokens = (*tokens + elapsed * rate).min(capacity);
        *at = now;
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_addresses_are_swept_at_most_every_half_minute() {
        let limiter = AddrLimiter::new(60);
        let t0 = Instant::now();
        let addr = |n: u32| IpAddr::from(std::net::Ipv4Addr::from(n + 0x0a00_0000));
        for n in 0..5000 {
            limiter.allow(addr(n), t0);
        }
        // Everyone is idle and refilled a minute later; the first call past
        // the threshold sweeps them (all but the caller are forgotten).
        let later = t0 + Duration::from_secs(120);
        limiter.allow(addr(9999), later);
        assert!(limiter.tracked() < 10, "swept: {}", limiter.tracked());
        // Within the sweep interval no pass runs again, whatever the size.
        for n in 0..5000 {
            limiter.allow(addr(20_000 + n), later);
        }
        let size = limiter.tracked();
        limiter.allow(addr(30_000), later + Duration::from_secs(1));
        assert_eq!(limiter.tracked(), size + 1, "no second sweep");
        limiter.allow(addr(30_001), later + Duration::from_secs(150));
        assert!(limiter.tracked() < size, "swept again after the interval");
    }

    #[test]
    fn a_source_address_is_limited_then_refills() {
        let limiter = AddrLimiter::new(6);
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let other: IpAddr = "192.0.2.2".parse().unwrap();
        let t0 = Instant::now();
        for _ in 0..6 {
            assert!(limiter.allow(ip, t0));
        }
        assert!(!limiter.allow(ip, t0));
        assert!(limiter.allow(other, t0));
        // Six a minute is one every ten seconds.
        assert!(!limiter.allow(ip, t0 + Duration::from_secs(5)));
        assert!(limiter.allow(ip, t0 + Duration::from_secs(11)));
        assert!(AddrLimiter::new(0).allow(ip, t0));
    }
}
