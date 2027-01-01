//! Native application menu bar.
//!
//! Custom items emit a `menu://action` JSON event (`{ id }`) to the focused
//! window, which the frontend routes. The two File items that belong to the
//! library go to the library window instead of the focused one. Window-level
//! actions (fullscreen) are handled natively here.
//!
//! The View and Session menus carry everything the floating session toolbar
//! offers, because Preferences can hide that toolbar outright and the menu is
//! then the only way to reach any of it. That makes the menu stateful: it has
//! to show which scaling mode, quality preset and monitor are actually in use,
//! so the session view pushes its state through `sync_session_menu` whenever
//! it changes and whenever its window takes the focus. The handles needed to
//! apply that state are kept in [`SessionMenu`], managed alongside `AppState`.
//!
//! Every label comes from the translation catalog ([`crate::i18n`]). When the
//! language changes the whole menu is built again ([`relabel`]) and the last
//! state the webview pushed is applied to it, so the ticks survive.

use std::collections::HashMap;

use crate::i18n::{tr, tr_count};

use parking_lot::Mutex;
use serde::Deserialize;
use tauri::menu::{
    CheckMenuItem, MenuBuilder, MenuItem, MenuItemBuilder, MenuItemKind, PredefinedMenuItem,
    Submenu, SubmenuBuilder,
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, Wry};

/// Kept in step with `ui/src/screens/About.tsx`, which shows the same details
/// in the in-app dialog used on every platform.
const CONTACT_URL: &str = "https://github.com/psmux";
const PROJECT_URL: &str = "https://github.com/psmux/DeskVNC";

/// The one check item that means something with no session in front: it is a
/// preference, not a property of a connection, and Preferences is reachable
/// from the library window where nothing is connected at all.
const HIDE_TOOLBAR: &str = "menu:hide-toolbar";

/// The fixed sizes the Resolution submenu offers.
///
/// These are the tokens the rows carry, matching the item ids above and
/// `RDP_FIXED_SIZES` in `ui/src/lib/rdp.ts`. Three lists rather than one
/// because the menu is built in Rust before any session exists, the ids have
/// to be literals, and the dialog is built in the webview. They are kept in
/// step by hand; a size in only one of them is a row that does nothing rather
/// than a crash.
const RESOLUTIONS: &[&str] = &[
    "1280x720",
    "1366x768",
    "1600x900",
    "1920x1080",
    "2560x1440",
    "3440x1440",
    "3840x2160",
];

/// Live handles into the parts of the menu that mirror a session.
///
/// Everything here is `Send + Sync` (tauri's menu wrappers hop to the main
/// thread internally), so it can sit behind a plain mutex in managed state.
pub struct SessionMenu {
    /// Rebuilt from the webview's monitor list; see [`rebuild_displays`].
    displays: Submenu<Wry>,
    /// Disabled unless the session is one whose desktop size can be chosen.
    resolution: Submenu<Wry>,
    /// Every check item in the menu, by id.
    checks: HashMap<&'static str, CheckMenuItem<Wry>>,
    /// Plain items that do nothing without a session in front.
    gated_items: Vec<MenuItem<Wry>>,
    /// Submenus in the same position.
    gated_menus: Vec<Submenu<Wry>>,
    /// The File Transfer item, gated on the SSH probe as well as on a session.
    files: MenuItem<Wry>,
    /// The toolbar recall item, disabled while the toolbar is switched off.
    toggle_toolbar: MenuItem<Wry>,
    /// What the Displays submenu was last built from. Tearing the submenu down
    /// and refilling it on every state push would rebuild native menu items
    /// several times a second; the list only actually changes on connect, on a
    /// desktop resize, and when the seam detector finishes.
    displays_sig: String,
    /// The last state the webview pushed, applied again to a menu rebuilt in
    /// another language so it does not come back with every tick cleared.
    last: Option<MenuSync>,
}

impl SessionMenu {
    /// Grey out (or restore) everything that needs a session behind it.
    fn set_live(&self, live: bool, files_available: bool, terminal: bool) {
        for item in &self.gated_items {
            let _ = item.set_enabled(live);
        }
        for menu in &self.gated_menus {
            let _ = menu.set_enabled(live);
        }
        for (id, check) in &self.checks {
            if *id != HIDE_TOOLBAR {
                let _ = check.set_enabled(live);
            }
        }
        let (enabled, label) = files_item(live, files_available, terminal);
        let _ = self.files.set_enabled(enabled);
        let _ = self.files.set_text(label);
    }

    fn check(&self, id: &str, checked: bool) {
        if let Some(item) = self.checks.get(id) {
            let _ = item.set_checked(checked);
        }
    }

    /// Tick exactly one item of a radio-style group.
    fn radio(&self, prefix: &str, options: &[&str], selected: &str) {
        for option in options {
            self.check(&format!("{prefix}{option}"), *option == selected);
        }
    }
}

