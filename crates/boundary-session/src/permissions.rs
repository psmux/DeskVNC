//! What a helper may do on an unattended computer.
//!
//! The same list is shown in three places: when the person sets up
//! unattended access (what this computer allows at all), for each paired
//! helper, and for the unattended password (what a helper who knows it
//! gets). A helper is granted what its own entry, or the password, allows,
//! and never more than the computer allows.
//!
//! Seeing the screen is not on the list: it comes with every connection.
//!
//! Running a helper's commands as the system account, before anyone signs
//! in and while the screen is locked, is on the list, and Select all covers
//! it after one question and an administrator's yes. It is never decided
//! by the person's own settings file, so [`Permissions::select`] leaves it
//! alone and the list asks for it through the elevated step. That
//! file belongs to the person, and a program running as them could change
//! it, so honouring it from the copy that runs as the system would hand that
//! program the system account. The grant lives in [`SystemTools`] instead,
//! in a file only an administrator can change, written by the elevated step
//! of setting up.

use serde::{Deserialize, Serialize};
use std::path::Path;

fn yes() -> bool {
    true
}

/// One thing a helper may or may not do. The order is the order shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// Use the mouse and keyboard.
    Control,
    /// Work at the lock screen, the sign in screen and UAC prompts.
    SecureDesktop,
    /// Control every window: ones that run as an administrator, and
    /// Windows' own error messages, through the service's SYSTEM copy.
    Elevated,
    /// Let helper tools run commands and copy files, as the signed in person.
    Tools,
    /// See what the person copies, and paste to them.
    Clipboard,
    /// Hear this computer's sound.
    Sound,
    /// Run helper tools at the sign in screen and while locked, as the
    /// system account.
    SystemTools,
}

impl Permission {
    /// Every permission, in the order a screen lists them.
    pub const ALL: [Permission; 7] = [
        Permission::Control,
        Permission::SecureDesktop,
        Permission::Elevated,
        Permission::Tools,
        Permission::Clipboard,
        Permission::Sound,
        Permission::SystemTools,
    ];
    /// The checkbox's words.
    pub fn label(self) -> &'static str {
        match self {
            Permission::Control => "Control the mouse and keyboard",
            Permission::SecureDesktop => {
                "Work at the lock screen, the sign in screen and permission (UAC) prompts"
            }
            Permission::Elevated => {
                "Control every window, including ones that run as administrator"
            }
            Permission::Tools => "Let helper tools run commands and copy files",
            Permission::Clipboard => "See and set the clipboard (what you copy)",
            Permission::Sound => "Hear this computer's sound",
            Permission::SystemTools => {
                "Run commands at the sign in screen and while locked (as the system account, with full control of this computer)"
            }
        }
    }
    /// A plain line under the checkbox.
    pub fn detail(self) -> &'static str {
        match self {
            Permission::Control => "Without it a helper can only watch.",
            Permission::SecureDesktop => {
                "So a helper is not cut off when the screen locks or Windows asks for permission."
            }
            Permission::Elevated => {
                "Windows keeps other programs away from windows opened with Run as administrator and from its own error messages. With this and the service set up, a helper clicks and types everywhere you could."
            }
            Permission::Tools => {
                "For helper tools, such as DeskVNC's agents, that work outside what the screen shows. Commands run as you."
            }
            Permission::Clipboard => {
                "Text you copy while they are connected goes to them, and that is sometimes a password. Never at the sign in screen."
            }
            Permission::Sound => "The helper's viewer keeps sound muted until they turn it on.",
            Permission::SystemTools => {
                "Nobody is signed in to approve anything then, and a command can change anything on this computer. Off unless you choose it here or with Select all, and you are asked once more either way."
            }
        }
    }
}

/// What a helper may do. Seeing the screen comes with any connection.
///
/// Every field has a default, so an entry saved before a permission existed
/// reads as it behaved then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    #[serde(default = "yes")]
    pub control: bool,
    #[serde(default = "yes")]
    pub secure_desktop: bool,
    #[serde(default = "yes")]
    pub elevated: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub clipboard: bool,
    #[serde(default = "yes")]
    pub sound: bool,
    #[serde(default)]
    pub system_tools: bool,
}

impl Default for Permissions {
    /// What this computer allows when nobody chose: everything a helper
    /// could do before these settings existed, which each helper's own entry
    /// then narrows, and never the system account.
    fn default() -> Self {
        Self::select_all()
    }
}

