//! Session events: the relay tells an application when a participant's
//! session opens and closes, with a signed `POST` (ADR 0007).
//!
//! The hot path only ever calls [`Emitter::emit`], which serialises the event
//! and `try_send`s it into a bounded queue; nothing there waits on the
//! network. One background task drains the queue and delivers each event on
//! its own task, with retries and backoff, so a slow or down application
//! costs memory up to the queue's bound and never media.
//!
//! Delivery is at-least-once. A body is signed per attempt (a fresh
//! timestamp), so a retry minutes later is not "stale" for the receiver.
//!
//! ```text
//! POST <events_url>
//! content-type: application/json
//! wavix-key-id: <kid of the relay's events key>
//! wavix-timestamp: <unix seconds of this attempt>
//! wavix-signature: <base64url Ed25519 signature of "<timestamp>.<body>">
//! ```

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, mpsc};

use crate::metrics::Metrics;

pub const KEY_ID_HEADER: &str = "wavix-key-id";
pub const TIMESTAMP_HEADER: &str = "wavix-timestamp";
pub const SIGNATURE_HEADER: &str = "wavix-signature";

/// `kid` of an events key whose file names none.
pub const DEFAULT_KID: &str = "relay";

/// Why a session ended, as the application reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EndReason {
    /// The participant's connection ended on their side.
    Left,
    /// The relay ended it because time ran out (the session cap, the token's
    /// lifetime) or the grant could not be honoured.
    Dropped,
    /// The relay closed it on purpose: the bitrate cap, a shutdown, or an
    /// order of the application.
    Closed,
}

/// What a lease's end means to the application.
pub fn end_reason(reason: &moq_auth::lease::Reason) -> EndReason {
    use moq_auth::lease::Reason;
    match reason {
        Reason::Expired | Reason::Refused | Reason::Invalid => EndReason::Dropped,
        Reason::Session(s) if matches!(s.as_str(), "bitrate" | "shutdown" | "closed" | "admin") => {
            EndReason::Closed
        }
        _ => EndReason::Left,
    }
}

/// The body of one event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionEvent {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub room: String,
    pub participant: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<EndReason>,
}

/// Where and about whom one admitted session reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventTarget {
    pub url: String,
    /// The token's `room`, as the application minted it.
    pub room: String,
    /// The token's `sub`.
    pub participant: String,
    /// Random, one per admitted session; a reconnection is a new session.
    pub session_id: String,
}

impl EventTarget {
    pub fn new(url: &str, room: &str, participant: &str) -> Self {
        Self {
            url: url.to_string(),
            room: room.to_string(),
            participant: participant.to_string(),
            session_id: new_session_id(),
        }
    }

    pub fn opened(&self) -> SessionEvent {
        self.event("session.opened", None)
    }

    pub fn closed(&self, reason: EndReason) -> SessionEvent {
        self.event("session.closed", Some(reason))
    }

    fn event(&self, kind: &'static str, reason: Option<EndReason>) -> SessionEvent {
        SessionEvent {
            kind,
            room: self.room.clone(),
            participant: self.participant.clone(),
            session_id: self.session_id.clone(),
            at: rfc3339_now(),
            reason,
        }
    }
}

fn new_session_id() -> String {
    let mut bytes = [0u8; 16];
    rand::fill(&mut bytes).expect("the system random source works");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `2026-12-16T15:04:05.123Z` for `unix_ms` milliseconds since the epoch.
pub fn rfc3339(unix_ms: u64) -> String {
    let secs = (unix_ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        unix_ms % 1000
    )
}

fn rfc3339_now() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    rfc3339(ms)
}

/// The relay's own Ed25519 key for events. It is not the application's token
/// key: the application holds only the relay's public half.
pub struct Signer {
    pair: Ed25519KeyPair,
    kid: String,
}

#[derive(Deserialize)]
struct PrivateJwk {
    kty: Option<String>,
    crv: Option<String>,
    d: Option<String>,
    x: Option<String>,
    kid: Option<String>,
}

