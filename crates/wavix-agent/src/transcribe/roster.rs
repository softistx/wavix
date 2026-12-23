//! Who is heard: one listener per speaker present, up to the cap, and those
//! waiting for a place.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio::task::JoinSet;

use super::MAX_SPEAKERS;
use super::delivery::Utterance;
use super::session::TranscribeParts;
use super::speaker::{Speaker, listen};
use crate::session::{Clock, Options};

/// The listeners of the speakers present.
pub(super) struct Roster {
    pub parts: TranscribeParts,
    pub clock: Arc<dyn Clock>,
    pub options: Options,
    pub started_ms: u64,
    pub out: mpsc::Sender<Utterance>,
    pub present: HashMap<Arc<str>, mpsc::Sender<Bytes>>,
    /// Refused at the cap, in the order they came.
    pub waiting: VecDeque<Arc<str>>,
    /// Whose listener already stopped by itself once.
    pub restarted: HashSet<Arc<str>>,
    /// Whose listener stopped twice, so it is logged once.
    pub given_up: HashSet<Arc<str>>,
    pub tasks: JoinSet<()>,
}

impl Roster {
    pub fn join(&mut self, name: Arc<str>) {
        if self.present.contains_key(&name) || self.waiting.contains(&name) {
            return;
        }
        if self.present.len() >= MAX_SPEAKERS {
            self.parts.metrics.speaker_refused();
            self.waiting.push_back(name);
            return;
        }
        let vad = self.parts.vads.make();
        let stt = self.parts.stts.make(&self.parts.context.language);
        let (Ok(vad), Ok(stt)) = (vad, stt) else {
            eprintln!("wavix-agent: no model for {name}");
            return;
        };
        let speaker = Speaker {
            name: name.clone(),
            clock: self.clock.clone(),
            started_ms: self.started_ms,
            options: self.options,
            out: self.out.clone(),
            metrics: self.parts.metrics.clone(),
        };
        let (frames, inbound) = mpsc::channel(256);
        self.tasks.spawn(listen(speaker, vad, stt, inbound));
        self.present.insert(name, frames);
    }

    /// Closing its channel makes the listener flush and end.
    pub fn leave(&mut self, name: &str) {
        self.waiting.retain(|waiting| &**waiting != name);
        self.restarted.remove(name);
        self.given_up.remove(name);
        if self.present.remove(name).is_none() {
            return;
        }
        // One whose models do not load leaves the place to the next.
        while self.present.len() < MAX_SPEAKERS
            && let Some(next) = self.waiting.pop_front()
        {
            self.join(next);
        }
    }

    pub fn frame(&mut self, name: Arc<str>, object: Bytes) {
        let Some(frames) = self.present.get(&name) else {
            return;
        };
        // A full queue drops the frame; a closed one means the listener gave
        // up (its detector failed), so it gets one new one.
        if let Err(TrySendError::Closed(_)) = frames.try_send(object) {
            if self.restarted.insert(name.clone()) {
                self.present.remove(&name);
                self.join(name);
            } else if self.given_up.insert(name.clone()) {
                eprintln!("wavix-agent: no longer listening to {name}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::manager::VadFactory;
    use crate::metrics::Metrics;
    use crate::session::SessionContext;
    use crate::sink::{PostError, Segment, Sink};
    use crate::testing::{ManualClock, ScriptedSttFactory, encode_object_stream, tone};
    use crate::vad::Vad;

    struct Deaf;

    impl Vad for Deaf {
        fn probability(&mut self, _: &[f32]) -> anyhow::Result<f32> {
            anyhow::bail!("broken detector")
        }
        fn reset(&mut self) {}
    }

    #[derive(Default)]
    struct DeafFactory(AtomicUsize);

    impl VadFactory for DeafFactory {
        fn make(&self) -> anyhow::Result<Box<dyn Vad>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(Deaf))
        }
    }

    struct Nowhere;

    impl Sink for Nowhere {
        fn post(&self, _: Segment) -> Pin<Box<dyn Future<Output = Result<(), PostError>> + Send>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn roster(vads: Arc<DeafFactory>) -> Roster {
        let (out, _) = mpsc::channel(1);
        Roster {
            parts: TranscribeParts {
                vads,
                stts: Arc::new(ScriptedSttFactory("a", "b")),
                sink: Arc::new(Nowhere),
                context: SessionContext {
                    session: "s-1".into(),
                    room: "r-1".into(),
                    language: "en".into(),
                },
                metrics: Arc::new(Metrics::default()),
            },
            clock: Arc::new(ManualClock::default()),
            options: Options::default(),
            started_ms: 0,
            out,
            present: HashMap::new(),
            waiting: VecDeque::new(),
            restarted: HashSet::new(),
            given_up: HashSet::new(),
            tasks: JoinSet::new(),
        }
    }

    #[tokio::test]
    async fn a_speaker_over_the_cap_is_heard_once_a_place_frees() {
        let mut roster = roster(Arc::default());
        for n in 0..=MAX_SPEAKERS {
            roster.join(format!("u-{n}").into());
        }
        let late: Arc<str> = format!("u-{MAX_SPEAKERS}").into();
        roster.join(late.clone());
        assert!(!roster.present.contains_key(&late));
        assert_eq!(roster.waiting.len(), 1);

        roster.leave("u-0");

        assert!(roster.present.contains_key(&late));
        assert!(roster.waiting.is_empty());
    }

    #[tokio::test]
    async fn a_listener_that_stops_is_replaced_once() {
        let vads = Arc::new(DeafFactory::default());
        let mut roster = roster(vads.clone());
        let name: Arc<str> = "u-ada".into();
        roster.join(name.clone());
        let objects = encode_object_stream(&tone(48_000, 440.0, 0.5, 0.2), 0);

        for _ in 0..3 {
            for object in &objects {
                roster.frame(name.clone(), Bytes::from(object.clone()));
            }
            let ended =
                tokio::time::timeout(std::time::Duration::from_secs(5), roster.tasks.join_next());
            if ended.await.expect("the listener stops").is_none() {
                break;
            }
        }

        assert_eq!(vads.0.load(Ordering::Relaxed), 2);
    }
}
