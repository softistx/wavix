//! The pool of stats slots, one per live session.

use std::sync::{Arc, Mutex};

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
