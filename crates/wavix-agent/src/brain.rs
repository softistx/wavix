//! The brain port (architecture 7.3): `POST <brain URL>` with the turn's
//! text, answered by `text/event-stream` of `delta`, then `done` or `error`.
//!
//! The URL is operator configuration, found by the name a session start gives;
//! a session cannot point the agent anywhere else. The bearer comes from a
//! file and is never printed. Redirects are refused (the bearer would follow
//! them), bodies and events are capped, and every wait has a deadline. A
//! failure is a stable code: the brain's own words never leave this module.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::mpsc;
use url::Url;

/// What the agent sends for one turn.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BrainRequest {
    pub session: String,
    pub room: String,
    pub turn: u32,
    pub language: String,
    pub text: String,
    /// Who said it, `u-<id>`.
    pub speaker: String,
    /// The configured name the utterance was addressed to. Absent in a
    /// follow-up, or when the session has no `address`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addressed: Option<String>,
    /// What was said before this turn, by anyone, oldest first. Only when the
    /// start asked for `contextUtterances`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<ContextUtterance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<Interrupted>,
}

/// One earlier utterance, timed from the start of the session.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUtterance {
    pub speaker: String,
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// The reply the user cut off, as far as they heard it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Interrupted {
    pub turn: u32,
    #[serde(rename = "heardText")]
    pub heard_text: String,
}

/// What comes back, in order, ending with `Done` or `Error`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrainEvent {
    Delta(String),
    Done,
    /// A stable code: the brain's own (`error` event) or the agent's
    /// (`brain-timeout`, `brain-redirect`, …).
    Error(String),
}

/// A turn in flight. Dropping it aborts the request.
pub struct BrainStream {
    pub events: mpsc::Receiver<BrainEvent>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl BrainStream {
    pub fn new(
        events: mpsc::Receiver<BrainEvent>,
        task: Option<tokio::task::JoinHandle<()>>,
    ) -> Self {
        Self { events, task }
    }
}

impl Drop for BrainStream {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// The application's brain, as the session sees it.
pub trait Brain: Send + Sync + 'static {
    fn turn(&self, request: BrainRequest) -> BrainStream;
}

/// The brains an operator configured, by name.
pub trait BrainDirectory: Send + Sync + 'static {
    fn get(&self, name: &str) -> Option<Arc<dyn Brain>>;
}

impl BrainDirectory for HashMap<String, Arc<dyn Brain>> {
    fn get(&self, name: &str) -> Option<Arc<dyn Brain>> {
        HashMap::get(self, name).cloned()
    }
}

/// The agent's own error codes.
pub mod code {
    pub const UNREACHABLE: &str = "brain-unreachable";
    pub const TIMEOUT: &str = "brain-timeout";
    pub const REDIRECT: &str = "brain-redirect";
    pub const STATUS: &str = "brain-status";
    pub const OVERSIZED: &str = "brain-oversized";
    pub const PROTOCOL: &str = "brain-protocol";
    /// The brain sent an `error` event whose code is not a plain identifier.
    pub const FAILED: &str = "brain-failed";
    /// The stream ended without `done` or `error`.
    pub const TRUNCATED: &str = "brain-truncated";
}

/// Deadlines and caps of one brain turn.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub connect: Duration,
    /// From sending the request to the response headers.
    pub first_byte: Duration,
    /// Longest silence between two chunks of the answer.
    pub idle: Duration,
    /// The whole turn.
    pub total: Duration,
    /// Bytes of the whole answer.
    pub max_body: usize,
    /// Bytes of one line of the stream.
    pub max_line: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(3),
            first_byte: Duration::from_secs(10),
            idle: Duration::from_secs(15),
            total: Duration::from_secs(120),
            max_body: 256 * 1024,
            max_line: 16 * 1024,
        }
    }
}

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

/// True when `url` is plain `http` to a domain name listed in `hosts`
/// (case-insensitive). An IP literal never matches, whatever the list says.
pub fn is_listed_plaintext_host(url: &Url, hosts: &[String]) -> bool {
    url.scheme() == "http"
        && match url.host() {
            Some(url::Host::Domain(d)) => hosts.iter().any(|h| h.eq_ignore_ascii_case(d)),
            _ => false,
        }
}

/// [`check_endpoint_url`] for a brain.
fn check_url(url: &Url, has_bearer: bool, plaintext_hosts: &[String]) -> anyhow::Result<()> {
    check_endpoint_url(
        url,
        has_bearer,
        plaintext_hosts,
        "brain",
        "--brain-plaintext-host / WAVIX_AGENT_BRAIN_PLAINTEXT_HOSTS",
    )
}

