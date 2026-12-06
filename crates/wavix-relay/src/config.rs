//! Relay configuration for dev mode.

use std::net::SocketAddr;

use moq_relay::Config;
use moq_tokio::listen::Bind;

const DEFAULT_BIND: &str = "127.0.0.1:4443";

/// Reads `--bind <addr>` (or `--bind=<addr>`); anything else is refused.
pub fn bind_from_args(args: impl Iterator<Item = String>) -> anyhow::Result<SocketAddr> {
    let mut bind = DEFAULT_BIND.to_string();
    let mut args = args;
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--bind=") {
            bind = value.to_string();
        } else if arg == "--bind" {
            bind = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("--bind needs an address"))?;
        } else {
            anyhow::bail!("unknown argument {arg:?}; usage: wavix-relay [--bind <addr:port>]");
        }
    }
    Ok(bind.parse()?)
}

/// Self-signed `localhost` certificate, no authentication, QUIC on `bind` and
/// the certificate fingerprint over HTTP on the same port (TCP).
pub fn dev_config(bind: SocketAddr) -> Config {
    let mut config = Config::default();
    config.listen.bind = Some(Bind::Addr(bind));
    config.listen.tls.generate = vec!["localhost".into()];
    config.web.http.listen = Some(bind);
    config.auth.public = vec![moq_auth::Pattern::all()];
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        list.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn defaults_to_loopback_4443() {
        assert_eq!(
            bind_from_args(args(&[])).unwrap().to_string(),
            "127.0.0.1:4443"
        );
    }

    #[test]
    fn reads_both_bind_forms() {
        assert_eq!(
            bind_from_args(args(&["--bind", "127.0.0.1:9000"]))
                .unwrap()
                .port(),
            9000
        );
        assert_eq!(
            bind_from_args(args(&["--bind=127.0.0.1:9001"]))
                .unwrap()
                .port(),
            9001
        );
    }

    #[test]
    fn refuses_unknown_arguments() {
        assert!(bind_from_args(args(&["--nope"])).is_err());
        assert!(bind_from_args(args(&["--bind"])).is_err());
    }

    #[test]
    fn dev_config_is_anonymous_and_self_signed() {
        let bind: SocketAddr = "127.0.0.1:4443".parse().unwrap();
        let config = dev_config(bind);
        assert_eq!(config.listen.bind, Some(Bind::Addr(bind)));
        assert_eq!(config.listen.tls.generate, vec!["localhost".to_string()]);
        assert!(!config.auth.public.is_empty());
    }
}
