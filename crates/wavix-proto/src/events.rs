//! Messages on the `events` track (JSON lines). v0 slice 1 defines the
//! round-trip probes; later slices add `state`, `transcript` and the rest.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    /// A round-trip probe: `id` correlates, `t` is the sender's clock in ms.
    Ping { id: u32, t: f64 },
    /// The echo of a `Ping`, with the same `id` and `t`.
    Pong { id: u32, t: f64 },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Case {
        json: String,
    }

    #[test]
    fn fixtures_round_trip() {
        let raw = include_str!("../fixtures/events.json");
        let cases: Vec<Case> = serde_json::from_str(raw).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let event: Event = serde_json::from_str(&case.json).unwrap();
            assert_eq!(serde_json::to_string(&event).unwrap(), case.json);
        }
    }
}