/// An `http` endpoint (`what`: a brain or a sink) carries no bearer unless it is on this machine or its
/// host is listed in `plaintext_hosts`; a bearer never goes in clear otherwise.
pub(crate) fn check_endpoint_url(
    url: &Url,
    has_bearer: bool,
    plaintext_hosts: &[String],
    what: &str,
    listed_in: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        url.username().is_empty() && url.password().is_none(),
        "a {what} URL carries no credentials"
    );
    match url.scheme() {
        "https" => Ok(()),
        "http" => {
            let local = match url.host() {
                Some(url::Host::Domain(d)) => d == "localhost",
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            };
            anyhow::ensure!(
                local || !has_bearer || is_listed_plaintext_host(url, plaintext_hosts),
                "a {what} with a bearer must be https, on loopback, or listed in {listed_in}"
            );
            Ok(())
        }
        other => anyhow::bail!("a {what} URL is http or https, not {other}"),
    }
}

/// Reads a bearer secret file: one line, trimmed, not empty.
pub fn read_bearer(path: &Path) -> anyhow::Result<String> {
    read_bearer_of("brain", path)
}

pub(crate) fn read_bearer_of(what: &str, path: &Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("reading the {what} secret file {}: {e}", path.display()))?;
    let secret = text.trim().to_string();
    anyhow::ensure!(
        !secret.is_empty() && !secret.chars().any(|c| c.is_whitespace() || c.is_control()),
        "the {what} secret file {} is empty or not one token",
        path.display()
    );
    Ok(secret)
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

/// Incremental parser of the stream: `event:` and `data:` lines, a blank line
/// ends an event. Only `delta`, `done` and `error` mean anything.
pub struct SseParser {
    max_line: usize,
    line: Vec<u8>,
    name: Option<String>,
    data: String,
    skip_lf: bool,
}

impl SseParser {
    pub fn new(max_line: usize) -> Self {
        Self {
            max_line,
            line: Vec::new(),
            name: None,
            data: String::new(),
            skip_lf: false,
        }
    }

    /// Feeds bytes; returns the events completed, or the code of a refusal.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<BrainEvent>, String> {
        let mut out = Vec::new();
        for &b in bytes {
            if self.skip_lf {
                self.skip_lf = false;
                if b == b'\n' {
                    continue;
                }
            }
            match b {
                b'\r' | b'\n' => {
                    self.skip_lf = b == b'\r';
                    let line = std::mem::take(&mut self.line);
                    if let Some(event) = self.on_line(&line)? {
                        out.push(event);
                    }
                }
                _ => {
                    if self.line.len() >= self.max_line {
                        return Err(code::OVERSIZED.to_string());
                    }
                    self.line.push(b);
                }
            }
        }
        Ok(out)
    }

    fn on_line(&mut self, line: &[u8]) -> Result<Option<BrainEvent>, String> {
        if line.is_empty() {
            return self.dispatch();
        }
        let Ok(line) = std::str::from_utf8(line) else {
            return Err(code::PROTOCOL.to_string());
        };
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.name = Some(value.to_string()),
            "data" => {
                if self.data.len() + value.len() + 1 > self.max_line {
                    return Err(code::OVERSIZED.to_string());
                }
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
        Ok(None)
    }

    fn dispatch(&mut self) -> Result<Option<BrainEvent>, String> {
        let name = self.name.take().unwrap_or_else(|| "message".into());
        let data = std::mem::take(&mut self.data);
        match name.as_str() {
            "delta" => {
                let v: serde_json::Value =
                    serde_json::from_str(&data).map_err(|_| code::PROTOCOL.to_string())?;
                let text = v
                    .get("text")
                    .and_then(|t| t.as_str())
                    .ok_or_else(|| code::PROTOCOL.to_string())?;
                Ok(Some(BrainEvent::Delta(text.to_string())))
            }
            "done" => Ok(Some(BrainEvent::Done)),
            "error" => {
                // Only the code travels; whatever else the brain says is dropped.
                let code = serde_json::from_str::<serde_json::Value>(&data)
                    .ok()
                    .and_then(|v| v.get("code").and_then(|c| c.as_str().map(str::to_string)))
                    .filter(|c| plain_code(c))
                    .unwrap_or_else(|| code::FAILED.to_string());
                Ok(Some(BrainEvent::Error(code)))
            }
            _ => Ok(None),
        }
    }
}

