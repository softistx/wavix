//! A real production relay, in-process, on loopback ports, with the same
//! admission path the binary uses.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use moq_relay::Relay;
use wavix_proto::testkit::Key;
use wavix_relay::admit::Admitter;
use wavix_relay::auth::{TokenAuth, unix_now};
use wavix_relay::config::{Tls, production_config};
use wavix_relay::limits::Limits;
use wavix_relay::metrics::Metrics;
use wavix_relay::ops;

pub const TIMEOUT: Duration = Duration::from_secs(10);
pub const AUDIENCE: &str = "https://relay.test";
pub const ROOM_PATH: &str = "wavix/pilot/r-1";

pub struct Harness {
    pub quic: SocketAddr,
    pub web: SocketAddr,
    pub ops: SocketAddr,
    pub key: Key,
    pub metrics: Arc<Metrics>,
    pub dir: tempfile::TempDir,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A self-signed `localhost` certificate and key, as PEM.
pub fn make_cert() -> (String, String, Vec<u8>) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    (
        cert.cert.pem(),
        cert.signing_key.serialize_pem(),
        cert.cert.der().to_vec(),
    )
}

pub fn write_cert(dir: &Path) -> (PathBuf, PathBuf, Vec<u8>) {
    let (cert, key, der) = make_cert();
    let (c, k) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&c, cert).unwrap();
    std::fs::write(&k, key).unwrap();
    (c, k, der)
}

pub async fn start(limits: Limits) -> Harness {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let (cert, key, _) = write_cert(dir.path());
    let signing = Key::generate();
    let jwks = dir.path().join("jwks.json");
    std::fs::write(&jwks, signing.jwks_json("k1", "pilot")).unwrap();

    let auth = Arc::new(TokenAuth::load(jwks, AUDIENCE.into(), limits).unwrap());
    let mut config = production_config(
        "127.0.0.1:0".parse().unwrap(),
        Some("127.0.0.1:0".parse().unwrap()),
        &Tls::Files { cert, key },
    );
    config.stats.interval = 1;
    let mut relay = Relay::load(config).await.unwrap();
    let admissions = relay.admissions().unwrap();
    let metrics = Arc::new(Metrics::default());
    let admitter = Admitter::new(
        auth.clone(),
        limits,
        metrics.clone(),
        relay.cluster().stats.clone(),
    );
    tokio::spawn(admitter.clone().serve(admissions));
    auth.watch_keys();
    let ops = ops::serve("127.0.0.1:0".parse().unwrap(), admitter)
        .await
        .unwrap();
    let quic = relay.quic_addr().unwrap();
    let web = relay.web_addrs().http.unwrap();
    let task = tokio::spawn(async move {
        let _ = relay.run().await;
    });
    Harness {
        quic,
        web,
        ops,
        key: signing,
        metrics,
        dir,
        task,
    }
}

static JTI: AtomicU64 = AtomicU64::new(0);

impl Harness {
    /// A fresh token for `sub` that may publish `sub` and subscribe to `*`.
    pub fn token(&self, sub: &str, lim: Option<serde_json::Value>) -> String {
        let now = unix_now();
        let mut claims = serde_json::json!({
            "iss": "pilot", "sub": sub, "aud": AUDIENCE, "iat": now, "exp": now + 30,
            "jti": format!("j-{}", JTI.fetch_add(1, Ordering::Relaxed)),
            "room": "r-1", "pubs": [sub], "subs": ["*"]
        });
        if let Some(lim) = lim {
            claims["lim"] = lim;
        }
        self.key.sign("k1", &claims)
    }

    pub fn url(&self, token: &str) -> url::Url {
        format!(
            "moql://127.0.0.1:{}/{ROOM_PATH}?jwt={token}",
            self.quic.port()
        )
        .parse()
        .unwrap()
    }

    pub async fn get(&self, addr: SocketAddr, path: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }
}

pub fn client() -> moq_tokio::Client {
    let mut config = moq_tokio::connect::Config::default();
    config.tls.insecure = Some(true);
    config.once = Some(true);
    config.websocket.delay = Duration::ZERO;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.init(Default::default()).expect("client init")
}

/// A publisher on `url` that announces the broadcast named `name`.
pub async fn publisher(
    url: &url::Url,
    name: &str,
) -> Result<
    (
        moq_tokio::Connection,
        moq_net::broadcast::Producer,
        moq_net::track::Producer,
    ),
    String,
> {
    let origin = moq_tokio::origin::spawn();
    let broadcast = origin.create_broadcast(name).map_err(|e| e.to_string())?;
    broadcast
        .announce(Default::default())
        .map_err(|e| e.to_string())?;
    let track = broadcast
        .create_track("audio", None)
        .map_err(|e| e.to_string())?;
    let session = tokio::time::timeout(
        TIMEOUT,
        client()
            .with_publisher(origin.consume())
            .with_reconnect(false)
            .connect(url.clone())
            .established(),
    )
    .await
    .map_err(|_| "connect timeout".to_string())?
    .map_err(|e| e.to_string())?;
    Ok((session, broadcast, track))
}

