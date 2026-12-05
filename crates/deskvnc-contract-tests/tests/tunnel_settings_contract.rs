use vnc_store::{TunnelAuth, TunnelSettings};

#[test]
fn profile_tunnel_reads_legacy_fields_keeps_defaults_and_never_serializes_secrets() {
    for empty in [None, Some(""), Some(" null ")] {
        assert!(TunnelSettings::parse(empty).unwrap().is_none());
    }
    let tunnel = TunnelSettings::parse(Some(
        r#"{"enabled":true,"auth":"key-file","keyPath":"keys/id","password":"ignored"}"#,
    ))
    .unwrap()
    .unwrap();
    assert!(tunnel.enabled);
    assert_eq!(tunnel.port, 22);
    assert_eq!(tunnel.auth, TunnelAuth::KeyFile);
    let saved = serde_json::to_string(&tunnel).unwrap();
    assert!(!saved.contains("ignored"));
    assert_eq!(TunnelSettings::parse(Some(&saved)).unwrap(), Some(tunnel));
    assert!(TunnelSettings::parse(Some(r#"{"enabled":"yes"}"#)).is_err());
}
