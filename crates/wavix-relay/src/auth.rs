//! Token admission: every session is decided offline from the token it
//! presents, with public keys the relay already holds.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use moq_auth::{Grant, Patterns, Request};
use wavix_proto::{AdminClaims, Claims, Jwks, TokenError, VerifyOptions, verify_admin};

use crate::events::EventTarget;
use crate::limits::{Limits, SubKey};

/// How often the JWKS file is looked at for a change.
const RELOAD_EVERY: Duration = Duration::from_secs(2);

/// `jti`s seen on tokens that are still inside their lifetime.
#[derive(Default)]
struct ReplaySet {
    seen: HashMap<String, u64>,
    last_prune: u64,
}

impl ReplaySet {
    /// Whether `jti` is recorded and still inside its lifetime.
    fn contains(&self, jti: &str, now: u64) -> bool {
        self.seen.get(jti).is_some_and(|expiry| *expiry >= now)
    }

    /// Records `jti` until `until`; `false` when it was already recorded.
    fn insert(&mut self, jti: &str, until: u64, now: u64) -> bool {
        if now >= self.last_prune + 10 {
            self.seen.retain(|_, expiry| *expiry >= now);
            self.last_prune = now;
        }
        match self.seen.get(jti) {
            Some(expiry) if *expiry >= now => false,
            _ => {
                self.seen.insert(jti.to_string(), until);
                true
            }
        }
    }
}

/// The keys and the file they come from.
struct KeyStore {
    jwks: RwLock<Arc<Jwks>>,
    file: PathBuf,
    stamp: Mutex<Option<(SystemTime, u64)>>,
}

impl KeyStore {
    fn load(file: PathBuf) -> anyhow::Result<Self> {
        let (jwks, stamp) = read(&file)?;
        Ok(Self {
            jwks: RwLock::new(Arc::new(jwks)),
            file,
            stamp: Mutex::new(Some(stamp)),
        })
    }

    fn current(&self) -> Arc<Jwks> {
        self.jwks.read().expect("jwks lock").clone()
    }

    /// Re-reads the file when its mtime or size changed. A file that no
    /// longer parses keeps the previous keys and says so.
    fn reload_if_changed(&self) -> bool {
        let Ok(meta) = std::fs::metadata(&self.file) else {
            return false;
        };
        let stamp = (meta.modified().unwrap_or(UNIX_EPOCH), meta.len());
        let mut last = self.stamp.lock().expect("stamp lock");
        if *last == Some(stamp) {
            return false;
        }
        match read(&self.file) {
            Ok((jwks, stamp)) => {
                eprintln!(
                    "wavix-relay: reloaded {} key(s) from {}",
                    jwks.len(),
                    self.file.display()
                );
                *self.jwks.write().expect("jwks lock") = Arc::new(jwks);
                *last = Some(stamp);
                true
            }
            Err(error) => {
                eprintln!(
                    "wavix-relay: keeping the previous keys, {}: {error}",
                    self.file.display()
                );
                *last = Some(stamp);
                false
            }
        }
    }
}

fn read(file: &PathBuf) -> anyhow::Result<(Jwks, (SystemTime, u64))> {
    let meta = std::fs::metadata(file)?;
    let text = std::fs::read_to_string(file)?;
    let jwks = Jwks::parse(&text)?;
    Ok((jwks, (meta.modified().unwrap_or(UNIX_EPOCH), meta.len())))
}

/// The admission decider of a production relay.
pub struct TokenAuth {
    keys: KeyStore,
    options: VerifyOptions,
    replay: Mutex<ReplaySet>,
    /// `jti`s of admin tokens, kept apart from the session tokens'.
    admin_replay: Mutex<ReplaySet>,
    limits: Limits,
}

/// Whose session it is: the application, the room and the participant.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Who {
    pub iss: String,
    pub room: String,
    pub sub: String,
}

/// What a verified token admits, and what the admission layer needs of it.
pub struct Decision {
    pub grant: Grant,
    /// Whose sessions the per-participant cap counts this one with.
    pub sub: SubKey,
    /// Whom the session belongs to, for a close requested by the application.
    pub who: Who,
    /// The token's own `lim.maxKbps`.
    pub token_kbps: Option<u32>,
    /// Where this session's open and close are posted, when its application
    /// has an `events_url`.
    pub events: Option<EventTarget>,
    /// The token's `jti` and the time until which it must stay recorded.
    /// [`TokenAuth::record`] burns it, once the session is really admitted.
    jti: String,
    until: u64,
}

