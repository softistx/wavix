//! Admission: a token decides what a session may do (see `auth`), and the
//! operating limits decide whether it may exist at all, and for how long and
//! at what rate it keeps going.
//!
//! The order is cheap first: the source address, the token, the sessions of
//! its `sub`, then a stats slot. A session that is admitted gets a lease the
//! relay drives; this module keeps the producing side to end it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use moq_auth::lease::{self, Reason};
use moq_auth::{Request, Transport};
use moq_net::stats::{Registry, Role};
use moq_relay::auth::{Admission, Admissions, Error as AdmitError};
use tokio::sync::oneshot;

use crate::auth::{TokenAuth, Who, unix_now};
use crate::events::{Emitter, EndReason, EventTarget, end_reason};
use crate::limits::{AddrLimiter, Cidr, Limits, Meter, Slot, Slots, SubCounter, SubGuard};
use crate::metrics::{Metrics, transport_label};

/// How often the bitrate of every live session is looked at.
const SAMPLE_EVERY: Duration = Duration::from_secs(1);

/// Why a session was not admitted: the metric it counts under.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The token is missing or invalid.
    Auth(&'static str),
    /// The token is fine; a limit says no.
    Limit(&'static str),
}

impl Refusal {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Auth(r) | Self::Limit(r) => r,
        }
    }
}

/// A session that passed every check, before the relay has the lease.
struct Admitted {
    consumer: lease::Consumer,
    producer: lease::Producer,
    held: Held,
    transport: &'static str,
    cap_kbps: Option<u32>,
    events: Option<EventTarget>,
    who: Who,
}

/// What a live session holds until it ends.
struct Held {
    _sub: SubGuard,
    slot: Slot,
}

/// A session the bitrate monitor watches.
struct Watched {
    meter: Meter,
    kill: Option<oneshot::Sender<()>>,
}

/// A live session the application can ask to close.
struct Closable {
    who: Who,
    close: oneshot::Sender<()>,
}

/// Every limit and counter an admission uses.
pub struct Admitter {
    auth: Arc<TokenAuth>,
    limits: Limits,
    subs: SubCounter,
    addrs: AddrLimiter,
    /// Proxies that terminate the WebSocket fallback: their peer address is
    /// theirs, not the client's.
    trusted_proxies: Vec<Cidr>,
    slots: Slots,
    metrics: Arc<Metrics>,
    stats: Registry,
    watched: Mutex<HashMap<String, Watched>>,
    /// Every live session, by tier, for [`Self::close_participant`].
    live: Mutex<HashMap<String, Closable>>,
    /// Posts session open and close to the application; unset posts nothing.
    events: OnceLock<Arc<Emitter>>,
}

impl Admitter {
    pub fn new(
        auth: Arc<TokenAuth>,
        limits: Limits,
        metrics: Arc<Metrics>,
        stats: Registry,
    ) -> Arc<Self> {
        Self::behind(auth, limits, Vec::new(), metrics, stats)
    }

    /// Like [`Self::new`], with the proxies whose WebSocket sessions skip the
    /// per-address rate (the relay only sees the proxy's address, so the
    /// bucket would be one shared by every client behind it).
    pub fn behind(
        auth: Arc<TokenAuth>,
        limits: Limits,
        trusted_proxies: Vec<Cidr>,
        metrics: Arc<Metrics>,
        stats: Registry,
    ) -> Arc<Self> {
        Arc::new(Self {
            auth,
            limits,
            subs: SubCounter::default(),
            addrs: AddrLimiter::new(limits.connections_per_minute),
            trusted_proxies,
            slots: Slots::new(limits.max_sessions),
            metrics,
            stats,
            watched: Mutex::default(),
            live: Mutex::default(),
            events: OnceLock::new(),
        })
    }

    /// Turns on session events: every admitted session of an application with
    /// an `events_url` is posted when it opens and when it closes.
    pub fn send_events(&self, emitter: Arc<Emitter>) {
        let _ = self.events.set(emitter);
    }

