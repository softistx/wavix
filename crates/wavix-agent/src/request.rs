//! The body of `POST /sessions`, validated.

use std::fmt;

use serde::Deserialize;
use url::Url;

use crate::address::{Address, is_matchable};
use crate::transcribe::Listen;
use crate::transcribe::request::{is_user, parse_listen};

/// Most names one agent answers to, and their lengths in characters.
const MAX_NAMES: usize = 4;
const NAME_CHARS: std::ops::RangeInclusive<usize> = 2..=40;
const MAX_FOLLOW_UP_MS: u32 = 30_000;
const MAX_CONTEXT_UTTERANCES: u32 = 20;

/// The raw JSON body.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartBody {
    pub token: String,
    pub relay: String,
    pub room: String,
    /// The one participant listened to. Exactly one of `user` and `listen`.
    pub user: Option<String>,
    /// A list of user broadcasts, or `"all"`.
    pub listen: Option<serde_json::Value>,
    pub address: Option<AddressBody>,
    /// How many earlier utterances each brain request carries.
    #[serde(rename = "contextUtterances")]
    pub context_utterances: Option<u32>,
    /// Where every final utterance is posted, by its configured name.
    pub sink: Option<String>,
    pub brain: String,
    pub language: String,
    #[serde(rename = "naturalVoice")]
    pub natural_voice: Option<NaturalVoiceBody>,
}

/// `naturalVoice` in the body.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NaturalVoiceBody {
    pub voice_id: String,
    pub model_id: Option<String>,
}

/// The natural voice a session asked for: the provider's ids, both plain
/// identifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NaturalVoice {
    pub voice_id: String,
    /// None: the provider's low-latency model.
    pub model_id: Option<String>,
}

/// `address` in the body.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AddressBody {
    pub names: Vec<String>,
    #[serde(default)]
    pub follow_up_ms: u32,
}

/// Whom a voice session listens to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ear {
    /// `user`: one participant.
    User(String),
    /// `listen`: several, or everyone.
    Room(Listen),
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
    /// Whose audio the agent listens to.
    pub ear: Ear,
    /// The names that make an utterance a turn; none: every utterance is one.
    pub address: Option<Address>,
    pub context_utterances: u32,
    pub sink: Option<String>,
    /// The application's brain, by the name the operator configured.
    pub brain: String,
    pub language: String,
    /// A natural voice to use instead of the local one, while it answers.
    pub natural_voice: Option<NaturalVoice>,
}

impl fmt::Debug for StartRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartRequest")
            .field("token", &"<redacted>")
            .field("relay", &self.relay.as_str())
            .field("room", &self.room)
            .field("ear", &self.ear)
            .field("address", &self.address)
            .field("context_utterances", &self.context_utterances)
            .field("sink", &self.sink)
            .field("brain", &self.brain)
            .field("language", &self.language)
            .field("natural_voice", &self.natural_voice)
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
        let ear = match (body.user, body.listen) {
            (Some(user), None) if is_user(&user) => Ear::User(user),
            (None, Some(listen)) => Ear::Room(parse_listen(listen).ok_or(Invalid("listen"))?),
            (Some(_), Some(_)) => return Err(Invalid("listen")),
            _ => return Err(Invalid("user")),
        };
        let address = body.address.map(parse_address).transpose()?;
        let context_utterances = body.context_utterances.unwrap_or(0);
        if context_utterances > MAX_CONTEXT_UTTERANCES {
            return Err(Invalid("contextUtterances"));
        }
        if body.sink.as_ref().is_some_and(|s| !ident(s, 64, &[])) {
            return Err(Invalid("sink"));
        }
        if !ident(&body.brain, 64, &[]) {
            return Err(Invalid("brain"));
        }
        check_language(&body.language)?;
        let natural_voice = body.natural_voice.map(parse_natural_voice).transpose()?;
        let relay = check_relay(&body.relay, &body.room, allowed_relays)?;
        Ok(Self {
            token: body.token,
            relay,
            room: body.room,
            ear,
            address,
            context_utterances,
            sink: body.sink,
            brain: body.brain,
            language: body.language,
            natural_voice,
        })
    }

    /// The one-participant session with nothing more asked of it: it keeps
    /// the plain loop, partial transcripts and speech edges included.
    pub fn is_plain(&self) -> bool {
        matches!(self.ear, Ear::User(_))
            && self.address.is_none()
            && self.context_utterances == 0
            && self.sink.is_none()
    }

    /// Whose broadcasts to subscribe to.
    pub fn listen(&self) -> Listen {
        match &self.ear {
            Ear::User(user) => Listen::Users(vec![user.clone()]),
            Ear::Room(listen) => listen.clone(),
        }
    }
}

fn parse_natural_voice(body: NaturalVoiceBody) -> Result<NaturalVoice, Invalid> {
    let model_ok = body.model_id.as_ref().is_none_or(|m| ident(m, 64, &[]));
    if !ident(&body.voice_id, 64, &[]) || !model_ok {
        return Err(Invalid("naturalVoice"));
    }
    Ok(NaturalVoice {
        voice_id: body.voice_id,
        model_id: body.model_id,
    })
}

