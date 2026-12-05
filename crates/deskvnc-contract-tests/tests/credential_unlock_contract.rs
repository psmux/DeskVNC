use vnc_store::{CredentialStore, Error, StoredCredentials};

#[test]
fn a_failed_unlock_write_leaves_parked_credentials_available_for_retry() {
    let folder = tempfile::tempdir().unwrap();
    let data_dir = folder.path().join("vault");
    std::fs::File::create(&data_dir).unwrap();
    let store = CredentialStore::new_with_file_backend(data_dir.clone());
    let credential = StoredCredentials {
        vnc_password: Some("fixture-password".into()),
        ..StoredCredentials::default()
    };
    assert!(matches!(
        store.save("fixture-host", &credential),
        Err(Error::Locked)
    ));
    assert_eq!(store.parked_saves(), 1);

    let master = "fixture-master-password";
    assert!(matches!(
        store.unlock_writing_parked(master),
        Err(Error::Io(_))
    ));
    assert!(store.is_locked());
    assert_eq!(store.parked_saves(), 1);

    std::fs::remove_file(data_dir).unwrap();
    assert_eq!(
        store.unlock_writing_parked(master).unwrap(),
        ["fixture-host"]
    );
    assert_eq!(store.parked_saves(), 0);
    assert_eq!(
        store.load("fixture-host").unwrap().unwrap().vnc_password,
        credential.vnc_password
    );
}
