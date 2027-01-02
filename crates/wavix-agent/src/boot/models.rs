//! The speech models of `--models-dir`, or their stand-ins without it. Each
//! loads at start and says on stderr what was chosen.

use std::sync::Arc;

use wavix_agent::config::Config;
use wavix_agent::manager::{NoSttFactory, RmsFactory, SttFactory, VadFactory};
use wavix_agent::tts::{ElevenLabs, Voices};

/// What a session listens and speaks with.
pub struct Models {
    pub vads: Arc<dyn VadFactory>,
    pub stts: Arc<dyn SttFactory>,
    pub voices: Voices,
    /// The hosted natural voices, when the environment holds a key.
    pub elevenlabs: Option<Arc<ElevenLabs>>,
}

pub fn load(config: &Config) -> anyhow::Result<Models> {
    Ok(Models {
        vads: vads(config)?,
        stts: stts(config)?,
        voices: voices(config)?,
        elevenlabs: elevenlabs()?,
    })
}

fn vads(config: &Config) -> anyhow::Result<Arc<dyn VadFactory>> {
    Ok(match &config.models_dir {
        #[cfg(feature = "silero")]
        Some(dir) => {
            let path = dir.join("silero_vad.onnx");
            // Fail at start, not at the first session.
            wavix_agent::vad::SileroVad::load(&path)?;
            eprintln!("wavix-agent: Silero VAD from {}", path.display());
            Arc::new(wavix_agent::manager::SileroFactory { path })
        }
        #[cfg(not(feature = "silero"))]
        Some(_) => anyhow::bail!("built without the silero feature; drop --models-dir"),
        None => {
            eprintln!("wavix-agent: no --models-dir, using the loudness gate (development only)");
            Arc::new(RmsFactory)
        }
    })
}

fn stts(config: &Config) -> anyhow::Result<Arc<dyn SttFactory>> {
    Ok(match &config.models_dir {
        #[cfg(feature = "parakeet")]
        Some(dir) => {
            // Fail at start, not at the first session.
            let model = wavix_agent::stt::Parakeet::load(dir)?;
            eprintln!(
                "wavix-agent: Parakeet TDT 0.6B v3 (int8) from {}",
                dir.display()
            );
            Arc::new(wavix_agent::manager::ParakeetFactory(model))
        }
        #[cfg(not(feature = "parakeet"))]
        Some(_) => anyhow::bail!("built without the parakeet feature; drop --models-dir"),
        None => {
            eprintln!("wavix-agent: no --models-dir, no speech to text (development only)");
            Arc::new(NoSttFactory)
        }
    })
}

fn voices(config: &Config) -> anyhow::Result<Voices> {
    Ok(match &config.models_dir {
        #[cfg(any(feature = "piper", feature = "kokoro"))]
        Some(dir) => {
            // Fail at start: a missing model or espeak-ng is not found at
            // the first sentence.
            let voices = Voices::standard(dir, &config.espeak_ng.to_string_lossy())?;
            eprintln!("wavix-agent: voices {}", voices.describe().join(", "));
            voices
        }
        #[cfg(not(any(feature = "piper", feature = "kokoro")))]
        Some(_) => anyhow::bail!("built without a voice feature; drop --models-dir"),
        None => {
            eprintln!("wavix-agent: no --models-dir, replies are text only (development only)");
            Voices::new()
        }
    })
}

fn elevenlabs() -> anyhow::Result<Option<Arc<ElevenLabs>>> {
    let service = ElevenLabs::from_env(&|n| std::env::var(n).ok())?;
    if service.is_some() {
        eprintln!("wavix-agent: natural voices from ElevenLabs on request");
    }
    Ok(service.map(Arc::new))
}
