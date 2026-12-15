//! The one elevated step of setting up unattended access on Windows.
//!
//! The person ticks what helpers may do on one screen and confirms once.
//! Everything that needs an administrator then happens in a single run of
//! this app as administrator, so Windows asks once: the service is
//! installed or updated, the firewall lets the app in, and the choices only
//! an administrator may make are written beside the installed copy. Nothing
//! asks again afterwards, including after a restart. An update of the
//! installed copy asks once more, and says why.
//!
//! The plan travels on the command line of that run as hex encoded JSON, so
//! no quoting rule of PowerShell or of Windows' command line can change it,
//! and the elevated run checks every part before it acts on it.

use anyhow::{Context, Result, ensure};
use boundary_session::permissions::SystemTools;
use serde::{Deserialize, Serialize};

/// What the elevated run does.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Install or update the service that answers at the sign in screen,
    /// shows the secure desktop and starts the app at sign in.
    #[serde(default)]
    pub service: bool,
    /// Let the app through Windows Firewall.
    #[serde(default)]
    pub firewall: bool,
    /// Who may run commands as the system account, and whether the app
    /// starts elevated at sign in. Written whole.
    #[serde(default)]
    pub admin: SystemTools,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Plan {
    /// The plan as one command line word.
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        json.iter().map(|b| format!("{b:02x}")).collect()
    }
    /// A plan read back from [`Plan::encode`], checked: only hex keys for
    /// helpers.
    pub fn decode(text: &str) -> Result<Self> {
        ensure!(
            text.len().is_multiple_of(2) && text.len() <= 64 * 1024,
            "The setup plan is damaged"
        );
        let bytes = (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
            .collect::<Result<Vec<u8>, _>>()
            .context("The setup plan is damaged")?;
        let plan: Plan = serde_json::from_slice(&bytes).context("The setup plan is damaged")?;
        ensure!(
            plan.admin.helpers.iter().all(|h| {
                SystemTools::parse_change(h, "on").is_some_and(|(id, _)| id.as_deref() == Some(h))
            }),
            "The setup plan names a helper that is not a helper key"
        );
        Ok(plan)
    }
}

/// The name every firewall rule this app adds starts with, so they can all
/// be found and taken away again.
#[cfg_attr(not(windows), allow(dead_code))]
pub const RULE: &str = "DeskVNC Support";

/// The profiles the rules apply to.
///
/// All of them. Every connection to the app is checked by Boundary itself:
/// it is encrypted to this computer's key, and only a paired helper, the
/// password, or the person clicking Allow lets anyone in. The rules only
/// decide whether a helper's packets reach the app directly or have to go
/// round through the relay. Leaving the public profile out would make the
/// connection slower exactly on the networks a helper is most often on, a
/// hotel or an office guest network, and Windows would still ask about the
/// app there. Each rule names the program, so no other program gains
/// anything from it.
#[cfg_attr(not(windows), allow(dead_code))]
pub const PROFILES: &str = "any";

/// The `netsh` arguments that add the rules for one program: TCP and UDP
/// in, that program only.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn firewall_add(program: &str, label: &str) -> Vec<Vec<String>> {
    ["TCP", "UDP"]
        .into_iter()
        .map(|protocol| {
            vec![
                "advfirewall".into(),
                "firewall".into(),
                "add".into(),
                "rule".into(),
                format!("name={RULE} ({label}, {protocol})"),
                "dir=in".into(),
                "action=allow".into(),
                format!("program={program}"),
                format!("protocol={protocol}"),
                format!("profile={PROFILES}"),
                "enable=yes".into(),
            ]
        })
        .collect()
}

/// The `netsh` arguments that take every rule for one program away, so
/// adding them again never leaves two.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn firewall_delete(program: &str) -> Vec<String> {
    vec![
        "advfirewall".into(),
        "firewall".into(),
        "delete".into(),
        "rule".into(),
        "name=all".into(),
        "dir=in".into(),
        format!("program={program}"),
    ]
}

