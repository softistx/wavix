use super::*;

#[test]
fn the_events_key_comes_from_a_flag_the_environment_or_the_file() {
    let base = [
        "--jwks",
        "k.json",
        "--audience",
        "https://r",
        "--tls-self-signed",
    ];
    assert_eq!(production(&base, &[], None).events_key, None);
    let file = "events_key = \"/f.json\"";
    assert_eq!(
        production(&base, &[], Some(file)).events_key,
        Some(PathBuf::from("/f.json"))
    );
    let env = [("WAVIX_RELAY_EVENTS_KEY", "/e.json")];
    assert_eq!(
        production(&base, &env, Some(file)).events_key,
        Some(PathBuf::from("/e.json"))
    );
    let mut flagged = base.to_vec();
    flagged.extend(["--events-key", "/c.json"]);
    assert_eq!(
        production(&flagged, &env, Some(file)).events_key,
        Some(PathBuf::from("/c.json"))
    );
    assert!(parse_with(&["--dev", "--events-key", "/c.json"], &[], None).is_err());
}

#[test]
fn flags_beat_env_and_env_beats_the_file() {
    let file = "jwks = \"f.json\"\naudience = \"https://file\"\n[tls]\nself_signed = true\n[limits]\nmax_kbps = 100\nmax_sessions = 10\nmax_session_secs = 60\n";
    let p = production(&[], &[], Some(file));
    assert_eq!(p.jwks, PathBuf::from("f.json"));
    assert_eq!(
        (
            p.limits.max_kbps,
            p.limits.max_sessions,
            p.limits.max_session_secs
        ),
        (100, 10, 60)
    );
    let env = [
        ("WAVIX_RELAY_MAX_KBPS", "200"),
        ("WAVIX_RELAY_AUDIENCE", "https://env"),
    ];
    let p = production(&[], &env, Some(file));
    assert_eq!(p.limits.max_kbps, 200);
    assert_eq!(p.audience, "https://env");
    assert_eq!(p.limits.max_sessions, 10);
    let p = production(
        &["--max-kbps", "300", "--audience=https://flag"],
        &env,
        Some(file),
    );
    assert_eq!(p.limits.max_kbps, 300);
    assert_eq!(p.audience, "https://flag");
}

#[test]
fn the_environment_alone_can_configure_a_container() {
    let env = [
        ("WAVIX_RELAY_JWKS", "/run/jwks.json"),
        ("WAVIX_RELAY_AUDIENCE", "https://relay.example"),
        ("WAVIX_RELAY_TLS_CERT", "/certs/c.pem"),
        ("WAVIX_RELAY_TLS_KEY", "/certs/k.pem"),
        ("WAVIX_RELAY_BIND", "0.0.0.0:443"),
        ("WAVIX_RELAY_WEB_BIND", "0.0.0.0:8080"),
        ("WAVIX_RELAY_OPS_BIND", "0.0.0.0:9100"),
        ("WAVIX_RELAY_CONNECTIONS_PER_MINUTE", "30"),
    ];
    let p = production(&[], &env, None);
    assert_eq!(p.bind.port(), 443);
    assert_eq!(p.web_bind.unwrap().port(), 8080);
    assert_eq!(p.limits.connections_per_minute, 30);
    assert!(matches!(p.tls, Tls::Files { .. }));
    assert!(parse_with(&[], &[("WAVIX_RELAY_MAX_KBPS", "fast")], None).is_err());
}

#[test]
fn trusted_proxies_come_from_a_flag_the_environment_or_the_file() {
    let ip: std::net::IpAddr = "172.18.0.1".parse().unwrap();
    let from_flags = production(
        &[
            KEYS.as_slice(),
            &[
                "--trusted-proxy",
                "172.18.0.0/16",
                "--trusted-proxy=10.0.0.1",
            ],
        ]
        .concat(),
        &[],
        None,
    );
    assert_eq!(from_flags.trusted_proxies.len(), 2);
    assert!(from_flags.trusted_proxies[0].contains(ip));
    let from_env = production(
        &KEYS,
        &[("WAVIX_RELAY_TRUSTED_PROXIES", "172.18.0.1, 10.0.0.0/8")],
        None,
    );
    assert_eq!(from_env.trusted_proxies.len(), 2);
    let from_file = production(&KEYS, &[], Some("trusted_proxies = [\"172.18.0.0/16\"]"));
    assert!(from_file.trusted_proxies[0].contains(ip));
    // The flags replace the file's list as a whole.
    let both = production(
        &[KEYS.as_slice(), &["--trusted-proxy", "10.9.0.1"]].concat(),
        &[],
        Some("trusted_proxies = [\"172.18.0.0/16\"]"),
    );
    assert_eq!(both.trusted_proxies.len(), 1);
    assert!(!both.trusted_proxies[0].contains(ip));
    assert!(production(&KEYS, &[], None).trusted_proxies.is_empty());
    assert!(
        parse_with(
            &[KEYS.as_slice(), &["--trusted-proxy", "nope"]].concat(),
            &[],
            None
        )
        .is_err()
    );
    assert!(parse_with(&["--dev", "--trusted-proxy", "10.0.0.1"], &[], None).is_err());
}

#[test]
fn a_bad_config_file_is_refused() {
    assert!(parse_with(&KEYS, &[], Some("unknown_key = 1")).is_err());
    assert!(parse_with(&KEYS, &[], Some("[limits]\nmax_sessions = 0")).is_err());
    assert!(parse_with(&KEYS, &[], Some("not toml [")).is_err());
}
