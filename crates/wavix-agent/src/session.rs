//! One session: the agent in a room, listening to one user.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{Notify, mpsc};
use wavix_proto::{AgentState, Event, SpeechPhase};

use crate::audio::Pipeline;
use crate::vad::{Listener, TurnRules, Vad, VadEvent};

/// A source of milliseconds, injected so tests move time by hand.
pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
}

/// The real clock: milliseconds since it was created.
pub struct SystemClock(std::time::Instant);

impl SystemClock {
    pub fn new() -> Self {
        Self(std::time::Instant::now())
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

/// What the link to the room tells the session.
#[derive(Debug)]
pub enum Inbound {
    /// One object of the user's `audio` track (header and Opus payload).
    Frame(Bytes),
    /// The user's audio is being received.
    UserJoined,
    /// The user's audio ended (or never came).
    UserLeft,
}

/// The room, as the session sees it. The channel closing means the relay
/// connection is gone.
pub struct Link {
    pub inbound: mpsc::Receiver<Inbound>,
    pub events: mpsc::Sender<Event>,
    /// Keeps the connection's tasks alive for as long as the link.
    pub guard: Box<dyn Send>,
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// `DELETE /sessions/:id`, or the agent shutting down.
    Stopped,
    /// No user for `alone_after`.
    Alone,
    /// The relay connection closed.
    LinkClosed,
    /// The detector failed.
    VadFailed,
}

impl EndReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Alone => "alone",
            Self::LinkClosed => "link-closed",
            Self::VadFailed => "vad-failed",
        }
    }
}

/// Tunables of a session.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The agent leaves after this long without the user (architecture 5).
    pub alone_after: Duration,
    /// How often the session looks at the clock.
    pub tick: Duration,
    pub rules: TurnRules,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            alone_after: Duration::from_secs(30),
            tick: Duration::from_millis(32),
            rules: TurnRules::default(),
        }
    }
}

/// How long without a frame before the clock, not the sender, advances the
/// stream (a sender that stops sending in silence, or that muted).
const IDLE_FILL_AFTER_MS: u64 = 64;

/// Tracks how long the user has been away.
#[derive(Debug)]
pub struct AloneTimer {
    limit_ms: u64,
    since: Option<u64>,
}

impl AloneTimer {
    /// The user is not there yet at `now_ms`.
    pub fn new(limit: Duration, now_ms: u64) -> Self {
        Self {
            limit_ms: limit.as_millis() as u64,
            since: Some(now_ms),
        }
    }

    pub fn user_joined(&mut self) {
        self.since = None;
    }

    pub fn user_left(&mut self, now_ms: u64) {
        self.since.get_or_insert(now_ms);
    }

    pub fn expired(&self, now_ms: u64) -> bool {
        self.since
            .is_some_and(|s| now_ms.saturating_sub(s) >= self.limit_ms)
    }
}

fn wire(event: VadEvent) -> Event {
    match event {
        VadEvent::SpeechStart => Event::Speech {
            phase: SpeechPhase::Start,
            ms: 0,
            turn: false,
        },
        VadEvent::SpeechEnd { speech_ms, turn } => Event::Speech {
            phase: SpeechPhase::End,
            ms: speech_ms,
            turn,
        },
    }
}

