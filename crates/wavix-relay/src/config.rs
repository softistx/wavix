//! Relay configuration: an explicit dev mode, or a production mode that
//! needs its public keys.

use std::net::SocketAddr;
use std::path::PathBuf;

use moq_relay::Config;
use moq_tokio::listen::Bind;

const DEFAULT_BIND: &str = "127.0.0.1:4443";

const USAGE: &str = "usage: wavix-relay --dev [--bind <addr:port>]\n       \
wavix-relay --jwks <file> --audience <origin> (--tls-cert <pem> --tls-key <pem> | --tls-self-signed) \
[--bind <addr:port>] [--web-bind <addr:port>] [--ops-bind <addr:port>]";

/// Where the relay's certificate comes from.
#[derive(Debug, PartialEq, Eq)]
pub enum Tls {
    Files { cert: PathBuf, key: PathBuf },
    SelfSigned,
}

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    /// Anonymous access, self-signed certificate. Never for production.
    Dev { bind: SocketAddr },
    /// Every session needs a token signed by a key of the JWKS file.
    Production {
        bind: SocketAddr,
        jwks: PathBuf,
        audience: String,
        tls: Tls,
        /// TCP address of the plain HTTP / WebSocket listener (default: `bind`).
        web_bind: Option<SocketAddr>,
        ops_bind: Option<SocketAddr>,
    },
}

/// Parses the command line. Without `--dev`, the keys and the audience are
/// required: the relay never starts open by omission.
pub fn parse_args(args: impl Iterator<Item = String>) -> anyhow::Result<Mode> {
    let mut args = args;
    let (mut dev, mut self_signed) = (false, false);
    let (mut bind, mut jwks, mut audience, mut cert, mut key, mut ops) =
        (None, None, None, None, None, None);
    let mut web: Option<SocketAddr> = None;
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n.to_string(), Some(v.to_string())),
            None => (arg.clone(), None),
        };
        let mut value = |what: &str| -> anyhow::Result<String> {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| anyhow::anyhow!("{what} needs a value"))
        };
        match name.as_str() {
            "--dev" => dev = true,
            "--tls-self-signed" => self_signed = true,
            "--bind" => bind = Some(value("--bind")?),
            "--jwks" => jwks = Some(PathBuf::from(value("--jwks")?)),
            "--audience" => audience = Some(value("--audience")?),
            "--tls-cert" => cert = Some(PathBuf::from(value("--tls-cert")?)),
            "--tls-key" => key = Some(PathBuf::from(value("--tls-key")?)),
            "--web-bind" => web = Some(value("--web-bind")?.parse::<SocketAddr>()?),
            "--ops-bind" => ops = Some(value("--ops-bind")?.parse::<SocketAddr>()?),
            _ => anyhow::bail!("unknown argument {arg:?}\n{USAGE}"),
        }
    }
    let bind: SocketAddr = bind.as_deref().unwrap_or(DEFAULT_BIND).parse()?;
    if dev {
        anyhow::ensure!(
            jwks.is_none()
                && audience.is_none()
                && cert.is_none()
                && key.is_none()
                && !self_signed
                && web.is_none()
                && ops.is_none(),
            "--dev is anonymous and self-signed; it takes no other option than --bind"
        );
        return Ok(Mode::Dev { bind });
    }
    let (Some(jwks), Some(audience)) = (jwks, audience) else {
        anyhow::bail!(
            "production mode needs --jwks and --audience (or pass --dev for local work)\n{USAGE}"
        );
    };
    let tls = match (cert, key, self_signed) {
        (Some(cert), Some(key), false) => Tls::Files { cert, key },
        (None, None, true) => Tls::SelfSigned,
        _ => anyhow::bail!("choose --tls-cert with --tls-key, or --tls-self-signed\n{USAGE}"),
    };
    Ok(Mode::Production {
        bind,
        jwks,
        audience,
        tls,
        web_bind: web,
        ops_bind: ops,
    })
}

/// `web_bind` is the TCP address of the HTTP listener that also serves the
/// MoQ-over-WebSocket fallback (`web.ws`); it defaults to the QUIC address.
fn base_config(bind: SocketAddr, web_bind: Option<SocketAddr>, tls: &Tls) -> Config {
    let mut config = Config::default();
    config.listen.bind = Some(Bind::Addr(bind));
    match tls {
        Tls::SelfSigned => config.listen.tls.generate = vec!["localhost".into()],
        Tls::Files { cert, key } => {
            config.listen.tls.cert = vec![cert.clone()];
            config.listen.tls.key = vec![key.clone()];
        }
    }
    config.web.http.listen = Some(web_bind.unwrap_or(bind));
    // The WebSocket fallback is on by the library's default; say it, so a
    // library change cannot turn it off unnoticed (a test pins it).
    config.web.ws = true;
    config
}

/// Self-signed `localhost` certificate, no authentication, QUIC on `bind` and
/// the certificate fingerprint over HTTP on the same port (TCP).
pub fn dev_config(bind: SocketAddr) -> Config {
    let mut config = base_config(bind, None, &Tls::SelfSigned);
    config.auth.public = vec![moq_auth::Pattern::all()];
    config
}

