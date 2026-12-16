//! Token claims and the reasons a token is refused (ADR 0003, architecture 4).

use serde::{Deserialize, Serialize};

use crate::token_path::{self, MAX_PATTERNS};

/// A token lives at most this many seconds after `iat`.
pub const MAX_LIFETIME_SECS: u64 = 60;
/// The session length when `lim.maxSeconds` is absent (2 h).
pub const DEFAULT_SESSION_SECS: u64 = 7_200;
/// The JWS `typ` header of every token.
pub const TOKEN_TYPE: &str = "wavix+jwt";

/// Optional limits on the session a token admits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    /// Most kbit/s of media a session may publish. The relay enforces it (the
    /// lower of this and its own ceiling), averaged over 5 s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_kbps: Option<u32>,
    /// Longest session, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<u32>,
}

/// The claims of a Wavix token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// The application id; must equal the signing key's `app`.
    pub iss: String,
    /// The participant id (`u-...` or `agent`).
    pub sub: String,
    /// The relay's public origin.
    pub aud: String,
    pub iat: u64,
    pub exp: u64,
    /// Random id; the relay refuses a second use.
    pub jti: String,
    pub room: String,
    /// Broadcast paths, relative to the room, the holder may publish.
    pub pubs: Vec<String>,
    /// Broadcast paths, relative to the room, the holder may subscribe to.
    pub subs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lim: Option<Limits>,
}

/// An identifier claim: 1 to 128 printable ASCII characters.
pub(crate) fn id_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_graphic())
}

impl Claims {
    /// The path a client dials and the root of `pubs` and `subs`:
    /// `wavix/<iss>/<room>` (architecture 3).
    pub fn root_path(&self) -> String {
        format!("wavix/{}/{}", self.iss, self.room)
    }

    /// How long the admitted session may last, in seconds.
    pub fn session_secs(&self) -> u64 {
        self.lim
            .as_ref()
            .and_then(|l| l.max_seconds)
            .map_or(DEFAULT_SESSION_SECS, u64::from)
            .clamp(1, 86_400)
    }

    /// Structural checks on the claim values (not on time or signature).
    pub(crate) fn check_shape(&self) -> Result<(), TokenError> {
        let bad = |what: &str| Err(TokenError::BadClaims(what.to_string()));
        if !id_ok(&self.iss) || self.iss.contains('/') {
            return bad("iss");
        }
        if !id_ok(&self.sub) {
            return bad("sub");
        }
        if !id_ok(&self.jti) || self.jti.len() > 64 {
            return bad("jti");
        }
        if token_path::validate_path(&self.room).is_err() {
            return bad("room");
        }
        if self.pubs.len() > MAX_PATTERNS || self.subs.len() > MAX_PATTERNS {
            return bad("too many paths");
        }
        if self.pubs.is_empty() && self.subs.is_empty() {
            return bad("no pubs or subs");
        }
        for pattern in self.pubs.iter().chain(&self.subs) {
            if token_path::validate_pattern(pattern).is_err() {
                return bad("pubs/subs pattern");
            }
        }
        Ok(())
    }
}

/// Why a token is refused. [`reason`](Self::reason) is the stable label the
/// relay counts and the fixtures name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    Malformed,
    BadHeader,
    UnknownKid,
    BadSignature,
    WrongAudience,
    WrongIssuer,
    Expired,
    NotYetValid,
    LifetimeTooLong,
    BadClaims(String),
}

impl TokenError {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::BadHeader => "bad-header",
            Self::UnknownKid => "unknown-kid",
            Self::BadSignature => "bad-signature",
            Self::WrongAudience => "wrong-audience",
            Self::WrongIssuer => "wrong-issuer",
            Self::Expired => "expired",
            Self::NotYetValid => "not-yet-valid",
            Self::LifetimeTooLong => "lifetime-too-long",
            Self::BadClaims(_) => "bad-claims",
        }
    }
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadClaims(what) => write!(f, "bad-claims ({what})"),
            other => f.write_str(other.reason()),
        }
    }
}

impl std::error::Error for TokenError {}