/// Runs the session until it ends. `stop` ends it from outside.
pub async fn run(
    mut link: Link,
    vad: Box<dyn Vad>,
    clock: Arc<dyn Clock>,
    options: Options,
    stop: Arc<Notify>,
) -> EndReason {
    let Ok(mut pipeline) = Pipeline::new() else {
        return EndReason::VadFailed;
    };
    let mut listener = Listener::new(vad, options.rules);
    let mut alone = AloneTimer::new(options.alone_after, clock.now_ms());
    let mut samples = Vec::new();
    // The clock reading up to which the stream has been accounted for.
    let mut accounted = clock.now_ms();
    let mut ticker = tokio::time::interval(options.tick);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let _ = link
        .events
        .send(Event::State {
            state: AgentState::Listening,
        })
        .await;

    loop {
        samples.clear();
        tokio::select! {
            biased;
            () = stop.notified() => return EndReason::Stopped,
            inbound = link.inbound.recv() => match inbound {
                None => return EndReason::LinkClosed,
                Some(Inbound::UserJoined) => alone.user_joined(),
                Some(Inbound::UserLeft) => alone.user_left(clock.now_ms()),
                Some(Inbound::Frame(object)) => {
                    // A frame that does not decode is dropped; the stream goes on.
                    if pipeline.push_object(&object, &mut samples).is_ok() {
                        accounted = clock.now_ms();
                    }
                }
            },
            _ = ticker.tick() => {
                let now = clock.now_ms();
                if alone.expired(now) {
                    return EndReason::Alone;
                }
                // No frame for a while while the user was speaking: the sender
                // stopped (DTX, mute), so let the clock carry the stream on.
                if listener.is_speaking() && now.saturating_sub(accounted) >= IDLE_FILL_AFTER_MS {
                    let ms = now - accounted;
                    pipeline.silence((ms * 48) as usize, &mut samples);
                    accounted = now;
                }
            }
        }
        if samples.is_empty() {
            continue;
        }
        match listener.push(&samples) {
            Ok(edges) => {
                for edge in edges {
                    if link.events.send(wire(edge)).await.is_err() {
                        return EndReason::LinkClosed;
                    }
                }
            }
            Err(_) => {
                let _ = link
                    .events
                    .send(Event::Error {
                        code: "vad-failed".into(),
                    })
                    .await;
                return EndReason::VadFailed;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ManualClock, encode_object_stream, noise, tone};
    use crate::vad::RmsVad;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Rig {
        inbound: mpsc::Sender<Inbound>,
        events: mpsc::Receiver<Event>,
        clock: Arc<ManualClock>,
        stop: Arc<Notify>,
        task: tokio::task::JoinHandle<EndReason>,
    }

    fn rig() -> Rig {
        rig_with(Box::new(RmsVad::default()))
    }

    fn rig_with(vad: Box<dyn Vad>) -> Rig {
        let (inbound_tx, inbound) = mpsc::channel(512);
        let (events_tx, events) = mpsc::channel(512);
        let clock = Arc::new(ManualClock::default());
        let stop = Arc::new(Notify::new());
        let link = Link {
            inbound,
            events: events_tx,
            guard: Box::new(()),
        };
        let options = Options {
            tick: Duration::from_millis(5),
            ..Options::default()
        };
        let task = tokio::spawn(run(link, vad, clock.clone(), options, stop.clone()));
        Rig {
            inbound: inbound_tx,
            events,
            clock,
            stop,
            task,
        }
    }

    impl Rig {
        async fn send(&self, pcm: &[f32], start: u32) {
            for object in encode_object_stream(pcm, start) {
                self.inbound
                    .send(Inbound::Frame(object.into()))
                    .await
                    .unwrap();
            }
        }

        async fn next(&mut self) -> Event {
            tokio::time::timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("no event in 5 s")
                .expect("events closed")
        }
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    #[tokio::test]
    async fn it_starts_listening_and_reports_speech_edges() {
        let mut rig = rig();
        assert_eq!(
            rig.next().await,
            Event::State {
                state: AgentState::Listening
            }
        );
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        // 0.6 s of tone (loud for the RMS gate), then 0.4 s of quiet noise.
        let mut pcm = tone(48_000, 600.0, 0.5, 0.6);
        pcm.extend(noise(7, 0.001, 48_000 * 4 / 10));
        rig.send(&pcm, 0).await;
        assert_eq!(
            rig.next().await,
            Event::Speech {
                phase: SpeechPhase::Start,
                ms: 0,
                turn: false
            }
        );
        match rig.next().await {
            Event::Speech {
                phase: SpeechPhase::End,
                ms,
                turn,
            } => {
                assert!(turn && (500..=700).contains(&ms), "{ms}");
            }
            other => panic!("{other:?}"),
        }
        rig.stop.notify_one();
        assert_eq!(rig.task.await.unwrap(), EndReason::Stopped);
    }

    #[tokio::test]
    async fn a_sender_that_stops_is_ended_by_the_clock() {
        let mut rig = rig();
        rig.next().await;
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        rig.send(&tone(48_000, 600.0, 0.5, 0.5), 0).await;
        assert!(matches!(
            rig.next().await,
            Event::Speech {
                phase: SpeechPhase::Start,
                ..
            }
        ));
        settle().await;
        // Nothing else arrives (DTX); a second of clock time passes.
        rig.clock.advance(Duration::from_millis(1_000));
        match rig.next().await {
            Event::Speech {
                phase: SpeechPhase::End,
                turn: true,
                ..
            } => {}
            other => panic!("{other:?}"),
        }
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn a_fake_vad_drives_the_events_without_any_audio_model() {
        struct Scripted(Arc<AtomicBool>);
        impl Vad for Scripted {
            fn probability(&mut self, _: &[f32]) -> anyhow::Result<f32> {
                Ok(if self.0.load(Ordering::SeqCst) {
                    0.9
                } else {
                    0.0
                })
            }
            fn reset(&mut self) {}
        }
        let speaking = Arc::new(AtomicBool::new(true));
        let mut rig = rig_with(Box::new(Scripted(speaking.clone())));
        rig.next().await;
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        // Any audio will do: the fake says "speech" for 0.4 s, then "silence".
        let pcm = tone(48_000, 300.0, 0.01, 0.4);
        rig.send(&pcm, 0).await;
        assert!(matches!(
            rig.next().await,
            Event::Speech {
                phase: SpeechPhase::Start,
                ..
            }
        ));
        speaking.store(false, Ordering::SeqCst);
        rig.send(&pcm, 19_200).await;
        assert!(matches!(
            rig.next().await,
            Event::Speech {
                phase: SpeechPhase::End,
                turn: true,
                ..
            }
        ));
        rig.stop.notify_one();
    }

    #[tokio::test]
    async fn the_agent_leaves_after_30_seconds_alone() {
        let rig = rig();
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        settle().await;
        rig.inbound.send(Inbound::UserLeft).await.unwrap();
        settle().await;
        rig.clock.advance(Duration::from_millis(29_900));
        settle().await;
        assert!(!rig.task.is_finished(), "left at 29.9 s");
        rig.clock.advance(Duration::from_millis(200));
        let reason = tokio::time::timeout(Duration::from_secs(2), rig.task)
            .await
            .expect("still there at 30.1 s")
            .unwrap();
        assert_eq!(reason, EndReason::Alone);
    }

    #[tokio::test]
    async fn a_user_who_never_comes_is_waited_for_30_seconds_only() {
        let rig = rig();
        settle().await;
        rig.clock.advance(Duration::from_secs(31));
        let reason = tokio::time::timeout(Duration::from_secs(2), rig.task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reason, EndReason::Alone);
    }

    #[tokio::test]
    async fn a_user_who_comes_back_resets_the_wait() {
        let rig = rig();
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        rig.inbound.send(Inbound::UserLeft).await.unwrap();
        settle().await;
        rig.clock.advance(Duration::from_secs(20));
        rig.inbound.send(Inbound::UserJoined).await.unwrap();
        settle().await;
        rig.clock.advance(Duration::from_secs(20));
        settle().await;
        assert!(!rig.task.is_finished());
        rig.stop.notify_one();
        assert_eq!(rig.task.await.unwrap(), EndReason::Stopped);
    }

    #[tokio::test]
    async fn a_closed_link_ends_the_session() {
        let rig = rig();
        drop(rig.inbound);
        assert_eq!(rig.task.await.unwrap(), EndReason::LinkClosed);
    }

    #[test]
    fn the_alone_timer_is_pure() {
        let mut t = AloneTimer::new(Duration::from_secs(30), 1_000);
        assert!(!t.expired(30_999));
        assert!(t.expired(31_000));
        t.user_joined();
        assert!(!t.expired(1_000_000));
        t.user_left(5_000);
        t.user_left(9_000); // a second "left" does not restart the wait
        assert!(t.expired(35_000));
    }
}