/// Whether `session` ends within `within`.
pub async fn ends_within(session: &moq_tokio::Connection, within: Duration) -> bool {
    tokio::time::timeout(within, session.closed()).await.is_ok()
}

/// Polls `f` until it returns `Some`, up to `within`.
pub async fn eventually<T>(within: Duration, mut f: impl AsyncFnMut() -> Option<T>) -> Option<T> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if let Some(v) = f().await {
            return Some(v);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// A subscriber that pulls `track` of the broadcast `name` and keeps reading
/// until its session ends, so the relay really pulls the publisher's media.
pub async fn subscriber(
    url: &url::Url,
    name: &'static str,
) -> (moq_tokio::Connection, tokio::task::JoinHandle<()>) {
    let origin = moq_tokio::origin::spawn();
    let consumer = origin.consume();
    let session = tokio::time::timeout(
        TIMEOUT,
        client()
            .with_subscriber(origin)
            .with_reconnect(false)
            .connect(url.clone())
            .established(),
    )
    .await
    .expect("subscriber connect timeout")
    .expect("subscriber connect failed");
    let reader = tokio::spawn(async move {
        // The relay learns of the publisher's broadcast a moment after it
        // connects, so ask again until it is routable.
        let mut tries = 0;
        let broadcast = loop {
            match consumer.request_broadcast(name).await {
                Ok(b) => break b,
                Err(_) if tries < 40 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(_) => return,
            }
        };
        let Ok(track) = broadcast.track("audio") else {
            return;
        };
        let Ok(mut track) = track.subscribe(None).await else {
            return;
        };
        while let Ok(Some(mut group)) = track.recv_group().await {
            while let Ok(Some(_)) = group.read_frame().await {}
        }
    });
    (session, reader)
}

/// A subscriber to the `events` track of the broadcast `name`; every JSON
/// frame is parsed into an [`wavix_proto::Event`] and sent on the channel.
pub async fn subscriber_events(
    url: &url::Url,
    name: &'static str,
) -> (
    moq_tokio::Connection,
    tokio::sync::mpsc::UnboundedReceiver<wavix_proto::Event>,
) {
    let origin = moq_tokio::origin::spawn();
    let consumer = origin.consume();
    let session = tokio::time::timeout(
        TIMEOUT,
        client()
            .with_subscriber(origin)
            .with_reconnect(false)
            .connect(url.clone())
            .established(),
    )
    .await
    .expect("viewer connect timeout")
    .expect("viewer connect failed");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut tries = 0;
        let broadcast = loop {
            match consumer.request_broadcast(name).await {
                Ok(b) => break b,
                Err(_) if tries < 80 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(_) => return,
            }
        };
        let Ok(track) = broadcast.track("events") else {
            return;
        };
        let Ok(mut track) = track.subscribe(None).await else {
            return;
        };
        while let Ok(Some(mut group)) = track.recv_group().await {
            while let Ok(Some(frame)) = group.read_frame().await {
                if let Ok(event) = serde_json::from_slice(&frame.payload) {
                    let _ = tx.send(event);
                }
            }
        }
    });
    (session, rx)
}

/// A subscriber to the `audio` track of the broadcast `name`; every object is
/// parsed into its header and Opus payload length and sent on the channel.
pub async fn subscriber_audio(
    url: &url::Url,
    name: &'static str,
) -> (
    moq_tokio::Connection,
    tokio::sync::mpsc::UnboundedReceiver<(wavix_proto::ObjectHeader, usize)>,
) {
    let origin = moq_tokio::origin::spawn();
    let consumer = origin.consume();
    let session = tokio::time::timeout(
        TIMEOUT,
        client()
            .with_subscriber(origin)
            .with_reconnect(false)
            .connect(url.clone())
            .established(),
    )
    .await
    .expect("audio viewer connect timeout")
    .expect("audio viewer connect failed");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut tries = 0;
        let broadcast = loop {
            match consumer.request_broadcast(name).await {
                Ok(b) => break b,
                Err(_) if tries < 80 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(_) => return,
            }
        };
        let Ok(track) = broadcast.track("audio") else {
            return;
        };
        let Ok(mut track) = track.subscribe(None).await else {
            return;
        };
        while let Ok(Some(mut group)) = track.recv_group().await {
            while let Ok(Some(frame)) = group.read_frame().await {
                if let Ok((header, payload)) = wavix_proto::ObjectHeader::decode(&frame.payload) {
                    let _ = tx.send((header, payload.len()));
                }
            }
        }
    });
    (session, rx)
}
