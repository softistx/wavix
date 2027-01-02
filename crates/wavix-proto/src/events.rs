//! Messages on the `events` track: one JSON object per frame (one frame per
//! group). The schema is mirrored in `packages/wavix-client/src/events.ts`;
//! both read `fixtures/events.json`, so the two never drift.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What the agent is doing, from the user's side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentState {
    /// Waiting for, or hearing, the user.
    Listening,
    /// The turn is over; the brain is working on an answer.
    Thinking,
    /// The agent's audio is playing.
    Speaking,
}

/// Whether a transcript may still change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptKind {
    Partial,
    Final,
}

/// The edge of a stretch of speech the voice activity detector heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechPhase {
    Start,
    End,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    /// A round-trip probe: `id` correlates, `t` is the sender's clock in ms.
    Ping { id: u32, t: f64 },
    /// The echo of a `Ping`, with the same `id` and `t`.
    Pong { id: u32, t: f64 },
    /// The agent's state changed.
    State { state: AgentState },
    /// What the agent heard the user say in the turn `turn`.
    Transcript {
        kind: TranscriptKind,
        turn: u32,
        text: String,
        /// Who said it, `u-<id>`, when a session tells speakers apart.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speaker: Option<String>,
    },
    /// A sentence of the agent's answer, as it is being spoken.
    Reply {
        turn: u32,
        sentence: u32,
        text: String,
    },
    /// The user cut the agent off; `played_ms` of the audio group were heard.
    Interrupted {
        #[serde(rename = "groupId")]
        group_id: u64,
        #[serde(rename = "playedMs")]
        played_ms: u32,
    },
    /// Milliseconds spent per pipeline stage in the turn `turn`.
    Latency {
        turn: u32,
        stages: BTreeMap<String, u32>,
    },
    /// Something failed: a stable code, never a provider's text.
    Error { code: String },
    /// The voice activity detector heard speech start, or end after `ms` of it.
    /// `turn` is true on an `end` long enough to be a turn (see the agent's
    /// end-of-turn rule); a shorter blip ends with `turn: false`.
    Speech {
        phase: SpeechPhase,
        ms: u32,
        turn: bool,
    },
    /// A session that asked for a natural voice: whether the next sentence
    /// uses it, how many characters of text were sent to its provider so far,
    /// and why not any more (`stopped`, `refused`, `unavailable`).
    Voice {
        natural: bool,
        characters: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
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

    #[test]
    fn fixtures_cover_every_type() {
        let raw = include_str!("../fixtures/events.json");
        let cases: Vec<Case> = serde_json::from_str(raw).unwrap();
        let mut types: Vec<String> = cases
            .iter()
            .map(|c| {
                let v: serde_json::Value = serde_json::from_str(&c.json).unwrap();
                v["type"].as_str().unwrap().to_string()
            })
            .collect();
        types.sort();
        types.dedup();
        assert_eq!(
            types,
            [
                "error",
                "interrupted",
                "latency",
                "ping",
                "pong",
                "reply",
                "speech",
                "state",
                "transcript",
                "voice"
            ]
        );
    }

    #[test]
    fn unknown_types_and_states_are_refused() {
        assert!(serde_json::from_str::<Event>(r#"{"type":"nope"}"#).is_err());
        assert!(serde_json::from_str::<Event>(r#"{"type":"state","state":"asleep"}"#).is_err());
    }
}
