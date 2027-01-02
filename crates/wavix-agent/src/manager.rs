//! The set of running sessions and the cap on them.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

mod natural;
mod room;
mod transcribe;

pub use natural::VoiceStatus;
pub use transcribe::Transcribe;

use crate::brain::{Brain, BrainDirectory};
use crate::link::RoomLink;
use crate::metrics::Metrics;
use crate::request::{Ear, StartRequest};
use crate::session::Clock;
use crate::session::{EndReason, Link, Options, Parts, SessionContext, run};
use crate::stt::SpeechToText;
use crate::tts::{ElevenLabs, Natural, TextToSpeech, Voices};
use crate::vad::Vad;

/// Opens the link to a room. A port, so the manager's specs need no relay.
pub trait Connector: Send + Sync + 'static {
    fn connect(
        &self,
        request: StartRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Link>> + Send>>;

    /// The same for a session that tells speakers apart.
    fn connect_room(
        &self,
        _: StartRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<RoomLink>> + Send>> {
        Box::pin(async { anyhow::bail!("this connector listens to one user only") })
    }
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
    /// No sink of that name is configured.
    UnknownSink,
    /// The agent has voices, none for the session's language.
    NoVoice,
}

struct Entry {
    /// Transcribe sessions have their own cap.
    transcribe: bool,
    stop: Arc<Notify>,
    natural: Option<Arc<Natural>>,
}

/// Most finished sessions kept for `ended()`; older ones are dropped.
const ENDED_KEPT: usize = 256;

fn record_end(ended: &Mutex<Vec<(String, EndReason)>>, id: String, reason: EndReason) {
    let mut ended = ended.lock().expect("ended lock");
    if ended.len() >= ENDED_KEPT {
        ended.remove(0);
    }
    ended.push((id, reason));
}

/// Voice ids count from the start of the process. A transcribe id also carries
/// a random part: a sink stores a segment by `(session, segment)`, so an id
/// must not come back after a restart or on a second agent.
fn session_id(number: u64, transcribe: bool) -> String {
    if !transcribe {
        return format!("s-{number}");
    }
    let mut random = [0_u8; 8];
    aws_lc_rs::rand::fill(&mut random).expect("system randomness");
    format!("s-{number}-{:016x}", u64::from_le_bytes(random))
}

/// A reserved slot, given back when dropped unless the session task took it
/// over. A request cancelled while it dials (the client hung up) would
/// otherwise keep its slot forever.
struct Reservation {
    live: Arc<Mutex<HashMap<String, Entry>>>,
    id: String,
    armed: bool,
}

impl Reservation {
    /// The session task now owns the slot and removes it itself.
    fn hand_over(mut self) {
        self.armed = false;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut live) = self.live.lock()
        {
            live.remove(&self.id);
        }
    }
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
    transcribe: Option<Transcribe>,
    elevenlabs: Option<Arc<ElevenLabs>>,
    /// The natural voices of finished sessions, for their character counts.
    spoken: Arc<Mutex<natural::Finished>>,
}

