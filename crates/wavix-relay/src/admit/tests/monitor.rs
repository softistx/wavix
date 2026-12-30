use std::collections::HashMap;
use std::time::{Duration, Instant};

use moq_auth::lease::Reason;
use tokio::sync::oneshot;
use wavix_proto::testkit::NOW;

use super::super::labels::end_label;
use super::super::monitor::Watched;
use super::{Fx, open, request};
use crate::limits::{Limits, Meter};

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
