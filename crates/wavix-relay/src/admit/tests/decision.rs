use std::time::Instant;

use moq_auth::{Request, Transport};
use wavix_proto::testkit::NOW;

use super::super::Refusal;
use super::{Fx, ROOM, open, request};
use crate::limits::Limits;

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
