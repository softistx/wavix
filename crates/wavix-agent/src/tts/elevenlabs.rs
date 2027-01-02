//! The ElevenLabs adapter: one `POST /v1/text-to-speech/{voice}/stream` per
//! sentence, answered with raw PCM as it is made. Only the text to speak is
//! sent, with the model id and, for the models that take it, the language.
//!
//! The key comes from `ELEVENLABS_API_KEY`. It goes in one header, marked
//! sensitive, over a client that follows no redirect; no error holds anything
//! the provider answered.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use reqwest::header::HeaderValue;
use reqwest::{Client, Response, StatusCode, redirect};
use tokio::sync::mpsc;
use url::Url;

use super::{Failure, Language, SpeechStream, TextToSpeech};

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;

pub const API: &str = "https://api.elevenlabs.io";
/// The environment variable that holds the key.
pub const KEY_VARIABLE: &str = "ELEVENLABS_API_KEY";
/// The provider's low-latency model.
pub const DEFAULT_MODEL: &str = "eleven_flash_v2_5";
/// `pcm_24000`: 16-bit little-endian mono; every paid plan below Pro has it.
const RATE: u32 = 24_000;
const FORMAT: &str = "pcm_24000";
/// How long the provider may take to send the first audio, and then each next
/// piece of it.
const PATIENCE: Duration = Duration::from_secs(3);
/// Chunks are at least this long (40 ms), so each one yields audio.
const CHUNK_BYTES: usize = (RATE as usize / 25) * 2;
/// The most audio one sentence may bring (three minutes).
const MAX_BYTES: usize = RATE as usize * 2 * 180;
/// The most of an error body that is read.
const MAX_ERROR_BYTES: usize = 4 * 1024;

/// The provider's error codes that will not go away within the session.
const LASTING_CODES: &[&str] = &[
    "quota_exceeded",
    "insufficient_credits",
    "daily_generation_limit_reached",
    "voice_not_found",
    "model_not_found",
    "unsupported_model",
    "invalid_voice_id",
];

/// One client and key for the whole agent.
pub struct ElevenLabs {
    http: Client,
    base: Url,
    key: HeaderValue,
    patience: Duration,
}

impl ElevenLabs {
    /// `base` is [`API`] outside tests.
    pub fn new(key: &str, base: &str, patience: Duration) -> anyhow::Result<Self> {
        // The error of a bad header value does not carry the value.
        let mut key = HeaderValue::from_str(key.trim()).context("the key is not a header value")?;
        key.set_sensitive(true);
        let http = Client::builder()
            .redirect(redirect::Policy::none())
            .connect_timeout(patience)
            .build()
            .context("the HTTP client")?;
        let base = Url::parse(base).context("the API address")?;
        Ok(Self {
            http,
            base,
            key,
            patience,
        })
    }

    /// The client of the key in the environment; none without one.
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<Option<Self>> {
        match env(KEY_VARIABLE).filter(|key| !key.trim().is_empty()) {
            Some(key) => Self::new(&key, API, PATIENCE).map(Some),
            None => Ok(None),
        }
    }

    /// The voice `voice` of the provider, speaking `language`. `voice` must be
    /// a plain identifier: it is part of the path.
    pub fn voice(
        self: &Arc<Self>,
        voice: &str,
        model: Option<&str>,
        language: Language,
    ) -> Arc<dyn TextToSpeech> {
        Arc::new(Hosted {
            service: self.clone(),
            voice: voice.into(),
            model: model.unwrap_or(DEFAULT_MODEL).into(),
            language,
        })
    }
}

struct Hosted {
    service: Arc<ElevenLabs>,
    voice: String,
    model: String,
    language: Language,
}

