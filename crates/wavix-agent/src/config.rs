//! Command line and environment of the agent binary.

use std::net::SocketAddr;
use std::path::PathBuf;

use crate::brain::BrainConfig;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:7451";
pub const DEFAULT_MAX_SESSIONS: usize = 4;
/// Seconds the agent waits to reach the relay before a start fails.
pub const DEFAULT_RELAY_CONNECT_TIMEOUT_SECS: u64 = 3;
/// The longest `--relay-connect-timeout` accepted, in seconds.
pub const MAX_RELAY_CONNECT_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, PartialEq, Eq)]
pub struct Config {
    pub listen: SocketAddr,
    /// File holding the bearer secret of the control API.
    pub secret_file: PathBuf,
    pub max_sessions: usize,
    /// Relay authorities (`host` or `host:port`) sessions may name.
    pub allow_relay: Vec<String>,
    /// Folder of the VAD model (`silero_vad.onnx`); none: the loudness gate.
    pub models_dir: Option<PathBuf>,
    /// The `espeak-ng` program that phonemizes the voices' text.
    pub espeak_ng: PathBuf,
    pub insecure_tls: bool,
    pub anonymous: bool,
    /// How long a start waits to reach the relay.
    pub relay_connect_timeout: std::time::Duration,
    /// The brains a session may name, with the file of each one's bearer.
    pub brains: Vec<BrainConfig>,
    /// Host names (never IP literals) that may take a brain bearer over plain
    /// `http`: the agent and the app's API on one private container network.
    pub brain_plaintext_hosts: Vec<String>,
}

const USAGE: &str = "usage: wavix-agent --secret-file <path> --allow-relay <host[:port]>... \
--brain <name>=<url>... [--brain-secret <name>=<file>...] [--brain-plaintext-host <host>...] [--listen <addr>] \
[--max-sessions <n>] [--models-dir <dir>] [--espeak-ng <program>] [--relay-connect-timeout <seconds>] [--insecure-tls] [--anonymous]\n\
environment: WAVIX_AGENT_SECRET_FILE, WAVIX_AGENT_LISTEN, WAVIX_AGENT_MAX_SESSIONS, \
WAVIX_AGENT_ALLOW_RELAY, WAVIX_AGENT_BRAINS, WAVIX_AGENT_BRAIN_SECRETS, WAVIX_AGENT_BRAIN_PLAINTEXT_HOSTS (comma separated), \
WAVIX_AGENT_MODELS_DIR, WAVIX_AGENT_ESPEAK_NG, WAVIX_AGENT_RELAY_CONNECT_TIMEOUT";

