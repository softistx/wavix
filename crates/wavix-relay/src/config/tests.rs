use super::*;

fn args(list: &[&str]) -> impl Iterator<Item = String> {
    list.iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .into_iter()
}

fn parse_with(list: &[&str], env: &[(&str, &str)], file: Option<&str>) -> anyhow::Result<Mode> {
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let file = file.map(str::to_string);
    let mut list = list.to_vec();
    if file.is_some() {
        list.push("--config");
        list.push("relay.toml");
    }
    parse_layered(
        args(&list),
        &move |name| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()),
        &move |_| file.clone().ok_or_else(|| anyhow::anyhow!("no file")),
    )
}

const KEYS: [&str; 5] = [
    "--jwks",
    "k.json",
    "--audience",
    "https://r",
    "--tls-self-signed",
];

fn production(list: &[&str], env: &[(&str, &str)], file: Option<&str>) -> Production {
    match parse_with(list, env, file).unwrap() {
        Mode::Production(p) => *p,
        other => panic!("not production: {other:?}"),
    }
}

#[test]
fn dev_defaults_to_loopback_4443() {
    assert_eq!(
        parse_with(&["--dev"], &[], None).unwrap(),
        Mode::Dev {
            bind: "127.0.0.1:4443".parse().unwrap()
        }
    );
}

#[test]
fn reads_both_bind_forms() {
    for list in [
        vec!["--dev", "--bind", "127.0.0.1:9000"],
        vec!["--dev", "--bind=127.0.0.1:9000"],
    ] {
        assert!(
            matches!(parse_with(&list, &[], None), Ok(Mode::Dev { bind }) if bind.port() == 9000)
        );
    }
}

#[test]
fn no_flag_is_not_dev_and_needs_its_keys() {
    assert!(parse_with(&[], &[], None).is_err());
    assert!(parse_with(&["--bind", "127.0.0.1:1"], &[], None).is_err());
    assert!(parse_with(&["--jwks", "k.json", "--tls-self-signed"], &[], None).is_err());
    assert!(parse_with(&["--audience", "https://r", "--tls-self-signed"], &[], None).is_err());
}

#[test]
fn production_needs_a_certificate_choice() {
    let base = ["--jwks", "k.json", "--audience", "https://r"];
    let with = |extra: &[&str]| {
        let mut v = base.to_vec();
        v.extend_from_slice(extra);
        parse_with(&v, &[], None)
    };
    assert!(with(&[]).is_err());
    assert!(with(&["--tls-cert", "c.pem"]).is_err());
    assert!(
        with(&[
            "--tls-cert",
            "c.pem",
            "--tls-key",
            "k.pem",
            "--tls-self-signed"
        ])
        .is_err()
    );
    let p = match with(&[
        "--tls-cert",
        "c.pem",
        "--tls-key=k.pem",
        "--ops-bind",
        "127.0.0.1:9101",
    ])
    .unwrap()
    {
        Mode::Production(p) => p,
        _ => panic!(),
    };
    assert!(matches!(p.tls, Tls::Files { .. }));
    assert_eq!(p.ops_bind.port(), 9101);
    let p = production(&KEYS, &[], None);
    assert_eq!(p.tls, Tls::SelfSigned);
    assert_eq!(p.ops_bind, DEFAULT_OPS_BIND.parse().unwrap());
    assert_eq!(p.limits, Limits::default());
}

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
fn dev_refuses_production_options() {
    assert!(parse_with(&["--dev", "--jwks", "k.json"], &[], None).is_err());
    assert!(parse_with(&["--dev", "--tls-self-signed"], &[], None).is_err());
    assert!(parse_with(&["--dev", "--web-bind", "127.0.0.1:1"], &[], None).is_err());
}

#[test]
fn refuses_unknown_arguments_and_missing_values() {
    assert!(parse_with(&["--nope"], &[], None).is_err());
    assert!(parse_with(&["--dev", "--bind"], &[], None).is_err());
    assert!(parse_with(&["--dev", "--bind", "not-an-address"], &[], None).is_err());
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

#[test]
fn health_reads_the_ops_address() {
    assert_eq!(
        parse_with(&["health"], &[], None).unwrap(),
        Mode::Health {
            ops_bind: DEFAULT_OPS_BIND.parse().unwrap()
        }
    );
    assert!(matches!(
        parse_with(&["health", "--ops-bind=127.0.0.1:9200"], &[], None),
        Ok(Mode::Health { ops_bind }) if ops_bind.port() == 9200
    ));
}

#[test]
fn dev_config_is_anonymous_and_self_signed() {
    let bind: SocketAddr = "127.0.0.1:4443".parse().unwrap();
    let config = dev_config(bind);
    assert_eq!(config.listen.bind, Some(Bind::Addr(bind)));
    assert_eq!(config.listen.tls.generate, vec!["localhost".to_string()]);
    assert!(!config.auth.public.is_empty());
}

#[test]
fn production_config_has_no_public_path_and_counts_bytes() {
    let bind: SocketAddr = "127.0.0.1:4443".parse().unwrap();
    let config = production_config(
        bind,
        None,
        &Tls::Files {
            cert: "c.pem".into(),
            key: "k.pem".into(),
        },
    );
    assert!(config.auth.public.is_empty());
    assert_eq!(config.listen.tls.cert, vec![PathBuf::from("c.pem")]);
    assert!(config.listen.tls.generate.is_empty());
    assert!(config.stats.enabled);
}

#[test]
fn the_websocket_fallback_is_served_on_the_web_listener() {
    let bind: SocketAddr = "0.0.0.0:443".parse().unwrap();
    let web: SocketAddr = "0.0.0.0:8080".parse().unwrap();
    let tls = Tls::SelfSigned;
    let shared = production_config(bind, None, &tls);
    assert!(shared.web.ws);
    assert_eq!(shared.web.http.listen, Some(bind));
    let split = production_config(bind, Some(web), &tls);
    assert!(split.web.ws);
    assert_eq!(split.web.http.listen, Some(web));
    assert_eq!(split.listen.bind, Some(Bind::Addr(bind)));
    assert!(dev_config(bind).web.ws);
}