/// One row of the Displays submenu, as the webview computed it.
///
/// The list is built in the webview rather than here because most of it does
/// not come off the wire: a server that never describes its monitors gets
/// synthetic cuts and a seam detected from the pixels, neither of which the
/// shell knows anything about.
#[derive(Debug, Clone, Deserialize)]
pub struct DisplayEntry {
    id: i64,
    label: String,
}

/// Everything the menu needs to know about the session in front.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMenuState {
    /// `fit`, `aspect-fit`, `fit-height`, `actual`, `remote-resize` or `custom`.
    scaling_mode: String,
    /// `auto`, `high`, `medium`, `low` or `bw`.
    quality: String,
    gray_levels: u32,
    /// `standard`, `dot` or `off`.
    local_cursor: String,
    show_remote_cursor: bool,
    view_only: bool,
    passthrough: bool,
    always_refresh: bool,
    zoom_locked: bool,
    edge_pan: bool,
    /// Scrollbars over a desktop bigger than the window. Defaulted so a
    /// webview from before they existed still parses.
    #[serde(default)]
    scrollbars: bool,
    /// False while the SSH probe is running or when it came back negative.
    files_available: bool,
    /// True when `displays` is the server's own layout rather than guesses,
    /// which is also when re-running the seam detector makes no sense.
    layout_known: bool,
    displays: Vec<DisplayEntry>,
    /// The selected monitor, or `None` for the whole desktop.
    display_id: Option<i64>,
    /// The computer sends one display at a time (Boundary), so there is no
    /// All Displays row to offer.
    #[serde(default)]
    one_display_at_a_time: bool,
    /// Another display was asked for and the answer is not in yet.
    #[serde(default)]
    display_busy: bool,
    /// What to say, already translated, when there is nothing to choose.
    #[serde(default)]
    displays_note: Option<String>,
    /// `connect`, `follow`, a `WIDTHxHEIGHT` pair, or empty for a session
    /// whose desktop size is not the user's to choose.
    #[serde(default)]
    resolution: String,
    /// An SSH tab: a terminal, which has no file panel to open.
    #[serde(default)]
    terminal: bool,
}

/// The label for File Transfer.
fn files_label() -> String {
    tr("File Transfer…")
}

/// The label on an SSH tab, where the item is greyed. A native menu item has
/// no tooltip, so the reason goes in the label itself.
fn files_label_terminal() -> String {
    tr("File Transfer (not available in an SSH tab)")
}

/// Whether File Transfer is enabled, and what it says. An SSH tab never
/// enables it, whatever else it reports: the item opens the SFTP panel beside
/// a desktop session and an SSH tab has none, so an enabled item there did
/// nothing at all.
fn files_item(live: bool, files_available: bool, terminal: bool) -> (bool, String) {
    if terminal {
        return (false, files_label_terminal());
    }
    (live && files_available, files_label())
}

/// The payload of `sync_session_menu`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuSync {
    /// Preferences ▸ Session, global rather than per session.
    hide_toolbar: bool,
    /// `None` when the window in front has no session in it.
    session: Option<SessionMenuState>,
}

