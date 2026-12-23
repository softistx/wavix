//! Where transcript segments go: endpoints of the host, configured by the
//! operator like brains, and the HTTP adapter that posts to them.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use url::Url;

use crate::brain::{check_endpoint_url, read_bearer_of};

/// How long connecting to a sink may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// How long one post may take, answer included.
const POST_TIMEOUT: Duration = Duration::from_secs(5);

/// A sink as the operator configures it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SinkConfig {
    pub name: String,
    pub url: Url,
    /// The bearer secret's file, if the sink asks for one.
    pub secret_file: Option<PathBuf>,
}

/// One final utterance of one speaker, as posted to a sink.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub session: String,
    pub room: String,
    /// The speaker's broadcast name, `u-<id>`.
    pub speaker: String,
    /// Counts from 1 in the session: `(session, segment)` names the segment,
    /// so a repeated post is recognised.
    pub segment: u64,
    /// As the session was asked: a tag, or `auto`.
    pub language: String,
    pub text: String,
    /// When the detector heard the speech, in milliseconds since the session
    /// started.
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Why a post did not go through.
#[derive(Debug, PartialEq, Eq)]
pub enum PostError {
    /// Worth sending again: unreachable, too slow, 408, 429 or 5xx.
    Retry,
    /// The sink said no; the same segment would get the same answer.
    Refused,
}

/// Receives segments. A port, so the specs need no HTTP server.
pub trait Sink: Send + Sync + 'static {
    fn post(&self, segment: Segment)
    -> Pin<Box<dyn Future<Output = Result<(), PostError>> + Send>>;
}

/// One sink over HTTP.
#[derive(Clone)]
pub struct HttpSink {
    client: reqwest::Client,
    url: Url,
    bearer: Option<Arc<str>>,
}

impl HttpSink {
    /// The bearer is only sent over `https`, to a loopback address, or to a
    /// host named in `plaintext_hosts`.
    pub fn new(
        url: Url,
        bearer: Option<String>,
        plaintext_hosts: &[String],
    ) -> anyhow::Result<Self> {
        check_endpoint_url(
            &url,
            bearer.is_some(),
            plaintext_hosts,
            "sink",
            "--sink-plaintext-host / WAVIX_AGENT_SINK_PLAINTEXT_HOSTS",
        )?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(POST_TIMEOUT)
            .pool_max_idle_per_host(2)
            .build()?;
        Ok(Self {
            client,
            url,
            bearer: bearer.map(Arc::from),
        })
    }
}

impl Sink for HttpSink {
    fn post(
        &self,
        segment: Segment,
    ) -> Pin<Box<dyn Future<Output = Result<(), PostError>> + Send>> {
        let mut http = self.client.post(self.url.clone()).json(&segment);
        if let Some(bearer) = &self.bearer {
            let Ok(mut value) = reqwest::header::HeaderValue::from_str(&format!("Bearer {bearer}"))
            else {
                return Box::pin(async { Err(PostError::Refused) });
            };
            value.set_sensitive(true);
            http = http.header(reqwest::header::AUTHORIZATION, value);
        }
        Box::pin(async move {
            let status = http.send().await.map_err(|_| PostError::Retry)?.status();
            if status.is_success() {
                Ok(())
            } else if status.is_server_error() || matches!(status.as_u16(), 408 | 429) {
                Err(PostError::Retry)
            } else {
                Err(PostError::Refused)
            }
        })
    }
}

/// The configured sinks by name.
pub fn directory(
    configs: &[SinkConfig],
    plaintext_hosts: &[String],
) -> anyhow::Result<HashMap<String, Arc<dyn Sink>>> {
    let mut sinks: HashMap<String, Arc<dyn Sink>> = HashMap::new();
    for config in configs {
        let bearer = config
            .secret_file
            .as_deref()
            .map(|path| read_bearer_of("sink", path))
            .transpose()?;
        let sink = HttpSink::new(config.url.clone(), bearer, plaintext_hosts)
            .map_err(|e| anyhow::anyhow!("sink {}: {e}", config.name))?;
        sinks.insert(config.name.clone(), Arc::new(sink));
    }
    Ok(sinks)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wire shape is shared with `@softistx/wavix-server`, through one
    /// fixture both sides read.
    #[test]
    fn a_segment_serialises_to_the_shared_fixture() {
        let segment = Segment {
            session: "s-1".into(),
            room: "r-1".into(),
            speaker: "u-ada".into(),
            segment: 1,
            language: "fr".into(),
            text: "Bonjour à tous.".into(),
            start_ms: 1200,
            end_ms: 2600,
        };
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../wavix-proto/fixtures/transcript-segment.json"
        ))
        .unwrap();
        assert_eq!(serde_json::to_value(segment).unwrap(), fixture);
    }

    #[test]
    fn a_bearer_is_never_sent_in_clear_to_an_unlisted_host() {
        let url: Url = "http://host.test/segments".parse().unwrap();
        let secret = Some("test-secret".to_string());
        let error = HttpSink::new(url.clone(), secret.clone(), &[])
            .err()
            .unwrap();
        assert!(error.to_string().contains("--sink-plaintext-host"));
        assert!(HttpSink::new(url.clone(), secret, &["host.test".into()]).is_ok());
        assert!(HttpSink::new(url, None, &[]).is_ok());
    }
}