/// Where a person's own copy of the app lives once installed for them.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn per_user_copy(local_app_data: &str) -> String {
    format!(r"{local_app_data}\Programs\DeskVNC Support\DeskVNC Support.exe")
}

/// The integrity level of this process in words, for the permissions
/// screen.
pub fn integrity_words(level: u32) -> &'static str {
    match level {
        0x4000.. => "Running as the system account",
        0x3000.. => "Running as administrator (elevated)",
        0x2000.. => "Running without administrator rights",
        _ => "Running with low rights",
    }
}

/// Run as administrator: carry out `plan` for the person whose local app
/// data folder is `owner`.
#[cfg(windows)]
pub fn apply(owner: &str, plan: &Plan) -> Result<()> {
    let mut failed = Vec::new();
    if plan.service
        && let Err(error) = crate::login::install(owner)
    {
        failed.push(format!("{error:#}"));
    }
    if plan.service {
        allow_ctrl_alt_del();
    }
    let installed = crate::login::installed_path()?;
    if plan.firewall {
        for (program, label) in [
            (installed.to_string_lossy().into_owned(), "installed"),
            (per_user_copy(owner), "your copy"),
        ] {
            let _ = netsh(&firewall_delete(&program));
            for rule in firewall_add(&program, label) {
                if let Err(error) = netsh(&rule) {
                    failed.push(error.to_string());
                }
            }
        }
    }
    // Beside the installed copy, where only an administrator can write.
    let file = installed.with_file_name(SystemTools::FILE);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&file, serde_json::to_vec_pretty(&plan.admin)?)
        .with_context(|| format!("Cannot write {}", file.display()))?;
    ensure!(failed.is_empty(), "{}", failed.join(". "));
    Ok(())
}

/// Where Windows keeps who may send Ctrl+Alt+Del from software.
#[cfg_attr(not(windows), allow(dead_code))]
const SAS_KEY: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";

/// The SoftwareSASGeneration value that lets services send Ctrl+Alt+Del,
/// given the one there now, or `None` when it already does. 1 is services,
/// 2 Ease of Access programs, 3 both; nothing or 0 is neither.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn sas_policy(now: Option<u32>) -> Option<u32> {
    match now {
        None | Some(0) => Some(1),
        Some(2) => Some(3),
        _ => None,
    }
}

/// Let the service's SYSTEM copy send Ctrl+Alt+Del for a helper, as the
/// key itself cannot be typed by any program. Run as administrator; a
/// failure only leaves Ctrl+Alt+Del out.
#[cfg(windows)]
fn allow_ctrl_alt_del() {
    use std::os::windows::process::CommandExt;
    let now = std::process::Command::new("reg.exe")
        .args(["query", SAS_KEY, "/v", "SoftwareSASGeneration"])
        .creation_flags(0x0800_0000)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .find_map(|w| {
                    w.strip_prefix("0x")
                        .and_then(|h| u32::from_str_radix(h, 16).ok())
                })
        });
    if let Some(value) = sas_policy(now) {
        let _ = std::process::Command::new("reg.exe")
            .args([
                "add",
                SAS_KEY,
                "/v",
                "SoftwareSASGeneration",
                "/t",
                "REG_DWORD",
                "/d",
                &value.to_string(),
                "/f",
            ])
            .creation_flags(0x0800_0000)
            .output();
    }
}

#[cfg(windows)]
fn netsh(args: &[String]) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("netsh.exe")
        .args(args)
        .creation_flags(0x0800_0000)
        .output()?;
    ensure!(
        output.status.success(),
        "Windows Firewall did not take {}: {}",
        args.get(4).map(String::as_str).unwrap_or("a rule"),
        String::from_utf8_lossy(&output.stdout).trim()
    );
    Ok(())
}