/// Build the whole menu bar in the language in use, set it on the app, and
/// hand back the handles that mirror a session.
fn build(app: &AppHandle) -> tauri::Result<SessionMenu> {
    let builder = MenuBuilder::new(app);
    let mut checks: HashMap<&'static str, CheckMenuItem<Wry>> = HashMap::new();
    let mut gated_items: Vec<MenuItem<Wry>> = Vec::new();
    let mut gated_menus: Vec<Submenu<Wry>> = Vec::new();

    // Build a check item, remember it, and hand it back for the builder.
    // Unchecked and disabled to begin with: nothing is connected when the menu
    // is installed. `HIDE_TOOLBAR` is the exception, being a preference rather
    // than a property of a connection, so it is built enabled and `set_live`
    // leaves it that way.
    macro_rules! check {
        ($id:expr, $label:expr) => {{
            let enabled = $id == HIDE_TOOLBAR;
            let item = CheckMenuItem::with_id(app, $id, $label, enabled, false, None::<&str>)?;
            checks.insert($id, item.clone());
            item
        }};
    }
    macro_rules! action {
        ($id:expr, $label:expr) => {{
            let item = MenuItemBuilder::with_id($id, $label)
                .enabled(false)
                .build(app)?;
            gated_items.push(item.clone());
            item
        }};
    }

    #[cfg(target_os = "macos")]
    let builder = {
        // A custom About item routed to the in-app dialog, NOT the native
        // AboutMetadata panel: two About surfaces drift (the native one was
        // showing the version three different ways), and only the in-app
        // dialog carries the build fingerprint and the copy-a-report button
        // that bug reports need.
        let app_menu = SubmenuBuilder::new(app, "DeskVNCViewer")
            .item(&MenuItemBuilder::with_id("menu:about", tr("About DeskVNCViewer")).build(app)?)
            .item(
                &MenuItemBuilder::with_id("menu:check-updates", tr("Check for Updates…"))
                    .build(app)?,
            )
            .separator()
            .item(
                &MenuItemBuilder::with_id("menu:settings", tr("Settings…"))
                    .accelerator("Cmd+,")
                    .build(app)?,
            )
            .separator()
            .services_with_text(tr("Services"))
            .separator()
            .hide_with_text(tr("Hide DeskVNCViewer"))
            .hide_others_with_text(tr("Hide Others"))
            .show_all_with_text(tr("Show All"))
            .separator()
            .quit_with_text(tr("Quit DeskVNCViewer"))
            .build()?;
        builder.item(&app_menu)
    };

    let file = SubmenuBuilder::new(app, tr("File"))
        .item(
            &MenuItemBuilder::with_id("menu:new-host", tr("New Host…"))
                .accelerator("CmdOrCtrl+N")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:import-rdp", tr("Import Remote Desktop File…"))
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:quick-connect", tr("Connect to…"))
                .accelerator("CmdOrCtrl+T")
                .build(app)?,
        )
        .separator()
        .close_window_with_text(tr("Close Window"))
        .build()?;

    // The six standard editing items, and on macOS they are not optional. A
    // WKWebView does not perform Cmd+X/C/V/A/Z by itself: a key equivalent
    // the page leaves unhandled is offered to the main menu, and the paste
    // happens only when a Paste item with that key equivalent is there to
    // send `paste:` back down the responder chain. Without this submenu,
    // Cmd+V in one of the app's own fields did nothing at all, and so did
    // every dictation tool that inserts by writing the clipboard and posting
    // Cmd+V, which is how Wispr Flow delivers a transcript (typed keys
    // arrived, the paste behind them never did). A session is not affected:
    // its keyboard hook calls preventDefault on the chord it forwards, and a
    // handled key equivalent never reaches the menu, so under pass-through the
    // remote still gets the paste and the local field does not.
    let edit = SubmenuBuilder::new(app, tr("Edit"))
        .undo_with_text(tr("Undo"))
        .redo_with_text(tr("Redo"))
        .separator()
        .cut_with_text(tr("Cut"))
        .copy_with_text(tr("Copy"))
        .paste_with_text(tr("Paste"))
        .select_all_with_text(tr("Select All"))
        .build()?;

    let connection = SubmenuBuilder::new(app, tr("Connection"))
        .item(&MenuItemBuilder::with_id("menu:connect", tr("Connect")).build(app)?)
        .item(
            &MenuItemBuilder::with_id("menu:disconnect", tr("Disconnect"))
                .accelerator("CmdOrCtrl+Shift+D")
                .build(app)?,
        )
        .item(&MenuItemBuilder::with_id("menu:reconnect", tr("Reconnect Now")).build(app)?)
        .separator()
        .item(&MenuItemBuilder::with_id("menu:wake", tr("Wake with Wake-on-LAN")).build(app)?)
        .build()?;

    // The monitor list is filled in by the first `sync_session_menu`; until
    // then the submenu says what an empty one means rather than sitting there
    // blank.
    let displays = SubmenuBuilder::new(app, tr("Displays"))
        .item(
            &MenuItemBuilder::with_id("menu:displays-none", tr("No session"))
                .enabled(false)
                .build(app)?,
        )
        .build()?;
    gated_menus.push(displays.clone());

    // The size of the remote desktop, as opposed to how it is scaled once it
    // arrives. Remote Desktop only: RFB has no equivalent that a user chooses,
    // so the submenu is disabled for a VNC session rather than offering
    // choices that would do nothing.
    let resolution = SubmenuBuilder::new(app, tr("Resolution"))
        .item(&check!(
            "menu:res:connect",
            tr("Match This Window When Connecting")
        ))
        .item(&check!(
            "menu:res:follow",
            tr("Match This Window, and Keep Matching")
        ))
        .separator()
        .item(&check!("menu:res:1280x720", "1280 x 720"))
        .item(&check!("menu:res:1366x768", "1366 x 768"))
        .item(&check!("menu:res:1600x900", "1600 x 900"))
        .item(&check!("menu:res:1920x1080", "1920 x 1080"))
        .item(&check!("menu:res:2560x1440", "2560 x 1440"))
        .item(&check!("menu:res:3440x1440", "3440 x 1440"))
        .item(&check!("menu:res:3840x2160", "3840 x 2160"))
        .build()?;
    gated_menus.push(resolution.clone());

    let pointers = SubmenuBuilder::new(app, tr("Pointers"))
        .item(&check!("menu:remote-cursor", tr("Show the Remote Pointer")))
        .separator()
        .item(&check!(
            "menu:cursor:standard",
            tr("My Pointer: Standard Arrow")
        ))
        .item(&check!("menu:cursor:dot", tr("My Pointer: Dot")))
        .item(&check!("menu:cursor:off", tr("My Pointer: Hidden")))
        .build()?;
    gated_menus.push(pointers.clone());

    let toggle_toolbar = MenuItemBuilder::with_id("menu:toggle-toolbar", tr("Show/Hide Toolbar"))
        .accelerator("CmdOrCtrl+Shift+M")
        .enabled(false)
        .build(app)?;

    // The zoom items deliberately carry no accelerators. A menu accelerator is
    // claimed by the OS before the webview sees the key, so Cmd/Ctrl+= and
    // Cmd/Ctrl+- here would be stolen from every remote application for the
    // life of the app, which is the mistake the fullscreen chord below was
    // already fixed for once.
    let view = SubmenuBuilder::new(app, tr("View"))
        .item(
            // F11 on Windows/Linux, the convention there, and the chord this
            // used to carry ("CmdOrCtrl+Ctrl+F") collapsed to a plain Ctrl+F
            // on those platforms: a shortcut remote applications use for
            // Find, quietly stolen from the desktop being viewed. macOS keeps
            // Cmd+Ctrl+F, which is its own fullscreen convention and is not
            // in the way of anything.
            &MenuItemBuilder::with_id("menu:toggle-fullscreen", tr("Toggle Fullscreen"))
                .accelerator(if cfg!(target_os = "macos") {
                    "CmdOrCtrl+Ctrl+F"
                } else {
                    "F11"
                })
                .build(app)?,
        )
        .separator()
        .item(&check!("menu:scale-fit", tr("Fit to Window")))
        .item(&check!("menu:scale-aspect", tr("Aspect Fit")))
        .item(&check!("menu:scale-height", tr("Fit Height")))
        .item(&check!("menu:scale-actual", tr("Actual Size")))
        .item(&check!(
            "menu:scale-remote",
            tr("Remote Resize (Match Window)")
        ))
        .separator()
        .item(&action!("menu:zoom-in", tr("Zoom In")))
        .item(&action!("menu:zoom-out", tr("Zoom Out")))
        .item(&action!("menu:zoom-reset", tr("Zoom to 100%")))
        .item(&check!("menu:lock-zoom", tr("Lock Zoom (Ignore Pinch)")))
        .item(&check!("menu:edge-pan", tr("Pan by Moving to Edges")))
        .item(&check!("menu:scrollbars", tr("Show Scrollbars")))
        .separator()
        .item(&displays)
        .item(&resolution)
        .item(&pointers)
        .separator()
        .item(&toggle_toolbar)
        .item(&check!(HIDE_TOOLBAR, tr("Hide the Floating Toolbar")))
        .build()?;

    let gray = SubmenuBuilder::new(app, tr("Gray Levels"))
        .item(&check!("menu:gray:256", tr_count("{count} Levels", 256)))
        .item(&check!("menu:gray:16", tr_count("{count} Levels", 16)))
        .item(&check!("menu:gray:8", tr_count("{count} Levels", 8)))
        .item(&check!("menu:gray:4", tr_count("{count} Levels", 4)))
        .item(&check!("menu:gray:2", tr_count("{count} Levels", 2)))
        .item(&check!("menu:gray:1", tr("1-bit (Dithered)")))
        .build()?;

    // Named for the trade the person is making, picture sharpness against how
    // quickly the screen answers them, rather than for the link the preset was
    // once assumed to imply. The toolbar carries the same five in the same
    // words. Auto does both ends: it holds the picture while the client can
    // afford it and steps down while the client is saturated, which is what a
    // video playing on the remote needs (measured: a right-click menu went
    // from 2208 ms to 346 ms once Auto dropped the quality by itself).
    let quality = SubmenuBuilder::new(app, tr("Quality"))
        .item(&check!(
            "menu:quality:auto",
            tr("Auto (sharp when idle, faster under load)")
        ))
        .item(&check!(
            "menu:quality:high",
            tr("Sharp (best picture, never adapts)")
        ))
        .item(&check!("menu:quality:medium", tr("Balanced")))
        .item(&check!(
            "menu:quality:low",
            tr("Responsive (softer picture, lowest lag)")
        ))
        .item(&check!("menu:quality:bw", tr("Black & White")))
        .separator()
        .item(&gray)
        .separator()
        .item(&check!(
            "menu:always-refresh",
            tr("Always Request Fresh Frames")
        ))
        .build()?;
    gated_menus.push(quality.clone());

    let keyboard = SubmenuBuilder::new(app, tr("Keyboard"))
        .item(&check!(
            "menu:passthrough",
            tr("Pass System Shortcuts to Remote")
        ))
        .separator()
        .item(&action!("menu:send-cad", tr("Send Ctrl+Alt+Del")))
        .item(&action!("menu:send-cmd-tab", tr("Send Cmd/Alt+Tab")))
        .item(&action!("menu:send-win", tr("Send Windows/Super Key")))
        .item(&action!("menu:send-alt-f4", tr("Send Alt+F4")))
        .item(&action!("menu:send-escape", tr("Send Escape")))
        .separator()
        .item(&action!("menu:release-keys", tr("Release All Keys")))
        .build()?;
    gated_menus.push(keyboard.clone());

    // Gated on the SSH probe as well as on a session, so it is held out of
    // `gated_items` and enabled by hand in `SessionMenu::set_live`.
    let files = MenuItemBuilder::with_id("menu:files", files_label())
        .enabled(false)
        .build(app)?;

    let session = SubmenuBuilder::new(app, tr("Session"))
        .item(&action!("menu:connection-info", tr("Connection Info…")))
        .separator()
        .item(&quality)
        .item(&check!("menu:view-only", tr("View Only")))
        .item(&action!("menu:refresh", tr("Refresh Screen")))
        .separator()
        .item(&keyboard)
        .separator()
        .item(&action!(
            "menu:clipboard-send",
            tr("Send Clipboard to Remote")
        ))
        .item(&files)
        .item(&action!("menu:screenshot", tr("Save Screenshot")))
        .build()?;

    // Tab navigation lives on the native menu rather than in the webview
    // because the session's keyboard hook swallows almost everything: a menu
    // accelerator is intercepted by the OS before the page ever sees the key,
    // which is the only way these still work while shortcut pass-through is
    // on. The frontend routes them by `menu://action` id like any other custom
    // item, and ignores them when nothing is open in a tab.
    //
    // `CmdOrCtrl+Shift+W` for Close Tab, not the more usual `CmdOrCtrl+W`:
    // that one belongs to the predefined Close Window item below, and two
    // items cannot share an accelerator.
    let window_menu = SubmenuBuilder::new(app, tr("Window"))
        .item(
            &MenuItemBuilder::with_id("menu:tab:library", tr("Show Library"))
                .accelerator("CmdOrCtrl+Shift+L")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:tab:next", tr("Next Tab"))
                .accelerator("Ctrl+Tab")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:tab:prev", tr("Previous Tab"))
                .accelerator("Ctrl+Shift+Tab")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:tab:close", tr("Close Tab"))
                .accelerator("CmdOrCtrl+Shift+W")
                .build(app)?,
        )
        .separator()
        // Panes divide one tab between several sessions. These sit beside the
        // tab items and reach the library window the same way, for the same
        // reason: the layout belongs to the shell, and the session in front
        // has no idea what shape it is being shown in.
        //
        // Every one carries Alt on top of the platform modifier. The plain
        // pairs are spoken for (Shift+W closes a tab, Shift+D disconnects),
        // and a chord that closed a pane when the user meant the tab is the
        // kind of near miss that costs a connection.
        .item(
            &MenuItemBuilder::with_id("menu:pane:split-right", tr("Split Right"))
                .accelerator("CmdOrCtrl+Alt+D")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:pane:split-down", tr("Split Down"))
                .accelerator("CmdOrCtrl+Alt+Shift+D")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:pane:next", tr("Next Pane"))
                .accelerator("CmdOrCtrl+Alt+]")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:pane:prev", tr("Previous Pane"))
                .accelerator("CmdOrCtrl+Alt+[")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:pane:zoom", tr("Maximise Pane"))
                .accelerator("CmdOrCtrl+Alt+Z")
                .build(app)?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:pane:even", tr("Even Out Panes"))
                .accelerator("CmdOrCtrl+Alt+=")
                .build(app)?,
        )
        // Ready made grids, so a wall of machines does not have to be built one
        // split at a time. The counts are the ones people actually ask for; the
        // frontend can lay out any number, these are just the ones worth a
        // menu item. Whatever is already connected in the tab is kept and
        // re-placed, and the rest of the panes come up empty.
        .item(
            &SubmenuBuilder::new(app, tr("Arrange"))
                .item(&action!("menu:pane:grid:2", tr_count("{count} Panes", 2)))
                .item(&action!("menu:pane:grid:3", tr_count("{count} Panes", 3)))
                .item(&action!("menu:pane:grid:4", tr_count("{count} Panes", 4)))
                .item(&action!("menu:pane:grid:6", tr_count("{count} Panes", 6)))
                .item(&action!("menu:pane:grid:8", tr_count("{count} Panes", 8)))
                .item(&action!("menu:pane:grid:9", tr_count("{count} Panes", 9)))
                .item(&action!("menu:pane:grid:12", tr_count("{count} Panes", 12)))
                .build()?,
        )
        .item(
            &MenuItemBuilder::with_id("menu:pane:close", tr("Close Pane"))
                .accelerator("CmdOrCtrl+Alt+W")
                .build(app)?,
        )
        .separator()
        .minimize_with_text(tr("Minimize"))
        .maximize_with_text(tr("Maximize"))
        .separator()
        .close_window_with_text(tr("Close Window"))
        .build()?;

    // "Help" opens the in-app dialog (routed to the frontend) rather than a
    // URL, so it still works with no network. "Project page" is the one that
    // deliberately leaves the app.
    #[allow(unused_mut)] // only reassigned in the non-macOS branch below
    let mut help_builder = SubmenuBuilder::new(app, tr("Help"))
        .item(&MenuItemBuilder::with_id("menu:about", tr("DeskVNCViewer Help")).build(app)?)
        .separator()
        .item(&MenuItemBuilder::with_id("menu:project", tr("Project Page")).build(app)?)
        .item(&MenuItemBuilder::with_id("menu:contact", tr("Contact Developer…")).build(app)?);
    // macOS already carries About in the application menu; everywhere else it
    // belongs under Help.
    #[cfg(not(target_os = "macos"))]
    {
        help_builder = help_builder
            .separator()
            .item(
                &MenuItemBuilder::with_id("menu:check-updates", tr("Check for Updates…"))
                    .build(app)?,
            )
            .item(&MenuItemBuilder::with_id("menu:about", tr("About DeskVNCViewer")).build(app)?);
    }
    let help = help_builder.build()?;

    let menu = builder
        .items(&[
            &file,
            &edit,
            &connection,
            &view,
            &session,
            &window_menu,
            &help,
        ])
        .build()?;
    app.set_menu(menu)?;

    Ok(SessionMenu {
        displays,
        resolution,
        checks,
        gated_items,
        gated_menus,
        files,
        toggle_toolbar,
        displays_sig: String::new(),
        last: None,
    })
}

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let menu = build(app)?;
    app.manage(Mutex::new(menu));
    app.on_menu_event(|app, event| {
        handle_menu_event(app, event.id().as_ref());
    });
    Ok(())
}

