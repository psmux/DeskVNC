//! Commands DeskVNC's Get help runs this app with, so the parts of
//! unattended access that need the installed service work the same from
//! there as from this app's Permissions page, by the same rules:
//!
//! * `--status-json` prints what is set up on this computer, as JSON.
//! * `--set-up` sets up everything that is missing, with one administrator
//!   prompt, exactly as the Set up everything that is missing button does.
//!
//! Neither opens a window, and neither is the app in the tray, so the single
//! instance rule (instance.rs) leaves them alone.

use anyhow::Result;
use boundary_session::{permissions::SystemTools, unattended::Access};
use serde::Serialize;

/// What `--status-json` prints.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub version: &'static str,
    /// Whether this system can start anything before sign in at all.
    pub login_supported: bool,
    /// Started before anyone signs in (the service on Windows).
    pub login: bool,
    pub firewall: bool,
    /// Windows only: whether the app starts as administrator at sign in,
    /// and whether the computer's permissions want it to.
    pub starts_elevated: bool,
    pub elevated_wanted: bool,
    /// Windows only: the service's SYSTEM copy answers in this session, so
    /// a helper allowed every window can click and type in all of them:
    /// administrator windows, UAC prompts and Windows error messages.
    pub every_window: bool,
    /// The sign in entry: "off", "current" or "stale".
    pub autostart: &'static str,
    pub autostart_program: Option<String>,
    /// The administrator's choices about the system account.
    pub system_tools_password: bool,
    pub system_tools_helpers: Vec<String>,
    /// Why the copy at the sign in screen should be set up again (it runs
    /// from where the person can change it, or is another version), with
    /// the words Support's notice uses. `None` when it is fine.
    pub refresh: Option<Refresh>,
}

/// The notice offering to set the copy at the sign in screen up again.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Refresh {
    pub title: String,
    pub detail: String,
    pub button: &'static str,
}

fn access() -> Access {
    boundary_provision::platform::data_dir()
        .ok()
        .and_then(|dir| Access::load(&dir.join("access.json")).ok())
        .unwrap_or_default()
}

/// The administrator's choices this app wants: what the file says now,
/// with starting elevated following the permission for elevated windows.
pub fn admin_wanted(now: &SystemTools, access: &Access) -> SystemTools {
    let mut admin = now.clone();
    admin.start_elevated = cfg!(windows) && access.enabled && access.computer.elevated;
    // Helpers' commands run with the person's full administrator rights
    // only once an administrator agreed, here.
    admin.tools_elevated = cfg!(windows)
        && access.enabled
        && access.run_as == boundary_session::permissions::RunAs::Administrator;
    admin
}

pub fn status() -> Status {
    use boundary_provision::autostart::State;
    let setup = crate::setup::status();
    let access = access();
    let (autostart, program) = match crate::unattended::autostart::state() {
        State::Off => ("off", None),
        State::Current => ("current", None),
        State::Stale(program) => ("stale", program.map(|p| p.display().to_string())),
    };
    Status {
        version: env!("CARGO_PKG_VERSION"),
        login_supported: crate::login::SUPPORTED,
        login: setup.service,
        firewall: setup.firewall,
        starts_elevated: setup.admin.start_elevated,
        elevated_wanted: admin_wanted(&setup.admin, &access).start_elevated,
        every_window: setup.every_window,
        autostart,
        autostart_program: program,
        system_tools_password: setup.admin.password,
        system_tools_helpers: setup.admin.helpers.clone(),
        refresh: crate::login::refresh().map(|r| Refresh {
            title: r.title(),
            detail: r.detail(),
            button: r.button(),
        }),
    }
}

/// Set up everything that is missing, as the button does.
pub fn set_up() -> Result<()> {
    let _ = crate::unattended::autostart::set(true);
    let now = crate::setup::status();
    let access = access();
    #[cfg(windows)]
    {
        let plan = crate::setup::Plan {
            service: true,
            firewall: true,
            admin: admin_wanted(&now.admin, &access),
        };
        if now.service
            && now.firewall
            && plan.admin == now.admin
            && crate::login::refresh().is_none()
        {
            return Ok(());
        }
        crate::login::elevated_setup(&plan)?;
        take_over_from_older();
    }
    #[cfg(not(windows))]
    {
        let _ = access;
        if now.service && now.firewall && crate::login::refresh().is_none() {
            return Ok(());
        }

        crate::login::set(true)?;
    }
    let _ = crate::unattended::autostart::repair();
    Ok(())
}

/// After an update, the person's own app may still be the old program,
/// running from the file setup moved aside. Start the installed copy: it is
/// newer, so it asks the old one to quit and takes its place.
#[cfg(windows)]
fn take_over_from_older() {
    use boundary_provision::instance;
    let Some(installed) = instance::installed_support() else {
        return;
    };
    let Some(running) = instance::running_support() else {
        return;
    };
    let Some(new) = instance::support_version(&installed) else {
        return;
    };
    if instance::version_key(&new) > instance::version_key(&running.version) {
        // Without this run's pipes: DeskVNC waits for them to close.
        let _ = boundary_provision::sync::launch(&installed, &["--background"], true);
    }
}