impl Signer {
    /// Builds a signer from a 32-byte seed and its public key.
    pub fn from_parts(seed: &[u8], public: &[u8], kid: &str) -> anyhow::Result<Self> {
        let pair = Ed25519KeyPair::from_seed_and_public_key(seed, public)
            .map_err(|_| anyhow::anyhow!("the events key's d and x do not match"))?;
        Ok(Self {
            pair,
            kid: kid.to_string(),
        })
    }

    /// Reads a private JWK file, `{ kty: "OKP", crv: "Ed25519", d, x, kid? }`
    /// (the format `generateKeyFile` of `@softistx/wavix-server` writes), and
    /// checks it: mode `0600` on Unix, shape, and that `d` yields `x`.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)
                .map_err(|e| anyhow::anyhow!("events key {}: {e}", path.display()))?
                .permissions()
                .mode();
            anyhow::ensure!(
                mode & 0o077 == 0,
                "events key {} must not be readable by group or others (mode 0600)",
                path.display()
            );
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("events key {}: {e}", path.display()))?;
        let jwk: PrivateJwk = serde_json::from_str(&text)
            .map_err(|_| anyhow::anyhow!("events key {} is not a JWK", path.display()))?;
        let bad = || anyhow::anyhow!("events key {} is not an Ed25519 JWK", path.display());
        anyhow::ensure!(
            jwk.kty.as_deref() == Some("OKP") && jwk.crv.as_deref() == Some("Ed25519"),
            bad()
        );
        let decode = |v: Option<String>| {
            URL_SAFE_NO_PAD
                .decode(v.ok_or_else(bad)?)
                .map_err(|_| bad())
        };
        let (d, x) = (decode(jwk.d)?, decode(jwk.x)?);
        Self::from_parts(&d, &x, jwk.kid.as_deref().unwrap_or(DEFAULT_KID))
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// The public half, base64url, for the application to keep.
    pub fn public_key(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref())
    }

    /// The signature of `"<timestamp>.<body>"`, base64url.
    pub fn sign(&self, timestamp: u64, body: &[u8]) -> String {
        let mut message = format!("{timestamp}.").into_bytes();
        message.extend_from_slice(body);
        URL_SAFE_NO_PAD.encode(self.pair.sign(&message).as_ref())
    }
}

/// How events are queued and retried.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// Events waiting for a delivery slot; past it, new ones are dropped.
    pub queue: usize,
    /// Deliveries in flight at once.
    pub concurrency: usize,
    /// Attempts per event, the first included.
    pub attempts: u32,
    /// Wait before the second attempt; doubled each time up to `max_delay`.
    pub base_delay: Duration,
    pub max_delay: Duration,
    /// One request's whole time.
    pub timeout: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            queue: 1024,
            concurrency: 16,
            attempts: 10,
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(60),
            timeout: Duration::from_secs(5),
        }
    }
}

impl Policy {
    /// The wait after failed attempt number `attempt` (1-based).
    fn delay(&self, attempt: u32) -> Duration {
        let doubled = self
            .base_delay
            .saturating_mul(1u32 << attempt.saturating_sub(1).min(16));
        let capped = doubled.min(self.max_delay);
        // Up to a quarter more, so a recovering application is not hit by
        // every retry at the same instant.
        let mut byte = [0u8; 1];
        let _ = rand::fill(&mut byte);
        capped + capped / 4 * u32::from(byte[0]) / 255
    }
}

struct Delivery {
    url: String,
    body: Vec<u8>,
}

/// The producing side: cheap, synchronous, never blocks.
pub struct Emitter {
    tx: mpsc::Sender<Delivery>,
    metrics: Arc<Metrics>,
}