/// Build the menu again in the language now in use, and put back the state
/// the webview last pushed. Called from an async command, never on the main
/// thread, for the reason `sync_session_menu` gives.
pub fn relabel(app: &AppHandle) -> tauri::Result<()> {
    let Some(state) = app.try_state::<Mutex<SessionMenu>>() else {
        return install(app);
    };
    let last = state.lock().last.take();
    let fresh = build(app)?;
    *state.lock() = fresh;
    if let Some(last) = last {
        sync(app, last);
    }
    Ok(())
}

/// Apply the state the webview just reported (the `sync_session_menu` command).
pub fn sync(app: &AppHandle, update: MenuSync) {
    let Some(state) = app.try_state::<Mutex<SessionMenu>>() else {
        return;
    };
    let mut menu = state.lock();
    menu.last = Some(update.clone());
    tracing::debug!(
        hide_toolbar = update.hide_toolbar,
        live = update.session.is_some(),
        "menu sync"
    );

    menu.check(HIDE_TOOLBAR, update.hide_toolbar);

    let Some(s) = update.session else {
        menu.set_live(false, false, false);
        return;
    };
    menu.set_live(true, s.files_available, s.terminal);
    // Nothing to recall while the toolbar is switched off entirely.
    let _ = menu.toggle_toolbar.set_enabled(!update.hide_toolbar);

    // "custom" is the zoom slider, which no fixed row represents: passing it
    // through leaves all four unticked, which is exactly right.
    let scaling = match s.scaling_mode.as_str() {
        "fit" => "fit",
        "aspect-fit" => "aspect",
        "fit-height" => "height",
        "actual" => "actual",
        "remote-resize" => "remote",
        _ => "",
    };
    menu.radio(
        "menu:scale-",
        &["fit", "aspect", "height", "actual", "remote"],
        scaling,
    );
    menu.radio(
        "menu:quality:",
        &["auto", "high", "medium", "low", "bw"],
        &s.quality,
    );
    menu.radio(
        "menu:gray:",
        &["256", "16", "8", "4", "2", "1"],
        &s.gray_levels.to_string(),
    );
    menu.radio("menu:cursor:", &["standard", "dot", "off"], &s.local_cursor);
    let mut rows: Vec<&str> = vec!["connect", "follow"];
    rows.extend_from_slice(RESOLUTIONS);
    menu.radio("menu:res:", &rows, &s.resolution);
    let _ = menu.resolution.set_enabled(!s.resolution.is_empty());

    menu.check("menu:remote-cursor", s.show_remote_cursor);
    menu.check("menu:view-only", s.view_only);
    menu.check("menu:passthrough", s.passthrough);
    menu.check("menu:always-refresh", s.always_refresh);
    menu.check("menu:lock-zoom", s.zoom_locked);
    menu.check("menu:edge-pan", s.edge_pan);
    menu.check("menu:scrollbars", s.scrollbars);

    // Cheap identity for the monitor list, so an unchanged one is left alone.
    let sig = format!(
        "{}|{}|{}|{}|{}|{}",
        s.layout_known,
        s.one_display_at_a_time,
        s.display_busy,
        s.displays_note.as_deref().unwrap_or_default(),
        s.display_id.map(|id| id.to_string()).unwrap_or_default(),
        s.displays
            .iter()
            .map(|d| format!("{}:{}", d.id, d.label))
            .collect::<Vec<_>>()
            .join(","),
    );
    if sig != menu.displays_sig {
        match rebuild_displays(app, &menu.displays, &s) {
            Ok(()) => menu.displays_sig = sig,
            Err(e) => tracing::warn!("could not rebuild the Displays menu: {e}"),
        }
    } else if let Err(e) = tick_display(&menu.displays, s.display_id) {
        tracing::warn!("could not tick the Displays menu: {e}");
    }
}

