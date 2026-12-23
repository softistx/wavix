//! Which utterances are turns: who the agent is answering, whether it was
//! named, the follow-up window, and what was said before.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::address::Address;
use crate::brain::ContextUtterance;

/// An utterance that is a turn.
#[derive(Debug, PartialEq)]
pub(super) struct Turn {
    /// The configured name it was addressed to.
    pub addressed: Option<String>,
    /// What was said before it.
    pub context: Vec<ContextUtterance>,
}

pub(super) struct Floor {
    address: Option<Address>,
    /// How many utterances `recent` keeps.
    keep: usize,
    recent: VecDeque<ContextUtterance>,
    /// Whose turn the latest reply answers.
    answered: Option<Arc<str>>,
    /// When that reply's follow-up window closes, once it has ended.
    follow_until: Option<u64>,
}

impl Floor {
    pub fn new(address: Option<Address>, keep: usize) -> Self {
        Self {
            address,
            keep,
            recent: VecDeque::new(),
            answered: None,
            follow_until: None,
        }
    }

    pub fn is_answering(&self, speaker: &str) -> bool {
        self.answered.as_deref() == Some(speaker)
    }

    /// `text` names the agent.
    pub fn names_agent(&self, text: &str) -> bool {
        self.address
            .as_ref()
            .is_some_and(|a| a.named(text).is_some())
    }

    /// Notes whether the reply is still in flight at `now_ms` (of the
    /// session): its end opens the follow-up window.
    pub fn observe(&mut self, reply_live: bool, now_ms: u64) {
        let Some(address) = &self.address else { return };
        if !reply_live && self.answered.is_some() {
            self.follow_until
                .get_or_insert(now_ms + address.follow_up_ms);
        }
    }

    /// Takes one final utterance, and says whether it is a turn. With an
    /// address: it names the agent, or it follows up on the reply to its
    /// speaker. Without one: anything, except from somebody else while a
    /// reply is in flight.
    pub fn hear(
        &mut self,
        speaker: &Arc<str>,
        said: ContextUtterance,
        reply_live: bool,
    ) -> Option<Turn> {
        let same = self.is_answering(speaker);
        let addressed = match &self.address {
            Some(address) => {
                let named = address.named(&said.text).map(str::to_string);
                let follows = same
                    && address.follow_up_ms > 0
                    && (reply_live || self.follow_until.is_some_and(|t| said.start_ms <= t));
                (named.is_some() || follows).then_some(named)
            }
            None => (same || !reply_live).then_some(None),
        };
        let turn = addressed.map(|addressed| Turn {
            addressed,
            context: self.recent.iter().cloned().collect(),
        });
        if turn.is_some() {
            self.answered = Some(speaker.clone());
            self.follow_until = None;
        }
        if self.keep > 0 {
            if self.recent.len() == self.keep {
                self.recent.pop_front();
            }
            self.recent.push_back(said);
        }
        turn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(speaker: &str, text: &str, start_ms: u64) -> (Arc<str>, ContextUtterance) {
        let utterance = ContextUtterance {
            speaker: speaker.into(),
            text: text.into(),
            start_ms,
            end_ms: start_ms + 500,
        };
        (speaker.into(), utterance)
    }

    fn hear(floor: &mut Floor, speaker: &str, text: &str, at: u64, live: bool) -> Option<Turn> {
        let (speaker, utterance) = said(speaker, text, at);
        floor.hear(&speaker, utterance, live)
    }

    fn named(follow_up_ms: u64, keep: usize) -> Floor {
        let address = Address {
            names: vec!["Marvin".into()],
            follow_up_ms,
        };
        Floor::new(Some(address), keep)
    }

    #[test]
    fn only_an_utterance_that_names_the_agent_is_a_turn() {
        let mut floor = named(0, 0);
        assert!(hear(&mut floor, "u-ada", "what a day", 0, false).is_none());
        let turn = hear(&mut floor, "u-ada", "Marvin, the time?", 1_000, false).unwrap();
        assert_eq!(turn.addressed.as_deref(), Some("Marvin"));
        assert!(turn.context.is_empty());
        floor.observe(false, 2_000);
        assert!(hear(&mut floor, "u-ada", "and the date?", 2_000, false).is_none());
    }

    #[test]
    fn its_speaker_may_follow_up_for_a_while_after_the_reply() {
        let mut floor = named(3_000, 0);
        hear(&mut floor, "u-ada", "Marvin, the time?", 0, false).unwrap();
        floor.observe(true, 500);
        floor.observe(false, 4_000);
        assert!(hear(&mut floor, "u-bob", "and me?", 5_000, false).is_none());
        let turn = hear(&mut floor, "u-ada", "and the date?", 6_900, false).unwrap();
        assert_eq!(turn.addressed, None);
        floor.observe(false, 8_000);
        assert!(hear(&mut floor, "u-ada", "never mind", 11_001, false).is_none());
    }

    #[test]
    fn a_follow_up_may_cut_into_the_reply() {
        let mut floor = named(3_000, 0);
        hear(&mut floor, "u-ada", "Marvin, the time?", 0, false).unwrap();
        floor.observe(true, 500);
        assert!(hear(&mut floor, "u-ada", "no, the date", 600, true).is_some());
    }

    #[test]
    fn without_a_name_others_do_not_take_over_a_reply_in_flight() {
        let mut floor = Floor::new(None, 0);
        hear(&mut floor, "u-ada", "hello", 0, false).unwrap();
        assert!(hear(&mut floor, "u-bob", "me too", 100, true).is_none());
        assert!(floor.is_answering("u-ada"));
        assert!(hear(&mut floor, "u-ada", "wait", 200, true).is_some());
        assert!(hear(&mut floor, "u-bob", "me now", 300, false).is_some());
    }

    #[test]
    fn a_turn_carries_the_last_utterances_of_anyone_before_it() {
        let mut floor = named(0, 2);
        for (speaker, text) in [("u-ada", "one"), ("u-bob", "two"), ("u-cy", "three")] {
            assert!(hear(&mut floor, speaker, text, 0, false).is_none());
        }
        let turn = hear(&mut floor, "u-ada", "Marvin?", 900, false).unwrap();
        let heard: Vec<&str> = turn.context.iter().map(|u| u.text.as_str()).collect();
        assert_eq!(heard, ["two", "three"]);
    }
}
