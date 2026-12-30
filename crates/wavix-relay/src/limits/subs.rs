//! Live sessions counted per participant.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
