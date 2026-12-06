//! The set of running sessions and the cap on them.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use crate::brain::BrainDirectory;
use crate::metrics::Metrics;
use crate::request::StartRequest;
use crate::session::Clock;
use crate::session::{EndReason, Link, Options, Parts, SessionContext, run};
use crate::stt::SpeechToText;
use crate::tts::Voices;
use crate::vad::Vad;

/// Opens the link to a room. A port, so the manager's specs need no relay.
pub trait Connector: Send + Sync + 'static {
    fn connect(
        &self,
        request: StartRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Link>> + Send>>;
}

/// Builds the voice activity detector of a new session.
pub trait VadFactory: Send + Sync + 'static {
    fn make(&self) -> anyhow::Result<Box<dyn Vad>>;
}

/// Builds the speech-to-text of a new session for its language.
pub trait SttFactory: Send + Sync + 'static {
    fn make(&self, language: &str) -> anyhow::Result<Box<dyn SpeechToText>>;
}

/// Why a session could not start.
#[derive(Debug)]
pub enum StartError {
    /// The cap on concurrent sessions is reached.
    Busy,
    /// The room is not reachable or the token was refused.
    Connect(String),
    /// The detector could not be built.
    Vad(String),
    /// The speech-to-text could not be built.
    Stt(String),
    /// No brain of that name is configured.
    UnknownBrain,
    /// The agent has voices, none for the session's language.
    NoVoice,
}

struct Entry {
    stop: Arc<Notify>,
}

/// Runs sessions up to `max` at a time.
pub struct Manager {
    max: usize,
    connector: Arc<dyn Connector>,
    vads: Arc<dyn VadFactory>,
    stts: Arc<dyn SttFactory>,
    brains: Arc<dyn BrainDirectory>,
    voices: Voices,
    clock: Arc<dyn Clock>,
    options: Options,
    metrics: Arc<Metrics>,
    next: Mutex<u64>,
    live: Arc<Mutex<HashMap<String, Entry>>>,
    ended: Arc<Mutex<Vec<(String, EndReason)>>>,
}

impl Manager {
    #[allow(clippy::too_many_arguments)] // one port per collaborator, wired once in main
    pub fn new(
        max: usize,
        connector: Arc<dyn Connector>,
        vads: Arc<dyn VadFactory>,
        stts: Arc<dyn SttFactory>,
        brains: Arc<dyn BrainDirectory>,
        voices: Voices,
        clock: Arc<dyn Clock>,
        options: Options,
    ) -> Self {
        Self {
            max,
            connector,
            vads,
            stts,
            brains,
            voices,
            clock,
            options,
            metrics: Arc::default(),
            next: Mutex::new(0),
            live: Arc::default(),
            ended: Arc::default(),
        }
    }

    /// What the agent measures of its work, for `/metrics`.
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    pub fn active(&self) -> usize {
        self.live.lock().expect("sessions lock").len()
    }

    /// Why each finished session ended (by id), oldest first.
    pub fn ended(&self) -> Vec<(String, EndReason)> {
        self.ended.lock().expect("ended lock").clone()
    }

    /// Joins the room and returns the session's id. A slot is reserved before
    /// dialling, so concurrent requests cannot overshoot the cap.
    pub async fn start(&self, request: StartRequest) -> Result<String, StartError> {
        let id = {
            let mut live = self.live.lock().expect("sessions lock");
            if live.len() >= self.max {
                return Err(StartError::Busy);
            }
            let mut next = self.next.lock().expect("id lock");
            *next += 1;
            let id = format!("s-{}", *next);
            live.insert(
                id.clone(),
                Entry {
                    stop: Arc::new(Notify::new()),
                },
            );
            id
        };
        let release = |why: StartError| {
            self.live.lock().expect("sessions lock").remove(&id);
            why
        };
        let Some(brain) = self.brains.get(&request.brain) else {
            return Err(release(StartError::UnknownBrain));
        };
        // No voices at all: the agent answers in text (development without
        // models). Voices without this language: the session is refused.
        let tts = if self.voices.is_empty() {
            None
        } else {
            match self.voices.for_tag(&request.language) {
                Some(voice) => Some(voice),
                None => return Err(release(StartError::NoVoice)),
            }
        };
        let vad = self
            .vads
            .make()
            .map_err(|e| release(StartError::Vad(e.to_string())))?;
        let stt = self
            .stts
            .make(&request.language)
            .map_err(|e| release(StartError::Stt(e.to_string())))?;
        let context = SessionContext {
            session: id.clone(),
            room: request.room.clone(),
            language: request.language.clone(),
        };
        let link = self
            .connector
            .connect(request)
            .await
            .map_err(|e| release(StartError::Connect(e.to_string())))?;
        let stop = self
            .live
            .lock()
            .expect("sessions lock")
            .get(&id)
            .map(|e| e.stop.clone())
            .expect("reserved");
        let live = self.live.clone();
        let ended = self.ended.clone();
        let clock = self.clock.clone();
        let options = self.options;
        let metrics = self.metrics.clone();
        let task_id = id.clone();
        tokio::spawn(async move {
            let parts = Parts {
                vad,
                stt,
                brain,
                tts,
                context,
                metrics,
            };
            let reason = run(link, parts, clock, options, stop).await;
            live.lock().expect("sessions lock").remove(&task_id);
            ended.lock().expect("ended lock").push((task_id, reason));
        });
        Ok(id)
    }

    /// Ends a session. False when there is no such session.
    pub fn stop(&self, id: &str) -> bool {
        match self.live.lock().expect("sessions lock").get(id) {
            Some(entry) => {
                // `notify_one` keeps the permit, so a stop sent before the
                // session first waits is not lost.
                entry.stop.notify_one();
                true
            }
            None => false,
        }
    }

    /// Ends every session (shutdown).
    pub fn stop_all(&self) {
        for entry in self.live.lock().expect("sessions lock").values() {
            entry.stop.notify_one();
        }
    }
}

/// The loudness gate for every session (no model file needed).
pub struct RmsFactory;

impl VadFactory for RmsFactory {
    fn make(&self) -> anyhow::Result<Box<dyn Vad>> {
        Ok(Box::new(crate::vad::RmsVad::default()))
    }
}

/// A Silero model per session, loaded from `path`.
#[cfg(feature = "silero")]
pub struct SileroFactory {
    pub path: std::path::PathBuf,
}

#[cfg(feature = "silero")]
impl VadFactory for SileroFactory {
    fn make(&self) -> anyhow::Result<Box<dyn Vad>> {
        Ok(Box::new(crate::vad::SileroVad::load(&self.path)?))
    }
}

/// No model: every turn transcribes to nothing (development without models).
pub struct NoSttFactory;

impl SttFactory for NoSttFactory {
    fn make(&self, _: &str) -> anyhow::Result<Box<dyn SpeechToText>> {
        Ok(Box::new(crate::testing::SilentStt))
    }
}

/// One Parakeet model shared by every session.
#[cfg(feature = "parakeet")]
pub struct ParakeetFactory(pub Arc<crate::stt::Parakeet>);

#[cfg(feature = "parakeet")]
impl SttFactory for ParakeetFactory {
    fn make(&self, _: &str) -> anyhow::Result<Box<dyn SpeechToText>> {
        Ok(Box::new(crate::stt::ChunkedStt::new(self.0.recognizer())))
    }
}
