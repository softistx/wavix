//! The natural voices of the sessions: made at the start, stopped and read by
//! the control API, kept a while after a session for its character count.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use super::{ENDED_KEPT, Entry, Manager};
use crate::request::StartRequest;
use crate::tts::{ElevenLabs, Language, Natural, Off};

/// Finished sessions that asked for a natural voice or not, newest last.
pub(super) type Finished = VecDeque<(String, Option<Arc<Natural>>)>;

/// What the control API says of a session's natural voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceStatus {
    /// The next sentence would use it.
    pub active: bool,
    pub characters: u64,
    pub reason: Option<Off>,
}

/// Frees a finished session's slot and keeps what it sent.
pub(super) fn finish(live: &Mutex<HashMap<String, Entry>>, finished: &Mutex<Finished>, id: &str) {
    // Both locks together, in this order, so a reader never misses the session.
    let mut live = live.lock().expect("sessions lock");
    let mut finished = finished.lock().expect("spoken lock");
    let Some(entry) = live.remove(id) else { return };
    if finished.len() >= ENDED_KEPT {
        finished.pop_front();
    }
    finished.push_back((id.into(), entry.natural));
}

impl Manager {
    /// Lets sessions ask for a natural voice. Without it, one that does keeps
    /// to its local voice.
    pub fn with_elevenlabs(mut self, service: Option<Arc<ElevenLabs>>) -> Self {
        self.elevenlabs = service;
        self
    }

    /// The natural voice of a starting session, put in its slot.
    pub(super) fn natural(&self, id: &str, request: &StartRequest) -> Option<Arc<Natural>> {
        let asked = request.natural_voice.as_ref()?;
        let language = Language::from_tag(&request.language)?;
        let voice = self
            .elevenlabs
            .as_ref()
            .map(|service| service.voice(&asked.voice_id, asked.model_id.as_deref(), language));
        let natural = Arc::new(Natural::new(voice));
        if let Some(entry) = self.live.lock().expect("sessions lock").get_mut(id) {
            entry.natural = Some(natural.clone());
        }
        Some(natural)
    }

    /// A running or recently finished session: whether it is over, and its
    /// natural voice if it asked for one. None: no such session.
    pub fn voice_status(&self, id: &str) -> Option<(bool, Option<VoiceStatus>)> {
        let status = |natural: &Arc<Natural>, ended: bool| VoiceStatus {
            active: !ended && natural.off().is_none(),
            characters: natural.characters(),
            reason: natural.off(),
        };
        let live = self.live.lock().expect("sessions lock");
        if let Some(entry) = live.get(id) {
            return Some((false, entry.natural.as_ref().map(|n| status(n, false))));
        }
        let finished = self.spoken.lock().expect("spoken lock");
        let (_, natural) = finished.iter().rev().find(|(i, _)| i == id)?;
        Some((true, natural.as_ref().map(|n| status(n, true))))
    }

    /// Stops a session's natural voice from its next sentence on. Returns the
    /// characters sent so far; none: no such session.
    pub fn stop_natural_voice(&self, id: &str) -> Option<u64> {
        if let Some(entry) = self.live.lock().expect("sessions lock").get(id)
            && let Some(natural) = &entry.natural
        {
            natural.turn_off(Off::Stopped);
        }
        let (_, status) = self.voice_status(id)?;
        Some(status.map_or(0, |s| s.characters))
    }
}
