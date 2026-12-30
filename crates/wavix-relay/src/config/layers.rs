//! The layers of settings (flags, environment, config file) and how they stack.

use std::net::SocketAddr;
use std::path::PathBuf;

use serde::Deserialize;

use super::USAGE;

/// One layer of settings; `None` leaves the layer below in force.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Layer {
    pub(super) dev: Option<bool>,
    pub(super) bind: Option<SocketAddr>,
    pub(super) web_bind: Option<SocketAddr>,
    pub(super) ops_bind: Option<SocketAddr>,
    pub(super) jwks: Option<PathBuf>,
    pub(super) audience: Option<String>,
    pub(super) events_key: Option<PathBuf>,
    pub(super) tls: TlsLayer,
    pub(super) limits: LimitsLayer,
    /// IPs or CIDR ranges; the highest layer that sets any wins as a whole.
    pub(super) trusted_proxies: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct TlsLayer {
    pub(super) cert: Option<PathBuf>,
    pub(super) key: Option<PathBuf>,
    pub(super) self_signed: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct LimitsLayer {
    pub(super) max_kbps: Option<u32>,
    pub(super) max_sessions_per_sub: Option<u32>,
    pub(super) max_session_secs: Option<u32>,
    pub(super) connections_per_minute: Option<u32>,
    pub(super) max_sessions: Option<u32>,
}

impl Layer {
    /// `self` over `lower`: every value `self` sets wins.
    pub(super) fn over(self, lower: Layer) -> Layer {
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
pub(super) fn env_layer(get: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<Layer> {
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
pub(super) struct Cli {
    pub(super) layer: Layer,
    pub(super) config: Option<PathBuf>,
    pub(super) health: bool,
}

pub(super) fn cli_layer(args: impl Iterator<Item = String>) -> anyhow::Result<Cli> {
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

/// The config file's layer: the one `--config` or `WAVIX_RELAY_CONFIG` names,
/// else an empty one.
pub(super) fn file_layer(
    config: Option<PathBuf>,
    env: &dyn Fn(&str) -> Option<String>,
    read: &dyn Fn(&std::path::Path) -> anyhow::Result<String>,
) -> anyhow::Result<Layer> {
    let file_name = config.or_else(|| env("WAVIX_RELAY_CONFIG").map(PathBuf::from));
    match file_name {
        Some(path) => {
            let text = read(&path)
                .map_err(|e| anyhow::anyhow!("reading the config file {}: {e}", path.display()))?;
            toml::from_str::<Layer>(&text)
                .map_err(|e| anyhow::anyhow!("the config file {}: {e}", path.display()))
        }
        None => Ok(Layer::default()),
    }
}
