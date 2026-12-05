use remote_core::{AudioMode, MonitorPolicy, RdpResolution};
use vnc_store::{RdpSettings, Store};

#[test]
fn new_rdp_profiles_load_saved_defaults_without_rewriting_existing_settings() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(Some(temp.path().to_path_buf())).unwrap();
    let original = RdpSettings::default().to_json().unwrap();
    store
        .set_setting("rdp_default_multi_monitor", "true")
        .unwrap();
    store
        .set_setting("rdp_default_resolution", "3840x2160")
        .unwrap();
    store.set_setting("rdp_default_audio", "false").unwrap();
    store
        .set_setting("rdp_default_redirect_clipboard", "false")
        .unwrap();

    let settings = store.rdp_defaults().unwrap();
    assert_eq!(settings.options.monitors, MonitorPolicy::All);
    assert_eq!(
        settings.options.resolution,
        RdpResolution::Fixed {
            width: 3840,
            height: 2160
        }
    );
    assert_eq!(settings.options.audio, AudioMode::LeaveAtServer);
    assert!(!settings.clipboard);
    assert_eq!(
        RdpSettings::parse(Some(&original)).unwrap(),
        Some(RdpSettings::default())
    );
    store
        .set_setting("rdp_default_resolution", "1x65535")
        .unwrap();
    assert_eq!(
        store.rdp_defaults().unwrap().options.resolution,
        RdpSettings::default().options.resolution
    );
}
