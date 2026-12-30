//! Where the agent may send a bearer, and how it reads one. The sink uses the
//! same rules as the brain.

use std::path::Path;

use url::Url;

/// True when `url` is plain `http` to a domain name listed in `hosts`
/// (case-insensitive). An IP literal never matches, whatever the list says.
pub fn is_listed_plaintext_host(url: &Url, hosts: &[String]) -> bool {
    url.scheme() == "http"
        && match url.host() {
            Some(url::Host::Domain(d)) => hosts.iter().any(|h| h.eq_ignore_ascii_case(d)),
            _ => false,
        }
}

/// [`check_endpoint_url`] for a brain.
pub(super) fn check_url(
    url: &Url,
    has_bearer: bool,
    plaintext_hosts: &[String],
) -> anyhow::Result<()> {
    check_endpoint_url(
        url,
        has_bearer,
        plaintext_hosts,
        "brain",
        "--brain-plaintext-host / WAVIX_AGENT_BRAIN_PLAINTEXT_HOSTS",
    )
}

/// An `http` endpoint (`what`: a brain or a sink) carries no bearer unless it is on this machine or its
/// host is listed in `plaintext_hosts`; a bearer never goes in clear otherwise.
pub(crate) fn check_endpoint_url(
    url: &Url,
    has_bearer: bool,
    plaintext_hosts: &[String],
    what: &str,
    listed_in: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        url.username().is_empty() && url.password().is_none(),
        "a {what} URL carries no credentials"
    );
    match url.scheme() {
        "https" => Ok(()),
        "http" => {
            let local = match url.host() {
                Some(url::Host::Domain(d)) => d == "localhost",
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            };
            anyhow::ensure!(
                local || !has_bearer || is_listed_plaintext_host(url, plaintext_hosts),
                "a {what} with a bearer must be https, on loopback, or listed in {listed_in}"
            );
            Ok(())
        }
        other => anyhow::bail!("a {what} URL is http or https, not {other}"),
    }
}

/// Reads a bearer secret file: one line, trimmed, not empty.
pub fn read_bearer(path: &Path) -> anyhow::Result<String> {
    read_bearer_of("brain", path)
}

pub(crate) fn read_bearer_of(what: &str, path: &Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("reading the {what} secret file {}: {e}", path.display()))?;
    let secret = text.trim().to_string();
    anyhow::ensure!(
        !secret.is_empty() && !secret.chars().any(|c| c.is_whitespace() || c.is_control()),
        "the {what} secret file {} is empty or not one token",
        path.display()
    );
    Ok(secret)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_bearers_are_checked() {
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(check_url(&u("https://brain.example/turn"), true, &[]).is_ok());
        assert!(check_url(&u("http://127.0.0.1:9/turn"), true, &[]).is_ok());
        assert!(check_url(&u("http://brain.example/turn"), true, &[]).is_err());
        assert!(check_url(&u("http://brain.example/turn"), false, &[]).is_ok());
        assert!(check_url(&u("https://user:pw@brain.example/"), false, &[]).is_err());
        assert!(check_url(&u("ftp://brain.example/"), false, &[]).is_err());
    }

    #[test]
    fn a_listed_host_takes_a_bearer_over_http() {
        let u = |s: &str| Url::parse(s).unwrap();
        let hosts = vec!["api".to_string(), "Other.Internal".to_string()];
        assert!(check_url(&u("http://api:3000/turn"), true, &hosts).is_ok());
        // Case-insensitive, on both sides.
        assert!(check_url(&u("http://API:3000/turn"), true, &hosts).is_ok());
        assert!(check_url(&u("http://other.internal/turn"), true, &hosts).is_ok());
        // An unlisted host still errors, and the message names the fix.
        let err = check_url(&u("http://web:3000/turn"), true, &hosts).unwrap_err();
        assert!(err.to_string().contains("--brain-plaintext-host"));
        // Not a suffix or prefix match.
        assert!(check_url(&u("http://api.evil.test/turn"), true, &hosts).is_err());
        assert!(check_url(&u("http://myapi/turn"), true, &hosts).is_err());
        // Credentials in the URL stay refused.
        assert!(check_url(&u("http://user:pw@api/turn"), true, &hosts).is_err());
    }

    #[test]
    fn an_ip_literal_in_the_list_is_ignored() {
        let u = |s: &str| Url::parse(s).unwrap();
        let hosts = vec![
            "10.0.0.5".to_string(),
            "[2001:db8::1]".to_string(),
            "2001:db8::1".to_string(),
        ];
        assert!(check_url(&u("http://10.0.0.5/turn"), true, &hosts).is_err());
        assert!(check_url(&u("http://[2001:db8::1]/turn"), true, &hosts).is_err());
        assert!(!is_listed_plaintext_host(
            &u("http://10.0.0.5/turn"),
            &hosts
        ));
    }

    #[test]
    fn a_bearer_file_is_one_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("brain.secret");
        std::fs::write(&path, "abc123\n").unwrap();
        assert_eq!(read_bearer(&path).unwrap(), "abc123");
        std::fs::write(&path, "two words\n").unwrap();
        assert!(read_bearer(&path).is_err());
        std::fs::write(&path, "\n").unwrap();
        assert!(read_bearer(&path).is_err());
    }
}
