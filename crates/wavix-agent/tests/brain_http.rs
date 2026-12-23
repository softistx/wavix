//! The HTTP brain client against a loopback server that speaks raw HTTP/1.1,
//! so each spec controls the bytes and the timing of the answer.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;
use wavix_agent::brain::{Brain, BrainEvent, BrainRequest, HttpBrain, Limits, code, read_bearer};

/// What the fake server answers: the head, then chunks after a pause each.
#[derive(Clone)]
struct Script {
    head: String,
    chunks: Vec<(Duration, Vec<u8>)>,
    /// Keep the connection open after the chunks (a stalled brain).
    hang: bool,
}

impl Script {
    fn sse(chunks: &[&str]) -> Self {
        Self {
            head: "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
                .into(),
            chunks: chunks
                .iter()
                .map(|c| (Duration::ZERO, c.as_bytes().to_vec()))
                .collect(),
            hang: false,
        }
    }
}

struct Server {
    url: Url,
    requests: Arc<Mutex<Vec<String>>>,
    closed: Arc<Mutex<usize>>,
}

async fn serve(script: Script) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/turn", listener.local_addr().unwrap())).unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let closed = Arc::new(Mutex::new(0));
    let (seen, gone) = (requests.clone(), closed.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let (script, seen, gone) = (script.clone(), seen.clone(), gone.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let length = text
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if buf.len() >= split + 4 + length {
                            seen.lock().unwrap().push(text);
                            break;
                        }
                    }
                }
                let _ = socket.write_all(script.head.as_bytes()).await;
                for (pause, bytes) in &script.chunks {
                    tokio::time::sleep(*pause).await;
                    if socket.write_all(bytes).await.is_err() {
                        *gone.lock().unwrap() += 1;
                        return;
                    }
                }
                if script.hang {
                    // Wait for the client to hang up.
                    let mut sink = [0u8; 64];
                    while matches!(socket.read(&mut sink).await, Ok(n) if n > 0) {}
                    *gone.lock().unwrap() += 1;
                }
            });
        }
    });
    Server {
        url,
        requests,
        closed,
    }
}

fn request() -> BrainRequest {
    BrainRequest {
        session: "s-1".into(),
        room: "room".into(),
        turn: 1,
        language: "en".into(),
        text: "hello".into(),
        speaker: "u-ada".into(),
        addressed: None,
        context: Vec::new(),
        interrupted: None,
    }
}

fn fast() -> Limits {
    Limits {
        connect: Duration::from_secs(2),
        first_byte: Duration::from_secs(2),
        idle: Duration::from_millis(400),
        total: Duration::from_secs(5),
        ..Limits::default()
    }
}

async fn collect(brain: &HttpBrain) -> Vec<BrainEvent> {
    let mut stream = brain.turn(request());
    let mut all = Vec::new();
    while let Ok(Some(event)) =
        tokio::time::timeout(Duration::from_secs(6), stream.events.recv()).await
    {
        all.push(event);
    }
    all
}

fn brain(server: &Server, limits: Limits) -> HttpBrain {
    HttpBrain::new(server.url.clone(), None, limits).unwrap()
}

#[tokio::test]
async fn deltas_arrive_in_order_and_the_turn_is_done() {
    let server = serve(Script::sse(&[
        "event: delta\ndata: {\"text\":\"Hel\"}\n\n",
        "event: delta\ndata: {\"text\":\"lo\"}\n\nevent: done\ndata: {}\n\n",
    ]))
    .await;
    let events = collect(&brain(&server, fast())).await;
    assert_eq!(
        events,
        vec![
            BrainEvent::Delta("Hel".into()),
            BrainEvent::Delta("lo".into()),
            BrainEvent::Done
        ]
    );
    let sent = server.requests.lock().unwrap()[0].clone();
    assert!(sent.starts_with("POST /turn"), "{sent}");
    assert!(sent.contains("\"text\":\"hello\""), "{sent}");
    assert!(sent.contains("\"turn\":1"), "{sent}");
}

#[tokio::test]
async fn an_error_event_surfaces_its_code_and_never_its_message() {
    let server = serve(Script::sse(&[
        "event: error\ndata: {\"code\":\"rate-limited\",\"message\":\"secret detail: key sk-123\"}\n\n",
    ]))
    .await;
    let events = collect(&brain(&server, fast())).await;
    assert_eq!(events, vec![BrainEvent::Error("rate-limited".into())]);
    assert!(!format!("{events:?}").contains("sk-123"));
}

