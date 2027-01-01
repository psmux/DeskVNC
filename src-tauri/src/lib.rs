//! DeskVNCViewer Tauri shell.
//!
//! Thin adapter over the UI-agnostic crates (PRD/01 §1): `vnc-core` does the
//! protocol work, `vnc-store` persistence/keychain, `vnc-discovery` LAN
//! discovery. This crate wires them to windows, commands, channels, menu,
//! tray, and the capability-scoped IPC surface.

mod agent;
mod commands;
mod framing;
mod i18n;
#[cfg(desktop)]
mod instance;
mod logging;
mod menu;
mod state;
mod thumbnail;
mod tray;
mod tunnel;
mod windows;

use std::sync::Arc;

use tauri::{Manager, RunEvent};

use state::AppState;

/// Lift the soft limit on open files to what the system allows.
///
/// An app started by launchd gets a soft limit of 256. DeskVNC holds a socket
/// per session, per agent attachment and per Boundary path, and every agent
/// session on the machine reconnects at once when the viewer starts, so on
/// a busy Mac it reached 256 two seconds after launch and the agent socket
/// stopped accepting anyone.
#[cfg(unix)]
fn raise_open_file_limit() {
    // SAFETY: getrlimit and setrlimit only read and write the struct given.
    unsafe {
        let mut limit = std::mem::zeroed::<libc::rlimit>();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
            return;
        }
        // macOS refuses more than OPEN_MAX for the soft limit even when the
        // hard limit says unlimited.
        let wanted = limit.rlim_max.min(10_240);
        if limit.rlim_cur < wanted {
            limit.rlim_cur = wanted;
            let _ = libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

pub fn run() {
    logging::init();
    #[cfg(unix)]
    raise_open_file_limit();

    let mut builder = tauri::Builder::default();

    #[cfg(desktop)]
    {
        // An older DeskVNC still running quits for this newer one, rather
        // than this one handing itself to it (see instance.rs).
        instance::replace_older();
        builder = builder
            // Must be registered first so a second launch is forwarded before
            // any other plugin runs.
            .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
            }))
            // The ONLY thing the global-shortcut plugin is used for is the
            // capture escape hatch. It is the wrong tool for capture itself
            // (PRD/06 §3: it is `RegisterHotKey`-based and system shortcuts
            // always win) but exactly right for a panic button that must work
            // even while a native hook is swallowing keys.
            .plugin(
                tauri_plugin_global_shortcut::Builder::new()
                    .with_handler(|app, _shortcut, event| {
                        if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                            commands::capture::force_release(app);
                        }
                    })
                    .build(),
            )
            .plugin(tauri_plugin_window_state::Builder::new().build());
    }

    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_store::Builder::new().build())
        .setup(|app| {
            // Storage lives under the per-user Tauri app data dir.
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;

            let store = Arc::new(vnc_store::Store::open(Some(data_dir.clone()))?);
            let credentials = Arc::new(vnc_store::CredentialStore::new(data_dir.clone()));
            // A save that has to wait for the encrypted file's master password
            // is announced to every window, which asks the person once.
            {
                let handle = app.handle().clone();
                credentials.set_locked_save_listener(Box::new(move |host_id| {
                    use tauri::Emitter;
                    let _ = handle.emit(
                        commands::credentials::CREDENTIAL_STORE_LOCKED,
                        serde_json::json!({ "hostId": host_id }),
                    );
                }));
            }
            // The pin store is built first and shared, because three
            // features verify against it: the Files panel, the RFB tunnel and
            // the SSH protocol driver. One store is the invariant, so it is
            // constructed once here rather than by whichever of them happens
            // to start first.
            let boundary_dir = data_dir.clone();
            let files_state = commands::files::FilesState::new(data_dir);
            let host_keys = files_state.host_key_verifier();
            app.manage(AppState::new(store, credentials, host_keys));
            // The interface language, read before the menus below are built
            // so they come up in it.
            commands::i18n::load(&app.state::<AppState>());
            // Password managers a host can take its sign in from. Opt in:
            // the registry starts empty and `load` enables only what this
            // person added, from a record in the credential store. With none
            // added nothing runs, not even the auto lock timer. Loaded again
            // when the encrypted file unlocks (`unlock_credentials`).
            app.manage(commands::providers::Providers::new());
            commands::providers::load(app.handle());
            // Boundary's lasting helper identity, and saving computers that
            // pair this helper, so they appear in the Library to reopen.
            commands::boundary::install(app.handle(), &boundary_dir);
            // Get help: sharing this computer, and unattended access when
            // the person switched it on.
            commands::support::install(app.handle());
            #[cfg(desktop)]
            instance::hold(app.handle());
            // Started at sign in for unattended access: out of the way until
            // a helper connects, when the window comes forward to say so.
            if std::env::args().any(|a| a == boundary_provision::autostart::BACKGROUND) {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.minimize();
                }
            }
            // File-transfer sidecars live in their own managed state so the
            // SFTP registry stays independent of the session registry
            // (PRD/08 §2.1).
            app.manage(files_state);
            // Remote shells. Separate registry again, but deliberately no
            // separate host-key store: `SshState` borrows `FilesState`'s, so
            // trusting a machine once covers its terminal, its Files panel
            // and its RFB tunnel alike.
            app.manage(commands::ssh::SshState::new());
            // Native shortcut capture (PRD/06 §3 Tier 2). Constructing the
            // backend installs nothing and prompts for nothing, capture is
            // strictly opt-in, per session, from the toolbar toggle.
            app.manage(Arc::new(commands::capture::CaptureState::new(app.handle())));

            menu::install(app.handle())?;
            tray::install(app.handle())?;

            // The agent plane, if a person has switched it on. With the
            // setting off this binds nothing, spawns nothing and creates no
            // file, which is what `AGENT_BRIEF` D2 and `00 R40` require of an
            // ordinary install.
            commands::agent::install(app.handle());

            // The once a day look at GitHub Releases, when it is switched on,
            // and the notification that links to a new release.
            commands::updates::init(app.handle());

            // Escape hatch (PRD/06 §3): force-release capture from anywhere.
            // A stuck grab that swallows the keyboard is unforgivable, so this
            // is registered up front and never unregistered.
            #[cfg(desktop)]
            {
                use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut};
                let release = Shortcut::new(
                    Some(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SHIFT),
                    Code::Escape,
                );
                if let Err(e) = app.global_shortcut().register(release) {
                    // Non-fatal: another app may already own the combo. Capture
                    // still auto-releases on blur/close/exit, and the toolbar
                    // toggle still works.
                    tracing::warn!("could not register the capture release hotkey: {e}");
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                // Closing a session window cancels its session(s) so the socket
                // sends a clean RFB close (PRD/01 §6).
                // Every hook here is keyed on what the window actually OWNS,
                // not on its label. A session used to imply a window called
                // `session-<id>`, but in tabbed view sessions live in `main`
                // alongside the library, so `main` closing has to tear its
                // sessions down exactly the way a session window does. Each
                // call is a no-op for a window that owns nothing, which is what
                // `main` is in the one-window-per-session mode.
                tauri::WindowEvent::CloseRequested { .. } => {
                    // Release the keyboard FIRST: whatever else fails, the user
                    // must not be left with a grab held by a window that is
                    // going away.
                    commands::capture::release_for_window(window.app_handle(), window.label());
                    if let Some(state) = window.try_state::<AppState>() {
                        state.shutdown_sessions_for_window(window.label());
                    }
                    // …and cancel any file transfers that window owned.
                    if let Some(files) = window.try_state::<commands::files::FilesState>() {
                        files.shutdown_for_window(window.label());
                    }
                    // …and end any remote shells it owned.
                    if let Some(ssh) = window.try_state::<commands::ssh::SshState>() {
                        ssh.shutdown_for_window(window.label());
                    }
                }
                // Capture is only ever held while the window that asked for it
                // is focused (PRD/06 §3). Blur disarms; focus re-arms if the
                // user still has pass-through switched on for that session.
                //
                // There is deliberately no "focus moved elsewhere, force
                // release" branch any more: the owning window's own blur event
                // already disarms, and with tabs the library and the session
                // share one window, so focusing it would have released the grab
                // the user had just asked for.
                tauri::WindowEvent::Focused(focused) => {
                    if *focused {
                        commands::capture::rearm_for_window(window.app_handle(), window.label());
                    } else {
                        commands::capture::disarm_for_window(window.app_handle(), window.label());
                    }
                }
                // A destroyed window can never re-arm, so drop the intent too.
                tauri::WindowEvent::Destroyed => {
                    commands::capture::release_for_window(window.app_handle(), window.label());
                    // A scan whose window is gone has nobody left to show its
                    // progress or to stop it. Destroyed rather than
                    // CloseRequested, since a close can still be called off.
                    if let Some(state) = window.try_state::<AppState>() {
                        state.discovery.stop_scan_started_by(window.label());
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            // hosts / library
            commands::hosts::list_hosts,
            commands::hosts::get_host,
            commands::hosts::save_host,
            commands::hosts::ensure_auto_host,
            commands::hosts::delete_host,
            commands::hosts::touch_connected,
            commands::hosts::list_groups,
            commands::hosts::save_group,
            commands::hosts::delete_group,
            commands::hosts::list_tags,
            commands::hosts::save_tag,
            commands::hosts::delete_tag,
            commands::hosts::set_host_tags,
            commands::hosts::set_hosts_group,
            commands::hosts::add_tag_to_hosts,
            commands::hosts::remove_tag_from_hosts,
            commands::hosts::merge_group,
            commands::hosts::merge_tag,
            commands::hosts::list_history,
            commands::hosts::get_thumbnail,
            commands::about::about_info,
            commands::hosts::get_app_setting,
            commands::hosts::set_app_setting,
            // native menu
            commands::menu::sync_session_menu,
            commands::i18n::ui_language,
            commands::i18n::set_ui_language,
            // .rdp file import
            commands::rdpfile::import_rdp_file,
            commands::rdpfile::import_rdp_files,
            // credentials
            commands::credentials::save_password,
            commands::credentials::has_password,
            commands::credentials::saved_user_names,
            commands::credentials::list_saved_credentials,
            commands::credentials::save_saved_credential,
            commands::credentials::delete_saved_credential,
            commands::credentials::delete_password,
            commands::credentials::credential_backend,
            commands::credentials::unlock_credentials,
            commands::credentials::credential_status,
            // password managers
            commands::providers::secret_provider_catalog,
            commands::providers::secret_providers,
            commands::providers::detect_secret_provider_program,
            commands::providers::add_secret_provider,
            commands::providers::remove_secret_provider,
            commands::providers::request_secret_provider_unlock,
            commands::providers::secret_provider_unlock_prompt,
            commands::providers::unlock_secret_provider,
            commands::providers::lock_secret_provider,
            commands::providers::search_secret_provider,
            commands::providers::secret_provider_bindings,
            commands::providers::revoke_secret_provider_binding,
            // discovery
            commands::discovery::start_discovery,
            commands::discovery::stop_discovery,
            commands::discovery::scan_network,
            commands::discovery::stop_scan,
            commands::discovery::deep_probe,
            commands::discovery::local_subnets,
            commands::discovery::scan_networks,
            commands::discovery::identify_address,
            commands::discovery::wake_host,
            // sessions
            commands::session::connect_session,
            commands::boundary::connect_boundary,
            commands::boundary::boundary_provider_start,
            commands::boundary::boundary_provider_status,
            commands::boundary::boundary_provider_cancel,
            commands::boundary::boundary_sound,
            commands::boundary::boundary_show_display,
            // get help (this computer shared over Boundary)
            commands::support::support_state,
            commands::support::support_refresh_displays,
            commands::support::support_set_display,
            commands::support::support_set_code_service,
            commands::support::support_share,
            commands::support::support_stop,
            commands::support::support_full_invitation,
            commands::support::support_answer,
            commands::support::support_answer_ask,
            commands::support::support_set_control,
            commands::support::support_set_tools,
            commands::support::support_pair,
            commands::support::support_set_unattended,
            commands::support::support_direct_allowed,
            commands::support::support_allow_direct,
            commands::support::support_set_helper,
            commands::support::support_remove_helper,
            commands::support::support_set_password,
            commands::support::support_set_autostart,
            commands::support::support_set_computer_permissions,
            commands::support::support_set_service_choices,
            commands::support::support_set_helper_permissions,
            commands::support::support_set_password_permissions,
            commands::support::support_setup_status,
            commands::support::support_set_up,
            commands::support::support_open_support,
            commands::support::support_sync_installed,
            commands::support::support_set_clipboard,
            commands::support::support_set_sound,
            commands::support::support_share_again,
            commands::support::support_end_sign_in_session,
            commands::support::support_dismiss_notice,
            commands::support::support_end_unattended,
            commands::support::support_stop_unattended_tools,
            commands::support::support_request_screen_permission,
            commands::support::support_open_input_settings,
            commands::support::support_save_network,
            commands::session::disconnect_session,
            commands::session::send_input,
            commands::session::trace_enabled,
            commands::session::trace_marks,
            commands::session::set_quality,
            commands::session::request_resize,
            commands::session::refresh_session,
            commands::session::frames_delivered,
            commands::session::set_view_only,
            commands::session::set_prefer_scancodes,
            commands::session::set_always_refresh,
            commands::session::send_clipboard,
            commands::session::set_local_clipboard,
            commands::session::read_local_clipboard,
            commands::session::reconnect_now,
            commands::session::release_all_keys,
            commands::session::capture_thumbnail,
            commands::session::trust_certificate,
            commands::session::forget_certificate,
            commands::session::provide_credentials,
            commands::session::cancel_credentials,
            commands::session::choose_mac_session,
            commands::session::session_credential_state,
            commands::session::bind_session_to_host,
            commands::session::pending_credential_request,
            commands::session::boundary_permission,
            commands::session::open_session_window,
            commands::session::release_session_claim,
            commands::session::fullscreen_session,
            commands::session::leave_fullscreen,
            commands::session::list_active_sessions,
            // agent plane (dvvp.v1)
            commands::agent::agent_status,
            commands::agent::agent_take_the_wheel,
            commands::agent::agent_requests,
            commands::agent::agent_request_answer,
            commands::agent::agent_requests_mute,
            commands::agent::agent_requests_unmute,
            commands::agent::agent_register_with_claude,
            commands::agent::agent_setup_agents,
            commands::agent::agent_remove_from_agents,
            // file transfer (SFTP sidecar)
            commands::files::files_probe,
            commands::files::files_connect,
            commands::files::files_disconnect,
            commands::files::files_status,
            commands::files::files_home,
            commands::files::files_list,
            commands::files::files_mkdir,
            commands::files::files_remove,
            commands::files::files_rename,
            commands::files::files_upload,
            commands::files::files_download,
            commands::files::files_cancel,
            commands::files::files_local_home,
            commands::files::files_local_list,
            commands::files::files_local_mkdir,
            commands::files::files_local_rename,
            commands::files::files_local_remove,
            // remote shell (pty over the same ssh carrier)
            commands::ssh::ssh_probe,
            commands::ssh::ssh_list_local_keys,
            commands::ssh::ssh_list_wsl_distros,
            commands::ssh::ssh_connect,
            commands::ssh::ssh_send,
            commands::ssh::ssh_resize,
            commands::ssh::ssh_reconnect_now,
            commands::ssh::ssh_disconnect,
            // native keyboard capture (shortcut pass-through)
            commands::capture::capture_start,
            commands::capture::capture_stop,
            commands::capture::capture_status,
            commands::capture::capture_permission_granted,
            commands::capture::capture_request_permission,
            // updates (GitHub Releases)
            commands::updates::update_status,
            commands::updates::update_check,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build tauri application")
        .run(|app, event| {
            if let RunEvent::ExitRequested { .. } = event {
                #[cfg(desktop)]
                instance::withdraw();
                // Release the keyboard before anything else can fail: the app

                // must never exit leaving a native hook installed.
                commands::capture::release_on_exit(app);
                // Every password manager session is dropped before the app
                // goes.
                commands::providers::lock_all(app);
                // Graceful shutdown: cancel every session, then give the
                // per-session tasks a beat to close their sockets cleanly.
                if let Some(state) = app.try_state::<AppState>() {
                    // The socket goes first: an agent that reconnects to a
                    // path the application no longer serves gets a refusal,
                    // and an agent that finds the file still there while the
                    // sessions are being torn down gets a limb that dies under
                    // it.
                    agent::stop(&state.agent);
                    state.shutdown_all_sessions();
                    state.discovery.cancel_all();
                }
                if let Some(files) = app.try_state::<commands::files::FilesState>() {
                    files.shutdown_all();
                }
                if let Some(ssh) = app.try_state::<commands::ssh::SshState>() {
                    ssh.shutdown_all();
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        });
}
