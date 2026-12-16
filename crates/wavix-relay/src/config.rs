//! Relay configuration, layered: built-in defaults, then a TOML file
//! (`--config` / `WAVIX_RELAY_CONFIG`), then `WAVIX_RELAY_*` environment
//! variables, then command-line flags; the last one given wins.
//!
//! Modes: an explicit dev mode, a production mode that needs its public keys,
//! and `health`, the container's probe of a running relay.

use std::net::SocketAddr;
use std::path::PathBuf;

use moq_relay::Config;
use moq_tokio::listen::Bind;
use serde::Deserialize;

use crate::limits::{Cidr, Limits};

const DEFAULT_BIND: &str = "127.0.0.1:4443";
/// Where production serves `/metrics` and `/health` unless told otherwise.
pub const DEFAULT_OPS_BIND: &str = "127.0.0.1:9100";

const USAGE: &str = "usage: wavix-relay --dev [--bind <addr:port>]
       wavix-relay [--config <file>] --jwks <file> --audience <origin> (--tls-cert <pem> --tls-key <pem> | --tls-self-signed)
                   [--bind <addr:port>] [--web-bind <addr:port>] [--ops-bind <addr:port>]
                   [--max-kbps <n>] [--max-sessions-per-sub <n>] [--max-session-secs <n>]
                   [--connections-per-minute <n>] [--max-sessions <n>] [--trusted-proxy <ip|cidr>]...
                   [--events-key <file>]
       wavix-relay health [--config <file>] [--ops-bind <addr:port>]
every option also reads WAVIX_RELAY_<NAME> (WAVIX_RELAY_MAX_KBPS, ...) and a [tls] / [limits] table of the config file";

/// Where the relay's certificate comes from.
#[derive(Debug, PartialEq, Eq)]
pub enum Tls {
    /// PEM files, watched: a renewed pair is picked up without a restart.
    Files {
        cert: PathBuf,
        key: PathBuf,
    },
    SelfSigned,
}

/// A production relay's settings.
#[derive(Debug, PartialEq, Eq)]
pub struct Production {
    pub bind: SocketAddr,
    pub jwks: PathBuf,
    pub audience: String,
    pub tls: Tls,
    /// TCP address of the plain HTTP / WebSocket listener (default: `bind`).
    pub web_bind: Option<SocketAddr>,
    /// Where `/metrics` and `/health` are served.
    pub ops_bind: SocketAddr,
    pub limits: Limits,
    /// Peers (a TLS-terminating proxy or tunnel) whose WebSocket sessions are
    /// not counted against one per-address rate: their address is the
    /// proxy's, shared by every client behind it.
    pub trusted_proxies: Vec<Cidr>,
    /// The relay's Ed25519 key (a private JWK file) that signs the session
    /// events it posts to an application. Without it nothing is posted, even
    /// for an application whose key names an `events_url`.
    pub events_key: Option<PathBuf>,
}

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    /// Anonymous access, self-signed certificate. Never for production.
    Dev { bind: SocketAddr },
    /// Every session needs a token signed by a key of the JWKS file.
    Production(Box<Production>),
    /// Probe a running relay's `/health` and exit 0 or 1.
    Health { ops_bind: SocketAddr },
}