#[tokio::test]
async fn dropping_the_stream_mid_answer_closes_the_connection() {
    let mut script = Script::sse(&["event: delta\ndata: {\"text\":\"one\"}\n\n"]);
    script.hang = true;
    let server = serve(script).await;
    let brain = brain(&server, Limits::default());
    let mut stream = brain.turn(request());
    assert_eq!(
        stream.events.recv().await,
        Some(BrainEvent::Delta("one".into()))
    );
    drop(stream);
    for _ in 0..50 {
        if *server.closed.lock().unwrap() == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the server never saw the client hang up");
}

#[tokio::test]
async fn a_redirect_is_refused_and_not_followed() {
    let other = serve(Script::sse(&["event: done\ndata: {}\n\n"])).await;
    let server = serve(Script {
        head: format!(
            "HTTP/1.1 307 Temporary Redirect\r\nlocation: {}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            other.url
        ),
        chunks: vec![],
        hang: false,
    })
    .await;
    let events = collect(&brain(&server, fast())).await;
    assert_eq!(events, vec![BrainEvent::Error(code::REDIRECT.into())]);
    assert!(other.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_oversized_answer_is_cut() {
    let big = format!(
        "event: delta\ndata: {{\"text\":\"{}\"}}\n\n",
        "x".repeat(900)
    );
    let chunks: Vec<&str> = std::iter::repeat_n(big.as_str(), 20).collect();
    let server = serve(Script::sse(&chunks)).await;
    let limits = Limits {
        max_body: 4 * 1024,
        ..fast()
    };
    let events = collect(&brain(&server, limits)).await;
    assert_eq!(
        events.last(),
        Some(&BrainEvent::Error(code::OVERSIZED.into()))
    );
    let bytes: usize = events
        .iter()
        .map(|e| match e {
            BrainEvent::Delta(t) => t.len(),
            _ => 0,
        })
        .sum();
    assert!(bytes <= 4 * 1024, "{bytes}");
}

#[tokio::test]
async fn a_stalled_answer_times_out() {
    let mut script = Script::sse(&["event: delta\ndata: {\"text\":\"a\"}\n\n"]);
    script.hang = true;
    let server = serve(script).await;
    let events = collect(&brain(&server, fast())).await;
    assert_eq!(
        events,
        vec![
            BrainEvent::Delta("a".into()),
            BrainEvent::Error(code::TIMEOUT.into())
        ]
    );
}

#[tokio::test]
async fn an_answer_that_is_not_an_event_stream_is_a_protocol_error() {
    let server = serve(Script {
        head: "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 2\r\nconnection: close\r\n\r\nhi".into(),
        chunks: vec![],
        hang: false,
    })
    .await;
    let events = collect(&brain(&server, fast())).await;
    assert_eq!(events, vec![BrainEvent::Error(code::PROTOCOL.into())]);
}

#[tokio::test]
async fn a_failing_status_and_a_truncated_stream_carry_agent_codes() {
    let server = serve(Script {
        head: "HTTP/1.1 500 Internal Server Error\r\ncontent-length: 11\r\nconnection: close\r\n\r\nstack trace".into(),
        chunks: vec![],
        hang: false,
    })
    .await;
    let events = collect(&brain(&server, fast())).await;
    assert_eq!(events, vec![BrainEvent::Error(code::STATUS.into())]);

    let server = serve(Script::sse(&["event: delta\ndata: {\"text\":\"a\"}\n\n"])).await;
    let events = collect(&brain(&server, fast())).await;
    assert_eq!(
        events,
        vec![
            BrainEvent::Delta("a".into()),
            BrainEvent::Error(code::TRUNCATED.into())
        ]
    );
}

#[tokio::test]
async fn a_closed_port_is_unreachable() {
    let url = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Url::parse(&format!("http://{}/turn", l.local_addr().unwrap())).unwrap()
    };
    let brain = HttpBrain::new(url, None, fast()).unwrap();
    assert_eq!(
        collect(&brain).await,
        vec![BrainEvent::Error(code::UNREACHABLE.into())]
    );
}

#[tokio::test]
async fn the_bearer_comes_from_a_file_and_is_sent_as_authorization() {
    let server = serve(Script::sse(&["event: done\ndata: {}\n\n"])).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("brain.secret");
    std::fs::write(&file, "test-bearer-0123456789\n").unwrap();
    let bearer = read_bearer(&file).unwrap();
    let brain = HttpBrain::new(server.url.clone(), Some(bearer), fast()).unwrap();
    assert_eq!(collect(&brain).await, vec![BrainEvent::Done]);
    let sent = server.requests.lock().unwrap()[0].to_ascii_lowercase();
    assert!(
        sent.contains("authorization: bearer test-bearer-0123456789"),
        "{sent}"
    );
}
