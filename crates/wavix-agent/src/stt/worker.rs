//! Runs a [`SpeechToText`] on its own thread, so a long inference never
//! stalls the session's audio loop. Commands run in order; every answer
//! carries the turn it belongs to.

use std::sync::mpsc as std_mpsc;

use tokio::sync::mpsc;

use super::SpeechToText;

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
    pub outputs: mpsc::UnboundedReceiver<Output>,
}

impl SttWorker {
    pub fn spawn(mut stt: Box<dyn SpeechToText>) -> Self {
        let (commands, inbox) = std_mpsc::channel::<Command>();
        let (out, outputs) = mpsc::unbounded_channel();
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
                        Command::Audio(_) if broken => Ok(()),
                        Command::Audio(samples) => match stt.push(&samples) {
                            Ok(Some(text)) => out.send(Output::Partial { turn, text }),
                            Ok(None) => Ok(()),
                            Err(_) => {
                                broken = true;
                                stt.reset();
                                out.send(Output::Failed { turn })
                            }
                        },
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
        Self { commands, outputs }
    }

    /// A new turn starts; whatever was in progress is dropped.
    pub fn begin(&self, turn: u32) {
        let _ = self.commands.send(Command::Begin(turn));
    }

    pub fn audio(&self, samples: Vec<f32>) {
        let _ = self.commands.send(Command::Audio(samples));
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