/// The id of a display's row, or of All Displays for `None`.
fn display_row_id(display: Option<i64>) -> String {
    match display {
        Some(id) => format!("menu:display:{id}"),
        None => "menu:display:all".into(),
    }
}

/// Put the tick back on the display in force. The system ticks a row itself
/// the moment it is clicked, which is wrong for a display the computer then
/// does not switch to, and for the one already shown, where the click takes
/// the tick off.
fn tick_display(displays: &Submenu<Wry>, shown: Option<i64>) -> tauri::Result<()> {
    let shown = display_row_id(shown);
    for item in displays.items()? {
        if let MenuItemKind::Check(row) = item {
            row.set_checked(row.id().as_ref() == shown)?;
        }
    }
    Ok(())
}

/// A name from another computer as menu text, where a lone `&` would vanish
/// and mark the letter after it as a shortcut.
fn menu_text(label: &str) -> String {
    label.replace('&', "&&")
}

/// Refill the Displays submenu from the webview's list.
///
/// Rebuilt rather than kept in step item by item: the rows are not a fixed
/// set, they change with the desktop's geometry, and a server that describes
/// no layout at all offers a different list again once the seam detector has
/// looked at the pixels.
fn rebuild_displays(
    app: &AppHandle,
    displays: &Submenu<Wry>,
    state: &SessionMenuState,
) -> tauri::Result<()> {
    while displays.remove_at(0)?.is_some() {}

    if !state.one_display_at_a_time {
        displays.append(&CheckMenuItem::with_id(
            app,
            display_row_id(None),
            tr("All Displays"),
            true,
            state.display_id.is_none(),
            None::<&str>,
        )?)?;
        if !state.displays.is_empty() {
            displays.append(&PredefinedMenuItem::separator(app)?)?;
        }
    }
    if let Some(note) = &state.displays_note {
        displays.append(
            &MenuItemBuilder::with_id("menu:displays-none", menu_text(note))
                .enabled(false)
                .build(app)?,
        )?;
    }
    for entry in &state.displays {
        displays.append(&CheckMenuItem::with_id(
            app,
            display_row_id(Some(entry.id)),
            menu_text(&entry.label),
            !state.display_busy,
            state.display_id == Some(entry.id),
            None::<&str>,
        )?)?;
    }

    // Detection only exists for the servers that describe nothing; over a real
    // layout there is nothing left to guess at.
    if !state.layout_known {
        displays.append(&PredefinedMenuItem::separator(app)?)?;
        displays.append(
            &MenuItemBuilder::with_id("menu:detect-displays", tr("Detect Displays Again"))
                .build(app)?,
        )?;
    }
    Ok(())
}