/// A code is a short identifier: letters, digits, `-`, `_`, `.`.
fn plain_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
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

    fn parse(chunks: &[&str]) -> Vec<BrainEvent> {
        let mut p = SseParser::new(1024);
        chunks
            .iter()
            .flat_map(|c| p.feed(c.as_bytes()).unwrap())
            .collect()
    }

    #[test]
    fn deltas_done_and_error_are_parsed_across_chunk_boundaries() {
        let events = parse(&[
            "event: delta\ndata: {\"text\":\"Bon\"}\n",
            "\nevent: delta\r\ndata: {\"text\":\"jour\"}\r\n\r\n: keep-alive\n\n",
            "event: done\ndata: {}\n\n",
        ]);
        assert_eq!(
            events,
            [
                BrainEvent::Delta("Bon".into()),
                BrainEvent::Delta("jour".into()),
                BrainEvent::Done
            ]
        );
    }

    #[test]
    fn an_error_event_keeps_the_code_and_drops_the_message() {
        let events = parse(&[
            "event: error\ndata: {\"code\":\"rate-limited\",\"message\":\"secret detail\"}\n\n",
        ]);
        assert_eq!(events, [BrainEvent::Error("rate-limited".into())]);
        let weird = parse(&["event: error\ndata: {\"code\":\"has spaces and <b>\"}\n\n"]);
        assert_eq!(weird, [BrainEvent::Error(code::FAILED.into())]);
        let none = parse(&["event: error\ndata: not json\n\n"]);
        assert_eq!(none, [BrainEvent::Error(code::FAILED.into())]);
    }

    #[test]
    fn unknown_events_are_ignored_and_bad_deltas_are_refused() {
        assert!(parse(&["event: ping\ndata: x\n\n"]).is_empty());
        let mut p = SseParser::new(1024);
        assert_eq!(
            p.feed(b"event: delta\ndata: nope\n\n"),
            Err(code::PROTOCOL.into())
        );
    }

    #[test]
    fn a_line_over_the_cap_is_refused() {
        let mut p = SseParser::new(16);
        assert_eq!(p.feed(&[b'a'; 17]), Err(code::OVERSIZED.into()));
    }

    #[test]
    fn urls_and_bearers_are_checked() {
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(check_url(&u("https://brain.example/turn"), true, &[]).is_ok());
        assert!(check_url(&u("http://127.0.0.1:9/turn"), true, &[]).is_ok());
        assert!(check_url(&u("http://brain.example/turn"), true, &[]).is_err());
        assert!(check_url(&u("http://brain.example/turn"), false, &[]).is_ok());
        assert!(check_url(&u("https://user:pw@brain.example/"), false, &[]).is_err());
        assert!(check_url(&u("ftp://brain.example/"), false, &[]).is_err());
    }

    #[test]
    fn a_listed_host_takes_a_bearer_over_http() {
        let u = |s: &str| Url::parse(s).unwrap();
        let hosts = vec!["api".to_string(), "Other.Internal".to_string()];
        assert!(check_url(&u("http://api:3000/turn"), true, &hosts).is_ok());
        // Case-insensitive, on both sides.
        assert!(check_url(&u("http://API:3000/turn"), true, &hosts).is_ok());
        assert!(check_url(&u("http://other.internal/turn"), true, &hosts).is_ok());
        // An unlisted host still errors, and the message names the fix.
        let err = check_url(&u("http://web:3000/turn"), true, &hosts).unwrap_err();
        assert!(err.to_string().contains("--brain-plaintext-host"));
        // Not a suffix or prefix match.
        assert!(check_url(&u("http://api.evil.test/turn"), true, &hosts).is_err());
        assert!(check_url(&u("http://myapi/turn"), true, &hosts).is_err());
        // Credentials in the URL stay refused.
        assert!(check_url(&u("http://user:pw@api/turn"), true, &hosts).is_err());
    }

    #[test]
    fn an_ip_literal_in_the_list_is_ignored() {
        let u = |s: &str| Url::parse(s).unwrap();
        let hosts = vec![
            "10.0.0.5".to_string(),
            "[2001:db8::1]".to_string(),
            "2001:db8::1".to_string(),
        ];
        assert!(check_url(&u("http://10.0.0.5/turn"), true, &hosts).is_err());
        assert!(check_url(&u("http://[2001:db8::1]/turn"), true, &hosts).is_err());
        assert!(!is_listed_plaintext_host(
            &u("http://10.0.0.5/turn"),
            &hosts
        ));
    }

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

    #[test]
    fn a_bearer_file_is_one_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("brain.secret");
        std::fs::write(&path, "abc123\n").unwrap();
        assert_eq!(read_bearer(&path).unwrap(), "abc123");
        std::fs::write(&path, "two words\n").unwrap();
        assert!(read_bearer(&path).is_err());
        std::fs::write(&path, "\n").unwrap();
        assert!(read_bearer(&path).is_err());
    }

    #[test]
    fn the_request_body_uses_the_wire_names() {
        let body = serde_json::to_value(BrainRequest {
            session: "s-1".into(),
            room: "r".into(),
            turn: 3,
            language: "fr".into(),
            text: "salut".into(),
            speaker: "u-ada".into(),
            addressed: None,
            context: Vec::new(),
            interrupted: Some(Interrupted {
                turn: 2,
                heard_text: "Bon".into(),
            }),
        })
        .unwrap();
        assert_eq!(body["interrupted"]["heardText"], "Bon");
        assert_eq!(body["turn"], 3);
    }
}
