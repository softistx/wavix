//! Text to speech: the `TextToSpeech` port, the voices chosen per language,
//! and the adapters (architecture 7.5).
//!
//! A voice turns one sentence into mono samples at its own rate; the session
//! resamples and encodes them (`publish`). Sentences are short (the splitter
//! cuts the first clause early), so a call is a blocking one, run by the
//! session on a blocking thread.
//!
//! Two adapters, one voice per language:
//! - French: Piper (`piper`), the SIWIS voice, over ONNX Runtime.
//! - English: Kokoro 82M (`kokoro`), over ONNX Runtime.
//!
//! A session may also ask for a natural voice, hosted by ElevenLabs
//! (`elevenlabs`), with the local voice of its language behind it (`natural`).
//!
//! Both need phonemes, which `phonemize` gets from the `espeak-ng` program
//! run as a separate process (see there for the licence reasoning).

pub mod elevenlabs;
#[cfg(feature = "kokoro")]
mod kokoro;
mod natural;
pub mod phonemize;
#[cfg(feature = "piper")]
mod piper;
mod stream;

use std::sync::Arc;

pub use elevenlabs::ElevenLabs;
#[cfg(feature = "kokoro")]
pub use kokoro::{KOKORO_FILES, Kokoro};
pub use natural::{Natural, Off};
#[cfg(feature = "piper")]
pub use piper::{PIPER_FILES, Piper};
pub use stream::{Failure, SpeechStream};

/// The languages the agent speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Fr,
    En,
}

impl Language {
    /// `fr`, `fr-CA`, `en_US`: the primary subtag decides. None for a
    /// language without a voice.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let primary = tag.split(['-', '_']).next()?.to_ascii_lowercase();
        match primary.as_str() {
            "fr" => Some(Self::Fr),
            "en" => Some(Self::En),
            _ => None,
        }
    }
}

/// A voice: one sentence in, mono samples out.
pub trait TextToSpeech: Send + Sync {
    /// The voice's name in logs (`piper`, `kokoro`).
    fn name(&self) -> &'static str;

    fn language(&self) -> Language;

    /// Samples per second of what `synthesize` returns.
    fn sample_rate(&self) -> u32;

    /// Speaks `text` (one sentence or clause). Blocking.
    fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>>;

    /// Speaks `text` as audio that arrives in chunks, for a voice that has
    /// some before the sentence is done; dropping the stream abandons the
    /// work. None (the default): the voice only has [`synthesize`](Self::synthesize).
    /// Called from a tokio runtime.
    fn stream(&self, _text: &str) -> Option<SpeechStream> {
        None
    }
}

/// The voice of each language an agent can speak.
#[derive(Clone, Default)]
pub struct Voices {
    voices: Vec<Arc<dyn TextToSpeech>>,
}

impl Voices {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a voice; a later voice for the same language replaces the earlier.
    pub fn with(mut self, voice: Arc<dyn TextToSpeech>) -> Self {
        self.voices.retain(|v| v.language() != voice.language());
        self.voices.push(voice);
        self
    }

    /// The voice for a session's language tag (`fr`, `en-US`).
    pub fn for_tag(&self, tag: &str) -> Option<Arc<dyn TextToSpeech>> {
        let language = Language::from_tag(tag)?;
        self.voices
            .iter()
            .find(|v| v.language() == language)
            .cloned()
    }

    pub fn is_empty(&self) -> bool {
        self.voices.is_empty()
    }

    /// Names of the voices, for the start-up log.
    pub fn describe(&self) -> Vec<String> {
        self.voices
            .iter()
            .map(|v| format!("{:?}={}", v.language(), v.name()))
            .collect()
    }

    /// Loads the standard voices from the models folder: Piper for French and
    /// Kokoro for English, each when its feature is built. `espeak` is the
    /// `espeak-ng` program.
    #[cfg(any(feature = "piper", feature = "kokoro"))]
    pub fn standard(models_dir: &std::path::Path, espeak: &str) -> anyhow::Result<Self> {
        #[allow(unused_mut)]
        let mut voices = Self::new();
        #[cfg(feature = "piper")]
        {
            voices = voices.with(Arc::new(Piper::load(models_dir, espeak)?));
        }
        #[cfg(feature = "kokoro")]
        {
            voices = voices.with(Arc::new(Kokoro::load(models_dir, espeak)?));
        }
        Ok(voices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Named(&'static str, Language);

    impl TextToSpeech for Named {
        fn name(&self) -> &'static str {
            self.0
        }
        fn language(&self) -> Language {
            self.1
        }
        fn sample_rate(&self) -> u32 {
            16_000
        }
        fn synthesize(&self, _: &str) -> anyhow::Result<Vec<f32>> {
            Ok(Vec::new())
        }
    }

    fn voices() -> Voices {
        Voices::new()
            .with(Arc::new(Named("piper", Language::Fr)))
            .with(Arc::new(Named("kokoro", Language::En)))
    }

    #[test]
    fn each_language_gets_its_own_voice() {
        let v = voices();
        assert_eq!(v.for_tag("fr").unwrap().name(), "piper");
        assert_eq!(v.for_tag("fr-CA").unwrap().name(), "piper");
        assert_eq!(v.for_tag("en").unwrap().name(), "kokoro");
        assert_eq!(v.for_tag("EN_us").unwrap().name(), "kokoro");
    }

    #[test]
    fn a_language_without_a_voice_has_none() {
        assert!(voices().for_tag("de").is_none());
        assert!(Voices::new().for_tag("en").is_none());
        assert!(voices().for_tag("").is_none());
    }

    #[test]
    fn a_later_voice_replaces_the_earlier_one_of_its_language() {
        let v = voices().with(Arc::new(Named("other", Language::En)));
        assert_eq!(v.for_tag("en").unwrap().name(), "other");
        assert_eq!(v.for_tag("fr").unwrap().name(), "piper");
    }
}