impl TokenAuth {
    /// Loads the JWKS file now, so a bad file stops the relay at start.
    pub fn load(jwks_file: PathBuf, audience: String, limits: Limits) -> anyhow::Result<Self> {
        anyhow::ensure!(!audience.is_empty(), "the audience must not be empty");
        Ok(Self {
            keys: KeyStore::load(jwks_file)?,
            options: VerifyOptions::new(audience),
            replay: Mutex::default(),
            admin_replay: Mutex::default(),
            limits,
        })
    }

    #[cfg(test)]
    pub(crate) fn limited(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_jwks(jwks: Jwks, audience: &str) -> Self {
        Self {
            keys: KeyStore {
                jwks: RwLock::new(Arc::new(jwks)),
                file: PathBuf::new(),
                stamp: Mutex::new(None),
            },
            options: VerifyOptions::new(audience),
            replay: Mutex::default(),
            admin_replay: Mutex::default(),
            limits: Limits::default(),
        }
    }

    /// Decides a session at unix time `now`: the grant, or the refusal label.
    /// The token is burnt, as an admitted session burns it.
    #[cfg(test)]
    pub fn decide(&self, request: &Request, now: u64) -> Result<Grant, &'static str> {
        let decision = self.decide_full(request, now)?;
        self.record(&decision, now)?;
        Ok(decision.grant)
    }