impl Permissions {
    /// Nothing beyond seeing the screen.
    pub const fn none() -> Self {
        Self {
            control: false,
            secure_desktop: false,
            elevated: false,
            tools: false,
            clipboard: false,
            sound: false,
            system_tools: false,
        }
    }
    /// Everything the person's own settings decide: all but running
    /// commands as the system account, which Select all also asks an
    /// administrator for, in [`SystemTools`].
    pub const fn select_all() -> Self {
        Self {
            control: true,
            secure_desktop: true,
            elevated: true,
            tools: true,
            clipboard: true,
            sound: true,
            system_tools: false,
        }
    }
    /// What the unattended password grants when the person first sees the
    /// list: everything Select all ticks but helper tools.
    pub const fn password_default() -> Self {
        let mut all = Self::select_all();
        all.tools = false;
        all
    }
    /// What the password granted before these settings existed, and still
    /// grants until the person chooses: viewing and control, at the sign in
    /// screen too, and nothing else.
    pub const fn password_before() -> Self {
        Self {
            control: true,
            secure_desktop: true,
            elevated: true,
            tools: false,
            clipboard: false,
            sound: false,
            system_tools: false,
        }
    }
    pub fn get(&self, which: Permission) -> bool {
        match which {
            Permission::Control => self.control,
            Permission::SecureDesktop => self.secure_desktop,
            Permission::Elevated => self.elevated,
            Permission::Tools => self.tools,
            Permission::Clipboard => self.clipboard,
            Permission::Sound => self.sound,
            Permission::SystemTools => self.system_tools,
        }
    }
    pub fn set(&mut self, which: Permission, on: bool) {
        match which {
            Permission::Control => self.control = on,
            Permission::SecureDesktop => self.secure_desktop = on,
            Permission::Elevated => self.elevated = on,
            Permission::Tools => self.tools = on,
            Permission::Clipboard => self.clipboard = on,
            Permission::Sound => self.sound = on,
            Permission::SystemTools => self.system_tools = on,
        }
    }
    /// Only what both allow.
    pub fn and(self, other: Self) -> Self {
        Self {
            control: self.control && other.control,
            secure_desktop: self.secure_desktop && other.secure_desktop,
            elevated: self.elevated && other.elevated,
            tools: self.tools && other.tools,
            clipboard: self.clipboard && other.clipboard,
            sound: self.sound && other.sound,
            system_tools: self.system_tools && other.system_tools,
        }
    }
    /// Whether everything the person's own settings decide is ticked. A
    /// list that shows the system account also needs [`SystemTools`] to
    /// say yes before Select all shows as ticked.
    pub fn all_selected(&self) -> bool {
        Permission::ALL
            .iter()
            .filter(|p| **p != Permission::SystemTools)
            .all(|p| self.get(*p))
    }
    /// Tick everything the person's own settings decide, or untick it,
    /// leaving the system account as it is: Select all changes that one
    /// through the administrator's file, after asking.
    pub fn select(&mut self, all: bool) {
        for p in Permission::ALL {
            if p != Permission::SystemTools {
                self.set(p, all);
            }
        }
    }
    /// One line saying what these allow, for a list where the boxes are
    /// folded away: "View and control the screen, sound" or "View only".
    pub fn summary(&self) -> String {
        let parts: Vec<&str> = Permission::ALL
            .iter()
            .filter(|p| self.get(**p))
            .map(|p| p.short())
            .collect();
        if parts.is_empty() {
            "View only".into()
        } else {
            format!("View, {}", parts.join(", "))
        }
    }
}

impl Permission {
    /// A few words for [`Permissions::summary`].
    pub fn short(self) -> &'static str {
        match self {
            Permission::Control => "control",
            Permission::SecureDesktop => "lock and sign in screens, UAC",
            Permission::Elevated => "every window",
            Permission::Tools => "commands and files",
            Permission::Clipboard => "clipboard",
            Permission::Sound => "sound",
            Permission::SystemTools => "commands as the system account",
        }
    }
}

/// What a helper gets for one connection, from what it was granted, what it
/// said it can do, where the connection is served and who may run commands
/// as the system account.
///
/// * At the sign in screen, or a locked screen served by the system's copy,
///   nothing the person copies is shown, and commands run only for a helper
///   an administrator allowed to run them as the system account.
/// * Commands as the system account only ever happen there.
pub fn effective(
    granted: Permissions,
    computer: Permissions,
    offered_tools: bool,
    offered_clipboard: bool,
    login: bool,
    system_tools: bool,
) -> Permissions {
    let mut p = granted.and(computer);
    if login {
        p.clipboard = false;
        p.system_tools = p.system_tools && system_tools;
        p.tools = p.tools && p.system_tools;
    } else {
        p.system_tools = false;
    }
    p.tools = p.tools && offered_tools;
    p.clipboard = p.clipboard && offered_clipboard;
    p
}

