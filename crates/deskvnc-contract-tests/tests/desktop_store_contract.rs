use remote_core::ProtocolKind;
use vnc_store::{MachineKey, Store};

#[test]
fn saved_profiles_keep_distinct_identities_at_the_same_endpoint() {
    let first = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "studio.local", 5900);
    let second = MachineKey::new(ProtocolKind::Vnc, Some("host-b"), "studio.local", 5900);
    let moved = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "new.local", 5901);
    let ad_hoc = MachineKey::new(ProtocolKind::Vnc, None, "studio.local", 5900);

    assert_eq!(first, moved);
    assert_ne!(first, second);
    assert_ne!(first, ad_hoc);
}

#[test]
fn ad_hoc_identity_normalizes_the_address_and_preserves_protocol_and_port() {
    let original = MachineKey::new(ProtocolKind::Vnc, None, "Studio.local", 5900);
    let alias = MachineKey::new(ProtocolKind::Vnc, Some(" "), " studio.local. ", 5900);
    let different_port = MachineKey::new(ProtocolKind::Vnc, None, "studio.local", 5901);
    let different_protocol = MachineKey::new(ProtocolKind::Rdp, None, "studio.local", 5900);

    assert_eq!(original, alias);
    assert_ne!(original, different_port);
    assert_ne!(original, different_protocol);
}

#[test]
fn desktop_upgrade_reads_installed_data_when_no_native_database_exists() {
    let root = tempfile::tempdir().unwrap();
    let native = root.path().join("native");
    let installed = root.path().join("installed");
    let previous = Store::open(Some(installed.clone())).unwrap();
    previous
        .adopt_endpoint_for(remote_core::ProtocolKind::Vnc, "test-host", 5900)
        .unwrap();

    let store = Store::open_desktop(native.clone(), installed.clone()).unwrap();
    assert_eq!(store.data_dir(), installed);
    assert_eq!(store.list_hosts().unwrap()[0].address, "test-host");
    assert!(!native.exists());
}

#[test]
fn desktop_upgrade_keeps_the_existing_native_store_when_both_exist() {
    let root = tempfile::tempdir().unwrap();
    let native = root.path().join("native");
    let installed = root.path().join("installed");
    let native_store = Store::open(Some(native.clone())).unwrap();
    native_store
        .adopt_endpoint_for(remote_core::ProtocolKind::Ssh, "native-host", 22)
        .unwrap();
    let previous = Store::open(Some(installed.clone())).unwrap();
    previous
        .adopt_endpoint_for(remote_core::ProtocolKind::Vnc, "installed-host", 5900)
        .unwrap();

    let store = Store::open_desktop(native.clone(), installed).unwrap();
    assert_eq!(store.data_dir(), native);
    let hosts = store.list_hosts().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].address, "native-host");
    assert_eq!(previous.list_hosts().unwrap()[0].address, "installed-host");
}