    /// Burns the token's `jti`. Called once every limit has said yes, so a
    /// session a limit refused leaves its token usable for a retry.
    pub fn record(&self, decision: &Decision, now: u64) -> Result<(), &'static str> {
        if self
            .replay
            .lock()
            .expect("replay lock")
            .insert(&decision.jti, decision.until, now)
        {
            Ok(())
        } else {
            Err("replayed")
        }
    }

    /// Verifies the token and builds its grant, with the claims the limits
    /// need. Nothing is recorded: see [`Self::record`].
    pub fn decide_full(&self, request: &Request, now: u64) -> Result<Decision, &'static str> {
        let token = presented_token(request).ok_or("no-token")?;
        let jwks = self.keys.current();
        let claims = wavix_proto::verify(&token, &jwks, &self.options, now)
            .map_err(|e: TokenError| e.reason())?;
        if request.path.trim_matches('/') != claims.root_path() {
            return Err("wrong-room");
        }
        let until = claims.exp.saturating_add(self.options.skew_secs);
        if self
            .replay
            .lock()
            .expect("replay lock")
            .contains(&claims.jti, now)
        {
            return Err("replayed");
        }
        let grant = grant_for(&claims, now, &self.limits).ok_or("bad-claims")?;
        Ok(Decision {
            grant,
            sub: SubKey::new(&claims.iss, &claims.sub, &claims.room),
            who: Who {
                iss: claims.iss.clone(),
                room: claims.room.clone(),
                sub: claims.sub.clone(),
            },
            token_kbps: claims.lim.as_ref().and_then(|l| l.max_kbps),
            events: jwks
                .events_url(&claims.iss)
                .map(|url| EventTarget::new(url, &claims.room, &claims.sub)),
            jti: claims.jti.clone(),
            until,
        })
    }

    /// Verifies an admin token (ADR 0008) at unix time `now` and burns its
    /// `jti`: the application's request, or the refusal label.
    pub fn decide_admin(&self, token: &str, now: u64) -> Result<AdminClaims, &'static str> {
        if token.is_empty() {
            return Err("no-token");
        }
        let claims = verify_admin(token, &self.keys.current(), &self.options, now)
            .map_err(|e: TokenError| e.reason())?;
        let until = claims.exp.saturating_add(self.options.skew_secs);
        if self
            .admin_replay
            .lock()
            .expect("admin replay lock")
            .insert(&claims.jti, until, now)
        {
            Ok(claims)
        } else {
            Err("replayed")
        }
    }

    /// Whether any key of the JWKS names an events URL right now.
    pub fn wants_events(&self) -> bool {
        self.keys.current().has_events()
    }

    /// Looks at the JWKS file every few seconds for as long as the relay runs.
    pub fn watch_keys(self: Arc<Self>) {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(RELOAD_EVERY);
            loop {
                tick.tick().await;
                self.keys.reload_if_changed();
            }
        });
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The token a client presented: the SETUP token, else the `jwt` query value.
fn presented_token(request: &Request) -> Option<String> {
    if let Some(token) = &request.token {
        return String::from_utf8(token.value.clone())
            .ok()
            .filter(|t| !t.is_empty());
    }
    request
        .query
        .as_deref()?
        .split('&')
        .find_map(|pair| pair.strip_prefix("jwt="))
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// The scope a verified token admits: its `pubs` and `subs` under its room.
fn grant_for(claims: &Claims, now: u64, limits: &Limits) -> Option<Grant> {
    let patterns = |paths: &[String]| -> Option<Patterns> {
        paths
            .iter()
            .map(|p| p.trim_matches('/').parse().ok())
            .collect::<Option<Patterns>>()
    };
    let mut grant = Grant::new(patterns(&claims.pubs)?, patterns(&claims.subs)?);
    grant.root = Some(claims.root_path());
    grant.expires = Some(
        UNIX_EPOCH
            + Duration::from_secs(now.saturating_add(limits.session_secs(claims.session_secs()))),
    );
    Some(grant)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../wavix-proto/fixtures/tokens.json");

    struct Fx {
        auth: TokenAuth,
        now: u64,
        minted: String,
        by_name: HashMap<String, String>,
    }

    fn fx() -> Fx {
        let v: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
        let jwks = Jwks::parse(&v["jwks"].to_string()).unwrap();
        let auth = TokenAuth::with_jwks(jwks, v["audience"].as_str().unwrap());
        let by_name: HashMap<String, String> = v["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["name"].as_str().unwrap().into(),
                    c["token"].as_str().unwrap().into(),
                )
            })
            .collect();
        Fx {
            auth,
            now: v["now"].as_u64().unwrap(),
            minted: by_name["minted by wavix-server"].clone(),
            by_name,
        }
    }

    fn request(path: &str, token: Option<&str>) -> Request {
        request_on(moq_auth::Transport::Quic, path, token)
    }

    fn request_on(transport: moq_auth::Transport, path: &str, token: Option<&str>) -> Request {
        let mut r = Request::new("relay-1", transport, path);
        r.query = token.map(|t| format!("a=1&jwt={t}"));
        r
    }

    const ROOT: &str = "/wavix/pilot/room-1";

    #[test]
    fn a_token_minted_by_wavix_server_is_admitted_with_its_scope() {
        let f = fx();
        let grant = f
            .auth
            .decide(&request(ROOT, Some(&f.minted)), f.now)
            .unwrap();
        assert_eq!(grant.root.as_deref(), Some("wavix/pilot/room-1"));
        assert!(grant.publish.matches("u-42"));
        assert!(grant.subscribe.matches("agent/audio"));
        assert!(grant.expires.is_some());
    }

    #[test]
    fn paths_outside_pubs_and_subs_are_outside_the_grant() {
        let f = fx();
        let grant = f
            .auth
            .decide(&request(ROOT, Some(&f.minted)), f.now)
            .unwrap();
        // The relay scopes the session with exactly these patterns.
        let token = moq_relay::auth::Token::new("wavix/pilot/room-1", &grant);
        assert!(token.publish.matches("u-42"));
        assert!(!token.publish.matches("u-43"));
        assert!(!token.publish.matches("agent/audio"));
        assert!(!token.subscribe.matches("u-42"));
        assert!(!token.subscribe.matches("agent/audio/x"));
        assert!(token.subscribe.matches("agent/events"));
    }

    #[test]
    fn a_wrong_room_or_path_is_refused() {
        let f = fx();
        for path in [
            "/wavix/pilot/room-2",
            "/wavix/other/room-1",
            "/",
            "/wavix/pilot/room-1/u-42",
        ] {
            assert_eq!(
                f.auth.decide(&request(path, Some(&f.minted)), f.now),
                Err("wrong-room"),
                "{path}"
            );
        }
    }

    #[test]
    fn a_second_use_of_a_token_is_refused() {
        let f = fx();
        assert!(
            f.auth
                .decide(&request(ROOT, Some(&f.minted)), f.now)
                .is_ok()
        );
        assert_eq!(
            f.auth.decide(&request(ROOT, Some(&f.minted)), f.now + 1),
            Err("replayed")
        );
    }

    /// The race of issue #3: the client dials the WebSocket 1.5 s in, WebTransport
    /// is admitted after that. With one token the late session would burn the
    /// jti; with one token per transport both are admitted.
    #[test]
    fn a_webtransport_admitted_late_does_not_refuse_the_websocket_pair() {
        use moq_auth::Transport::{Quic, WebSocket};
        let f = fx();
        let (wt, ws) = (
            &f.by_name["pair: webtransport"],
            &f.by_name["pair: websocket"],
        );
        let websocket = f
            .auth
            .decide(&request_on(WebSocket, ROOT, Some(ws)), f.now + 2)
            .unwrap();
        let webtransport = f
            .auth
            .decide(&request_on(Quic, ROOT, Some(wt)), f.now + 3)
            .unwrap();
        // The same grant on both transports.
        assert_eq!(websocket.root, webtransport.root);
        assert_eq!(
            websocket.publish.matches("u-42"),
            webtransport.publish.matches("u-42")
        );
        assert_eq!(
            websocket.subscribe.matches("agent/audio"),
            webtransport.subscribe.matches("agent/audio")
        );
    }

    #[test]
    fn one_token_dialed_on_both_transports_is_refused_the_second_time() {
        use moq_auth::Transport::{Quic, WebSocket};
        let f = fx();
        assert!(
            f.auth
                .decide(&request_on(WebSocket, ROOT, Some(&f.minted)), f.now + 2)
                .is_ok()
        );
        assert_eq!(
            f.auth
                .decide(&request_on(Quic, ROOT, Some(&f.minted)), f.now + 3),
            Err("replayed")
        );
    }

    #[test]
    fn a_refused_token_does_not_burn_its_jti() {
        let f = fx();
        assert_eq!(
            f.auth.decide(&request("/nope", Some(&f.minted)), f.now),
            Err("wrong-room")
        );
        assert!(
            f.auth
                .decide(&request(ROOT, Some(&f.minted)), f.now)
                .is_ok()
        );
    }

    #[test]
    fn the_replay_set_forgets_a_token_once_it_cannot_be_used() {
        let mut set = ReplaySet::default();
        assert!(set.insert("j", 100, 50));
        assert!(!set.insert("j", 100, 99));
        assert!(set.insert("j", 200, 101));
    }

    #[test]
    fn no_token_and_bad_tokens_are_refused_with_their_reason() {
        let f = fx();
        assert_eq!(f.auth.decide(&request(ROOT, None), f.now), Err("no-token"));
        assert_eq!(
            f.auth.decide(&request(ROOT, Some("")), f.now),
            Err("no-token")
        );
        for (name, reason) in [
            ("expired 61 s ago", "expired"),
            ("wrong audience", "wrong-audience"),
            ("unknown kid", "unknown-kid"),
            ("lifetime of 61 s", "lifetime-too-long"),
            ("signed by another key", "bad-signature"),
            ("tampered payload", "bad-signature"),
        ] {
            let token = &f.by_name[name];
            assert_eq!(
                f.auth.decide(&request(ROOT, Some(token)), f.now),
                Err(reason),
                "{name}"
            );
        }
    }

    #[test]
    fn a_token_in_the_setup_message_counts_like_one_in_the_query() {
        let f = fx();
        let mut r = request(ROOT, None);
        r.token = Some(moq_auth::Token {
            kind: moq_auth::Token::OUT_OF_BAND,
            value: f.minted.clone().into_bytes(),
        });
        assert!(f.auth.decide(&r, f.now).is_ok());
    }

    #[test]
    fn the_key_file_reloads_on_change_and_keeps_old_keys_on_a_bad_file() {
        let dir = std::env::temp_dir().join(format!("wavix-jwks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("jwks.json");
        let v: serde_json::Value = serde_json::from_str(FIXTURE).unwrap();
        let good = v["jwks"].to_string();
        std::fs::write(&file, &good).unwrap();
        let store = KeyStore::load(file.clone()).unwrap();
        assert!(store.current().get("fixture-1").is_some());
        assert!(!store.reload_if_changed());

        std::fs::write(&file, "not json at all, longer than before").unwrap();
        store.reload_if_changed();
        assert!(store.current().get("fixture-1").is_some(), "old keys kept");

        let renamed = good.replace("fixture-1", "fixture-2");
        std::fs::write(&file, renamed).unwrap();
        assert!(store.reload_if_changed());
        assert!(store.current().get("fixture-2").is_some());
        assert!(
            store.current().get("fixture-1").is_none(),
            "revoked by removal"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