/// Take every firewall rule this app added away. Run as administrator.
#[cfg(windows)]
pub fn remove_firewall(owner: &str) {
    if let Ok(installed) = crate::login::installed_path() {
        let _ = netsh(&firewall_delete(&installed.to_string_lossy()));
    }
    let _ = netsh(&firewall_delete(&per_user_copy(owner)));
}

/// What is in place now, for the permissions screen.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub service: bool,
    pub firewall: bool,
    pub admin: SystemTools,
    /// This process's integrity level, as [`integrity_words`] reads it.
    pub integrity: u32,
    /// Windows: the service's SYSTEM copy answers in this session, so a
    /// helper allowed every window clicks and types in all of them.
    pub every_window: bool,
}

/// Look at what is in place. Cheap enough to do when the screen opens, not
/// every frame: it starts `sc` and `netsh`.
pub fn status() -> Status {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let installed = crate::login::installed_path().ok();
        let firewall = installed.as_ref().is_some_and(|program| {
            std::process::Command::new("netsh.exe")
                .args(["advfirewall", "firewall", "show", "rule"])
                .arg(format!("name={RULE} (installed, UDP)"))
                // Without verbose netsh leaves the Program line out, and
                // the check below would never find the path.
                .arg("verbose")
                .creation_flags(0x0800_0000)
                .output()
                .is_ok_and(|o| {
                    o.status.success()
                        && String::from_utf8_lossy(&o.stdout)
                            .to_lowercase()
                            .contains(&program.to_string_lossy().to_lowercase())
                })
        });
        Status {
            service: crate::login::enabled(),
            firewall,
            admin: installed
                .map(|p| SystemTools::load(&p.with_file_name(SystemTools::FILE)))
                .unwrap_or_default(),
            integrity: boundary_platform::secure::own_integrity(),
            every_window: boundary_platform::secure::served(),
        }
    }
    #[cfg(target_os = "macos")]
    return Status {
        service: crate::login::enabled(),
        firewall: macos_firewall_allows(),
        ..Status::default()
    };
    #[cfg(target_os = "linux")]
    return Status {
        service: crate::login::enabled(),
        firewall: crate::service::firewall_open_now(),
        ..Status::default()
    };
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    Status::default()
}

/// The macOS application firewall.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const SOCKETFILTERFW: &str = "/usr/libexec/ApplicationFirewall/socketfilterfw";

/// Whether the macOS application firewall lets this app take connections:
/// it is off, or it lists the app as allowed. Asking needs no administrator.
#[cfg(target_os = "macos")]
fn macos_firewall_allows() -> bool {
    let run = |args: &[&str]| {
        std::process::Command::new(SOCKETFILTERFW)
            .args(args)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase())
            .unwrap_or_default()
    };
    if run(&["--getglobalstate"]).contains("disabled") {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    macos_firewall_permits(&run(&["--getappblocked", &exe.to_string_lossy()]))
}

/// What `socketfilterfw --getappblocked` said, read: the app is listed and
/// permitted.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn macos_firewall_permits(answer: &str) -> bool {
    let answer = answer.to_lowercase();
    answer.contains("permitted") && !answer.contains("not part of")
}

