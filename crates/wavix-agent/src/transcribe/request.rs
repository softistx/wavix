//! The body of `POST /sessions` with `mode: "transcribe"` and its validation.
//! The room, token and relay rules are those of a voice session.

use std::fmt;

use serde::Deserialize;
use url::Url;

use super::MAX_SPEAKERS;
use crate::request::{Invalid, check_language, check_relay, check_room, check_token, ident};

/// The JSON body as it arrives, before any check.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscribeBody {
    pub mode: String,
    pub token: String,
    pub relay: String,
    pub room: String,
    /// A list of user broadcasts, or `"all"`.
    pub listen: serde_json::Value,
    pub sink: String,
    /// A language tag, or `auto`.
    pub language: String,
}

/// Whom the session listens to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listen {
    /// Every `u-*` broadcast as it appears, screen shares aside.
    All,
    Users(Vec<String>),
}

/// A validated request to transcribe a room.
#[derive(Clone)]
pub struct TranscribeRequest {
    pub token: String,
    pub relay: Url,
    pub room: String,
    pub listen: Listen,
    pub sink: String,
    pub language: String,
}

impl fmt::Debug for TranscribeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TranscribeRequest")
            .field("token", &"<redacted>")
            .field("relay", &self.relay.as_str())
            .field("room", &self.room)
            .field("listen", &self.listen)
            .field("sink", &self.sink)
            .field("language", &self.language)
            .finish()
    }
}

/// `u-<id>`, the name of a user's broadcast.
pub(crate) fn is_user(name: &str) -> bool {
    name.strip_prefix("u-").is_some_and(|id| ident(id, 64, &[]))
}

pub(crate) fn parse_listen(value: serde_json::Value) -> Option<Listen> {
    if value.as_str() == Some("all") {
        return Some(Listen::All);
    }
    let users: Vec<String> = serde_json::from_value(value).ok()?;
    let distinct = users
        .iter()
        .enumerate()
        .all(|(i, user)| is_user(user) && !users[..i].contains(user));
    ((1..=MAX_SPEAKERS).contains(&users.len()) && distinct).then_some(Listen::Users(users))
}

impl TranscribeRequest {
    pub fn parse(body: TranscribeBody, allowed_relays: &[String]) -> Result<Self, Invalid> {
        check_token(&body.token)?;
        check_room(&body.room)?;
        let listen = parse_listen(body.listen).ok_or(Invalid("listen"))?;
        if !ident(&body.sink, 64, &[]) {
            return Err(Invalid("sink"));
        }
        check_language(&body.language)?;
        let relay = check_relay(&body.relay, &body.room, allowed_relays)?;
        Ok(Self {
            token: body.token,
            relay,
            room: body.room,
            listen,
            sink: body.sink,
            language: body.language,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body() -> TranscribeBody {
        TranscribeBody {
            mode: "transcribe".into(),
            token: "a.b.c".into(),
            relay: "https://relay.test/wavix/pilot/r-1".into(),
            room: "r-1".into(),
            listen: json!("all"),
            sink: "captions".into(),
            language: "auto".into(),
        }
    }

    fn parse(body: TranscribeBody) -> Result<TranscribeRequest, Invalid> {
        TranscribeRequest::parse(body, &["relay.test".into()])
    }

    #[test]
    fn all_or_a_list_of_users_is_accepted_and_the_token_is_hidden() {
        let request = parse(body()).unwrap();
        assert_eq!(request.listen, Listen::All);
        assert!(!format!("{request:?}").contains("a.b.c"));

        let mut listed = body();
        listed.listen = json!(["u-ada", "u-bob"]);
        assert_eq!(
            parse(listed).unwrap().listen,
            Listen::Users(vec!["u-ada".into(), "u-bob".into()])
        );
    }

    #[test]
    fn a_bad_listen_or_sink_is_named() {
        let too_many: Vec<String> = (0..=MAX_SPEAKERS).map(|i| format!("u-{i}")).collect();
        for listen in [
            json!("everyone"),
            json!([]),
            json!(["agent"]),
            json!(["u-ada", "u-ada"]),
            json!([1]),
            json!(too_many),
        ] {
            let mut bad = body();
            bad.listen = listen.clone();
            assert_eq!(parse(bad).err(), Some(Invalid("listen")), "{listen}");
        }
        let mut bad = body();
        bad.sink = "http://x".into();
        assert_eq!(parse(bad).err(), Some(Invalid("sink")));
    }
}
