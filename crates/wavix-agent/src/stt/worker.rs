//! Runs a [`SpeechToText`] on its own thread, so a long inference never
//! stalls the session's audio loop. Commands run in order; every answer
//! carries the turn it belongs to.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};

use tokio::sync::mpsc;

use super::SpeechToText;

/// Audio waiting for the model, at most this many 16 kHz samples (20 s). A
/// model that falls further behind than that is not catching up: new audio is
/// dropped (and counted) rather than queued without limit.
pub const MAX_BACKLOG: usize = 16_000 * 20;

enum Command {
    Begin(u32),
    /// Samples and their turn's cancellation flag.
    Audio(Vec<f32>, Arc<AtomicBool>),
    Finish,
    Cancel,
}

/// What the worker found.
#[derive(Debug, PartialEq, Eq)]
pub enum Output {
    Partial {
        turn: u32,
        text: String,
    },
    Final {
        turn: u32,
        text: String,
    },
    /// The model failed; the turn in progress is lost.
    Failed {
        turn: u32,
    },
}

/// The session's end of the worker. Dropping it stops the thread.
pub struct SttWorker {
    commands: std_mpsc::Sender<Command>,
    /// Samples sent and not yet processed.
    backlog: Arc<AtomicUsize>,
    /// Set by `cancel`: the audio of that turn still queued is skipped. Each
    /// turn has its own, so an earlier turn that ended normally and is still
    /// queued is decoded whole.
    dropped: Mutex<Arc<AtomicBool>>,
    pub outputs: mpsc::UnboundedReceiver<Output>,
}

impl SttWorker {
    pub fn spawn(mut stt: Box<dyn SpeechToText>) -> Self {
        let (commands, inbox) = std_mpsc::channel::<Command>();
        let (out, outputs) = mpsc::unbounded_channel();
        let backlog = Arc::new(AtomicUsize::new(0));
        let queued = backlog.clone();
        std::thread::Builder::new()
            .name("wavix-stt".into())
            .spawn(move || {
                let mut turn = 0;
                let mut broken = false;
                while let Ok(command) = inbox.recv() {
                    let sent = match command {
                        Command::Begin(n) => {
                            turn = n;
                            broken = false;
                            stt.reset();
                            Ok(())
                        }
                        Command::Cancel => {
                            stt.reset();
                            Ok(())
                        }
                        Command::Audio(samples, dropped)
                            if broken || dropped.load(Ordering::Acquire) =>
                        {
                            queued.fetch_sub(samples.len(), Ordering::Relaxed);
                            Ok(())
                        }
                        Command::Audio(samples, _) => {
                            let result = stt.push(&samples);
                            queued.fetch_sub(samples.len(), Ordering::Relaxed);
                            match result {
                                Ok(Some(text)) => out.send(Output::Partial { turn, text }),
                                Ok(None) => Ok(()),
                                Err(_) => {
                                    broken = true;
                                    stt.reset();
                                    out.send(Output::Failed { turn })
                                }
                            }
                        }
                        Command::Finish if broken => Ok(()),
                        Command::Finish => match stt.finish() {
                            Ok(text) => out.send(Output::Final { turn, text }),
                            Err(_) => out.send(Output::Failed { turn }),
                        },
                    };
                    if sent.is_err() {
                        return;
                    }
                }
            })
            .expect("spawn the speech-to-text thread");
        Self {
            commands,
            backlog,
            dropped: Mutex::default(),
            outputs,
        }
    }

    /// A new turn starts. Commands run in order, so a previous turn's queued
    /// audio and `finish` still complete first; only `cancel` drops audio.
    pub fn begin(&self, turn: u32) {
        *self.dropped.lock().expect("turn lock") = Arc::default();
        let _ = self.commands.send(Command::Begin(turn));
    }

    /// Queues audio for the model. False: the model is more than
    /// [`MAX_BACKLOG`] behind and this audio was dropped; the caller ends the
    /// utterance (`finish`) rather than leave a hole in it.
    pub fn audio(&self, samples: Vec<f32>) -> bool {
        let n = samples.len();
        let dropped = self.dropped.lock().expect("turn lock").clone();
        if self.backlog.load(Ordering::Relaxed) + n > MAX_BACKLOG {
            return false;
        }
        self.backlog.fetch_add(n, Ordering::Relaxed);
        if self
            .commands
            .send(Command::Audio(samples, dropped))
            .is_err()
        {
            self.backlog.fetch_sub(n, Ordering::Relaxed);
        }
        true
    }

    /// How far behind the model is, in milliseconds of audio.
    pub fn backlog_ms(&self) -> u64 {
        self.backlog.load(Ordering::Relaxed) as u64 / 16
    }

    /// The turn ended: the final transcript follows on `outputs`.
    pub fn finish(&self) {
        let _ = self.commands.send(Command::Finish);
    }