/// No public path: every session goes through the token admission hook.
/// Behind a TLS-terminating proxy or tunnel (TCP), the proxy forwards
/// `wss://` to the plain `web_bind` listener; QUIC stays on `bind` (UDP).
pub fn production_config(bind: SocketAddr, web_bind: Option<SocketAddr>, tls: &Tls) -> Config {
    base_config(bind, web_bind, tls)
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
    fn dev_defaults_to_loopback_4443() {
        assert_eq!(
            parse_args(args(&["--dev"])).unwrap(),
            Mode::Dev {
                bind: "127.0.0.1:4443".parse().unwrap()
            }
        );
    }

    #[test]
    fn reads_both_bind_forms() {
        for list in [
            ["--dev", "--bind", "127.0.0.1:9000"],
            ["--dev", "--bind=127.0.0.1:9000", ""],
        ] {
            let list: Vec<&str> = list.into_iter().filter(|s| !s.is_empty()).collect();
            assert!(
                matches!(parse_args(args(&list)), Ok(Mode::Dev { bind }) if bind.port() == 9000)
            );
        }
    }

    #[test]
    fn no_flag_is_not_dev_and_needs_its_keys() {
        assert!(parse_args(args(&[])).is_err());
        assert!(parse_args(args(&["--bind", "127.0.0.1:1"])).is_err());
        assert!(parse_args(args(&["--jwks", "k.json", "--tls-self-signed"])).is_err());
        assert!(parse_args(args(&["--audience", "https://r", "--tls-self-signed"])).is_err());
    }

    #[test]
    fn production_needs_a_certificate_choice() {
        let base = ["--jwks", "k.json", "--audience", "https://r"];
        let with = |extra: &[&str]| {
            let mut v = base.to_vec();
            v.extend_from_slice(extra);
            parse_args(args(&v))
        };
        assert!(with(&[]).is_err());
        assert!(with(&["--tls-cert", "c.pem"]).is_err());
        assert!(
            with(&[
                "--tls-cert",
                "c.pem",
                "--tls-key",
                "k.pem",
                "--tls-self-signed"
            ])
            .is_err()
        );
        assert!(matches!(
            with(&[
                "--tls-cert",
                "c.pem",
                "--tls-key=k.pem",
                "--ops-bind",
                "127.0.0.1:9100"
            ]),
            Ok(Mode::Production {
                tls: Tls::Files { .. },
                ops_bind: Some(_),
                ..
            })
        ));
        assert!(matches!(
            with(&["--tls-self-signed"]),
            Ok(Mode::Production {
                tls: Tls::SelfSigned,
                ops_bind: None,
                ..
            })
        ));
    }

    #[test]
    fn dev_refuses_production_options() {
        assert!(parse_args(args(&["--dev", "--jwks", "k.json"])).is_err());
        assert!(parse_args(args(&["--dev", "--tls-self-signed"])).is_err());
    }

    #[test]
    fn refuses_unknown_arguments_and_missing_values() {
        assert!(parse_args(args(&["--nope"])).is_err());
        assert!(parse_args(args(&["--dev", "--bind"])).is_err());
    }

    #[test]
    fn dev_config_is_anonymous_and_self_signed() {
        let bind: SocketAddr = "127.0.0.1:4443".parse().unwrap();
        let config = dev_config(bind);
        assert_eq!(config.listen.bind, Some(Bind::Addr(bind)));
        assert_eq!(config.listen.tls.generate, vec!["localhost".to_string()]);
        assert!(!config.auth.public.is_empty());
    }

    #[test]
    fn production_config_has_no_public_path() {
        let bind: SocketAddr = "127.0.0.1:4443".parse().unwrap();
        let config = production_config(
            bind,
            None,
            &Tls::Files {
                cert: "c.pem".into(),
                key: "k.pem".into(),
            },
        );
        assert!(config.auth.public.is_empty());
        assert_eq!(config.listen.tls.cert, vec![PathBuf::from("c.pem")]);
        assert!(config.listen.tls.generate.is_empty());
    }

    #[test]
    fn the_websocket_fallback_is_served_on_the_web_listener() {
        let bind: SocketAddr = "0.0.0.0:443".parse().unwrap();
        let web: SocketAddr = "0.0.0.0:8080".parse().unwrap();
        let tls = Tls::SelfSigned;
        let shared = production_config(bind, None, &tls);
        assert!(shared.web.ws);
        assert_eq!(shared.web.http.listen, Some(bind));
        let split = production_config(bind, Some(web), &tls);
        assert!(split.web.ws);
        assert_eq!(split.web.http.listen, Some(web));
        assert_eq!(split.listen.bind, Some(Bind::Addr(bind)));
        assert!(dev_config(bind).web.ws);
    }

    #[test]
    fn web_bind_is_production_only() {
        assert!(parse_args(args(&["--dev", "--web-bind", "127.0.0.1:1"])).is_err());
        let list = [
            "--jwks",
            "k.json",
            "--audience",
            "https://r",
            "--tls-self-signed",
            "--web-bind=127.0.0.1:8080",
        ];
        assert!(matches!(
            parse_args(args(&list)),
            Ok(Mode::Production { web_bind: Some(w), .. }) if w.port() == 8080
        ));
    }
}