/// Who may run commands as the system account, in a file only an
/// administrator can change. Written only by the elevated step of setting
/// up; read by the copy that runs as the system.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemTools {
    /// Paired helpers, by the key they connect with.
    #[serde(default)]
    pub helpers: Vec<String>,
    /// A helper who connects with the unattended password.
    #[serde(default)]
    pub password: bool,
    /// The service starts the app in the tray with the person's full
    /// administrator token at every sign in, with no prompt, because the
    /// person allowed helpers to control windows that run as administrator.
    /// Kept here, beside the other choices only an administrator makes.
    #[serde(default)]
    pub start_elevated: bool,
    /// Helpers' commands and files may run with the full administrator
    /// rights of the person signed in, when the person chose that under
    /// "Helper commands and files run as". Kept here, as the person's own
    /// programs could otherwise give anyone they pair a way past UAC.
    #[serde(default)]
    pub tools_elevated: bool,
}

/// Which account a helper's commands and files run as while the copy the
/// Windows service starts answers for this computer and somebody is signed
/// in. At the sign in screen, with nobody signed in, they run only as the
/// system account and only where [`SystemTools`] allows it, whatever this
/// says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunAs {
    /// The person signed in, with the rights they work with.
    #[default]
    Person,
    /// The person signed in, with their full administrator rights, where
    /// [`SystemTools::tools_elevated`] allows it; as [`RunAs::Person`]
    /// otherwise.
    Administrator,
    /// The system account, for a helper [`SystemTools`] allows; nobody else
    /// may run commands at all.
    System,
}

impl SystemTools {
    /// The file's name, beside the copy of the app only an administrator
    /// can change.
    pub const FILE: &'static str = "system-commands.json";