/// Parses `args` (without the program name); flags win over `env`.
pub fn parse(
    args: impl Iterator<Item = String>,
    env: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<Config> {
    let mut listen = env("WAVIX_AGENT_LISTEN");
    let mut secret = env("WAVIX_AGENT_SECRET_FILE");
    let mut max = env("WAVIX_AGENT_MAX_SESSIONS");
    let mut connect_timeout = env("WAVIX_AGENT_RELAY_CONNECT_TIMEOUT");
    let mut models = env("WAVIX_AGENT_MODELS_DIR");
    let mut espeak = env("WAVIX_AGENT_ESPEAK_NG");
    let mut allow: Vec<String> = env("WAVIX_AGENT_ALLOW_RELAY")
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let list = |name: &str| -> Vec<String> {
        env(name)
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut brains = list("WAVIX_AGENT_BRAINS");
    let mut brain_secrets = list("WAVIX_AGENT_BRAIN_SECRETS");
    let mut plaintext_hosts = list("WAVIX_AGENT_BRAIN_PLAINTEXT_HOSTS");
    let mut insecure_tls = false;
    let mut anonymous = false;
    let mut args = args;
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| anyhow::anyhow!("{name} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--listen" => listen = Some(value("--listen")?),
            "--secret-file" => secret = Some(value("--secret-file")?),
            "--max-sessions" => max = Some(value("--max-sessions")?),
            "--relay-connect-timeout" => connect_timeout = Some(value("--relay-connect-timeout")?),
            "--models-dir" => models = Some(value("--models-dir")?),
            "--espeak-ng" => espeak = Some(value("--espeak-ng")?),
            "--allow-relay" => allow.push(value("--allow-relay")?),
            "--brain" => brains.push(value("--brain")?),
            "--brain-secret" => brain_secrets.push(value("--brain-secret")?),
            "--brain-plaintext-host" => {
                plaintext_hosts.push(value("--brain-plaintext-host")?.trim().to_string())
            }
            "--insecure-tls" => insecure_tls = true,
            "--anonymous" => anonymous = true,
            "--help" | "-h" => anyhow::bail!("{USAGE}"),
            other => anyhow::bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    let secret_file = secret
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("the control secret file is required\n{USAGE}"))?;
    anyhow::ensure!(
        !allow.is_empty(),
        "name at least one allowed relay\n{USAGE}"
    );
    let max_sessions: usize = match max {
        Some(m) => m
            .parse()
            .map_err(|_| anyhow::anyhow!("--max-sessions is a number"))?,
        None => DEFAULT_MAX_SESSIONS,
    };
    anyhow::ensure!(max_sessions > 0, "--max-sessions must be at least 1");
    let relay_connect_timeout_secs: u64 = match connect_timeout {
        Some(t) => t
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("--relay-connect-timeout is a number of seconds"))?,
        None => DEFAULT_RELAY_CONNECT_TIMEOUT_SECS,
    };
    anyhow::ensure!(
        (1..=MAX_RELAY_CONNECT_TIMEOUT_SECS).contains(&relay_connect_timeout_secs),
        "--relay-connect-timeout is between 1 and {MAX_RELAY_CONNECT_TIMEOUT_SECS} seconds"
    );
    let brains = parse_brains(&brains, &brain_secrets)?;
    Ok(Config {
        listen: listen.as_deref().unwrap_or(DEFAULT_LISTEN).parse()?,
        secret_file,
        max_sessions,
        allow_relay: allow,
        models_dir: models.map(PathBuf::from),
        espeak_ng: PathBuf::from(espeak.as_deref().unwrap_or("espeak-ng")),
        insecure_tls,
        anonymous,
        relay_connect_timeout: std::time::Duration::from_secs(relay_connect_timeout_secs),
        brains,
        brain_plaintext_hosts: plaintext_hosts
            .into_iter()
            .filter(|h| !h.is_empty())
            .collect(),
    })
}

/// `name=url` entries and `name=file` secrets, joined by name.
fn parse_brains(brains: &[String], secrets: &[String]) -> anyhow::Result<Vec<BrainConfig>> {
    let pair = |entry: &str| -> anyhow::Result<(String, String)> {
        let (name, rest) = entry
            .split_once('=')
            .filter(|(n, r)| !n.is_empty() && !r.is_empty())
            .ok_or_else(|| anyhow::anyhow!("`{entry}` is not name=value"))?;
        anyhow::ensure!(
            name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "brain name `{name}` is letters, digits, - and _"
        );
        Ok((name.to_string(), rest.to_string()))
    };
    let mut files: Vec<(String, String)> =
        secrets.iter().map(|s| pair(s)).collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for entry in brains {
        let (name, url) = pair(entry)?;
        anyhow::ensure!(
            !out.iter().any(|b: &BrainConfig| b.name == name),
            "brain {name} is configured twice"
        );
        let secret_file = files
            .iter()
            .position(|(n, _)| *n == name)
            .map(|i| PathBuf::from(files.remove(i).1));
        out.push(BrainConfig {
            url: url::Url::parse(&url).map_err(|e| anyhow::anyhow!("brain {name}: {e}"))?,
            name,
            secret_file,
        });
    }
    if let Some((name, _)) = files.first() {
        anyhow::bail!("--brain-secret names `{name}`, which is not a --brain");
    }
    Ok(out)
}

/// Reads the bearer secret: one line, whitespace trimmed, not empty.
pub fn read_secret(path: &std::path::Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("reading the secret file {}: {e}", path.display()))?;
    let secret = text.trim().to_string();
    anyhow::ensure!(
        secret.len() >= 16,
        "the secret file {} holds under 16 characters",
        path.display()
    );
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str], env: &[(&str, &str)]) -> anyhow::Result<Config> {
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        parse(args.iter().map(|s| s.to_string()), &|k| {
            env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn flags_override_the_environment() {
        let c = run(
            &[
                "--secret-file",
                "/s",
                "--allow-relay",
                "a.test",
                "--max-sessions",
                "2",
            ],
            &[
                ("WAVIX_AGENT_SECRET_FILE", "/env"),
                ("WAVIX_AGENT_MAX_SESSIONS", "9"),
                ("WAVIX_AGENT_ALLOW_RELAY", "b.test"),
            ],
        )
        .unwrap();
        assert_eq!(c.secret_file, PathBuf::from("/s"));
        assert_eq!(c.max_sessions, 2);
        assert_eq!(c.allow_relay, vec!["b.test", "a.test"]);
        assert_eq!(c.listen, DEFAULT_LISTEN.parse().unwrap());
    }

    #[test]
    fn the_relay_connect_timeout_defaults_to_three_seconds_and_is_bounded() {
        let base = ["--secret-file", "/s", "--allow-relay", "a.test"];
        let c = run(&base, &[]).unwrap();
        assert_eq!(c.relay_connect_timeout, std::time::Duration::from_secs(3));
        let mut flag = base.to_vec();
        flag.extend(["--relay-connect-timeout", "10"]);
        let c = run(&flag, &[]).unwrap();
        assert_eq!(c.relay_connect_timeout, std::time::Duration::from_secs(10));
        let c = run(&base, &[("WAVIX_AGENT_RELAY_CONNECT_TIMEOUT", "7")]).unwrap();
        assert_eq!(c.relay_connect_timeout, std::time::Duration::from_secs(7));
        for bad in ["0", "31", "soon"] {
            let mut args = base.to_vec();
            args.extend(["--relay-connect-timeout", bad]);
            assert!(run(&args, &[]).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_secret_file_and_a_relay_are_required() {
        assert!(run(&["--allow-relay", "a.test"], &[]).is_err());
        assert!(run(&["--secret-file", "/s"], &[]).is_err());
        assert!(
            run(
                &["--secret-file", "/s", "--allow-relay", "a", "--bogus"],
                &[]
            )
            .is_err()
        );
        assert!(
            run(
                &[
                    "--secret-file",
                    "/s",
                    "--allow-relay",
                    "a",
                    "--max-sessions",
                    "0"
                ],
                &[]
            )
            .is_err()
        );
    }

    #[test]
    fn brains_are_named_with_their_urls_and_secret_files() {
        let c = run(
            &[
                "--secret-file",
                "/s",
                "--allow-relay",
                "a",
                "--brain",
                "main=https://app.example/brain?x=1",
                "--brain-secret",
                "main=/run/brain.secret",
            ],
            &[("WAVIX_AGENT_BRAINS", "other=http://127.0.0.1:9/turn")],
        )
        .unwrap();
        assert_eq!(c.brains.len(), 2);
        assert_eq!(c.brains[0].name, "other");
        assert_eq!(c.brains[0].secret_file, None);
        assert_eq!(c.brains[1].url.as_str(), "https://app.example/brain?x=1");
        assert_eq!(
            c.brains[1].secret_file,
            Some(PathBuf::from("/run/brain.secret"))
        );
    }

    #[test]
    fn plaintext_brain_hosts_come_from_the_flag_and_the_environment() {
        let base = ["--secret-file", "/s", "--allow-relay", "a"];
        let c = run(&base, &[]).unwrap();
        assert!(c.brain_plaintext_hosts.is_empty());
        let mut args = base.to_vec();
        args.extend([
            "--brain-plaintext-host",
            "api",
            "--brain-plaintext-host",
            "web",
        ]);
        let c = run(
            &args,
            &[("WAVIX_AGENT_BRAIN_PLAINTEXT_HOSTS", " other , ,api2")],
        )
        .unwrap();
        assert_eq!(c.brain_plaintext_hosts, vec!["other", "api2", "api", "web"]);
        let mut args = base.to_vec();
        args.push("--brain-plaintext-host");
        assert!(run(&args, &[]).is_err());
    }

    #[test]
    fn a_bad_brain_entry_is_refused() {
        let base = ["--secret-file", "/s", "--allow-relay", "a"];
        let with = |extra: &[&str]| {
            let mut args = base.to_vec();
            args.extend_from_slice(extra);
            run(&args, &[])
        };
        assert!(with(&["--brain", "noequals"]).is_err());
        assert!(with(&["--brain", "a=not a url"]).is_err());
        assert!(with(&["--brain", "a=https://x.test", "--brain", "a=https://y.test"]).is_err());
        assert!(with(&["--brain-secret", "ghost=/f"]).is_err());
        assert!(with(&["--brain", "bad name=https://x.test"]).is_err());
    }

    #[test]
    fn a_short_secret_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        std::fs::write(&path, "short\n").unwrap();
        assert!(read_secret(&path).is_err());
        std::fs::write(&path, "0123456789abcdef0123\n").unwrap();
        assert_eq!(read_secret(&path).unwrap(), "0123456789abcdef0123");
    }
}