    /// The turn was a blip: no transcript. Audio of it still queued is skipped.
    pub fn cancel(&self) {
        self.dropped
            .lock()
            .expect("turn lock")
            .store(true, Ordering::Release);
        let _ = self.commands.send(Command::Cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    /// A model that takes `pause` per chunk.
    struct Slow {
        pause: Duration,
        seen: Arc<Mutex<usize>>,
    }
    impl SpeechToText for Slow {
        fn push(&mut self, samples: &[f32]) -> anyhow::Result<Option<String>> {
            std::thread::sleep(self.pause);
            *self.seen.lock().unwrap() += samples.len();
            Ok(None)
        }
        fn finish(&mut self) -> anyhow::Result<String> {
            Ok(String::new())
        }
        fn reset(&mut self) {}
    }

    #[test]
    fn a_model_that_falls_behind_has_its_backlog_bounded_and_the_drops_reported() {
        let seen = Arc::new(Mutex::new(0));
        let worker = SttWorker::spawn(Box::new(Slow {
            pause: Duration::from_millis(200),
            seen: seen.clone(),
        }));
        worker.begin(1);
        // 60 s of audio in 1 s chunks, far faster than the model takes it.
        let accepted = (0..60).filter(|_| worker.audio(vec![0.0; 16_000])).count();
        assert!(accepted <= 21, "{accepted} chunks queued");
        assert!(accepted >= 20, "{accepted} chunks queued");
        assert!(worker.backlog_ms() <= 20_000);
    }

    #[test]
    fn a_cancelled_turn_has_its_queued_audio_skipped_not_decoded() {
        let seen = Arc::new(Mutex::new(0));
        let worker = SttWorker::spawn(Box::new(Slow {
            pause: Duration::from_millis(100),
            seen: seen.clone(),
        }));
        worker.begin(1);
        for _ in 0..10 {
            assert!(worker.audio(vec![0.0; 16_000]));
        }
        worker.cancel();
        for _ in 0..100 {
            if worker.backlog_ms() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(worker.backlog_ms(), 0, "the queue was purged");
        // At most the chunk already being decoded when `cancel` came.
        assert!(
            *seen.lock().unwrap() <= 16_000 * 2,
            "decoded {}",
            *seen.lock().unwrap()
        );
    }

    /// Counts the samples it was given; its final is that count.
    struct Counting {
        pause: Duration,
        n: usize,
    }
    impl SpeechToText for Counting {
        fn push(&mut self, samples: &[f32]) -> anyhow::Result<Option<String>> {
            std::thread::sleep(self.pause);
            self.n += samples.len();
            Ok(None)
        }
        fn finish(&mut self) -> anyhow::Result<String> {
            Ok(format!("{}", self.n))
        }
        fn reset(&mut self) {
            self.n = 0;
        }
    }

    #[tokio::test]
    async fn a_turn_begun_after_another_finished_does_not_drop_its_queued_audio() {
        let mut worker = SttWorker::spawn(Box::new(Counting {
            pause: Duration::from_millis(50),
            n: 0,
        }));
        worker.begin(1);
        for _ in 0..4 {
            assert!(worker.audio(vec![0.0; 1_000]));
        }
        worker.finish();
        // The model still lags: the next utterance begins before turn 1 ran.
        worker.begin(2);
        assert!(worker.audio(vec![0.0; 500]));
        worker.finish();
        let first = tokio::time::timeout(Duration::from_secs(5), worker.outputs.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            first,
            Output::Final {
                turn: 1,
                text: "4000".into()
            }
        );
        let second = tokio::time::timeout(Duration::from_secs(5), worker.outputs.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            second,
            Output::Final {
                turn: 2,
                text: "500".into()
            }
        );
    }

    #[tokio::test]
    async fn a_cancelled_turn_leaves_the_queued_audio_of_the_one_before_it() {
        let mut worker = SttWorker::spawn(Box::new(Counting {
            pause: Duration::from_millis(50),
            n: 0,
        }));
        worker.begin(1);
        for _ in 0..4 {
            assert!(worker.audio(vec![0.0; 1_000]));
        }
        worker.finish();
        worker.begin(2);
        assert!(worker.audio(vec![0.0; 500]));
        worker.cancel();
        let first = tokio::time::timeout(Duration::from_secs(5), worker.outputs.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            first,
            Output::Final {
                turn: 1,
                text: "4000".into()
            }
        );
    }

    #[test]
    fn the_backlog_drains_as_the_model_works() {
        let seen = Arc::new(Mutex::new(0));
        let worker = SttWorker::spawn(Box::new(Slow {
            pause: Duration::from_millis(1),
            seen: seen.clone(),
        }));
        worker.begin(1);
        for _ in 0..5 {
            assert!(worker.audio(vec![0.0; 16_000]));
        }
        for _ in 0..200 {
            if worker.backlog_ms() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(worker.backlog_ms(), 0);
        assert_eq!(*seen.lock().unwrap(), 80_000);
    }
}
