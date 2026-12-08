//! Every command the app registers has to be granted, or Tauri refuses it at
//! run time with "not allowed by ACL" and the UI quietly gets nothing back.
//! That happened twice (`boundary_permission`, `agent_setup_agents`) and no
//! test noticed, because a refused call looks like an empty answer.

use std::collections::BTreeSet;

fn read(path: &str) -> String {
    let root = env!("CARGO_MANIFEST_DIR");
    std::fs::read_to_string(format!("{root}/{path}")).expect(path)
}

/// The text between `start` and the next `end`.
fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let from = text.find(start).expect(start) + start.len();
    let len = text[from..].find(end).expect(end);
    &text[from..from + len]
}

/// The command names in `generate_handler![...]`.
fn registered() -> BTreeSet<String> {
    let lib = read("src/lib.rs");
    between(&lib, "generate_handler![", "])")
        .lines()
        .map(|l| l.split("//").next().unwrap().trim().trim_end_matches(','))
        .filter(|l| !l.is_empty())
        .map(|l| l.rsplit("::").next().unwrap().to_string())
        .collect()
}

/// The command names `build.rs` puts in the app manifest.
fn manifest() -> BTreeSet<String> {
    let build = read("build.rs");
    between(&build, "AppManifest::new().commands(&[", "])")
        .lines()
        .map(|l| l.split("//").next().unwrap().trim())
        .filter_map(|l| l.strip_prefix('"')?.strip_suffix("\",").map(str::to_string))
        .collect()
}

#[test]
fn every_registered_command_is_in_the_manifest() {
    let missing: Vec<_> = registered().difference(&manifest()).cloned().collect();
    assert!(
        missing.is_empty(),
        "add these to build.rs and a capability: {missing:?}"
    );
}

/// Commands only a password manager's unlock window is granted. The main
/// window opens that window (`request_secret_provider_unlock`) and never
/// unlocks a provider itself.
const UNLOCK_WINDOW_ONLY: [&str; 2] = ["secret_provider_unlock_prompt", "unlock_secret_provider"];

fn grant(command: &str) -> String {
    format!("\"allow-{}\"", command.replace('_', "-"))
}

#[test]
fn the_main_window_is_granted_every_command() {
    let default = read("capabilities/default.json");
    let missing: Vec<_> = manifest()
        .into_iter()
        .filter(|c| !UNLOCK_WINDOW_ONLY.contains(&c.as_str()))
        .filter(|c| !default.contains(&grant(c)))
        .collect();
    assert!(
        missing.is_empty(),
        "grant these in capabilities/default.json: {missing:?}"
    );
}

/// The unlock pair is granted to the unlock windows and to nobody else, and
/// those windows get nothing beyond what the page needs.
#[test]
fn only_the_unlock_window_may_unlock_a_provider() {
    let unlock = read("capabilities/provider-unlock.json");
    assert!(unlock.contains("\"provider-unlock-*\""));
    for command in UNLOCK_WINDOW_ONLY {
        assert!(unlock.contains(&grant(command)), "{command}");
        for other in ["capabilities/default.json", "capabilities/session.json"] {
            assert!(
                !read(other).contains(&grant(command)),
                "{other} grants {command}"
            );
        }
    }
    let granted = unlock.matches("\"allow-").count()
        + unlock.matches("\"core:").count()
        + unlock.matches("\"dialog:").count();
    assert_eq!(granted, 5, "the unlock window was granted more: {unlock}");
    assert!(unlock.contains("\"dialog:allow-open\""));
}

/// A session window may ask for the unlock window and nothing else of a
/// password manager.
#[test]
fn a_session_window_gets_no_provider_command_but_the_unlock_request() {
    let session = read("capabilities/session.json");
    let provider_commands: Vec<String> = manifest()
        .into_iter()
        .filter(|c| c.contains("secret_provider"))
        .collect();
    assert!(provider_commands.len() >= 12, "{provider_commands:?}");
    for command in provider_commands {
        let granted = session.contains(&grant(&command));
        assert_eq!(
            granted,
            command == "request_secret_provider_unlock",
            "session.json and {command}"
        );
    }
}
