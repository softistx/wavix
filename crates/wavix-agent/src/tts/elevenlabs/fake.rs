//! A provider that answers from a script, over real sockets on loopback.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

use super::ElevenLabs;

/// A fake key: it must never show up anywhere but the request's header.
pub(crate) const KEY: &str = "test-key-not-a-real-one";

/// One scripted answer.
pub(crate) enum Answer {
    /// `200` with these chunks, then the end.
    Audio(Vec<Vec<u8>>),
    /// `200` with the first chunk, the second once `release` is notified.
    Held(Vec<u8>, Vec<u8>, Arc<Notify>),
    /// `200` with one chunk, then nothing, the connection left open.
    Stall(Vec<u8>),
    /// `200` with one chunk, then the connection closes mid-body.
    Cut(Vec<u8>),
    /// An error status with this body.
    Refuse(u16, String),
    /// Nothing at all.
    Silent,
}

#[derive(Default)]
pub(crate) struct Seen {
    /// Each request's head and body.
    pub requests: Mutex<Vec<(String, serde_json::Value)>>,
    /// Connections the client closed while an answer was still open.
    pub dropped: Mutex<u32>,
}

pub(crate) struct Fake {
    pub base: String,
    pub seen: Arc<Seen>,
}

impl Fake {
    pub async fn start(answers: Vec<Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Seen::default());
        let answers = Arc::new(Mutex::new(VecDeque::from(answers)));
        let shared = seen.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let seen = shared.clone();
                let answers = answers.clone();
                tokio::spawn(async move {
                    let mut socket = socket;
                    let Some(request) = read(&mut socket).await else {
                        return;
                    };
                    seen.requests.lock().unwrap().push(request);
                    let answer = answers.lock().unwrap().pop_front();
                    if let Some(answer) = answer {
                        reply(socket, answer, &seen).await;
                    }
                });
            }
        });
        Self { base, seen }
    }

    pub fn service(&self) -> Arc<ElevenLabs> {
        Arc::new(ElevenLabs::new(KEY, &self.base, Duration::from_millis(400)).unwrap())
    }

    pub fn requests(&self) -> usize {
        self.seen.requests.lock().unwrap().len()
    }

    pub fn dropped(&self) -> u32 {
        *self.seen.dropped.lock().unwrap()
    }
}

/// `samples` of a quiet tone as `pcm_24000` bytes.
pub(crate) fn pcm(samples: usize) -> Vec<u8> {
    (0..samples)
        .flat_map(|i| (((i % 48) as i16 - 24) * 200).to_le_bytes())
        .collect()
}

async fn read(socket: &mut TcpStream) -> Option<(String, serde_json::Value)> {
    let mut got = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let n = socket.read(&mut buffer).await.ok()?;
        if n == 0 {
            return None;
        }
        got.extend_from_slice(&buffer[..n]);
        let text = String::from_utf8_lossy(&got).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length: usize = head
            .lines()
            .find_map(|l| {
                let (name, value) = l.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().ok())?
            })
            .unwrap_or(0);
        if body.len() >= length {
            return Some((head.into(), serde_json::from_str(body).ok()?));
        }
    }
}

const OK: &str = "HTTP/1.1 200 OK\r\ncontent-type: audio/pcm\r\n\
    transfer-encoding: chunked\r\nconnection: close\r\n\r\n";

async fn chunk(socket: &mut TcpStream, bytes: &[u8]) {
    let _ = socket
        .write_all(format!("{:x}\r\n", bytes.len()).as_bytes())
        .await;
    let _ = socket.write_all(bytes).await;
    let _ = socket.write_all(b"\r\n").await;
    let _ = socket.flush().await;
}

/// Waits for the client to close, and counts it.
async fn closed(socket: &mut TcpStream, seen: &Seen) {
    let mut buffer = [0u8; 64];
    while matches!(socket.read(&mut buffer).await, Ok(n) if n > 0) {}
    *seen.dropped.lock().unwrap() += 1;
}

async fn reply(mut socket: TcpStream, answer: Answer, seen: &Seen) {
    match answer {
        Answer::Audio(chunks) => {
            let _ = socket.write_all(OK.as_bytes()).await;
            for bytes in chunks {
                chunk(&mut socket, &bytes).await;
            }
            let _ = socket.write_all(b"0\r\n\r\n").await;
        }
        Answer::Held(first, rest, release) => {
            let _ = socket.write_all(OK.as_bytes()).await;
            chunk(&mut socket, &first).await;
            release.notified().await;
            chunk(&mut socket, &rest).await;
            let _ = socket.write_all(b"0\r\n\r\n").await;
        }
        Answer::Stall(bytes) => {
            let _ = socket.write_all(OK.as_bytes()).await;
            chunk(&mut socket, &bytes).await;
            closed(&mut socket, seen).await;
        }
        Answer::Cut(bytes) => {
            let _ = socket.write_all(OK.as_bytes()).await;
            chunk(&mut socket, &bytes).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Answer::Refuse(status, body) => {
            let head = format!(
                "HTTP/1.1 {status} No\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
        }
        Answer::Silent => closed(&mut socket, seen).await,
    }
}
