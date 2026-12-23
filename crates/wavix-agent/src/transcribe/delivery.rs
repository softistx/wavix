//! Numbers a session's utterances and posts them to its sink, one at a time
//! and in order, retrying what is worth retrying.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::metrics::Metrics;
use crate::sink::{PostError, Segment, Sink};

/// Waits before each new attempt at one segment.
pub(super) const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

/// Utterances waiting for the sink.
const DELIVERY_QUEUE: usize = 256;
/// How long an ending session may take to transcribe and post what is left;
/// under the shutdown's wait for the sessions.
pub(crate) const FLUSH: Duration = Duration::from_secs(4);

/// A delivery under way.
pub(crate) struct Posting {
    pub utterances: mpsc::Sender<Utterance>,
    pub give_up: oneshot::Sender<()>,
    pub task: tokio::task::JoinHandle<()>,
}

impl Posting {
    pub fn start(delivery: Delivery) -> Self {
        let (utterances, queued) = mpsc::channel(DELIVERY_QUEUE);
        let (give_up, given_up) = oneshot::channel();
        Self {
            utterances,
            give_up,
            task: tokio::spawn(delivery.run(queued, given_up)),
        }
    }
}

/// What a speaker said, before it has a number.
#[derive(Clone)]
pub(crate) struct Utterance {
    pub speaker: Arc<str>,
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

pub(crate) struct Delivery {
    pub sink: Arc<dyn Sink>,
    pub session: String,
    pub room: String,
    pub language: String,
    pub metrics: Arc<Metrics>,
}

impl Delivery {
    /// Posts until the channel closes and is empty, or until `give_up`; what
    /// is left then counts as lost.
    pub async fn run(
        self,
        mut utterances: mpsc::Receiver<Utterance>,
        mut give_up: oneshot::Receiver<()>,
    ) {
        let mut number = 0;
        loop {
            let utterance = tokio::select! {
                biased;
                _ = &mut give_up => break,
                next = utterances.recv() => match next {
                    Some(utterance) => utterance,
                    None => return,
                },
            };
            number += 1;
            let segment = Segment {
                session: self.session.clone(),
                room: self.room.clone(),
                speaker: utterance.speaker.to_string(),
                segment: number,
                language: self.language.clone(),
                text: utterance.text,
                start_ms: utterance.start_ms,
                end_ms: utterance.end_ms,
            };
            tokio::select! {
                biased;
                _ = &mut give_up => {
                    self.lost(number);
                    break;
                }
                posted = self.post(segment) => if posted {
                    self.metrics.segment_posted();
                } else {
                    self.lost(number);
                },
            }
        }
        utterances.close();
        while utterances.try_recv().is_ok() {
            self.metrics.segment_lost();
        }
    }

    fn lost(&self, number: u64) {
        // The number only: the text is what someone said.
        eprintln!(
            "wavix-agent: session {} segment {number} was not delivered",
            self.session
        );
        self.metrics.segment_lost();
    }

    async fn post(&self, segment: Segment) -> bool {
        let mut delays = RETRY_DELAYS.iter();
        loop {
            match self.sink.post(segment.clone()).await {
                Ok(()) => return true,
                Err(PostError::Refused) => return false,
                Err(PostError::Retry) => match delays.next() {
                    Some(delay) => tokio::time::sleep(*delay).await,
                    None => return false,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    use super::*;

    /// Answers each post with the next scripted result, then accepts.
    struct Scripted {
        answers: Mutex<Vec<PostError>>,
        posts: Mutex<Vec<(u64, String)>>,
    }

    impl Sink for Scripted {
        fn post(
            &self,
            segment: Segment,
        ) -> Pin<Box<dyn Future<Output = Result<(), PostError>> + Send>> {
            self.posts
                .lock()
                .unwrap()
                .push((segment.segment, segment.text));
            let mut answers = self.answers.lock().unwrap();
            let answer = (!answers.is_empty()).then(|| answers.remove(0));
            Box::pin(async move { answer.map_or(Ok(()), Err) })
        }
    }

    async fn deliver(answers: Vec<PostError>, texts: &[&str]) -> (Arc<Scripted>, Arc<Metrics>) {
        let sink = Arc::new(Scripted {
            answers: Mutex::new(answers),
            posts: Mutex::new(Vec::new()),
        });
        let metrics = Arc::new(Metrics::default());
        let (tx, rx) = mpsc::channel(8);
        for text in texts {
            let utterance = Utterance {
                speaker: "u-ada".into(),
                text: (*text).into(),
                start_ms: 0,
                end_ms: 1,
            };
            assert!(tx.send(utterance).await.is_ok());
        }
        drop(tx);
        let (_keep, give_up) = oneshot::channel();
        Delivery {
            sink: sink.clone(),
            session: "s-1".into(),
            room: "r-1".into(),
            language: "fr".into(),
            metrics: metrics.clone(),
        }
        .run(rx, give_up)
        .await;
        (sink, metrics)
    }

    fn posts(sink: &Scripted) -> Vec<(u64, String)> {
        sink.posts.lock().unwrap().clone()
    }

    #[tokio::test(start_paused = true)]
    async fn a_retried_segment_keeps_its_number_and_the_order_holds() {
        let (sink, metrics) =
            deliver(vec![PostError::Retry, PostError::Retry], &["one", "two"]).await;
        let one = (1, "one".to_string());
        assert_eq!(
            posts(&sink),
            [one.clone(), one.clone(), one, (2, "two".to_string())]
        );
        assert_eq!(metrics.segments_posted_total(), 2);
        assert_eq!(metrics.segments_lost_total(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_segment_is_not_sent_again() {
        let (sink, metrics) = deliver(vec![PostError::Refused], &["one", "two"]).await;
        assert_eq!(
            posts(&sink),
            [(1, "one".to_string()), (2, "two".to_string())]
        );
        assert_eq!(metrics.segments_lost_total(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn giving_up_counts_every_unsent_segment() {
        let sink = Arc::new(Scripted {
            answers: Mutex::new((0..4).map(|_| PostError::Retry).collect()),
            posts: Mutex::new(Vec::new()),
        });
        let metrics = Arc::new(Metrics::default());
        let (tx, rx) = mpsc::channel(8);
        for text in ["one", "two", "three"] {
            let utterance = Utterance {
                speaker: "u-ada".into(),
                text: text.into(),
                start_ms: 0,
                end_ms: 1,
            };
            assert!(tx.send(utterance).await.is_ok());
        }
        let (stop, give_up) = oneshot::channel();
        let delivery = Delivery {
            sink,
            session: "s-1".into(),
            room: "r-1".into(),
            language: "fr".into(),
            metrics: metrics.clone(),
        };
        let task = tokio::spawn(delivery.run(rx, give_up));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(stop.send(()).is_ok());
        task.await.unwrap();
        assert_eq!(metrics.segments_lost_total(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn retries_end() {
        let (sink, metrics) = deliver(
            (0..=RETRY_DELAYS.len()).map(|_| PostError::Retry).collect(),
            &["one"],
        )
        .await;
        assert_eq!(posts(&sink).len(), RETRY_DELAYS.len() + 1);
        assert_eq!(metrics.segments_lost_total(), 1);
    }
}
