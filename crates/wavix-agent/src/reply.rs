//! The reply slot: the one reply in flight, the user speech that may cut it,
//! and what the next brain request says about a reply that was cut.

use tokio::sync::mpsc;
use wavix_proto::{AgentState, Event};

use crate::bargein::{Candidate, Progress};
use crate::brain::Interrupted;
use crate::metrics::Metrics;
use crate::turn::AbortOnDrop;
use std::sync::Arc;

/// The reply in flight: its task, what it says and how far it has played.
pub(crate) struct ActiveReply {
    pub(crate) task: AbortOnDrop,
    pub(crate) progress: Arc<Progress>,
    /// The user turn it answers, and its audio group.
    pub(crate) turn: u32,
    pub(crate) group: u64,
}

impl ActiveReply {
    /// The voice is playing (not only the brain thinking).
    pub fn speaking(&self) -> bool {
        self.task.running() && self.progress.started()
    }

    /// The task has not finished: the brain is thinking or the voice playing.
    fn live(&self) -> bool {
        self.task.running()
    }
}

/// Holds the reply in flight and the barge-in bookkeeping around it.
#[derive(Default)]
pub(crate) struct ReplySlot {
    reply: Option<ActiveReply>,
    /// User speech over the reply (thinking or speaking), not yet known to
    /// be a barge-in.
    barge: Option<Candidate>,
    /// What the next brain request says about the reply that was cut off.
    interrupted: Option<Interrupted>,
    /// Audio groups handed out so far (a reply's group is its number).
    groups: u64,
}

impl ReplySlot {
    /// The next reply's audio group.
    pub fn next_group(&mut self) -> u64 {
        self.groups += 1;
        self.groups
    }

    /// Puts a new reply in the slot. The reply it replaces must already have
    /// been cut with [`cut_live`](Self::cut_live), so the brain hears about
    /// it. `user_speaking`: the user is talking right now, so that speech is a
    /// candidate barge-in over the new reply (it began before the reply did,
    /// so `speech_start` found nothing to open one on).
    pub fn start(&mut self, reply: ActiveReply, user_speaking: bool) {
        self.reply = Some(reply);
        // A candidate left by speech that has ended must not cut the new reply.
        self.barge = user_speaking.then(Candidate::new);
    }

    /// A new reply is about to replace the one in the slot: when that one is
    /// still in flight, it is cut off like a barge-in (`interrupted` for the
    /// client, what was heard for the next brain request).
    pub async fn cut_live(
        &mut self,
        metrics: &Metrics,
        events: &mpsc::Sender<Event>,
    ) -> Result<(), ()> {
        match self.reply.take() {
            Some(old) if old.live() => self.cut(old, metrics, events).await,
            _ => Ok(()),
        }
    }

    /// A reply is in flight: the brain thinking or the voice playing.
    pub fn live(&self) -> bool {
        self.reply.as_ref().is_some_and(ActiveReply::live)
    }

    /// The cut-off note for the next brain request, once.
    pub fn take_interrupted(&mut self) -> Option<Interrupted> {
        self.interrupted.take()
    }

    /// The voice is playing a reply.
    pub fn speaking(&self) -> bool {
        self.reply.as_ref().is_some_and(ActiveReply::speaking)
    }

    /// The user starts speaking: over a reply that is still in flight (the
    /// brain thinking or the voice playing) that is only a candidate until
    /// it is long enough and has words. A cough drops the candidate, never
    /// the reply.
    pub fn speech_start(&mut self) {
        self.barge = self
            .reply
            .as_ref()
            .is_some_and(ActiveReply::live)
            .then(Candidate::new);
    }

    /// The detector's speech length so far, voiced windows only.
    pub fn observe(&mut self, speech_ms: u32) {
        if let Some(c) = self.barge.as_mut() {
            c.observe(speech_ms);
        }
    }

    /// The speech to text produced `text` for the current turn.
    pub fn partial(&mut self, text: &str) {
        if let Some(c) = self.barge.as_mut() {
            c.partial(text);
        }
    }

    /// The turn's final has words: the user was talking, however short.
    pub fn confirm(&mut self, text: &str) {
        if let Some(c) = self.barge.as_mut().filter(|_| !text.is_empty()) {
            c.partial(text);
            c.confirm();
        }
    }

    /// A final of an earlier turn is about to replace a speaking reply: that
    /// is a barge-in too.
    pub fn confirm_earlier(&mut self, text: &str) {
        let mut c = Candidate::new();
        c.partial(text);
        c.confirm();
        self.barge = Some(c);
    }

    /// The speech over the reply ended without being a turn (a cough): the
    /// reply goes on.
    pub fn forget_candidate(&mut self) {
        self.barge = None;
    }