/// The shell lines that, run as root, allow `app` in the macOS application
/// firewall, so macOS never asks whether it may accept incoming
/// connections. Nothing happens on a Mac without the program.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn macos_firewall_script(apps: &[&str]) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let mut script = format!("if [ -x {SOCKETFILTERFW} ]; then\n");
    for app in apps {
        let app = quote(app);
        script.push_str(&format!(
            "  {SOCKETFILTERFW} --add {app} >/dev/null 2>&1 || true\n  {SOCKETFILTERFW} --unblockapp {app} >/dev/null 2>&1 || true\n"
        ));
    }
    script.push_str("fi\n");
    script
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_survives_the_command_line_and_is_checked() {
        let plan = Plan {
            service: true,
            firewall: true,
            admin: SystemTools {
                helpers: vec!["ab12cd".into()],
                password: true,
                start_elevated: true,
                tools_elevated: true,
            },
        };
        let word = plan.encode();
        assert!(word.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(Plan::decode(&word).unwrap(), plan);
        assert!(Plan::decode("zz").is_err());
        assert!(Plan::decode("abc").is_err());
        // A helper that is not a key never gets into the file.
        let bad = Plan {
            admin: SystemTools {
                helpers: vec!["x\" , \"y".into()],
                ..SystemTools::default()
            },
            ..Plan::default()
        };
        assert!(Plan::decode(&bad.encode()).is_err());
        // Upper case hex is not what the app writes.
        let upper = Plan {
            admin: SystemTools {
                helpers: vec!["AB12".into()],
                ..SystemTools::default()
            },
            ..Plan::default()
        };
        assert!(Plan::decode(&upper.encode()).is_err());
    }

    #[test]
    fn firewall_rules_name_the_program_and_both_protocols() {
        let rules = firewall_add(
            r"C:\Program Files\DeskVNC Support\DeskVNC Support.exe",
            "installed",
        );
        assert_eq!(rules.len(), 2);
        for (rule, protocol) in rules.iter().zip(["TCP", "UDP"]) {
            assert!(rule.contains(&"dir=in".to_string()));
            assert!(rule.contains(&"action=allow".to_string()));
            assert!(rule.contains(&format!("protocol={protocol}")));
            assert!(rule.contains(&format!("profile={PROFILES}")));
            assert!(rule.contains(
                &r"program=C:\Program Files\DeskVNC Support\DeskVNC Support.exe".to_string()
            ));
            assert!(rule[4].starts_with("name=DeskVNC Support (installed, "));
        }
        let delete = firewall_delete("p.exe");
        assert!(delete.contains(&"name=all".to_string()));
        assert!(delete.contains(&"program=p.exe".to_string()));
        assert_eq!(
            per_user_copy(r"C:\Users\someone\AppData\Local"),
            r"C:\Users\someone\AppData\Local\Programs\DeskVNC Support\DeskVNC Support.exe"
        );
    }

    #[test]
    fn the_macos_firewall_is_told_to_allow_each_copy() {
        let script =
            macos_firewall_script(&["/Applications/It's DeskVNC Support.app", "/Library/x.app"]);
        assert!(script.starts_with(&format!("if [ -x {SOCKETFILTERFW} ]; then\n")));
        assert!(script.contains(&format!(
            r"{SOCKETFILTERFW} --add '/Applications/It'\''s DeskVNC Support.app'"
        )));
        assert!(script.contains(&format!("{SOCKETFILTERFW} --unblockapp '/Library/x.app'")));
        assert!(script.ends_with("fi\n"));
        assert!(macos_firewall_permits(
            "Incoming connection to the application is permitted"
        ));
        assert!(!macos_firewall_permits(
            "Incoming connection to the application is blocked"
        ));
        assert!(!macos_firewall_permits(
            "The application is not part of the firewall"
        ));
    }

    #[test]
    fn ctrl_alt_del_is_allowed_for_services_keeping_what_was_there() {
        assert_eq!(sas_policy(None), Some(1));
        assert_eq!(sas_policy(Some(0)), Some(1));
        assert_eq!(sas_policy(Some(1)), None);
        assert_eq!(sas_policy(Some(2)), Some(3));
        assert_eq!(sas_policy(Some(3)), None);
    }

    #[test]
    fn integrity_in_words() {
        assert_eq!(
            integrity_words(0x2000),
            "Running without administrator rights"
        );
        assert_eq!(
            integrity_words(0x2100),
            "Running without administrator rights"
        );
        assert_eq!(
            integrity_words(0x3000),
            "Running as administrator (elevated)"
        );
        assert_eq!(integrity_words(0x4000), "Running as the system account");
        assert_eq!(integrity_words(0x1000), "Running with low rights");
    }
}
