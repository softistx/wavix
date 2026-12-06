//! `wavix-agent health`: the container's probe. One HTTP request to the
//! running agent's `/health` over TCP, no client library; it exits 0 when the
//! agent answers 200 and 1 otherwise.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::config::DEFAULT_LISTEN;

const TIMEOUT: Duration = Duration::from_secs(3);

/// Where to probe: `--listen <addr:port>` of `args` (the words after
/// `health`), else `WAVIX_AGENT_LISTEN`, else the default. A wildcard bind is
/// probed through loopback.
pub fn address(
    args: impl IntoIterator<Item = String>,
    env: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<SocketAddr> {
    let mut listen = env("WAVIX_AGENT_LISTEN");
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if let Some(v) = arg.strip_prefix("--listen=") {
            listen = Some(v.to_string());
        } else if arg == "--listen" {
            listen = Some(
                args.next()
                    .ok_or_else(|| anyhow::anyhow!("--listen needs a value"))?,
            );
        } else {
            anyhow::bail!("usage: wavix-agent health [--listen <addr:port>]");
        }
    }
    let mut addr: SocketAddr = listen.as_deref().unwrap_or(DEFAULT_LISTEN).parse()?;
    if addr.ip().is_unspecified() {
        addr.set_ip(match addr.ip() {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        });
    }
    Ok(addr)
}

/// `Ok` when the control listener at `addr` answers `/health` with 200.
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
        let addr = answer("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok").await;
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

    #[test]
    fn the_address_comes_from_the_flag_the_env_or_the_default() {
        let none = |_: &str| None;
        let args = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            address(args(&[]), &none).unwrap(),
            DEFAULT_LISTEN.parse().unwrap()
        );
        assert_eq!(
            address(args(&["--listen", "0.0.0.0:9000"]), &none).unwrap(),
            "127.0.0.1:9000".parse().unwrap()
        );
        assert_eq!(
            address(args(&["--listen=10.0.0.2:9"]), &none).unwrap(),
            "10.0.0.2:9".parse().unwrap()
        );
        let env = |n: &str| (n == "WAVIX_AGENT_LISTEN").then(|| "[::]:7000".to_string());
        assert_eq!(
            address(args(&[]), &env).unwrap(),
            "[::1]:7000".parse().unwrap()
        );
        assert!(address(args(&["--bogus"]), &none).is_err());
    }
}
