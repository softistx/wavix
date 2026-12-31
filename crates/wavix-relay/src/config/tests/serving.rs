use super::*;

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