fn focused_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.webview_windows()
        .into_values()
        .find(|w| w.is_focused().unwrap_or(false))
}

fn handle_menu_event(app: &AppHandle, id: &str) {
    match id {
        "menu:toggle-fullscreen" => {
            if let Some(window) = focused_window(app) {
                let is_fs = window.is_fullscreen().unwrap_or(false);
                if let Err(e) = crate::windows::set_fullscreen_on_monitor(&window, None, !is_fs) {
                    tracing::warn!("toggle fullscreen failed: {e}");
                }
            }
        }
        "menu:project" | "menu:contact" => {
            use tauri_plugin_opener::OpenerExt;
            let url = if id == "menu:contact" {
                CONTACT_URL.to_string()
            } else {
                PROJECT_URL.to_string()
            };
            // Opened from Rust rather than the webview: the window capability
            // scopes the opener plugin, and this keeps that scope narrow.
            if let Err(e) = app.opener().open_url(&url, None::<&str>) {
                tracing::warn!("failed to open {url}: {e}");
            }
        }
        "menu:tab:library"
        | "menu:tab:next"
        | "menu:tab:prev"
        | "menu:tab:close"
        | "menu:pane:split-right"
        | "menu:pane:split-down"
        | "menu:pane:next"
        | "menu:pane:prev"
        | "menu:pane:even"
        | "menu:pane:zoom"
        | "menu:pane:close" => {
            // The tab strip and the pane layout both live in the library
            // window, so these always go there rather than to whatever is
            // focused: a session window in front must not swallow "next tab"
            // into a webview that has no tabs, nor "split right" into one that
            // has no panes. Deliberately WITHOUT the show/focus dance below,
            // in the tabbed view the library window is already the focused
            // one, and in the separate-windows view there is nothing to switch
            // or divide, so raising the library over the session the user is
            // working in would be a jump scare rather than a feature.
            let payload = serde_json::json!({ "id": id });
            let _ = app.emit_to("main", "menu://action", payload);
        }
        // The grid sizes carry their count in the id, so they are matched by
        // prefix rather than listed twice.
        custom if custom.starts_with("menu:pane:grid:") => {
            // Same destination and the same reasoning as the arm above; these
            // carry their pane count in the id, so they match by prefix rather
            // than being listed one by one.
            let payload = serde_json::json!({ "id": id });
            let _ = app.emit_to("main", "menu://action", payload);
        }
        "menu:new-host" | "menu:import-rdp" | "menu:quick-connect" => {
            // Library concerns, not session ones. Sent to the library window
            // wherever the focus happens to be, because the alternative is
            // that Cmd+T does nothing at all whenever a session is in front,
            // which is exactly when reaching for another machine is likeliest.
            let payload = serde_json::json!({ "id": id });
            match app.get_webview_window("main") {
                Some(main) => {
                    // Same three calls the tray and the single-instance hook
                    // use: focusing alone leaves a minimized library in the
                    // Dock, so the address bar would take the keystroke with
                    // nothing on screen to show for it.
                    let _ = main.show();
                    let _ = main.unminimize();
                    let _ = main.set_focus();
                    let _ = app.emit_to("main", "menu://action", payload);
                }
                None => {
                    let _ = app.emit("menu://action", payload);
                }
            }
        }
        custom if custom.starts_with("menu:") => {
            // Route everything else to the frontend of the focused window
            // (falls back to an app-wide emit when nothing is focused).
            //
            // Check items included: muda ticks them itself on click, which is
            // a guess at the new state rather than the truth, so the frontend
            // acts on the action and pushes the real state straight back
            // through `sync_session_menu`.
            let payload = serde_json::json!({ "id": custom });
            match focused_window(app) {
                Some(window) => {
                    let _ = app.emit_to(window.label(), "menu://action", payload);
                }
                None => {
                    let _ = app.emit("menu://action", payload);
                }
            }
        }
        _ => {} // predefined items handle themselves
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_transfer_is_never_offered_on_an_ssh_tab() {
        // The probe answer an SSH tab inherits from the desktop tab before it
        // must not turn the item back on.
        assert_eq!(
            files_item(true, true, true),
            (false, files_label_terminal())
        );
        assert_eq!(
            files_item(true, false, true),
            (false, files_label_terminal())
        );
    }

    #[test]
    fn file_transfer_follows_the_probe_on_a_desktop_session() {
        assert_eq!(files_item(true, true, false), (true, files_label()));
        assert_eq!(files_item(true, false, false), (false, files_label()));
        assert_eq!(files_item(false, true, false), (false, files_label()));
    }

    #[test]
    fn an_ssh_tab_says_so_on_the_wire() {
        let state: SessionMenuState = serde_json::from_value(serde_json::json!({
            "scalingMode": "custom", "quality": "auto", "grayLevels": 256,
            "localCursor": "standard", "showRemoteCursor": false, "viewOnly": false,
            "passthrough": false, "alwaysRefresh": false, "zoomLocked": false,
            "edgePan": false, "filesAvailable": false, "layoutKnown": true,
            "displays": [], "displayId": null, "resolution": "", "terminal": true
        }))
        .unwrap();
        assert!(state.terminal);
        // An older webview that never sends the field is a desktop session.
        let older: SessionMenuState = serde_json::from_value(serde_json::json!({
            "scalingMode": "fit", "quality": "auto", "grayLevels": 256,
            "localCursor": "standard", "showRemoteCursor": false, "viewOnly": false,
            "passthrough": false, "alwaysRefresh": false, "zoomLocked": false,
            "edgePan": false, "filesAvailable": true, "layoutKnown": true,
            "displays": [], "displayId": null
        }))
        .unwrap();
        assert!(!older.terminal);
        // Nor does it say anything of displays shown one at a time.
        assert!(!older.one_display_at_a_time && !older.display_busy);
        assert_eq!(older.displays_note, None);
    }

    #[test]
    fn a_boundary_display_list_parses_as_the_webview_sends_it() {
        let state: SessionMenuState = serde_json::from_value(serde_json::json!({
            "scalingMode": "fit", "quality": "auto", "grayLevels": 256,
            "localCursor": "standard", "showRemoteCursor": false, "viewOnly": false,
            "passthrough": false, "alwaysRefresh": false, "zoomLocked": false,
            "edgePan": false, "filesAvailable": true, "layoutKnown": true,
            "displays": [{ "id": 4294967295u32, "label": "Display 1 (1920×1080, main)" }],
            "displayId": 4294967295u32, "oneDisplayAtATime": true,
            "displayBusy": true, "displaysNote": null
        }))
        .unwrap();
        assert!(state.one_display_at_a_time && state.display_busy);
        // The row's id carries the computer's own number whole, and is the
        // one the tick is looked for under.
        assert_eq!(state.displays[0].id, 4294967295);
        assert_eq!(display_row_id(state.display_id), "menu:display:4294967295");
        assert_eq!(display_row_id(None), "menu:display:all");
    }

    #[test]
    fn a_display_name_keeps_its_ampersand() {
        assert_eq!(menu_text("Desk & Wall"), "Desk && Wall");
    }
}
