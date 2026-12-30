//! One brain over HTTP, and the directory the configuration builds.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc;
use url::Url;

use super::endpoint::{check_url, read_bearer};
use super::{Brain, BrainEvent, BrainRequest, BrainStream, Limits, SseParser, code};

/// One brain over HTTP.
#[derive(Clone)]
pub struct HttpBrain {
    client: reqwest::Client,
    url: Url,
    bearer: Option<Arc<str>>,
    limits: Limits,
}

impl fmt::Debug for HttpBrain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpBrain")
            .field("url", &self.url.as_str())
            .field("bearer", &self.bearer.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl HttpBrain {
    /// `bearer` is the secret itself (see [`read_bearer`]). The bearer is only
    /// sent over `https`, or to a loopback address.
    pub fn new(url: Url, bearer: Option<String>, limits: Limits) -> anyhow::Result<Self> {
        Self::with_plaintext_hosts(url, bearer, limits, &[])
    }

    /// Like [`HttpBrain::new`], and the bearer may also go over plain `http`
    /// to a host named in `plaintext_hosts` (a private network name).
    pub fn with_plaintext_hosts(
        url: Url,
        bearer: Option<String>,
        limits: Limits,
        plaintext_hosts: &[String],
    ) -> anyhow::Result<Self> {
        check_url(&url, bearer.is_some(), plaintext_hosts)?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(limits.connect)
            .pool_max_idle_per_host(2)
            .build()?;
        Ok(Self {
            client,
            url,
            bearer: bearer.map(Arc::from),
            limits,
        })
    }
}

impl Brain for HttpBrain {
    fn turn(&self, request: BrainRequest) -> BrainStream {
        let (tx, rx) = mpsc::channel(32);
        let this = self.clone();
        let task = tokio::spawn(async move {
            let outcome = tokio::time::timeout(this.limits.total, this.run(&request, &tx)).await;
            let last = match outcome {
                Ok(Ok(())) => return,
                Ok(Err(code)) => code,
                Err(_) => code::TIMEOUT.to_string(),
            };
            let _ = tx.send(BrainEvent::Error(last)).await;
        });
        BrainStream::new(rx, Some(task))
    }
}

impl HttpBrain {
    /// Streams the answer into `tx`; `Err` carries the code of a failure.
    async fn run(
        &self,
        request: &BrainRequest,
        tx: &mpsc::Sender<BrainEvent>,
    ) -> Result<(), String> {
        let mut http = self
            .client
            .post(self.url.clone())
            .header("accept", "text/event-stream")
            .json(request);
        if let Some(bearer) = &self.bearer {
            let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {bearer}"))
                .map_err(|_| code::PROTOCOL.to_string())?;
            value.set_sensitive(true);
            http = http.header(reqwest::header::AUTHORIZATION, value);
        }
        let mut response = tokio::time::timeout(self.limits.first_byte, http.send())
            .await
            .map_err(|_| code::TIMEOUT.to_string())?
            .map_err(|e| {
                if e.is_timeout() {
                    code::TIMEOUT.to_string()
                } else {
                    code::UNREACHABLE.to_string()
                }
            })?;
        let status = response.status();
        if status.is_redirection() {
            return Err(code::REDIRECT.to_string());
        }
        if !status.is_success() {
            return Err(code::STATUS.to_string());
        }
        let is_stream = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.trim_start()
                    .to_ascii_lowercase()
                    .starts_with("text/event-stream")
            });
        if !is_stream {
            return Err(code::PROTOCOL.to_string());
        }
        let mut parser = SseParser::new(self.limits.max_line);
        let mut received = 0usize;
        loop {
            let chunk = tokio::time::timeout(self.limits.idle, response.chunk())
                .await
                .map_err(|_| code::TIMEOUT.to_string())?
                .map_err(|_| code::UNREACHABLE.to_string())?;
            let Some(chunk) = chunk else {
                return Err(code::TRUNCATED.to_string());
            };
            received += chunk.len();
            if received > self.limits.max_body {
                return Err(code::OVERSIZED.to_string());
            }
            for event in parser.feed(&chunk)? {
                let end = !matches!(event, BrainEvent::Delta(_));
                if tx.send(event).await.is_err() {
                    return Ok(());
                }
                if end {
                    return Ok(());
                }
            }
        }
    }
}

/// A brain named in the agent's configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrainConfig {
    pub name: String,
    pub url: Url,
    pub secret_file: Option<PathBuf>,
}

/// Builds the directory of HTTP brains from the configuration, reading the
/// secret files now so a missing one stops the agent at start. A bearer may
/// travel over plain `http` to a host in `plaintext_hosts`.
pub fn directory(
    configs: &[BrainConfig],
    limits: Limits,
    plaintext_hosts: &[String],
) -> anyhow::Result<HashMap<String, Arc<dyn Brain>>> {
    let mut brains: HashMap<String, Arc<dyn Brain>> = HashMap::new();
    for config in configs {
        let bearer = config.secret_file.as_deref().map(read_bearer).transpose()?;
        let brain =
            HttpBrain::with_plaintext_hosts(config.url.clone(), bearer, limits, plaintext_hosts)
                .map_err(|e| anyhow::anyhow!("brain {}: {e}", config.name))?;
        anyhow::ensure!(
            brains
                .insert(config.name.clone(), Arc::new(brain))
                .is_none(),
            "brain {} is configured twice",
            config.name
        );
    }
    Ok(brains)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bearer_is_never_in_debug_output() {
        let brain = HttpBrain::new(
            Url::parse("https://brain.example/turn").unwrap(),
            Some("super-secret-bearer".into()),
            Limits::default(),
        )
        .unwrap();
        assert!(!format!("{brain:?}").contains("super-secret"));
    }
}
