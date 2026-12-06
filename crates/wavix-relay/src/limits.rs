//! Operating limits: sessions per `sub`, a bitrate cap per session, a
//! connection rate per source address, and the pool of stats slots the
//! bitrate meter reads. Everything here is plain data and clocks passed in, so
//! each rule is tested without a network.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// The participant id the application gives its voice agent (`sub`). The
/// same id is minted in every room, so its sessions are counted per room.
pub const AGENT_SUB: &str = "agent";

/// Whose sessions are counted: one participant of one application. Two
/// applications that share a relay may reuse a `sub` without sharing a count,
/// and the agent, whose `sub` is the same in every room, is counted per room.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SubKey {
    iss: String,
    sub: String,
    /// Only for [`AGENT_SUB`].
    room: Option<String>,
}

impl SubKey {
    pub fn new(iss: &str, sub: &str, room: &str) -> Self {
        Self {
            iss: iss.to_string(),
            sub: sub.to_string(),
            room: (sub == AGENT_SUB).then(|| room.to_string()),
        }
    }
}

/// Live sessions per participant. A guard releases its place on drop.
#[derive(Clone, Default)]
pub struct SubCounter {
    live: Arc<Mutex<HashMap<SubKey, u32>>>,
}

pub struct SubGuard {
    live: Arc<Mutex<HashMap<SubKey, u32>>>,
    key: SubKey,
}

impl SubCounter {
    /// A place for `key`, or `None` when it already holds `max` (`0` = no cap).
    pub fn acquire(&self, key: &SubKey, max: u32) -> Option<SubGuard> {
        let mut live = self.live.lock().expect("sub counter lock");
        let count = live.entry(key.clone()).or_insert(0);
        if max > 0 && *count >= max {
            return None;
        }
        *count += 1;
        Some(SubGuard {
            live: self.live.clone(),
            key: key.clone(),
        })
    }

    #[cfg(test)]
    fn held(&self, key: &SubKey) -> u32 {
        self.live
            .lock()
            .expect("sub counter lock")
            .get(key)
            .copied()
            .unwrap_or(0)
    }
}

impl Drop for SubGuard {
    fn drop(&mut self) {
        let mut live = self.live.lock().expect("sub counter lock");
        if let Some(count) = live.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                live.remove(&self.key);
            }
        }
    }
}

/// An IP address or a CIDR range (`10.0.0.0/8`), for the proxies the relay
/// trusts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl Cidr {
    /// True for `0.0.0.0/0` and `::/0`, which match every address.
    pub fn matches_everything(&self) -> bool {
        self.prefix == 0
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

impl std::str::FromStr for Cidr {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (text, None),
        };
        let addr: IpAddr = addr
            .trim()
            .parse()
            .map_err(|_| format!("{text:?} is not an IP address or a CIDR range"))?;
        let mapped = matches!(addr, IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some());
        let canonical = addr.to_canonical();
        // The prefix counts the 96 bits of `::ffff:0:0/96` for a mapped address.
        let max = if mapped {
            128
        } else if canonical.is_ipv4() {
            32
        } else {
            128
        };
        let prefix = match prefix {
            None => max,
            Some(p) => p
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("{text:?} has a bad prefix length"))?,
        };
        // Peers are matched in their IPv4 form, so a mapped range is written
        // as the IPv4 range it covers: `::ffff:10.0.0.0/104` is `10.0.0.0/8`.
        let prefix = if mapped {
            prefix.checked_sub(96).ok_or_else(|| {
                format!("{text:?} is shorter than /96 and cannot be mapped to IPv4")
            })?
        } else {
            prefix
        };
        Ok(Self {
            addr: canonical,
            prefix,
        })
    }
}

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

/// Labels of the relay's stats tiers handed to sessions, one per live session,
/// so the meter can read a session's bytes. The pool is as large as the
/// session cap, which keeps the labels (and the library's counters) bounded.
#[derive(Clone)]
pub struct Slots {
    free: Arc<Mutex<Vec<u32>>>,
}

pub struct Slot {
    free: Arc<Mutex<Vec<u32>>>,
    index: u32,
}

impl Slots {
    pub fn new(size: u32) -> Self {
        Self {
            free: Arc::new(Mutex::new((0..size).rev().collect())),
        }
    }

    pub fn take(&self) -> Option<Slot> {
        let index = self.free.lock().expect("slot lock").pop()?;
        Some(Slot {
            free: self.free.clone(),
            index,
        })
    }
}

