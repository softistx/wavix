//! The relay's limits, end to end: a real relay, real QUIC sessions.

mod common;

use std::time::Duration;

use common::*;
use wavix_relay::limits::Limits;

fn base() -> Limits {
    Limits {
        max_kbps: 0,
        max_sessions_per_sub: 0,
        max_session_secs: 0,
        connections_per_minute: 0,
        max_sessions: 16,
    }
}

#[tokio::test]
async fn a_session_over_the_per_sub_cap_is_refused_and_counted() {
    let h = start(Limits {
        max_sessions_per_sub: 1,
        ..base()
    })
    .await;
    let (first, _b, _t) = publisher(&h.url(&h.token("u-1", None)), "u-1")
        .await
        .unwrap();
    // The second session of the same `sub` is refused (it may establish, then closes).
    let second = publisher(&h.url(&h.token("u-1", None)), "u-1").await;
    if let Ok((session, ..)) = second {
        assert!(
            ends_within(&session, Duration::from_secs(3)).await,
            "second session stayed open"
        );
    }
    assert_eq!(h.metrics.limit_refused.get("too-many-sessions"), 1);
    // Another `sub` is not affected, and the first session still lives.
    let other = publisher(&h.url(&h.token("u-2", None)), "u-2").await;
    assert!(other.is_ok());
    assert!(!ends_within(&first, Duration::from_millis(300)).await);
    // Once the first leaves, its place is free again.
    drop(first);
    let again = eventually(Duration::from_secs(5), async || {
        let r = publisher(&h.url(&h.token("u-1", None)), "u-1").await.ok()?;
        (!ends_within(&r.0, Duration::from_millis(500)).await).then_some(r)
    })
    .await;
    assert!(again.is_some(), "the place was not given back");
}

#[tokio::test]
async fn a_session_is_closed_when_its_time_is_up() {
    let h = start(Limits {
        max_session_secs: 2,
        ..base()
    })
    .await;
    let (session, _b, _t) = publisher(&h.url(&h.token("u-1", None)), "u-1")
        .await
        .unwrap();
    assert!(
        !ends_within(&session, Duration::from_millis(500)).await,
        "closed too early"
    );
    assert!(
        ends_within(&session, Duration::from_secs(6)).await,
        "never closed"
    );
    let ended = eventually(Duration::from_secs(3), async || {
        (h.metrics.ended.get("duration") == 1).then_some(())
    })
    .await;
    assert!(ended.is_some(), "no duration end counted");
}

#[tokio::test]
async fn a_token_can_shorten_the_session_below_the_operator_limit() {
    let h = start(Limits {
        max_session_secs: 3600,
        ..base()
    })
    .await;
    let token = h.token("u-1", Some(serde_json::json!({ "maxSeconds": 2 })));
    let (session, _b, _t) = publisher(&h.url(&token), "u-1").await.unwrap();
    assert!(ends_within(&session, Duration::from_secs(6)).await);
}

#[tokio::test]
async fn a_publisher_over_its_bitrate_cap_is_dropped_and_a_quiet_one_is_not() {
    // 32 kbit/s = 4 000 bytes a second.
    let h = start(Limits {
        max_kbps: 32,
        ..base()
    })
    .await;
    let (loud, _lb, loud_track) = publisher(&h.url(&h.token("u-loud", None)), "u-loud")
        .await
        .unwrap();
    let (quiet, _qb, quiet_track) = publisher(&h.url(&h.token("u-quiet", None)), "u-quiet")
        .await
        .unwrap();
    let (_listener, _r1) = subscriber(&h.url(&h.token("u-ear", None)), "u-loud").await;
    let (_listener2, _r2) = subscriber(&h.url(&h.token("u-ear2", None)), "u-quiet").await;
    let frame_loud = vec![7u8; 2_000]; // 10 frames a second: 160 kbit/s
    let frame_quiet = vec![1u8; 100]; // 10 a second: 8 kbit/s
    let pump = tokio::spawn(async move {
        let (mut loud_track, mut quiet_track) = (loud_track, quiet_track);
        for _ in 0..200 {
            for (track, frame) in [
                (&mut loud_track, &frame_loud),
                (&mut quiet_track, &frame_quiet),
            ] {
                if let Ok(mut group) = track.append_group() {
                    let _ = group.write_frame(moq_net::Timestamp::ZERO, frame.as_slice());
                    let _ = group.finish();
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    assert!(
        ends_within(&loud, Duration::from_secs(15)).await,
        "the loud publisher was not dropped"
    );
    assert!(
        !ends_within(&quiet, Duration::from_millis(500)).await,
        "the quiet publisher was dropped"
    );
    assert_eq!(h.metrics.ended.get("bitrate"), 1);
    pump.abort();
}

#[tokio::test]
async fn a_source_address_over_its_rate_is_refused() {
    let h = start(Limits {
        connections_per_minute: 2,
        ..base()
    })
    .await;
    let mut kept = Vec::new();
    for i in 0..2 {
        kept.push(
            publisher(&h.url(&h.token(&format!("u-{i}"), None)), &format!("u-{i}"))
                .await
                .unwrap(),
        );
    }
    if let Ok((s, ..)) = publisher(&h.url(&h.token("u-9", None)), "u-9").await {
        assert!(ends_within(&s, Duration::from_secs(3)).await);
    }
    assert_eq!(h.metrics.limit_refused.get("rate-limited"), 1);
}

#[tokio::test]
async fn metrics_and_health_are_served_on_the_ops_port() {
    let h = start(base()).await;
    let _p = publisher(&h.url(&h.token("u-1", None)), "u-1")
        .await
        .unwrap();
    let _bad = publisher(&h.url("not-a-token"), "u-1").await;
    wavix_relay::health::check(h.ops).await.unwrap();
    let text = h.get(h.ops, "/metrics").await;
    for name in [
        "wavix_relay_sessions{transport=\"webtransport\"} 1",
        "wavix_relay_auth_refused_total{reason=\"malformed\"} 1",
        "# TYPE wavix_relay_bytes_total counter",
        "wavix_relay_objects_dropped_total",
        "wavix_relay_limit_refused_total{reason=\"relay-full\"} 0",
        "wavix_relay_sessions_ended_total{reason=\"duration\"} 0",
    ] {
        assert!(text.contains(name), "missing {name}\n{text}");
    }
}
