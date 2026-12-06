//! `wavix-relay health`: the container's probe. One HTTP request to the
//! running relay's `/health` over TCP, no client library; it exits 0 when the
//! relay answers 200 and 1 otherwise.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TIMEOUT: Duration = Duration::from_secs(3);

/// `Ok` when the ops listener at `addr` answers `/health` with 200.
pub async fn check(addr: SocketAddr) -> anyhow::Result<()> {
    let probe = async {
        let mut stream = TcpStream::connect(addr).await?;
        let request = format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await?;
        let mut head = [0u8; 64];
        let mut got = 0;
        while got < head.len() {
            let n = stream.read(&mut head[got..]).await?;
            if n == 0 {
                break;
            }
            got += n;
            if head[..got].contains(&b'\n') {
                break;
            }
        }
        anyhow::Ok(String::from_utf8_lossy(&head[..got]).into_owned())
    };
    let line = tokio::time::timeout(TIMEOUT, probe)
        .await
        .map_err(|_| anyhow::anyhow!("no answer from {addr} within {TIMEOUT:?}"))??;
    let status = line.split_whitespace().nth(1);
    anyhow::ensure!(status == Some("200"), "{addr}/health answered {line:?}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn answer(reply: &'static str) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf).await;
            s.write_all(reply.as_bytes()).await.unwrap();
        });
        addr
    }

    #[tokio::test]
    async fn a_200_is_healthy() {
        let addr = answer("HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nok\n").await;
        check(addr).await.unwrap();
    }

    #[tokio::test]
    async fn another_status_or_nobody_listening_is_unhealthy() {
        let addr = answer("HTTP/1.1 503 Service Unavailable\r\n\r\n").await;
        assert!(check(addr).await.is_err());
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = closed.local_addr().unwrap();
        drop(closed);
        assert!(check(addr).await.is_err());
    }
}