    /// Every check, in order, at unix time `now_unix` and instant `now`.
    fn check(&self, request: &Request, now_unix: u64, now: Instant) -> Result<Admitted, Refusal> {
        if let Some(ip) = request.remote.map(|a| a.ip())
            && !self.is_trusted_proxy(request.transport, ip)
            && !self.addrs.allow(ip, now)
        {
            return Err(Refusal::Limit("rate-limited"));
        }
        let decision = self
            .auth
            .decide_full(request, now_unix)
            .map_err(Refusal::Auth)?;
        let sub = self
            .subs
            .acquire(&decision.sub, self.limits.max_sessions_per_sub)
            .ok_or(Refusal::Limit("too-many-sessions"))?;
        let slot = self.slots.take().ok_or(Refusal::Limit("relay-full"))?;
        // Every limit said yes: only now is the token burnt, so a refusal
        // above leaves it usable for a retry.
        self.auth
            .record(&decision, now_unix)
            .map_err(Refusal::Auth)?;
        let mut grant = decision.grant;
        grant.tier = Some(slot.tier());
        let (producer, consumer) = lease::Producer::new(grant);
        Ok(Admitted {
            consumer,
            producer,
            held: Held { _sub: sub, slot },
            transport: transport_label(request.transport),
            cap_kbps: self.limits.kbps_cap(decision.token_kbps),
            events: decision.events,
            who: decision.who,
        })
    }

    /// A WebSocket (or plain TCP) session whose peer is a configured proxy:
    /// its address says nothing about the client.
    fn is_trusted_proxy(&self, transport: Transport, ip: std::net::IpAddr) -> bool {
        matches!(transport, Transport::WebSocket | Transport::Tcp)
            && self.trusted_proxies.iter().any(|p| p.contains(ip))
    }

    /// Answers every admission until the relay is gone.
    pub async fn serve(self: Arc<Self>, mut admissions: Admissions) {
        tokio::spawn(self.clone().monitor());
        while let Some(admission) = admissions.next().await {
            self.decide(admission);
        }
    }

    fn decide(self: &Arc<Self>, admission: Admission) {
        let path = admission.request.path.clone();
        match self.check(&admission.request, unix_now(), Instant::now()) {
            Ok(admitted) => {
                let consumer = self.start(admitted);
                admission.grant(consumer);
            }
            Err(refusal) => {
                match refusal {
                    Refusal::Auth(r) => self.metrics.auth_refused.count(r),
                    Refusal::Limit(r) => self.metrics.limit_refused.count(r),
                }
                eprintln!(
                    "wavix-relay: refused a session ({}) on path {path:?}",
                    refusal.reason()
                );
                admission.refuse(AdmitError::Refused);
            }
        }
    }

    /// Registers the session and spawns the task that ends it; returns the
    /// consumer the relay holds.
    fn start(self: &Arc<Self>, admitted: Admitted) -> lease::Consumer {
        let Admitted {
            consumer,
            producer,
            held,
            transport,
            cap_kbps,
            events,
            who,
        } = admitted;
        let tier = held.slot.tier();
        let (kill, killed) = oneshot::channel();
        if let Some(cap) = cap_kbps {
            self.watched.lock().expect("watched lock").insert(
                tier.clone(),
                Watched {
                    meter: Meter::new(cap),
                    kill: Some(kill),
                },
            );
        }
        let (close, closed_by_app) = oneshot::channel();
        self.live
            .lock()
            .expect("live lock")
            .insert(tier.clone(), Closable { who, close });
        self.metrics.session_started(transport);
        let report = self.events.get().cloned().zip(events);
        if let Some((emitter, target)) = &report {
            emitter.emit(target, &target.opened());
        }
        let me = self.clone();
        tokio::spawn(async move {
            let (why, ended) = tokio::select! {
                (reason, _) = producer.closed() => (end_label(&reason), end_reason(&reason)),
                Ok(()) = killed => {
                    producer.revoke(Reason::Session("bitrate".into()));
                    ("bitrate", EndReason::Closed)
                }
                Ok(()) = closed_by_app => {
                    producer.revoke(Reason::Session("admin".into()));
                    ("admin", EndReason::Closed)
                }
            };
            if let Some((emitter, target)) = &report {
                emitter.emit(target, &target.closed(ended));
            }
            me.watched.lock().expect("watched lock").remove(&tier);
            me.live.lock().expect("live lock").remove(&tier);
            me.metrics.ended.count(why);
            me.metrics.session_ended(transport);
            // The sub's place and the slot go back only now.
            drop(held);
        });
        consumer
    }