impl TextToSpeech for Hosted {
    fn name(&self) -> &'static str {
        "elevenlabs"
    }

    fn language(&self) -> Language {
        self.language
    }

    fn sample_rate(&self) -> u32 {
        RATE
    }

    /// The whole sentence at once, for a caller on a blocking thread.
    fn synthesize(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let mut stream = self.stream(text).context("no stream")?;
        tokio::runtime::Handle::try_current()?.block_on(async {
            let mut samples = Vec::new();
            while let Some(chunk) = stream.next().await {
                samples.extend(chunk?);
            }
            Ok(samples)
        })
    }

    fn stream(&self, text: &str) -> Option<SpeechStream> {
        let mut url = self.service.base.clone();
        url.path_segments_mut().ok()?.pop_if_empty().extend([
            "v1",
            "text-to-speech",
            &self.voice,
            "stream",
        ]);
        url.query_pairs_mut().append_pair("output_format", FORMAT);
        let mut body = serde_json::json!({ "text": text, "model_id": self.model });
        // Only the 2.5 models are documented to take a language.
        if self.model.ends_with("_v2_5") {
            body["language_code"] = match self.language {
                Language::Fr => "fr",
                Language::En => "en",
            }
            .into();
        }
        let (chunks, receiver) = mpsc::unbounded_channel();
        let service = self.service.clone();
        let task = tokio::spawn(async move {
            if let Err(failure) = receive(&service, url, body, &chunks).await {
                let _ = chunks.send(Err(failure));
            }
        });
        Some(SpeechStream::new(receiver, task))
    }
}

fn transient(what: &'static str, sent: bool) -> Failure {
    Failure {
        lasting: false,
        sent,
        status: None,
        what,
    }
}

/// Sends the request and passes the audio on as it arrives.
async fn receive(
    service: &ElevenLabs,
    url: Url,
    body: serde_json::Value,
    chunks: &mpsc::UnboundedSender<Result<Vec<f32>, Failure>>,
) -> Result<(), Failure> {
    let request = service
        .http
        .post(url)
        .header("xi-api-key", service.key.clone())
        .json(&body)
        .send();
    let mut response = match tokio::time::timeout(service.patience, request).await {
        Err(_) => return Err(transient("the provider did not answer in time", true)),
        Ok(Err(e)) if e.is_connect() => {
            return Err(transient("the provider is unreachable", false));
        }
        Ok(Err(_)) => return Err(transient("the request failed", true)),
        Ok(Ok(response)) => response,
    };
    if !response.status().is_success() {
        return Err(refusal(service, response).await);
    }
    let mut pending: Vec<u8> = Vec::new();
    let mut total = 0;
    loop {
        let next = tokio::time::timeout(service.patience, response.chunk()).await;
        let bytes = match next {
            Err(_) => return Err(transient("the audio stopped arriving", true)),
            Ok(Err(_)) => return Err(transient("the audio was cut short", true)),
            Ok(Ok(bytes)) => bytes,
        };
        let done = bytes.is_none();
        if let Some(bytes) = bytes {
            total += bytes.len();
            if total > MAX_BYTES {
                return Err(transient("the audio is too long", true));
            }
            pending.extend_from_slice(&bytes);
        }
        if pending.len() >= CHUNK_BYTES || (done && pending.len() >= 2) {
            let _ = chunks.send(Ok(samples(&mut pending)));
        }
        if done {
            break;
        }
    }
    if total < 2 {
        return Err(transient("the answer held no audio", true));
    }
    Ok(())
}

/// The whole samples of `pending`; half a sample stays for the next piece.
fn samples(pending: &mut Vec<u8>) -> Vec<f32> {
    let (pairs, _) = pending.as_chunks::<2>();
    let out: Vec<f32> = pairs
        .iter()
        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32_768.0)
        .collect();
    pending.drain(..out.len() * 2);
    out
}

/// What an answer that is not audio means. Only its status and its code, from
/// a closed list, are looked at.
async fn refusal(service: &ElevenLabs, mut response: Response) -> Failure {
    let status = response.status();
    let mut body = Vec::new();
    let read = async {
        while let Ok(Some(bytes)) = response.chunk().await {
            body.extend_from_slice(&bytes);
            if body.len() >= MAX_ERROR_BYTES {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(service.patience, read).await;
    let lasting_code = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .is_some_and(|v| {
            // `code` is the current field, `status` the older one.
            ["code", "status"].iter().any(|field| {
                v["detail"][field]
                    .as_str()
                    .is_some_and(|c| LASTING_CODES.contains(&c))
            })
        });
    let lasting = lasting_code
        || matches!(
            status,
            StatusCode::UNAUTHORIZED
                | StatusCode::PAYMENT_REQUIRED
                | StatusCode::FORBIDDEN
                | StatusCode::NOT_FOUND
        );
    Failure {
        lasting,
        sent: true,
        status: Some(status.as_u16()),
        what: "the provider refused the request",
    }
}
