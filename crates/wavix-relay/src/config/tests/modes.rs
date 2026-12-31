use super::*;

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