impl Slot {
    /// The tier label the session's grant carries.
    pub fn tier(&self) -> String {
        format!("slot-{}", self.index)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.free.lock().expect("slot lock").push(self.index);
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
    fn a_sub_cannot_pass_its_cap_and_gets_the_place_back() {
        let counter = SubCounter::default();
        let u1 = SubKey::new("pilot", "u-1", "r-1");
        let u2 = SubKey::new("pilot", "u-2", "r-1");
        let a = counter.acquire(&u1, 2).unwrap();
        let _b = counter.acquire(&u1, 2).unwrap();
        assert!(counter.acquire(&u1, 2).is_none());
        assert!(counter.acquire(&u2, 2).is_some());
        drop(a);
        assert_eq!(counter.held(&u1), 1);
        assert!(counter.acquire(&u1, 2).is_some());
    }

    #[test]
    fn a_zero_cap_means_no_cap() {
        let counter = SubCounter::default();
        let key = SubKey::new("pilot", "u", "r-1");
        let guards: Vec<_> = (0..50).map(|_| counter.acquire(&key, 0).unwrap()).collect();
        assert_eq!(counter.held(&key), 50);
        drop(guards);
        assert_eq!(counter.held(&key), 0);
    }

    #[test]
    fn two_applications_sharing_a_relay_do_not_share_a_participant_count() {
        let counter = SubCounter::default();
        let _a = counter
            .acquire(&SubKey::new("app-a", "u-1", "r-1"), 1)
            .unwrap();
        assert!(
            counter
                .acquire(&SubKey::new("app-b", "u-1", "r-1"), 1)
                .is_some()
        );
        assert!(
            counter
                .acquire(&SubKey::new("app-a", "u-1", "r-2"), 1)
                .is_none()
        );
    }

    #[test]
    fn the_agent_is_counted_per_room_not_across_the_relay() {
        let counter = SubCounter::default();
        let held: Vec<_> = (0..8)
            .map(|room| {
                counter
                    .acquire(&SubKey::new("pilot", AGENT_SUB, &format!("r-{room}")), 1)
                    .expect("one agent session per room")
            })
            .collect();
        assert!(
            counter
                .acquire(&SubKey::new("pilot", AGENT_SUB, "r-0"), 1)
                .is_none()
        );
        drop(held);
    }

    #[test]
    fn a_trusted_proxy_is_an_address_or_a_range() {
        let range: Cidr = "10.1.0.0/16".parse().unwrap();
        assert!(range.contains("10.1.200.3".parse().unwrap()));
        assert!(!range.contains("10.2.0.1".parse().unwrap()));
        let one: Cidr = "172.18.0.2".parse().unwrap();
        assert!(one.contains("172.18.0.2".parse().unwrap()));
        assert!(!one.contains("172.18.0.3".parse().unwrap()));
        let v6: Cidr = "fd00::/8".parse().unwrap();
        assert!(v6.contains("fd12::1".parse().unwrap()));
        // An IPv4 peer seen through a dual-stack socket still matches.
        assert!(one.contains("::ffff:172.18.0.2".parse().unwrap()));
        let mapped: Cidr = "::ffff:10.1.0.0/112".parse().unwrap();
        assert!(mapped.contains("10.1.200.3".parse().unwrap()));
        assert!(mapped.contains("::ffff:10.1.200.3".parse().unwrap()));
        assert!(!mapped.contains("10.2.0.1".parse().unwrap()));
        let mapped_one: Cidr = "::ffff:172.18.0.2".parse().unwrap();
        assert!(mapped_one.contains("172.18.0.2".parse().unwrap()));
        assert!(!mapped_one.contains("172.18.0.3".parse().unwrap()));
        assert!("::ffff:10.0.0.0/80".parse::<Cidr>().is_err());
        assert!("0.0.0.0/0".parse::<Cidr>().unwrap().matches_everything());
        assert!("::/0".parse::<Cidr>().unwrap().matches_everything());
        assert!(!mapped.matches_everything());
        let all: Cidr = "0.0.0.0/0".parse().unwrap();
        assert!(all.contains("203.0.113.9".parse().unwrap()));
        for bad in ["nope", "10.0.0.0/33", "10.0.0.0/x", "::1/129"] {
            assert!(bad.parse::<Cidr>().is_err(), "{bad}");
        }
    }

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

    #[test]
    fn slots_are_reused_and_bounded() {
        let slots = Slots::new(2);
        let a = slots.take().unwrap();
        let b = slots.take().unwrap();
        assert_ne!(a.tier(), b.tier());
        assert!(slots.take().is_none());
        let label = a.tier();
        drop(a);
        assert_eq!(slots.take().unwrap().tier(), label);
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