    /// Ends every live session of `who`; returns how many it asked to end.
    /// Each emits `session.closed` with reason `CLOSED` as it ends.
    pub fn close_participant(&self, who: &Who) -> usize {
        let mut live = self.live.lock().expect("live lock");
        let tiers: Vec<String> = live
            .iter()
            .filter(|(_, s)| s.who == *who)
            .map(|(tier, _)| tier.clone())
            .collect();
        tiers
            .into_iter()
            .filter_map(|tier| live.remove(&tier))
            .map(|s| s.close.send(()).is_ok())
            .filter(|sent| *sent)
            .count()
    }

    /// The admin endpoint's decision: verifies the application's token, then
    /// closes the sessions it names. `Ok` is the number of sessions closed
    /// (0 when there are none); `Err` is the refusal label.
    pub fn admin_close(&self, token: &str, now_unix: u64) -> Result<usize, &'static str> {
        match self.auth.decide_admin(token, now_unix) {
            Ok(claims) => {
                self.metrics.admin.count("closed");
                let who = Who {
                    iss: claims.iss,
                    room: claims.room,
                    sub: claims.sub,
                };
                let closed = self.close_participant(&who);
                eprintln!(
                    "wavix-relay: closed {closed} session(s) of {:?} in room {:?} at the application's request",
                    who.sub, who.room
                );
                Ok(closed)
            }
            Err(reason) => {
                self.metrics.admin.count(reason);
                eprintln!("wavix-relay: refused an admin request ({reason})");
                Err(reason)
            }
        }
    }

    /// Samples the bytes each watched session published and ends the ones
    /// that kept above their cap for a whole window.
    async fn monitor(self: Arc<Self>) {
        let mut tick = tokio::time::interval(SAMPLE_EVERY);
        loop {
            tick.tick().await;
            if self.watched.lock().expect("watched lock").is_empty() {
                continue;
            }
            let ingress = ingress_by_tier(&self.stats);
            self.judge(&ingress, Instant::now());
        }
    }

    /// One pass over the watched sessions with their cumulative ingress bytes.
    fn judge(&self, ingress: &HashMap<String, u64>, now: Instant) {
        let mut watched = self.watched.lock().expect("watched lock");
        for (tier, w) in watched.iter_mut() {
            let total = ingress.get(tier).copied().unwrap_or(0);
            if w.meter.exceeded(now, total)
                && let Some(kill) = w.kill.take()
            {
                eprintln!("wavix-relay: dropping a session over its bitrate cap ({tier})");
                let _ = kill.send(());
            }
        }
    }

    /// The traffic totals for `/metrics`.
    pub fn traffic(&self) -> crate::metrics::Traffic {
        crate::metrics::Traffic::from_snapshot(&self.stats.snapshot())
    }

    pub fn metrics(&self) -> &Arc<Metrics> {
        &self.metrics
    }
}

/// Cumulative payload bytes each tier received from its session.
fn ingress_by_tier(stats: &Registry) -> HashMap<String, u64> {
    let mut by_tier = HashMap::new();
    for (tier, role, traffic) in stats.snapshot().traffic() {
        if role == Role::Subscriber {
            by_tier.insert(tier.as_str().to_string(), traffic.bytes);
        }
    }
    by_tier
}

/// The metric label for why a lease ended.
fn end_label(reason: &Reason) -> &'static str {
    match reason {
        Reason::Expired => "duration",
        Reason::Dropped => "closed",
        Reason::Refused | Reason::Invalid => "other",
        Reason::Session(s) if s == "bitrate" => "bitrate",
        Reason::Session(s) if s == "shutdown" => "shutdown",
        Reason::Session(s) if s == "admin" => "admin",
        _ => "closed",
    }
}

