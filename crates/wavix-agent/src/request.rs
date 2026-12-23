//! The body of `POST /sessions`, validated.

use std::fmt;

use serde::Deserialize;
use url::Url;

/// The raw JSON body.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartBody {
    pub token: String,
    pub relay: String,
    pub room: String,
    pub user: String,
    pub brain: String,
    pub language: String,
}

/// A validated request to join a room.
#[derive(Clone)]
pub struct StartRequest {
    /// The agent's own token. Never logged, never in a `Debug` output.
    pub token: String,
    /// `https://<relay>/wavix/<app>/<room>` (or `moql://…` for local work),
    /// without the token.
    pub relay: Url,
    pub room: String,
    /// The participant whose audio the agent listens to, `u-<opaque id>`.
    pub user: String,
    /// The application's brain, by the name the operator configured.
    pub brain: String,
    pub language: String,
}

impl fmt::Debug for StartRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartRequest")
            .field("token", &"<redacted>")
            .field("relay", &self.relay.as_str())
            .field("room", &self.room)
            .field("user", &self.user)
            .field("brain", &self.brain)
            .field("language", &self.language)
            .finish()
    }
}

/// Which field of the body was refused.
#[derive(Debug, PartialEq, Eq)]
pub struct Invalid(pub &'static str);

pub(crate) fn ident(value: &str, max: usize, extra: &[char]) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || extra.contains(&c))
}

pub(crate) fn check_token(token: &str) -> Result<(), Invalid> {
    if token.is_empty()
        || token.len() > 4096
        || token.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Invalid("token"));
    }
    Ok(())
}

pub(crate) fn check_room(room: &str) -> Result<(), Invalid> {
    if ident(room, 128, &[]) {
        Ok(())
    } else {
        Err(Invalid("room"))
    }
}

pub(crate) fn check_language(language: &str) -> Result<(), Invalid> {
    if (2..=8).contains(&language.len())
        && language
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '-')
    {
        Ok(())
    } else {
        Err(Invalid("language"))
    }
}

/// The relay URL of `room`, on a host the operator allows.
pub(crate) fn check_relay(
    relay: &str,
    room: &str,
    allowed_relays: &[String],
) -> Result<Url, Invalid> {
    let relay = Url::parse(relay).map_err(|_| Invalid("relay"))?;
    let host = relay
        .host_str()
        .ok_or(Invalid("relay"))?
        .to_ascii_lowercase();
    let authority = match relay.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.clone(),
    };
    // A bare host in the list admits the scheme's default port only; any
    // other port must be named (`host:4443`). The default port may also be
    // named (`host:443`).
    let default_port = relay
        .port_or_known_default()
        .map(|port| format!("{host}:{port}"));
    let allowed = allowed_relays.iter().any(|a| {
        a.eq_ignore_ascii_case(&authority)
            || (relay.port().is_none()
                && default_port
                    .as_deref()
                    .is_some_and(|d| a.eq_ignore_ascii_case(d)))
    });
    let segments: Vec<&str> = relay.path().trim_start_matches('/').split('/').collect();
    let shaped = matches!(relay.scheme(), "https" | "moql")
        && relay.username().is_empty()
        && relay.password().is_none()
        && relay.query().is_none()
        && relay.fragment().is_none()
        && segments.len() == 3
        && segments[0] == "wavix"
        && ident(segments[1], 64, &[])
        && segments[2] == room;
    if !allowed || !shaped {
        return Err(Invalid("relay"));
    }
    Ok(relay)
}