    /// Read it. Missing or damaged means nobody: the safe answer.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .filter(|bytes| bytes.len() < 64 * 1024)
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
    /// Whether `peer` may run commands as the system account, connected by
    /// the password or not.
    pub fn allows(&self, peer: &str, by_password: bool) -> bool {
        if by_password {
            self.password
        } else {
            self.helpers.iter().any(|h| h == peer)
        }
    }
    /// Give `peer` the right, or take it away. `None` is the password.
    pub fn set(&mut self, peer: Option<&str>, on: bool) {
        match peer {
            None => self.password = on,
            Some(peer) => {
                self.helpers.retain(|h| h != peer);
                if on {
                    self.helpers.push(peer.to_string());
                }
            }
        }
    }
    /// The change asked for on the command line of the elevated step:
    /// `password` or a helper's key, then `on` or `off`. A helper's key is
    /// only ever hex, so nothing else can get into the file.
    pub fn parse_change(who: &str, state: &str) -> Option<(Option<String>, bool)> {
        let on = match state {
            "on" => true,
            "off" => false,
            _ => return None,
        };
        if who == "password" {
            return Some((None, on));
        }
        (!who.is_empty() && who.len() <= 128 && who.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| (Some(who.to_ascii_lowercase()), on))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_persons_own_select_leaves_the_system_account_to_the_administrators_file() {
        // Select all on a list asks once and then has an administrator write
        // the system account grant; the person's own file never carries it.
        let mut p = Permissions::none();
        p.select(true);
        assert!(p.all_selected());
        assert!(!p.system_tools);
        assert_eq!(p, Permissions::select_all());
        // Unticking all leaves a system account grant alone, both ways.
        p.system_tools = true;
        p.select(false);
        assert!(p.system_tools);
        assert!(!p.control && !p.tools && !p.sound);
        p.select(true);
        assert!(p.system_tools && p.all_selected());
    }

    #[test]
    fn the_password_starts_with_everything_but_tools() {
        let p = Permissions::password_default();
        assert!(!p.tools && !p.system_tools);
        assert!(p.control && p.secure_desktop && p.elevated && p.clipboard && p.sound);
        assert!(!p.all_selected());
        // Before anyone chose: viewing and control, nothing more.
        let before = Permissions::password_before();
        assert!(before.control && !before.tools && !before.clipboard && !before.sound);
    }

    #[test]
    fn an_old_entry_reads_as_it_behaved() {
        // Nothing saved: what this computer allowed before.
        let p: Permissions = serde_json::from_str("{}").unwrap();
        assert!(p.control && p.secure_desktop && p.elevated && p.sound);
        assert!(!p.tools && !p.clipboard && !p.system_tools);
        let p: Permissions = serde_json::from_str(r#"{"control":false,"tools":true}"#).unwrap();
        assert!(!p.control && p.tools);
    }

    #[test]
    fn get_and_set_cover_every_permission() {
        for which in Permission::ALL {
            let mut p = Permissions::none();
            p.set(which, true);
            assert!(p.get(which));
            assert_eq!(
                Permission::ALL.iter().filter(|w| p.get(**w)).count(),
                1,
                "{which:?}"
            );
            assert!(!which.label().is_empty() && !which.detail().is_empty());
            assert!(!which.label().contains('\u{2014}') && !which.label().contains('\u{2013}'));
        }
    }

    #[test]
    fn a_connection_never_gets_more_than_the_computer_allows() {
        let mut computer = Permissions::select_all();
        computer.clipboard = false;
        let got = effective(
            Permissions::select_all(),
            computer,
            true,
            true,
            false,
            false,
        );
        assert!(!got.clipboard && got.tools && got.control);
        // Nor more than the helper said it can do.
        let got = effective(
            Permissions::select_all(),
            Permissions::select_all(),
            false,
            false,
            false,
            false,
        );
        assert!(!got.tools && !got.clipboard);
    }

    #[test]
    fn the_system_account_only_at_the_sign_in_screen_and_only_when_an_administrator_said_so() {
        let mut all = Permissions::select_all();
        all.system_tools = true;
        let mut computer = Permissions::select_all();
        computer.system_tools = true;
        // Signed in: commands run as the person, never as the system.
        let got = effective(all, computer, true, true, false, true);
        assert!(got.tools && !got.system_tools);
        // At the sign in screen with the administrator's file saying yes.
        let got = effective(all, computer, true, true, true, true);
        assert!(got.tools && got.system_tools && !got.clipboard);
        // The person's own settings alone are not enough.
        let got = effective(all, computer, true, true, true, false);
        assert!(!got.tools && !got.system_tools);
        // Allowed by the administrator but not ticked for this helper.
        let got = effective(Permissions::select_all(), computer, true, true, true, true);
        assert!(!got.tools && !got.system_tools);
        // Ticked for the helper but not for this computer.
        let got = effective(all, Permissions::select_all(), true, true, true, true);
        assert!(!got.tools);
    }

    #[test]
    fn the_administrators_file_says_who_and_nothing_else() {
        let mut file = SystemTools::default();
        assert!(!file.allows("ab12", false) && !file.allows("ab12", true));
        file.set(Some("ab12"), true);
        file.set(Some("ab12"), true);
        assert_eq!(file.helpers, ["ab12"]);
        assert!(file.allows("ab12", false));
        // The password is its own grant, not any helper's.
        assert!(!file.allows("ab12", true));
        file.set(None, true);
        assert!(file.allows("someone", true));
        file.set(Some("ab12"), false);
        assert!(file.helpers.is_empty());

        assert_eq!(
            SystemTools::parse_change("password", "on"),
            Some((None, true))
        );
        assert_eq!(
            SystemTools::parse_change("AB12", "off"),
            Some((Some("ab12".into()), false))
        );
        for bad in ["", "ab 12", "ab12\" ,\"x", "../x"] {
            assert_eq!(SystemTools::parse_change(bad, "on"), None, "{bad}");
        }
        assert_eq!(SystemTools::parse_change("ab12", "yes"), None);

        // Missing or damaged reads as nobody.
        let dir = std::env::temp_dir().join(format!("system-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(SystemTools::FILE);
        assert_eq!(SystemTools::load(&path), SystemTools::default());
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(SystemTools::load(&path), SystemTools::default());
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        assert_eq!(SystemTools::load(&path), file);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;

    #[test]
    fn a_summary_names_each_thing_allowed() {
        assert_eq!(Permissions::none().summary(), "View only");
        let mut p = Permissions::none();
        p.control = true;
        p.sound = true;
        assert_eq!(p.summary(), "View, control, sound");
        assert!(
            !Permissions::select_all()
                .summary()
                .contains("system account")
        );
    }
}