    /// Cuts the reply off when the candidate has qualified. A speaking reply:
    /// the audio group ends, the brain request is aborted (both by dropping
    /// the reply), `interrupted` says how much was played and the agent
    /// listens; the text the user heard goes to the next brain request. A
    /// reply still thinking: nothing was heard, it is dropped, the agent
    /// listens and the next request says so with an empty `heardText`.
    /// Err: the events channel closed.
    pub async fn cut_off(
        &mut self,
        metrics: &Metrics,
        events: &mpsc::Sender<Event>,
    ) -> Result<(), ()> {
        if !self.barge.as_ref().is_some_and(Candidate::qualifies) {
            return Ok(());
        }
        self.barge = None;
        if !self.reply.as_ref().is_some_and(ActiveReply::live) {
            return Ok(());
        }
        let Some(cut) = self.reply.take() else {
            return Ok(());
        };
        self.cut(cut, metrics, events).await
    }

    async fn cut(
        &mut self,
        cut: ActiveReply,
        metrics: &Metrics,
        events: &mpsc::Sender<Event>,
    ) -> Result<(), ()> {
        let (turn, group) = (cut.turn, cut.group);
        if !cut.progress.started() {
            drop(cut);
            self.interrupted = Some(Interrupted {
                turn,
                heard_text: String::new(),
            });
            return send_listening(events).await;
        }
        let now = tokio::time::Instant::now();
        let played_ms = cut.progress.played_ms(now);
        let heard_text = cut.progress.heard_text(now);
        // Dropping the reply stops the voice, drops its queue and ends the group.
        drop(cut);
        self.interrupted = Some(Interrupted { turn, heard_text });
        metrics.barge_in();
        let sent = events
            .send(Event::Interrupted {
                group_id: group,
                played_ms,
            })
            .await;
        let listening = send_listening(events).await;
        if sent.is_err() || listening.is_err() {
            return Err(());
        }
        Ok(())
    }
}

async fn send_listening(events: &mpsc::Sender<Event>) -> Result<(), ()> {
    events
        .send(Event::State {
            state: AgentState::Listening,
        })
        .await
        .map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A reply that never finishes, whose audio began `played` ago.
    fn playing(turn: u32, group: u64, played: Duration) -> ActiveReply {
        let progress = Arc::new(Progress::default());
        progress.spoken("One two three four.", 1_000);
        progress.anchor(tokio::time::Instant::now() - played);
        ActiveReply {
            task: AbortOnDrop(tokio::spawn(std::future::pending())),
            progress,
            turn,
            group,
        }
    }

    #[tokio::test]
    async fn a_new_reply_clears_a_stale_barge_candidate_when_the_user_is_silent() {
        let mut slot = ReplySlot::default();
        slot.start(playing(1, 1, Duration::ZERO), true);
        assert!(slot.barge.is_some());
        slot.start(playing(2, 2, Duration::ZERO), false);
        assert!(
            slot.barge.is_none(),
            "a stale candidate would cut the reply"
        );
    }

    #[tokio::test]
    async fn a_reply_that_replaces_a_live_one_cuts_it_like_a_barge_in() {
        let metrics = Metrics::default();
        let (events, mut rx) = mpsc::channel(8);
        let mut slot = ReplySlot::default();
        slot.start(playing(1, 1, Duration::from_millis(500)), false);

        slot.cut_live(&metrics, &events).await.unwrap();
        slot.start(playing(2, 2, Duration::ZERO), false);

        let first = rx.recv().await.unwrap();
        assert!(
            matches!(first, Event::Interrupted { group_id: 1, .. }),
            "{first:?}"
        );
        assert!(matches!(
            rx.recv().await.unwrap(),
            Event::State {
                state: AgentState::Listening
            }
        ));
        let said = slot.take_interrupted().expect("the brain is told");
        assert_eq!(said.turn, 1);
        assert_eq!(said.heard_text, "One two");
        assert_eq!(metrics.barge_ins(), 1);
    }

    #[tokio::test]
    async fn an_empty_slot_is_not_a_cut() {
        let metrics = Metrics::default();
        let (events, mut rx) = mpsc::channel(8);
        let mut slot = ReplySlot::default();
        slot.cut_live(&metrics, &events).await.unwrap();
        assert!(rx.try_recv().is_err());
        assert!(slot.take_interrupted().is_none());
    }

    #[tokio::test]
    async fn speech_already_under_way_when_a_reply_starts_can_cut_it() {
        let metrics = Metrics::default();
        let (events, mut rx) = mpsc::channel(8);
        let mut slot = ReplySlot::default();
        // The user began talking before any reply existed: no candidate yet.
        slot.speech_start();
        slot.start(playing(1, 1, Duration::from_millis(100)), true);
        slot.observe(400);
        slot.partial("wait");
        slot.cut_off(&metrics, &events).await.unwrap();
        assert!(matches!(
            rx.recv().await.unwrap(),
            Event::Interrupted { group_id: 1, .. }
        ));
        assert_eq!(metrics.barge_ins(), 1);
    }

    #[tokio::test]
    async fn without_that_speech_the_reply_goes_on() {
        let metrics = Metrics::default();
        let (events, mut rx) = mpsc::channel(8);
        let mut slot = ReplySlot::default();
        slot.start(playing(1, 1, Duration::from_millis(100)), false);
        slot.observe(400);
        slot.partial("wait");
        slot.cut_off(&metrics, &events).await.unwrap();
        assert!(rx.try_recv().is_err());
    }
}