/// One layer of settings; `None` leaves the layer below in force.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Layer {
    dev: Option<bool>,
    bind: Option<SocketAddr>,
    web_bind: Option<SocketAddr>,
    ops_bind: Option<SocketAddr>,
    jwks: Option<PathBuf>,
    audience: Option<String>,
    events_key: Option<PathBuf>,
    tls: TlsLayer,
    limits: LimitsLayer,
    /// IPs or CIDR ranges; the highest layer that sets any wins as a whole.
    trusted_proxies: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct TlsLayer {
    cert: Option<PathBuf>,
    key: Option<PathBuf>,
    self_signed: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct LimitsLayer {
    max_kbps: Option<u32>,
    max_sessions_per_sub: Option<u32>,
    max_session_secs: Option<u32>,
    connections_per_minute: Option<u32>,
    max_sessions: Option<u32>,
}

impl Layer {
    /// `self` over `lower`: every value `self` sets wins.
    fn over(self, lower: Layer) -> Layer {
        Layer {
            dev: self.dev.or(lower.dev),
            bind: self.bind.or(lower.bind),
            web_bind: self.web_bind.or(lower.web_bind),
            ops_bind: self.ops_bind.or(lower.ops_bind),
            jwks: self.jwks.or(lower.jwks),
            audience: self.audience.or(lower.audience),
            events_key: self.events_key.or(lower.events_key),
            tls: TlsLayer {
                cert: self.tls.cert.or(lower.tls.cert),
                key: self.tls.key.or(lower.tls.key),
                self_signed: self.tls.self_signed.or(lower.tls.self_signed),
            },
            limits: LimitsLayer {
                max_kbps: self.limits.max_kbps.or(lower.limits.max_kbps),
                max_sessions_per_sub: self
                    .limits
                    .max_sessions_per_sub
                    .or(lower.limits.max_sessions_per_sub),
                max_session_secs: self
                    .limits
                    .max_session_secs
                    .or(lower.limits.max_session_secs),
                connections_per_minute: self
                    .limits
                    .connections_per_minute
                    .or(lower.limits.connections_per_minute),
                max_sessions: self.limits.max_sessions.or(lower.limits.max_sessions),
            },
            trusted_proxies: if self.trusted_proxies.is_empty() {
                lower.trusted_proxies
            } else {
                self.trusted_proxies
            },
        }
    }
}

/// The environment layer. `get` reads one variable (a closure, so tests pass
/// their own).
fn env_layer(get: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<Layer> {
    let text = |name: &str| get(&format!("WAVIX_RELAY_{name}")).filter(|v| !v.is_empty());
    fn parse<T: std::str::FromStr>(name: &str, v: Option<String>) -> anyhow::Result<Option<T>>
    where
        T::Err: std::fmt::Display,
    {
        v.map(|v| {
            v.parse()
                .map_err(|e| anyhow::anyhow!("WAVIX_RELAY_{name}: {e}"))
        })
        .transpose()
    }
    Ok(Layer {
        dev: None,
        bind: parse("BIND", text("BIND"))?,
        web_bind: parse("WEB_BIND", text("WEB_BIND"))?,
        ops_bind: parse("OPS_BIND", text("OPS_BIND"))?,
        jwks: text("JWKS").map(PathBuf::from),
        audience: text("AUDIENCE"),
        events_key: text("EVENTS_KEY").map(PathBuf::from),
        tls: TlsLayer {
            cert: text("TLS_CERT").map(PathBuf::from),
            key: text("TLS_KEY").map(PathBuf::from),
            self_signed: parse("TLS_SELF_SIGNED", text("TLS_SELF_SIGNED"))?,
        },
        limits: LimitsLayer {
            max_kbps: parse("MAX_KBPS", text("MAX_KBPS"))?,
            max_sessions_per_sub: parse("MAX_SESSIONS_PER_SUB", text("MAX_SESSIONS_PER_SUB"))?,
            max_session_secs: parse("MAX_SESSION_SECS", text("MAX_SESSION_SECS"))?,
            connections_per_minute: parse(
                "CONNECTIONS_PER_MINUTE",
                text("CONNECTIONS_PER_MINUTE"),
            )?,
            max_sessions: parse("MAX_SESSIONS", text("MAX_SESSIONS"))?,
        },
        trusted_proxies: text("TRUSTED_PROXIES")
            .map(|v| {
                v.split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// What the command line contributes: its layer, the config file it names and
/// whether it is the `health` subcommand.
struct Cli {
    layer: Layer,
    config: Option<PathBuf>,
    health: bool,
}

fn cli_layer(args: impl Iterator<Item = String>) -> anyhow::Result<Cli> {
    let mut args = args.peekable();
    let mut cli = Cli {
        layer: Layer::default(),
        config: None,
        health: false,
    };
    if args.peek().is_some_and(|a| a == "health") {
        args.next();
        cli.health = true;
    }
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
        let l = &mut cli.layer;
        match name.as_str() {
            "--dev" => l.dev = Some(true),
            "--tls-self-signed" => l.tls.self_signed = Some(true),
            "--config" => cli.config = Some(PathBuf::from(value("--config")?)),
            "--bind" => l.bind = Some(value("--bind")?.parse()?),
            "--web-bind" => l.web_bind = Some(value("--web-bind")?.parse()?),
            "--ops-bind" => l.ops_bind = Some(value("--ops-bind")?.parse()?),
            "--jwks" => l.jwks = Some(PathBuf::from(value("--jwks")?)),
            "--audience" => l.audience = Some(value("--audience")?),
            "--events-key" => l.events_key = Some(PathBuf::from(value("--events-key")?)),
            "--tls-cert" => l.tls.cert = Some(PathBuf::from(value("--tls-cert")?)),
            "--tls-key" => l.tls.key = Some(PathBuf::from(value("--tls-key")?)),
            "--max-kbps" => l.limits.max_kbps = Some(value("--max-kbps")?.parse()?),
            "--max-sessions-per-sub" => {
                l.limits.max_sessions_per_sub = Some(value("--max-sessions-per-sub")?.parse()?);
            }
            "--max-session-secs" => {
                l.limits.max_session_secs = Some(value("--max-session-secs")?.parse()?);
            }
            "--connections-per-minute" => {
                l.limits.connections_per_minute = Some(value("--connections-per-minute")?.parse()?);
            }
            "--max-sessions" => l.limits.max_sessions = Some(value("--max-sessions")?.parse()?),
            "--trusted-proxy" => l.trusted_proxies.push(value("--trusted-proxy")?),
            _ => anyhow::bail!("unknown argument {arg:?}\n{USAGE}"),
        }
    }
    Ok(cli)
}

/// Parses the command line over the environment over the config file. Without
/// `--dev`, the keys and the audience are required: the relay never starts
/// open by omission.
pub fn parse_args(args: impl Iterator<Item = String>) -> anyhow::Result<Mode> {
    parse_layered(args, &|name| std::env::var(name).ok(), &|path| {
        std::fs::read_to_string(path).map_err(Into::into)
    })
}

/// [`parse_args`] with its two inputs passed in, so a test needs neither a
/// real environment nor a real file.
fn parse_layered(
    args: impl Iterator<Item = String>,
    env: &dyn Fn(&str) -> Option<String>,
    read: &dyn Fn(&std::path::Path) -> anyhow::Result<String>,
) -> anyhow::Result<Mode> {
    let cli = cli_layer(args)?;
    let env_vars = env_layer(env)?;
    let file_name = cli
        .config
        .clone()
        .or_else(|| env("WAVIX_RELAY_CONFIG").map(PathBuf::from));
    let file = match file_name {
        Some(path) => {
            let text = read(&path)
                .map_err(|e| anyhow::anyhow!("reading the config file {}: {e}", path.display()))?;
            toml::from_str::<Layer>(&text)
                .map_err(|e| anyhow::anyhow!("the config file {}: {e}", path.display()))?
        }
        None => Layer::default(),
    };
    let layer = cli.layer.over(env_vars).over(file);

    let ops_bind: SocketAddr = layer.ops_bind.unwrap_or(DEFAULT_OPS_BIND.parse()?);
    if cli.health {
        return Ok(Mode::Health { ops_bind });
    }
    let bind: SocketAddr = layer.bind.unwrap_or(DEFAULT_BIND.parse()?);
    if layer.dev == Some(true) {
        anyhow::ensure!(
            layer.jwks.is_none()
                && layer.audience.is_none()
                && layer.events_key.is_none()
                && layer.tls.cert.is_none()
                && layer.tls.key.is_none()
                && layer.tls.self_signed != Some(true)
                && layer.web_bind.is_none()
                && layer.ops_bind.is_none()
                && layer.trusted_proxies.is_empty(),
            "--dev is anonymous and self-signed; it takes no other option than --bind"
        );
        return Ok(Mode::Dev { bind });
    }
    let (Some(jwks), Some(audience)) = (layer.jwks, layer.audience) else {
        anyhow::bail!(
            "production mode needs --jwks and --audience (or pass --dev for local work)\n{USAGE}"
        );
    };
    let tls = match (
        layer.tls.cert,
        layer.tls.key,
        layer.tls.self_signed == Some(true),
    ) {
        (Some(cert), Some(key), false) => Tls::Files { cert, key },
        (None, None, true) => Tls::SelfSigned,
        _ => anyhow::bail!("choose --tls-cert with --tls-key, or --tls-self-signed\n{USAGE}"),
    };
    let defaults = Limits::default();
    let limits = Limits {
        max_kbps: layer.limits.max_kbps.unwrap_or(defaults.max_kbps),
        max_sessions_per_sub: layer
            .limits
            .max_sessions_per_sub
            .unwrap_or(defaults.max_sessions_per_sub),
        max_session_secs: layer
            .limits
            .max_session_secs
            .unwrap_or(defaults.max_session_secs),
        connections_per_minute: layer
            .limits
            .connections_per_minute
            .unwrap_or(defaults.connections_per_minute),
        max_sessions: layer.limits.max_sessions.unwrap_or(defaults.max_sessions),
    };
    anyhow::ensure!(limits.max_sessions > 0, "max_sessions must be at least 1");
    let trusted_proxies = layer
        .trusted_proxies
        .iter()
        .map(|p| {
            p.parse::<Cidr>()
                .map_err(|e| anyhow::anyhow!("trusted proxy: {e}"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if trusted_proxies.iter().any(Cidr::matches_everything) {
        eprintln!(
            "wavix-relay: WARNING a trusted proxy of 0.0.0.0/0 or ::/0 trusts every peer: any client \
             can forge the forwarded address and dodge the per-address rate limit"
        );
    }
    Ok(Mode::Production(Box::new(Production {
        bind,
        jwks,
        audience,
        tls,
        web_bind: layer.web_bind,
        ops_bind,
        limits,
        trusted_proxies,
        events_key: layer.events_key,
    })))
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
    // The relay's byte counters feed `/metrics` and the bitrate meter.
    config.stats.enabled = true;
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

    fn parse_with(list: &[&str], env: &[(&str, &str)], file: Option<&str>) -> anyhow::Result<Mode> {
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let file = file.map(str::to_string);
        let mut list = list.to_vec();
        if file.is_some() {
            list.push("--config");
            list.push("relay.toml");
        }
        parse_layered(
            args(&list),
            &move |name| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()),
            &move |_| file.clone().ok_or_else(|| anyhow::anyhow!("no file")),
        )
    }

    const KEYS: [&str; 5] = [
        "--jwks",
        "k.json",
        "--audience",
        "https://r",
        "--tls-self-signed",
    ];

    fn production(list: &[&str], env: &[(&str, &str)], file: Option<&str>) -> Production {
        match parse_with(list, env, file).unwrap() {
            Mode::Production(p) => *p,
            other => panic!("not production: {other:?}"),
        }
    }

    #[test]
    fn dev_defaults_to_loopback_4443() {
        assert_eq!(
            parse_with(&["--dev"], &[], None).unwrap(),
            Mode::Dev {
                bind: "127.0.0.1:4443".parse().unwrap()
            }
        );
    }

    #[test]
    fn reads_both_bind_forms() {
        for list in [
            vec!["--dev", "--bind", "127.0.0.1:9000"],
            vec!["--dev", "--bind=127.0.0.1:9000"],
        ] {
            assert!(
                matches!(parse_with(&list, &[], None), Ok(Mode::Dev { bind }) if bind.port() == 9000)
            );
        }
    }

    #[test]
    fn no_flag_is_not_dev_and_needs_its_keys() {
        assert!(parse_with(&[], &[], None).is_err());
        assert!(parse_with(&["--bind", "127.0.0.1:1"], &[], None).is_err());
        assert!(parse_with(&["--jwks", "k.json", "--tls-self-signed"], &[], None).is_err());
        assert!(parse_with(&["--audience", "https://r", "--tls-self-signed"], &[], None).is_err());
    }

    #[test]
    fn production_needs_a_certificate_choice() {
        let base = ["--jwks", "k.json", "--audience", "https://r"];
        let with = |extra: &[&str]| {
            let mut v = base.to_vec();
            v.extend_from_slice(extra);
            parse_with(&v, &[], None)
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
        let p = match with(&[
            "--tls-cert",
            "c.pem",
            "--tls-key=k.pem",
            "--ops-bind",
            "127.0.0.1:9101",
        ])
        .unwrap()
        {
            Mode::Production(p) => p,
            _ => panic!(),
        };
        assert!(matches!(p.tls, Tls::Files { .. }));
        assert_eq!(p.ops_bind.port(), 9101);
        let p = production(&KEYS, &[], None);
        assert_eq!(p.tls, Tls::SelfSigned);
        assert_eq!(p.ops_bind, DEFAULT_OPS_BIND.parse().unwrap());
        assert_eq!(p.limits, Limits::default());
    }

    #[test]
    fn the_events_key_comes_from_a_flag_the_environment_or_the_file() {
        let base = [
            "--jwks",
            "k.json",
            "--audience",
            "https://r",
            "--tls-self-signed",
        ];
        assert_eq!(production(&base, &[], None).events_key, None);
        let file = "events_key = \"/f.json\"";
        assert_eq!(
            production(&base, &[], Some(file)).events_key,
            Some(PathBuf::from("/f.json"))
        );
        let env = [("WAVIX_RELAY_EVENTS_KEY", "/e.json")];
        assert_eq!(
            production(&base, &env, Some(file)).events_key,
            Some(PathBuf::from("/e.json"))
        );
        let mut flagged = base.to_vec();
        flagged.extend(["--events-key", "/c.json"]);
        assert_eq!(
            production(&flagged, &env, Some(file)).events_key,
            Some(PathBuf::from("/c.json"))
        );
        assert!(parse_with(&["--dev", "--events-key", "/c.json"], &[], None).is_err());
    }

    #[test]
    fn dev_refuses_production_options() {
        assert!(parse_with(&["--dev", "--jwks", "k.json"], &[], None).is_err());
        assert!(parse_with(&["--dev", "--tls-self-signed"], &[], None).is_err());
        assert!(parse_with(&["--dev", "--web-bind", "127.0.0.1:1"], &[], None).is_err());
    }

    #[test]
    fn refuses_unknown_arguments_and_missing_values() {
        assert!(parse_with(&["--nope"], &[], None).is_err());
        assert!(parse_with(&["--dev", "--bind"], &[], None).is_err());
        assert!(parse_with(&["--dev", "--bind", "not-an-address"], &[], None).is_err());
    }

    #[test]
    fn flags_beat_env_and_env_beats_the_file() {
        let file = "jwks = \"f.json\"\naudience = \"https://file\"\n[tls]\nself_signed = true\n[limits]\nmax_kbps = 100\nmax_sessions = 10\nmax_session_secs = 60\n";
        let p = production(&[], &[], Some(file));
        assert_eq!(p.jwks, PathBuf::from("f.json"));
        assert_eq!(
            (
                p.limits.max_kbps,
                p.limits.max_sessions,
                p.limits.max_session_secs
            ),
            (100, 10, 60)
        );
        let env = [
            ("WAVIX_RELAY_MAX_KBPS", "200"),
            ("WAVIX_RELAY_AUDIENCE", "https://env"),
        ];
        let p = production(&[], &env, Some(file));
        assert_eq!(p.limits.max_kbps, 200);
        assert_eq!(p.audience, "https://env");
        assert_eq!(p.limits.max_sessions, 10);
        let p = production(
            &["--max-kbps", "300", "--audience=https://flag"],
            &env,
            Some(file),
        );
        assert_eq!(p.limits.max_kbps, 300);
        assert_eq!(p.audience, "https://flag");
    }

    #[test]
    fn the_environment_alone_can_configure_a_container() {
        let env = [
            ("WAVIX_RELAY_JWKS", "/run/jwks.json"),
            ("WAVIX_RELAY_AUDIENCE", "https://relay.example"),
            ("WAVIX_RELAY_TLS_CERT", "/certs/c.pem"),
            ("WAVIX_RELAY_TLS_KEY", "/certs/k.pem"),
            ("WAVIX_RELAY_BIND", "0.0.0.0:443"),
            ("WAVIX_RELAY_WEB_BIND", "0.0.0.0:8080"),
            ("WAVIX_RELAY_OPS_BIND", "0.0.0.0:9100"),
            ("WAVIX_RELAY_CONNECTIONS_PER_MINUTE", "30"),
        ];
        let p = production(&[], &env, None);
        assert_eq!(p.bind.port(), 443);
        assert_eq!(p.web_bind.unwrap().port(), 8080);
        assert_eq!(p.limits.connections_per_minute, 30);
        assert!(matches!(p.tls, Tls::Files { .. }));
        assert!(parse_with(&[], &[("WAVIX_RELAY_MAX_KBPS", "fast")], None).is_err());
    }

    #[test]
    fn trusted_proxies_come_from_a_flag_the_environment_or_the_file() {
        let ip: std::net::IpAddr = "172.18.0.1".parse().unwrap();
        let from_flags = production(
            &[
                KEYS.as_slice(),
                &[
                    "--trusted-proxy",
                    "172.18.0.0/16",
                    "--trusted-proxy=10.0.0.1",
                ],
            ]
            .concat(),
            &[],
            None,
        );
        assert_eq!(from_flags.trusted_proxies.len(), 2);
        assert!(from_flags.trusted_proxies[0].contains(ip));
        let from_env = production(
            &KEYS,
            &[("WAVIX_RELAY_TRUSTED_PROXIES", "172.18.0.1, 10.0.0.0/8")],
            None,
        );
        assert_eq!(from_env.trusted_proxies.len(), 2);
        let from_file = production(&KEYS, &[], Some("trusted_proxies = [\"172.18.0.0/16\"]"));
        assert!(from_file.trusted_proxies[0].contains(ip));
        // The flags replace the file's list as a whole.
        let both = production(
            &[KEYS.as_slice(), &["--trusted-proxy", "10.9.0.1"]].concat(),
            &[],
            Some("trusted_proxies = [\"172.18.0.0/16\"]"),
        );
        assert_eq!(both.trusted_proxies.len(), 1);
        assert!(!both.trusted_proxies[0].contains(ip));
        assert!(production(&KEYS, &[], None).trusted_proxies.is_empty());
        assert!(
            parse_with(
                &[KEYS.as_slice(), &["--trusted-proxy", "nope"]].concat(),
                &[],
                None
            )
            .is_err()
        );
        assert!(parse_with(&["--dev", "--trusted-proxy", "10.0.0.1"], &[], None).is_err());
    }

    #[test]
    fn a_bad_config_file_is_refused() {
        assert!(parse_with(&KEYS, &[], Some("unknown_key = 1")).is_err());
        assert!(parse_with(&KEYS, &[], Some("[limits]\nmax_sessions = 0")).is_err());
        assert!(parse_with(&KEYS, &[], Some("not toml [")).is_err());
    }

    #[test]
    fn health_reads_the_ops_address() {
        assert_eq!(
            parse_with(&["health"], &[], None).unwrap(),
            Mode::Health {
                ops_bind: DEFAULT_OPS_BIND.parse().unwrap()
            }
        );
        assert!(matches!(
            parse_with(&["health", "--ops-bind=127.0.0.1:9200"], &[], None),
            Ok(Mode::Health { ops_bind }) if ops_bind.port() == 9200
        ));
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
    fn production_config_has_no_public_path_and_counts_bytes() {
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
        assert!(config.stats.enabled);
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
}
