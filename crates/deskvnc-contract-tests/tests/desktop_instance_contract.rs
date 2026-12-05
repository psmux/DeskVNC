use desktop_instance::{Instance, Launch, LaunchMode};

fn primary(directory: &std::path::Path) -> Instance {
    let Launch::Primary(instance) = Instance::claim(directory, LaunchMode::Foreground).unwrap()
    else {
        panic!("expected a primary viewer");
    };
    instance
}

#[test]
fn repeated_launches_request_activation_without_becoming_primary() {
    let directory = tempfile::tempdir().unwrap();
    let instance = primary(directory.path());
    assert!(!instance.take_activation().unwrap());

    for _ in 0..2 {
        assert!(matches!(
            Instance::claim(directory.path(), LaunchMode::Foreground).unwrap(),
            Launch::AlreadyRunning
        ));
    }
    assert!(instance.take_activation().unwrap());
    assert!(!instance.take_activation().unwrap());

    drop(instance);
    let next = primary(directory.path());
    assert!(!next.take_activation().unwrap());
}

#[test]
fn separate_application_directories_have_independent_instances() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let first_owner = primary(first.path());
    let second_owner = primary(second.path());

    assert!(matches!(
        Instance::claim(second.path(), LaunchMode::Foreground).unwrap(),
        Launch::AlreadyRunning
    ));
    assert!(second_owner.take_activation().unwrap());
    assert!(!first_owner.take_activation().unwrap());
}

#[test]
fn background_launch_keeps_the_existing_viewer_unactivated() {
    let directory = tempfile::tempdir().unwrap();
    let instance = primary(directory.path());

    assert!(matches!(
        Instance::claim(directory.path(), LaunchMode::Background).unwrap(),
        Launch::AlreadyRunning
    ));
    assert!(!instance.take_activation().unwrap());
    assert!(matches!(
        Instance::claim(directory.path(), LaunchMode::Foreground).unwrap(),
        Launch::AlreadyRunning
    ));
    assert!(instance.take_activation().unwrap());
}
