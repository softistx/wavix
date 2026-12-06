//! A renewed certificate is served without a restart.

mod common;

use std::time::Duration;

use common::*;
use wavix_relay::limits::Limits;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn fingerprint(der: &[u8]) -> String {
    hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der).as_ref())
}

#[tokio::test]
async fn a_renewed_certificate_is_served_without_a_restart() {
    let h = start(Limits::default()).await;
    let body = |r: String| r.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_string();

    let before = body(h.get(h.web, "/certificate.sha256").await);
    assert_eq!(before.len(), 64, "unexpected fingerprint {before:?}");

    // Renew in place, as certbot or an ACME client would: same paths, new pair.
    let (_, _, der) = write_cert(h.dir.path());
    let want = fingerprint(&der);
    assert_ne!(before, want);

    let got = eventually(Duration::from_secs(20), async || {
        let now = body(h.get(h.web, "/certificate.sha256").await);
        (now == want).then_some(now)
    })
    .await;
    assert_eq!(
        got.as_deref(),
        Some(want.as_str()),
        "the new certificate was never served"
    );

    // The relay still admits sessions after the swap.
    let token = h.token("u-1", None);
    assert!(publisher(&h.url(&token), "u-1").await.is_ok());
}