/// Transport of a request, for tests that build one by hand.
#[cfg(test)]
mod tests {
    use super::*;
    use moq_auth::Transport;
    use wavix_proto::Jwks;
    use wavix_proto::testkit::{AUD, Key, NOW};

    const ROOM: &str = "/wavix/pilot/r-1";

    struct Fx {
        key: Key,
    }

    impl Fx {
        fn new() -> Self {
            Self {
                key: Key::generate(),
            }
        }

        fn jwks(&self) -> Jwks {
            self.key.jwks("k1", "pilot")
        }

        /// A fresh token (its own `jti`) of participant `sub`.
        fn token(&self, sub: &str, jti: &str) -> String {
            self.key.sign(
                "k1",
                &serde_json::json!({
                    "iss": "pilot", "sub": sub, "aud": AUD, "iat": NOW, "exp": NOW + 60,
                    "jti": jti, "room": "r-1", "pubs": [sub], "subs": ["agent/*"]
                }),
            )
        }

        /// A fresh token of `sub` for `room`.
        fn token_in(&self, room: &str, sub: &str, jti: &str) -> String {
            self.key.sign(
                "k1",
                &serde_json::json!({
                    "iss": "pilot", "sub": sub, "aud": AUD, "iat": NOW, "exp": NOW + 60,
                    "jti": jti, "room": room, "pubs": [sub], "subs": ["agent"]
                }),
            )
        }

        fn admitter(&self, limits: Limits) -> Arc<Admitter> {
            self.admitter_behind(limits, Vec::new())
        }

        fn admitter_behind(&self, limits: Limits, proxies: Vec<Cidr>) -> Arc<Admitter> {
            let auth = TokenAuth::with_jwks(self.jwks(), AUD).limited(limits);
            Admitter::behind(
                Arc::new(auth),
                limits,
                proxies,
                Arc::new(Metrics::default()),
                Registry::default(),
            )
        }
    }

    fn request(token: &str) -> Request {
        let mut r = Request::new("relay-1", Transport::Quic, ROOM);
        r.query = Some(format!("a=1&jwt={token}"));
        r
    }

    fn open() -> Limits {
        Limits {
            connections_per_minute: 0,
            ..Limits::default()
        }
    }