fn parse_address(body: AddressBody) -> Result<Address, Invalid> {
    let named = |name: &String| {
        NAME_CHARS.contains(&name.chars().count())
            && !name.chars().any(char::is_control)
            && is_matchable(name)
    };
    if !(1..=MAX_NAMES).contains(&body.names.len())
        || !body.names.iter().all(named)
        || body.follow_up_ms > MAX_FOLLOW_UP_MS
    {
        return Err(Invalid("address"));
    }
    Ok(Address {
        names: body.names,
        follow_up_ms: body.follow_up_ms.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> StartBody {
        StartBody {
            token: "a.b.c".into(),
            relay: "https://relay.test/wavix/pilot/r-1".into(),
            room: "r-1".into(),
            user: Some("u-abc".into()),
            listen: None,
            address: None,
            context_utterances: None,
            sink: None,
            brain: "main".into(),
            language: "fr".into(),
            natural_voice: None,
        }
    }

    fn names(names: &[&str], follow_up_ms: u32) -> Option<AddressBody> {
        Some(AddressBody {
            names: names.iter().map(|n| n.to_string()).collect(),
            follow_up_ms,
        })
    }

    fn allowed() -> Vec<String> {
        vec!["relay.test".into()]
    }

    #[test]
    fn a_good_body_is_accepted_and_hides_its_token() {
        let r = StartRequest::parse(body(), &allowed()).unwrap();
        assert_eq!(r.ear, Ear::User("u-abc".into()));
        assert!(r.is_plain());
        assert!(!format!("{r:?}").contains("a.b.c"));
    }

    #[test]
    fn a_room_that_is_addressed_by_name_is_accepted() {
        let body: StartBody = serde_json::from_value(serde_json::json!({
            "token": "a.b.c",
            "relay": "https://relay.test/wavix/pilot/r-1",
            "room": "r-1",
            "listen": "all",
            "address": { "names": ["Ada"], "followUpMs": 8000 },
            "contextUtterances": 20,
            "brain": "main",
            "language": "en",
        }))
        .unwrap();
        let r = StartRequest::parse(body, &allowed()).unwrap();
        assert_eq!(r.ear, Ear::Room(Listen::All));
        assert_eq!(r.listen(), Listen::All);
        assert_eq!(r.address.as_ref().map(|a| a.follow_up_ms), Some(8_000));
        assert!(!r.is_plain());
    }

    #[test]
    fn each_bad_field_is_named() {
        type Break = Box<dyn Fn(&mut StartBody)>;
        let cases: Vec<(&str, Break)> = vec![
            ("token", Box::new(|b| b.token = String::new())),
            ("token", Box::new(|b| b.token = "a b".into())),
            ("room", Box::new(|b| b.room = "../x".into())),
            ("user", Box::new(|b| b.user = Some("agent".into()))),
            ("user", Box::new(|b| b.user = Some("u-".into()))),
            ("user", Box::new(|b| b.user = None)),
            (
                "listen",
                Box::new(|b| b.listen = Some(serde_json::json!("all"))),
            ),
            (
                "listen",
                Box::new(|b| {
                    b.user = None;
                    b.listen = Some(serde_json::json!([]));
                }),
            ),
            ("address", Box::new(|b| b.address = names(&[], 0))),
            ("address", Box::new(|b| b.address = names(&["a"], 0))),
            ("address", Box::new(|b| b.address = names(&["??"], 0))),
            (
                "address",
                Box::new(|b| b.address = names(&["n1", "n2", "n3", "n4", "n5"], 0)),
            ),
            ("address", Box::new(|b| b.address = names(&["Ada"], 30_001))),
            (
                "contextUtterances",
                Box::new(|b| b.context_utterances = Some(21)),
            ),
            ("sink", Box::new(|b| b.sink = Some("a b".into()))),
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
    fn a_natural_voice_is_optional_and_its_ids_are_plain() {
        let mut raw = serde_json::json!({
            "token": "a.b.c",
            "relay": "https://relay.test/wavix/pilot/r-1",
            "room": "r-1", "user": "u-1", "brain": "main", "language": "fr",
            "naturalVoice": { "voiceId": "Ab12", "modelId": "eleven_flash_v2_5" },
        });
        let parse = |v: &serde_json::Value| {
            StartRequest::parse(serde_json::from_value(v.clone()).unwrap(), &allowed())
        };
        let voice = parse(&raw).unwrap().natural_voice.unwrap();
        assert_eq!(voice.voice_id, "Ab12");
        assert_eq!(voice.model_id.as_deref(), Some("eleven_flash_v2_5"));
        for bad in ["", "../voices", "a b", "a?x=1"] {
            raw["naturalVoice"] = serde_json::json!({ "voiceId": bad });
            assert_eq!(parse(&raw).err(), Some(Invalid("naturalVoice")), "{bad}");
        }
        raw["naturalVoice"] = serde_json::json!({ "voiceId": "a", "apiKey": "x" });
        assert!(
            serde_json::from_value::<StartBody>(raw).is_err(),
            "no key in a request"
        );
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
