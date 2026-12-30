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

use crate::limits::{Cidr, Limits};

mod layers;
#[cfg(test)]
mod tests;

use layers::{Layer, LimitsLayer, TlsLayer, cli_layer, env_layer, file_layer};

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
    let file = file_layer(cli.config.clone(), env, read)?;
    let layer = cli.layer.over(env_vars).over(file);

    let ops_bind: SocketAddr = layer.ops_bind.unwrap_or(DEFAULT_OPS_BIND.parse()?);
    if cli.health {
        return Ok(Mode::Health { ops_bind });
    }
    let bind: SocketAddr = layer.bind.unwrap_or(DEFAULT_BIND.parse()?);
    if layer.dev == Some(true) {
        ensure_dev_alone(&layer)?;
        return Ok(Mode::Dev { bind });
    }
    let production = production(layer, bind, ops_bind)?;
    Ok(Mode::Production(Box::new(production)))
}

/// `--dev` takes nothing but `--bind`.
fn ensure_dev_alone(layer: &Layer) -> anyhow::Result<()> {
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
    Ok(())
}

/// The settings of a production relay, checked.
fn production(layer: Layer, bind: SocketAddr, ops_bind: SocketAddr) -> anyhow::Result<Production> {
    let (Some(jwks), Some(audience)) = (layer.jwks, layer.audience) else {
        anyhow::bail!(
            "production mode needs --jwks and --audience (or pass --dev for local work)\n{USAGE}"
        );
    };
    let tls = tls_of(layer.tls)?;
    let limits = limits_of(layer.limits)?;
    let trusted_proxies = proxies_of(&layer.trusted_proxies)?;
    Ok(Production {
        bind,
        jwks,
        audience,
        tls,
        web_bind: layer.web_bind,
        ops_bind,
        limits,
        trusted_proxies,
        events_key: layer.events_key,
    })
}

fn tls_of(layer: TlsLayer) -> anyhow::Result<Tls> {
    Ok(
        match (layer.cert, layer.key, layer.self_signed == Some(true)) {
            (Some(cert), Some(key), false) => Tls::Files { cert, key },
            (None, None, true) => Tls::SelfSigned,
            _ => anyhow::bail!("choose --tls-cert with --tls-key, or --tls-self-signed\n{USAGE}"),
        },
    )
}

fn limits_of(layer: LimitsLayer) -> anyhow::Result<Limits> {
    let defaults = Limits::default();
    let limits = Limits {
        max_kbps: layer.max_kbps.unwrap_or(defaults.max_kbps),
        max_sessions_per_sub: layer
            .max_sessions_per_sub
            .unwrap_or(defaults.max_sessions_per_sub),
        max_session_secs: layer.max_session_secs.unwrap_or(defaults.max_session_secs),
        connections_per_minute: layer
            .connections_per_minute
            .unwrap_or(defaults.connections_per_minute),
        max_sessions: layer.max_sessions.unwrap_or(defaults.max_sessions),
    };
    anyhow::ensure!(limits.max_sessions > 0, "max_sessions must be at least 1");
    Ok(limits)
}

fn proxies_of(written: &[String]) -> anyhow::Result<Vec<Cidr>> {
    let trusted_proxies = written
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
    Ok(trusted_proxies)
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
