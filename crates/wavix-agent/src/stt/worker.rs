//! Runs a [`SpeechToText`] on its own thread, so a long inference never
//! stalls the session's audio loop. Commands run in order; every answer
//! carries the turn it belongs to.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc as std_mpsc};

use tokio::sync::mpsc;

use super::SpeechToText;

/// Audio waiting for the model, at most this many 16 kHz samples (20 s). A
/// model that falls further behind than that is not catching up: new audio is
/// dropped (and counted) rather than queued without limit.
pub const MAX_BACKLOG: usize = 16_000 * 20;

enum Command {
    Begin(u32),
    Audio(Vec<f32>),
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
                        Command::Audio(samples) if broken => {
                            queued.fetch_sub(samples.len(), Ordering::Relaxed);
                            Ok(())
                        }
                        Command::Audio(samples) => {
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
            outputs,
        }
    }

    /// A new turn starts; whatever was in progress is dropped.
    pub fn begin(&self, turn: u32) {
        let _ = self.commands.send(Command::Begin(turn));
    }

    /// Queues audio for the model. False: the model is more than
    /// [`MAX_BACKLOG`] behind and this audio was dropped.
    pub fn audio(&self, samples: Vec<f32>) -> bool {
        let n = samples.len();
        if self.backlog.load(Ordering::Relaxed) + n > MAX_BACKLOG {
            return false;
        }
        self.backlog.fetch_add(n, Ordering::Relaxed);
        if self.commands.send(Command::Audio(samples)).is_err() {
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

    /// The turn was a blip: no transcript.
    pub fn cancel(&self) {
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