impl Emitter {
    /// Starts the delivery task. Needs a running tokio runtime.
    pub fn start(
        signer: Signer,
        policy: Policy,
        metrics: Arc<Metrics>,
    ) -> anyhow::Result<Arc<Self>> {
        let client = reqwest::Client::builder()
            .timeout(policy.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("wavix-relay/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let (tx, rx) = mpsc::channel(policy.queue.max(1));
        tokio::spawn(run(rx, Arc::new(signer), client, policy, metrics.clone()));
        Ok(Arc::new(Self { tx, metrics }))
    }

    /// Queues `event` for `target`. A full queue drops it and counts it.
    pub fn emit(&self, target: &EventTarget, event: &SessionEvent) {
        let body = serde_json::to_vec(event).expect("an event always serialises");
        let delivery = Delivery {
            url: target.url.clone(),
            body,
        };
        if self.tx.try_send(delivery).is_err() {
            self.metrics.events.count("dropped");
            eprintln!(
                "wavix-relay: event queue full or closed, dropped {} ({})",
                event.kind, event.session_id
            );
        }
    }
}

async fn run(
    mut rx: mpsc::Receiver<Delivery>,
    signer: Arc<Signer>,
    client: reqwest::Client,
    policy: Policy,
    metrics: Arc<Metrics>,
) {
    let slots = Arc::new(Semaphore::new(policy.concurrency.max(1)));
    while let Some(delivery) = rx.recv().await {
        let Ok(slot) = slots.clone().acquire_owned().await else {
            return;
        };
        let (signer, client, metrics) = (signer.clone(), client.clone(), metrics.clone());
        tokio::spawn(async move {
            deliver(&delivery, &signer, &client, &policy, &metrics).await;
            drop(slot);
        });
    }
}

enum Outcome {
    Delivered,
    /// Worth another attempt: a network error, a 5xx, a 408 or a 429.
    Retry(String),
    /// The application said no for good (another 4xx).
    Refused(String),
}

async fn attempt(client: &reqwest::Client, signer: &Signer, delivery: &Delivery) -> Outcome {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let request = client
        .post(&delivery.url)
        .header("content-type", "application/json")
        .header(KEY_ID_HEADER, signer.kid())
        .header(TIMESTAMP_HEADER, timestamp.to_string())
        .header(SIGNATURE_HEADER, signer.sign(timestamp, &delivery.body))
        .body(delivery.body.clone());
    match request.send().await {
        Err(error) => Outcome::Retry(error.without_url().to_string()),
        Ok(response) => {
            let status = response.status();
            if status.is_success() {
                Outcome::Delivered
            } else if status.is_server_error() || matches!(status.as_u16(), 408 | 429) {
                Outcome::Retry(format!("status {status}"))
            } else {
                Outcome::Refused(format!("status {status}"))
            }
        }
    }
}

async fn deliver(
    delivery: &Delivery,
    signer: &Signer,
    client: &reqwest::Client,
    policy: &Policy,
    metrics: &Metrics,
) {
    for n in 1..=policy.attempts.max(1) {
        match attempt(client, signer, delivery).await {
            Outcome::Delivered => {
                metrics.events.count("delivered");
                return;
            }
            Outcome::Refused(why) => {
                metrics.events.count("failed");
                eprintln!("wavix-relay: the application refused an event ({why}), not retried");
                return;
            }
            Outcome::Retry(why) if n < policy.attempts.max(1) => {
                metrics.events.count("retried");
                eprintln!("wavix-relay: event delivery attempt {n} failed ({why}), retrying");
                tokio::time::sleep(policy.delay(n)).await;
            }
            Outcome::Retry(why) => {
                metrics.events.count("failed");
                eprintln!("wavix-relay: event delivery gave up after {n} attempts ({why})");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};

    use aws_lc_rs::encoding::AsBigEndian;
    use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;

    use super::*;

    /// What the stub application saw, and how it answers.
    #[derive(Default)]
    struct Stub {
        seen: Mutex<Vec<(HeaderMap, Vec<u8>)>>,
        /// Statuses to answer first, in order; 200 after.
        script: Mutex<Vec<u16>>,
        hits: AtomicU32,
        /// Milliseconds each request takes to answer.
        slow_ms: AtomicU32,
    }

    async fn serve(stub: Arc<Stub>) -> String {
        async fn hook(
            State(stub): State<Arc<Stub>>,
            headers: HeaderMap,
            body: axum::body::Bytes,
        ) -> StatusCode {
            stub.hits.fetch_add(1, Ordering::SeqCst);
            let slow = stub.slow_ms.load(Ordering::SeqCst);
            if slow > 0 {
                tokio::time::sleep(Duration::from_millis(u64::from(slow))).await;
            }
            stub.seen.lock().unwrap().push((headers, body.to_vec()));
            let next = {
                let mut script = stub.script.lock().unwrap();
                (!script.is_empty()).then(|| script.remove(0))
            };
            StatusCode::from_u16(next.unwrap_or(200)).unwrap()
        }
        let app = Router::new().route("/hook", post(hook)).with_state(stub);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}/hook")
    }

    fn fast() -> Policy {
        Policy {
            base_delay: Duration::from_millis(5),
            max_delay: Duration::from_millis(20),
            timeout: Duration::from_secs(2),
            ..Policy::default()
        }
    }

    fn signer() -> Signer {
        let pair = Ed25519KeyPair::generate().unwrap();
        let seed = pair.seed().unwrap();
        Signer::from_parts(
            seed.as_be_bytes().unwrap().as_ref(),
            pair.public_key().as_ref(),
            "relay-1",
        )
        .unwrap()
    }

    async fn until(mut done: impl FnMut() -> bool) {
        for _ in 0..400 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out");
    }

    #[test]
    fn dates_are_rfc3339_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339(1_800_000_000_123), "2027-01-15T08:00:00.123Z");
        // A leap day and the end of a year.
        assert_eq!(rfc3339(1_709_164_800_000), "2024-02-29T00:00:00.000Z");
        assert_eq!(rfc3339(1_767_225_599_999), "2025-12-31T23:59:59.999Z");
    }

    #[test]
    fn events_serialise_in_the_documented_shape() {
        let target = EventTarget::new("http://x/hook", "class-1", "u-42");
        let opened = serde_json::to_value(target.opened()).unwrap();
        assert_eq!(opened["type"], "session.opened");
        assert_eq!(opened["room"], "class-1");
        assert_eq!(opened["participant"], "u-42");
        assert_eq!(opened["sessionId"].as_str().unwrap().len(), 32);
        assert!(opened.get("reason").is_none());
        let closed = serde_json::to_value(target.closed(EndReason::Dropped)).unwrap();
        assert_eq!(closed["type"], "session.closed");
        assert_eq!(closed["reason"], "DROPPED");
        assert_eq!(closed["sessionId"], opened["sessionId"]);
        assert_ne!(
            EventTarget::new("http://x", "r", "p").session_id,
            target.session_id
        );
    }

    #[test]
    fn a_lease_end_maps_to_a_reason() {
        use moq_auth::lease::Reason;
        assert_eq!(end_reason(&Reason::Dropped), EndReason::Left);
        assert_eq!(
            end_reason(&Reason::Session("disconnected".into())),
            EndReason::Left
        );
        assert_eq!(end_reason(&Reason::Expired), EndReason::Dropped);
        assert_eq!(end_reason(&Reason::Refused), EndReason::Dropped);
        for s in ["bitrate", "shutdown", "closed", "admin"] {
            assert_eq!(end_reason(&Reason::Session(s.into())), EndReason::Closed);
        }
    }

    #[test]
    fn the_signature_covers_the_timestamp_and_the_body() {
        let signer = signer();
        let sig = signer.sign(1_800_000_000, b"{\"a\":1}");
        let key = UnparsedPublicKey::new(
            &ED25519,
            URL_SAFE_NO_PAD.decode(signer.public_key()).unwrap(),
        );
        let check = |ts: &str, body: &str| {
            key.verify(
                format!("{ts}.{body}").as_bytes(),
                &URL_SAFE_NO_PAD.decode(&sig).unwrap(),
            )
            .is_ok()
        };
        assert!(check("1800000000", "{\"a\":1}"));
        assert!(!check("1800000001", "{\"a\":1}"));
        assert!(!check("1800000000", "{\"a\":2}"));
    }

    #[test]
    fn a_key_file_is_checked() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.json");
        let pair = Ed25519KeyPair::generate().unwrap();
        let d = URL_SAFE_NO_PAD.encode(pair.seed().unwrap().as_be_bytes().unwrap().as_ref());
        let x = URL_SAFE_NO_PAD.encode(pair.public_key().as_ref());
        let write = |body: String, mode: u32| {
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let jwk = |d: &str, x: &str, extra: &str| {
            format!(r#"{{"kty":"OKP","crv":"Ed25519","d":"{d}","x":"{x}"{extra}}}"#)
        };

        write(jwk(&d, &x, r#","kid":"relay-7""#), 0o600);
        let signer = Signer::load(&path).unwrap();
        assert_eq!(signer.kid(), "relay-7");
        assert_eq!(signer.public_key(), x);
        write(jwk(&d, &x, ""), 0o600);
        assert_eq!(Signer::load(&path).unwrap().kid(), DEFAULT_KID);

        write(jwk(&d, &x, ""), 0o644);
        assert!(Signer::load(&path).is_err(), "a readable key is refused");
        let other = URL_SAFE_NO_PAD.encode(Ed25519KeyPair::generate().unwrap().public_key());
        write(jwk(&d, &other, ""), 0o600);
        assert!(Signer::load(&path).is_err(), "x must match d");
        write("nope".into(), 0o600);
        assert!(Signer::load(&path).is_err());
        assert!(Signer::load(&dir.path().join("missing.json")).is_err());
    }

    #[tokio::test]
    async fn an_event_arrives_signed() {
        let stub = Arc::new(Stub::default());
        let url = serve(stub.clone()).await;
        let signer = signer();
        let public = signer.public_key();
        let metrics = Arc::new(Metrics::default());
        let emitter = Emitter::start(signer, fast(), metrics.clone()).unwrap();

        let target = EventTarget::new(&url, "class-1", "u-42");
        emitter.emit(&target, &target.opened());
        until(|| metrics.events.get("delivered") == 1).await;

        let seen = stub.seen.lock().unwrap();
        let (headers, body) = &seen[0];
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(headers[KEY_ID_HEADER], "relay-1");
        let timestamp = headers[TIMESTAMP_HEADER].to_str().unwrap();
        let signature = URL_SAFE_NO_PAD
            .decode(headers[SIGNATURE_HEADER].as_bytes())
            .unwrap();
        let mut message = format!("{timestamp}.").into_bytes();
        message.extend_from_slice(body);
        UnparsedPublicKey::new(&ED25519, URL_SAFE_NO_PAD.decode(public).unwrap())
            .verify(&message, &signature)
            .expect("the signature verifies with the public key");
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(json["type"], "session.opened");
        assert_eq!(json["participant"], "u-42");
        assert_eq!(json["sessionId"], target.session_id);
    }

    #[tokio::test]
    async fn a_failing_application_is_retried_until_it_answers() {
        let stub = Arc::new(Stub::default());
        *stub.script.lock().unwrap() = vec![500, 503, 429];
        let url = serve(stub.clone()).await;
        let metrics = Arc::new(Metrics::default());
        let emitter = Emitter::start(signer(), fast(), metrics.clone()).unwrap();

        let target = EventTarget::new(&url, "r", "u-1");
        emitter.emit(&target, &target.closed(EndReason::Left));
        until(|| metrics.events.get("delivered") == 1).await;

        assert_eq!(stub.hits.load(Ordering::SeqCst), 4);
        assert_eq!(metrics.events.get("retried"), 3);
        assert_eq!(metrics.events.get("failed"), 0);
        // Every attempt carried the same body.
        let seen = stub.seen.lock().unwrap();
        assert!(seen.iter().all(|(_, body)| *body == seen[0].1));
    }

    #[tokio::test]
    async fn a_refusal_is_not_retried_and_an_endless_failure_gives_up() {
        let stub = Arc::new(Stub::default());
        *stub.script.lock().unwrap() = vec![400];
        let url = serve(stub.clone()).await;
        let metrics = Arc::new(Metrics::default());
        let policy = Policy {
            attempts: 3,
            ..fast()
        };
        let emitter = Emitter::start(signer(), policy, metrics.clone()).unwrap();
        let target = EventTarget::new(&url, "r", "u-1");

        emitter.emit(&target, &target.opened());
        until(|| metrics.events.get("failed") == 1).await;
        assert_eq!(stub.hits.load(Ordering::SeqCst), 1, "a 400 is final");

        *stub.script.lock().unwrap() = vec![500; 10];
        emitter.emit(&target, &target.opened());
        until(|| metrics.events.get("failed") == 2).await;
        assert_eq!(stub.hits.load(Ordering::SeqCst), 4, "three attempts");
        assert_eq!(metrics.events.get("delivered"), 0);
    }

    #[tokio::test]
    async fn an_unreachable_application_is_retried_too() {
        // Nothing listens on this port: a network error, not a status.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", free.local_addr().unwrap());
        drop(free);
        let metrics = Arc::new(Metrics::default());
        let policy = Policy {
            attempts: 2,
            ..fast()
        };
        let emitter = Emitter::start(signer(), policy, metrics.clone()).unwrap();
        let target = EventTarget::new(&url, "r", "u-1");
        emitter.emit(&target, &target.opened());
        until(|| metrics.events.get("failed") == 1).await;
        assert_eq!(metrics.events.get("retried"), 1);
    }

    #[tokio::test]
    async fn a_slow_application_never_blocks_the_caller() {
        let stub = Arc::new(Stub::default());
        stub.slow_ms.store(400, Ordering::SeqCst);
        let url = serve(stub.clone()).await;
        let metrics = Arc::new(Metrics::default());
        let policy = Policy {
            queue: 2,
            concurrency: 1,
            ..fast()
        };
        let emitter = Emitter::start(signer(), policy, metrics.clone()).unwrap();
        let target = EventTarget::new(&url, "r", "u-1");

        let started = std::time::Instant::now();
        for _ in 0..50 {
            emitter.emit(&target, &target.opened());
        }
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "emit waited on the network: {:?}",
            started.elapsed()
        );
        assert!(
            metrics.events.get("dropped") >= 40,
            "the overflow is dropped and counted, got {}",
            metrics.events.get("dropped")
        );
        // What fitted in the queue still gets delivered.
        until(|| metrics.events.get("delivered") >= 1).await;
    }

    /// The fixture `wavix-server`'s spec reads too: a body signed once by a
    /// discarded key, only its public half kept.
    #[test]
    fn the_shared_fixture_verifies() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../wavix-proto/fixtures/relay-event.json"
        ))
        .unwrap();
        let fx: serde_json::Value = serde_json::from_str(&text).unwrap();
        let key = UnparsedPublicKey::new(
            &ED25519,
            URL_SAFE_NO_PAD
                .decode(fx["publicKey"].as_str().unwrap())
                .unwrap(),
        );
        let message = format!(
            "{}.{}",
            fx["timestamp"].as_u64().unwrap(),
            fx["body"].as_str().unwrap()
        );
        let signature = URL_SAFE_NO_PAD
            .decode(fx["signature"].as_str().unwrap())
            .unwrap();
        key.verify(message.as_bytes(), &signature).unwrap();
        // The body is an event the relay itself could have written.
        let body: serde_json::Value = serde_json::from_str(fx["body"].as_str().unwrap()).unwrap();
        for field in ["type", "room", "participant", "sessionId", "at"] {
            assert!(body.get(field).is_some(), "{field}");
        }
    }
}