/// The brain of a voice session, the voice of its language if any, and the
/// natural voice in front of it if one was asked for.
struct Answerers {
    brain: Arc<dyn Brain>,
    tts: Option<Arc<dyn TextToSpeech>>,
    natural: Option<Arc<Natural>>,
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
            transcribe: None,
            elevenlabs: None,
            spoken: Arc::default(),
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
        let Ear::User(user) = request.ear.clone() else {
            return self.start_room(request).await;
        };
        if !request.is_plain() {
            return self.start_room(request).await;
        }
        let reservation = self.reserve(self.max, false)?;
        let id = reservation.id.clone();
        let Answerers {
            brain,
            tts,
            natural,
        } = self.answerers(&id, &request)?;
        let vad = self
            .vads
            .make()
            .map_err(|e| StartError::Vad(e.to_string()))?;
        let stt = self
            .stts
            .make(&request.language)
            .map_err(|e| StartError::Stt(e.to_string()))?;
        let context = SessionContext {
            session: id.clone(),
            room: request.room.clone(),
            language: request.language.clone(),
        };
        let link = self
            .connector
            .connect(request)
            .await
            .map_err(|e| StartError::Connect(e.to_string()))?;
        let parts = Parts {
            vad,
            stt,
            brain,
            tts,
            natural,
            context,
            user,
            metrics: self.metrics.clone(),
        };
        self.spawn_voice(reservation, link, parts);
        Ok(id)
    }

    /// Hands the slot over to the task that runs the session and frees it.
    fn spawn_voice(&self, reservation: Reservation, link: Link, parts: Parts) {
        let id = reservation.id.clone();
        let stop = self.stop_signal(&id);
        let live = self.live.clone();
        let ended = self.ended.clone();
        let spoken = self.spoken.clone();
        let clock = self.clock.clone();
        let options = self.options;
        reservation.hand_over();
        tokio::spawn(async move {
            let reason = run(link, parts, clock, options, stop).await;
            natural::finish(&live, &spoken, &id);
            record_end(&ended, id, reason);
        });
    }

    /// The brain and the voice a voice session asked for.
    fn answerers(&self, id: &str, request: &StartRequest) -> Result<Answerers, StartError> {
        let brain = self
            .brains
            .get(&request.brain)
            .ok_or(StartError::UnknownBrain)?;
        // No voices at all: the agent answers in text (development without
        // models). Voices without this language: the session is refused.
        let tts = if self.voices.is_empty() {
            None
        } else {
            let voice = self.voices.for_tag(&request.language);
            Some(voice.ok_or(StartError::NoVoice)?)
        };
        let natural = self.natural(id, request);
        Ok(Answerers {
            brain,
            tts,
            natural,
        })
    }

    /// Takes a slot under the cap of its kind and names the session.
    fn reserve(&self, max: usize, transcribe: bool) -> Result<Reservation, StartError> {
        let mut live = self.live.lock().expect("sessions lock");
        if live.values().filter(|e| e.transcribe == transcribe).count() >= max {
            return Err(StartError::Busy);
        }
        let mut next = self.next.lock().expect("id lock");
        *next += 1;
        let id = session_id(*next, transcribe);
        live.insert(
            id.clone(),
            Entry {
                transcribe,
                stop: Arc::new(Notify::new()),
                natural: None,
            },
        );
        Ok(Reservation {
            live: self.live.clone(),
            id,
            armed: true,
        })
    }

    fn stop_signal(&self, id: &str) -> Arc<Notify> {
        self.live
            .lock()
            .expect("sessions lock")
            .get(id)
            .map(|e| e.stop.clone())
            .expect("reserved")
    }

    /// How many of the running sessions are transcribe-only.
    pub fn active_transcribe(&self) -> usize {
        let live = self.live.lock().expect("sessions lock");
        live.values().filter(|e| e.transcribe).count()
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

    /// Ends every session and waits, at most `wait`, for them to finish, so a
    /// shutdown closes each room's audio group instead of cutting the link.
    /// Returns how many were still running when the wait ran out.
    pub async fn drain(&self, wait: std::time::Duration) -> usize {
        self.stop_all();
        let deadline = tokio::time::Instant::now() + wait;
        while self.active() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        self.active()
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

#[cfg(test)]
mod tests {
    #[test]
    fn a_transcribe_id_does_not_come_back_in_another_process() {
        assert_ne!(super::session_id(1, true), super::session_id(1, true));
        assert_eq!(super::session_id(1, false), "s-1");
    }

    use super::*;
    use crate::testing::{ManualClock, ScriptedBrain, one_brain};

    /// A connector that never answers (a relay that accepts and stalls).
    struct Stalled;
    impl Connector for Stalled {
        fn connect(
            &self,
            _: StartRequest,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<Link>> + Send>> {
            Box::pin(std::future::pending())
        }
    }

    fn manager(max: usize) -> Manager {
        Manager::new(
            max,
            Arc::new(Stalled),
            Arc::new(RmsFactory),
            Arc::new(NoSttFactory),
            one_brain("main", ScriptedBrain::default()),
            Voices::new(),
            Arc::new(ManualClock::default()),
            Options::default(),
        )
    }

    fn request() -> StartRequest {
        StartRequest {
            token: "a.b.c".into(),
            relay: url::Url::parse("https://relay.test/wavix/pilot/r-1").unwrap(),
            room: "r-1".into(),
            ear: Ear::User("u-1".into()),
            address: None,
            context_utterances: 0,
            sink: None,
            brain: "main".into(),
            language: "fr".into(),
            natural_voice: None,
        }
    }

    #[tokio::test]
    async fn a_start_dropped_while_dialling_gives_its_slot_back() {
        let manager = manager(1);
        let waited = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            manager.start(request()),
        )
        .await;
        assert!(waited.is_err(), "the connector never answers");
        assert_eq!(manager.active(), 0, "the cancelled start freed its slot");
        let again = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            manager.start(request()),
        )
        .await;
        assert!(again.is_err(), "the slot is reusable, not Busy");
    }

    /// A connector whose link stays open and silent.
    struct Open;
    impl Connector for Open {
        fn connect(
            &self,
            _: StartRequest,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<Link>> + Send>> {
            Box::pin(async {
                let (tx, inbound) = tokio::sync::mpsc::channel(1);
                let (events, rx) = tokio::sync::mpsc::channel(8);
                std::mem::forget(tx);
                std::mem::forget(rx);
                Ok(Link {
                    inbound,
                    events,
                    audio: None,
                    guard: Box::new(()),
                })
            })
        }
    }

    #[tokio::test]
    async fn drain_stops_every_session_and_waits_for_them() {
        let mut manager = manager(4);
        manager.connector = Arc::new(Open);
        manager.start(request()).await.unwrap();
        manager.start(request()).await.unwrap();
        assert_eq!(manager.active(), 2);
        let left = manager.drain(std::time::Duration::from_secs(2)).await;
        assert_eq!(left, 0);
        assert_eq!(manager.active(), 0);
        assert_eq!(manager.ended().len(), 2);
        assert!(
            manager
                .ended()
                .iter()
                .all(|(_, r)| *r == EndReason::Stopped)
        );
    }

    #[test]
    fn the_ended_list_is_bounded_and_keeps_the_newest() {
        let ended = Mutex::new(Vec::new());
        for i in 0..ENDED_KEPT + 10 {
            record_end(&ended, format!("s-{i}"), EndReason::Stopped);
        }
        let ended = ended.lock().unwrap();
        assert_eq!(ended.len(), ENDED_KEPT);
        assert_eq!(ended[0].0, "s-10");
        assert_eq!(ended.last().unwrap().0, format!("s-{}", ENDED_KEPT + 9));
    }
}