    /// A stub application that keeps the bodies of the events posted to it.
    async fn stub_application() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
        use axum::extract::State;
        let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
        async fn hook(State(seen): State<Arc<Mutex<Vec<serde_json::Value>>>>, body: String) {
            seen.lock()
                .unwrap()
                .push(serde_json::from_str(&body).unwrap());
        }
        let app = axum::Router::new()
            .route("/hook", axum::routing::post(hook))
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}/hook"), seen)
    }

    fn admin(fx: &Fx, room: &str, sub: &str, jti: &str) -> String {
        fx.key.sign_admin(
            "k1",
            &serde_json::json!({
                "iss": "pilot", "aud": AUD, "iat": NOW, "exp": NOW + 60,
                "jti": jti, "room": room, "sub": sub
            }),
        )
    }

    #[tokio::test]
    async fn closing_a_participant_ends_its_sessions_and_posts_closed() {
        use aws_lc_rs::encoding::AsBigEndian;
        use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
        let fx = Fx::new();
        let (url, seen) = stub_application().await;
        let jwks = Jwks::parse(&fx.key.jwks_json_with_events("k1", "pilot", &url)).unwrap();
        let limits = open();
        let a = Admitter::behind(
            Arc::new(TokenAuth::with_jwks(jwks, AUD).limited(limits)),
            limits,
            Vec::new(),
            Arc::new(Metrics::default()),
            Registry::default(),
        );
        let pair = Ed25519KeyPair::generate().unwrap();
        let seed = pair.seed().unwrap();
        let signer = crate::events::Signer::from_parts(
            seed.as_be_bytes().unwrap().as_ref(),
            pair.public_key().as_ref(),
            "relay-1",
        )
        .unwrap();
        a.send_events(Emitter::start(signer, Default::default(), a.metrics().clone()).unwrap());
        let now = Instant::now();
        let mut leases = Vec::new();
        for (sub, jti) in [("u-1", "j-1"), ("u-1", "j-2"), ("u-2", "j-3")] {
            let admitted = a
                .check(&request(&fx.token(sub, jti)), NOW, now)
                .unwrap_or_else(|r| panic!("{r:?}"));
            leases.push((sub, a.start(admitted)));
        }

        // Another room's `u-1` is not touched.
        assert_eq!(a.admin_close(&admin(&fx, "r-9", "u-1", "a-0"), NOW), Ok(0));
        // A bad token closes nothing and says why.
        assert_eq!(a.admin_close("x.y.z", NOW), Err("malformed"));
        assert_eq!(a.admin_close("", NOW), Err("no-token"));

        let token = admin(&fx, "r-1", "u-1", "a-1");
        assert_eq!(a.admin_close(&token, NOW), Ok(2));
        // The same token again is a replay, not a second close.
        assert_eq!(a.admin_close(&token, NOW), Err("replayed"));
        // Nothing is left to close, and that is a success.
        assert_eq!(a.admin_close(&admin(&fx, "r-1", "u-1", "a-2"), NOW), Ok(0));

        for (sub, lease) in &leases {
            let ended = tokio::time::timeout(Duration::from_millis(300), lease.closed()).await;
            assert_eq!(ended.is_ok(), *sub == "u-1", "{sub}");
        }
        assert_eq!(a.metrics().ended.get("admin"), 2);

        // Two opened for each of u-1's sessions and u-2's, two closed with CLOSED.
        for _ in 0..400 {
            if seen.lock().unwrap().len() >= 5 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let events = seen.lock().unwrap().clone();
        let closed: Vec<_> = events
            .iter()
            .filter(|e| e["type"] == "session.closed")
            .collect();
        assert_eq!(closed.len(), 2, "{events:?}");
        for e in closed {
            assert_eq!(
                (e["participant"].as_str(), e["reason"].as_str()),
                (Some("u-1"), Some("CLOSED"))
            );
        }
    }

    #[test]
    fn a_source_address_over_its_rate_is_refused() {
        let fx = Fx::new();
        let a = fx.admitter(Limits {
            connections_per_minute: 1,
            ..Limits::default()
        });
        let mut one = request(&fx.token("u-1", "j-1"));
        one.remote = Some("192.0.2.9:5000".parse().unwrap());
        let mut two = request(&fx.token("u-2", "j-2"));
        two.remote = one.remote;
        let t0 = Instant::now();
        assert!(a.check(&one, NOW, t0).is_ok());
        assert_eq!(
            a.check(&two, NOW, t0).err(),
            Some(Refusal::Limit("rate-limited"))
        );
        let mut elsewhere = request(&fx.token("u-3", "j-3"));
        elsewhere.remote = Some("192.0.2.10:5000".parse().unwrap());
        assert!(a.check(&elsewhere, NOW, t0).is_ok());
    }

    /// A WebSocket session as the relay sees it behind a TLS proxy: the peer
    /// is always the proxy.
    fn via_proxy(token: &str, proxy: &str) -> Request {
        let mut r = Request::new("relay-1", Transport::WebSocket, ROOM);
        r.query = Some(format!("jwt={token}"));
        r.remote = Some(proxy.parse().unwrap());
        r
    }

    #[test]
    fn clients_behind_the_host_proxy_do_not_share_one_address_bucket() {
        let fx = Fx::new();
        let limits = Limits {
            connections_per_minute: 1,
            ..Limits::default()
        };
        let t0 = Instant::now();

        // Without a trusted proxy the second client is cut by the first's rate.
        let plain = fx.admitter(limits);
        assert!(
            plain
                .check(
                    &via_proxy(&fx.token("u-1", "j-1"), "172.18.0.1:40000"),
                    NOW,
                    t0
                )
                .is_ok()
        );
        assert_eq!(
            plain
                .check(
                    &via_proxy(&fx.token("u-2", "j-2"), "172.18.0.1:40001"),
                    NOW,
                    t0
                )
                .err(),
            Some(Refusal::Limit("rate-limited"))
        );

        // With the proxy configured, its clients are not limited by its address.
        let trusted = fx.admitter_behind(limits, vec!["172.18.0.0/16".parse().unwrap()]);
        for n in 0..5 {
            let token = fx.token(&format!("u-{n}"), &format!("k-{n}"));
            assert!(
                trusted
                    .check(&via_proxy(&token, "172.18.0.1:40000"), NOW, t0)
                    .is_ok(),
                "client {n}"
            );
        }

        // A direct WebSocket client (not a proxy) and a QUIC session from a
        // proxy-looking address are still limited.
        let direct = via_proxy(&fx.token("u-8", "m-1"), "203.0.113.5:1");
        assert!(trusted.check(&direct, NOW, t0).is_ok());
        let again = via_proxy(&fx.token("u-8", "m-2"), "203.0.113.5:2");
        assert_eq!(
            trusted.check(&again, NOW, t0).err(),
            Some(Refusal::Limit("rate-limited"))
        );
        let mut quic = request(&fx.token("u-9", "m-3"));
        quic.remote = Some("172.18.0.1:5000".parse().unwrap());
        assert!(trusted.check(&quic, NOW, t0).is_ok());
        let mut quic_again = request(&fx.token("u-9", "m-4"));
        quic_again.remote = quic.remote;
        assert_eq!(
            trusted.check(&quic_again, NOW, t0).err(),
            Some(Refusal::Limit("rate-limited"))
        );
    }

    #[test]
    fn a_limit_refusal_leaves_the_token_usable_for_a_retry() {
        let fx = Fx::new();
        let a = fx.admitter(Limits {
            max_sessions_per_sub: 1,
            ..open()
        });
        let now = Instant::now();
        let first = a
            .check(&request(&fx.token("u-1", "j-1")), NOW, now)
            .unwrap_or_else(|_| panic!("admitted"));
        let retry = fx.token("u-1", "j-2");
        assert_eq!(
            a.check(&request(&retry), NOW, now).err(),
            Some(Refusal::Limit("too-many-sessions"))
        );
        drop(first);
        // The same token, once the place is free: admitted, not `replayed`.
        let second = a
            .check(&request(&retry), NOW + 1, now)
            .unwrap_or_else(|r| panic!("refused: {r:?}"));
        // And now it is burnt.
        assert_eq!(
            a.check(&request(&retry), NOW + 2, now).err(),
            Some(Refusal::Auth("replayed"))
        );
        drop(second);
    }

    #[test]
    fn the_agent_of_every_room_is_not_counted_against_one_cap() {
        let fx = Fx::new();
        let a = fx.admitter(Limits {
            max_sessions_per_sub: 1,
            ..open()
        });
        let now = Instant::now();
        let mut held = Vec::new();
        for room in 0..6 {
            let token = fx.token_in(&format!("r-{room}"), "agent", &format!("j-{room}"));
            let mut r = Request::new("relay-1", Transport::Quic, format!("/wavix/pilot/r-{room}"));
            r.query = Some(format!("jwt={token}"));
            held.push(
                a.check(&r, NOW, now)
                    .unwrap_or_else(|e| panic!("room {room}: {e:?}")),
            );
        }
        // A second agent session in the same room is still one too many.
        let token = fx.token_in("r-0", "agent", "j-dup");
        let mut r = Request::new("relay-1", Transport::Quic, "/wavix/pilot/r-0");
        r.query = Some(format!("jwt={token}"));
        assert_eq!(
            a.check(&r, NOW, now).err(),
            Some(Refusal::Limit("too-many-sessions"))
        );
    }

    #[test]
    fn the_sessions_of_one_sub_are_capped_and_freed_when_they_end() {
        let fx = Fx::new();
        let a = fx.admitter(Limits {
            max_sessions_per_sub: 1,
            ..open()
        });
        let now = Instant::now();
        let first = a
            .check(&request(&fx.token("u-1", "j-1")), NOW, now)
            .unwrap_or_else(|_| panic!("admitted"));
        assert_eq!(
            a.check(&request(&fx.token("u-1", "j-2")), NOW, now).err(),
            Some(Refusal::Limit("too-many-sessions"))
        );
        // Another participant is not held back by the first.
        assert!(a.check(&request(&fx.token("u-2", "j-3")), NOW, now).is_ok());
        drop(first);
        assert!(a.check(&request(&fx.token("u-1", "j-4")), NOW, now).is_ok());
    }

    #[test]
    fn the_operator_shortens_the_session_and_each_one_gets_its_own_slot() {
        let fx = Fx::new();
        let a = fx.admitter(Limits {
            max_session_secs: 30,
            ..open()
        });
        let now = Instant::now();
        let first = a
            .check(&request(&fx.token("u-1", "j-1")), NOW, now)
            .unwrap_or_else(|_| panic!("admitted"));
        let second = a
            .check(&request(&fx.token("u-2", "j-2")), NOW, now)
            .unwrap_or_else(|_| panic!("admitted"));
        let grant = first.consumer.grant();
        let secs = grant
            .expires
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(secs, NOW + 30);
        assert_ne!(grant.tier, second.consumer.grant().tier);
        assert_eq!(first.cap_kbps, Some(256));
    }

    #[test]
    fn a_full_relay_refuses_with_its_own_reason() {
        let fx = Fx::new();
        let a = fx.admitter(Limits {
            max_sessions: 1,
            max_sessions_per_sub: 0,
            ..open()
        });
        let now = Instant::now();
        let _first = a
            .check(&request(&fx.token("u-1", "j-1")), NOW, now)
            .unwrap_or_else(|_| panic!("admitted"));
        assert_eq!(
            a.check(&request(&fx.token("u-1", "j-2")), NOW, now).err(),
            Some(Refusal::Limit("relay-full"))
        );
    }

    #[test]
    fn a_bad_token_is_an_auth_refusal_not_a_limit() {
        let fx = Fx::new();
        let a = fx.admitter(open());
        assert_eq!(
            a.check(&request("nope"), NOW, Instant::now()).err(),
            Some(Refusal::Auth("malformed"))
        );
    }

    #[test]
    fn the_monitor_ends_only_the_session_over_its_cap() {
        let fx = Fx::new();
        let a = fx.admitter(Limits {
            max_kbps: 64,
            ..open()
        });
        let t0 = Instant::now();
        let loud = a
            .check(&request(&fx.token("u-1", "j-1")), NOW, t0)
            .unwrap_or_else(|_| panic!("admitted"));
        let quiet = a
            .check(&request(&fx.token("u-2", "j-2")), NOW, t0)
            .unwrap_or_else(|_| panic!("admitted"));
        let (loud_tier, quiet_tier) = (
            loud.consumer.grant().tier.unwrap(),
            quiet.consumer.grant().tier.unwrap(),
        );
        let mut kills = Vec::new();
        for (tier, who) in [(&loud_tier, &loud), (&quiet_tier, &quiet)] {
            let (kill, killed) = oneshot::channel();
            a.watched.lock().unwrap().insert(
                tier.clone(),
                Watched {
                    meter: Meter::new(who.cap_kbps.unwrap()),
                    kill: Some(kill),
                },
            );
            kills.push(killed);
        }
        for s in 0..=6u64 {
            let ingress = HashMap::from([
                (loud_tier.clone(), 20_000 * s), // 160 kbit/s
                (quiet_tier.clone(), 4_000 * s), // 32 kbit/s
            ]);
            a.judge(&ingress, t0 + Duration::from_secs(s));
        }
        let mut kills = kills.into_iter();
        assert!(kills.next().unwrap().try_recv().is_ok(), "loud is dropped");
        assert!(kills.next().unwrap().try_recv().is_err(), "quiet is kept");
    }

    #[test]
    fn ends_are_labelled() {
        assert_eq!(end_label(&Reason::Expired), "duration");
        assert_eq!(end_label(&Reason::Dropped), "closed");
        assert_eq!(end_label(&Reason::Session("bitrate".into())), "bitrate");
        assert_eq!(end_label(&Reason::Session("anything".into())), "closed");
    }
}