impl StartRequest {
    /// Checks every field. `allowed_relays` lists the `host` or `host:port`
    /// the operator lets the agent dial; a session cannot name any other.
    pub fn parse(body: StartBody, allowed_relays: &[String]) -> Result<Self, Invalid> {
        check_token(&body.token)?;
        check_room(&body.room)?;
        match body.user.strip_prefix("u-") {
            Some(id) if ident(id, 64, &[]) => {}
            _ => return Err(Invalid("user")),
        }
        if !ident(&body.brain, 64, &[]) {
            return Err(Invalid("brain"));
        }
        check_language(&body.language)?;
        let relay = check_relay(&body.relay, &body.room, allowed_relays)?;
        Ok(Self {
            token: body.token,
            relay,
            room: body.room,
            user: body.user,
            brain: body.brain,
            language: body.language,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> StartBody {
        StartBody {
            token: "a.b.c".into(),
            relay: "https://relay.test/wavix/pilot/r-1".into(),
            room: "r-1".into(),
            user: "u-abc".into(),
            brain: "main".into(),
            language: "fr".into(),
        }
    }

    fn allowed() -> Vec<String> {
        vec!["relay.test".into()]
    }

    #[test]
    fn a_good_body_is_accepted_and_hides_its_token() {
        let r = StartRequest::parse(body(), &allowed()).unwrap();
        assert_eq!(r.user, "u-abc");
        assert!(!format!("{r:?}").contains("a.b.c"));
    }

    #[test]
    fn each_bad_field_is_named() {
        type Break = Box<dyn Fn(&mut StartBody)>;
        let cases: Vec<(&str, Break)> = vec![
            ("token", Box::new(|b| b.token = String::new())),
            ("token", Box::new(|b| b.token = "a b".into())),
            ("room", Box::new(|b| b.room = "../x".into())),
            ("user", Box::new(|b| b.user = "agent".into())),
            ("user", Box::new(|b| b.user = "u-".into())),
            ("brain", Box::new(|b| b.brain = "http://x".into())),
            ("language", Box::new(|b| b.language = "f".into())),
            (
                "relay",
                Box::new(|b| b.relay = "https://evil.test/wavix/pilot/r-1".into()),
            ),
            (
                "relay",
                Box::new(|b| b.relay = "http://relay.test/wavix/pilot/r-1".into()),
            ),
            (
                "relay",
                Box::new(|b| b.relay = "https://relay.test/wavix/pilot/other".into()),
            ),
            (
                "relay",
                Box::new(|b| b.relay = "https://relay.test/wavix/pilot/r-1?jwt=x".into()),
            ),
            (
                "relay",
                Box::new(|b| b.relay = "https://relay.test/".into()),
            ),
        ];
        for (field, mutate) in cases {
            let mut b = body();
            mutate(&mut b);
            assert_eq!(
                StartRequest::parse(b, &allowed()).err(),
                Some(Invalid(field))
            );
        }
    }

    #[test]
    fn a_port_must_be_allowed_when_the_list_names_one() {
        let mut b = body();
        b.relay = "moql://127.0.0.1:4443/wavix/pilot/r-1".into();
        assert!(StartRequest::parse(b, &["127.0.0.1:4443".into()]).is_ok());
        let mut b = body();
        b.relay = "moql://127.0.0.1:9/wavix/pilot/r-1".into();
        assert!(StartRequest::parse(b, &["127.0.0.1:4443".into()]).is_err());
    }

    #[test]
    fn a_bare_host_admits_the_default_port_only() {
        let bare = ["relay.test".to_string()];
        let mut b = body();
        b.relay = "https://relay.test:8443/wavix/pilot/r-1".into();
        assert!(
            StartRequest::parse(b, &bare).is_err(),
            "another port is not admitted"
        );
        let mut b = body();
        b.relay = "https://relay.test:443/wavix/pilot/r-1".into();
        assert!(StartRequest::parse(b, &bare).is_ok(), "443 is the default");
        let mut b = body();
        b.relay = "https://relay.test/wavix/pilot/r-1".into();
        assert!(StartRequest::parse(b, &["relay.test:443".to_string()]).is_ok());
    }

    #[test]
    fn nothing_is_allowed_by_default() {
        assert!(StartRequest::parse(body(), &[]).is_err());
    }
}
