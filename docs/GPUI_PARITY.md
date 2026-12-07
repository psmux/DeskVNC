# GPUI parity review

The legacy desktop source at `fcf7f791439b4eaf2b5a39d2a68d691d39c98e12`
is the baseline. Read the baseline with `git show <baseline>:<path>` if the
legacy files change during migration. The scope is the desktop client and
its existing entry points.

Use the [desktop UI tree](GPUI_UI_TREE.md) to select review leaves and divide
parallel work. Add the leaf ID to each detailed scenario record.

## Review a scenario

1. Start at its legacy UI entry point. Follow the component, callback and
   command to the driver, store or OS integration. Check tests that specify
   behavior. Record the actual control order, labels, default state, enabled
   conditions, keyboard shortcuts, success, failure and cancellation.
2. Follow the corresponding GPUI entry point to its shared Rust contract.
   Record the exact missing or different behavior. For visual structure,
   compare component order, text, conditional visibility, size and spacing
   rules, and theme roles in source. Use the existing source values as inputs
   to implementation decisions.
3. Keep the existing behavior and wording wherever they apply. If GPUI or a
   platform needs an observable change, record the old behavior, proposed
   behavior and reason in the scenario row. Leave that row open until the
   change is agreed with the maintainer.
4. Put new Rust contract tests in `crates/deskvnc-contract-tests/tests`.
   Cover the public contract and reuse fixtures. Record which behavior was
   traced in code and which was exercised by tests. A wired control, a passing
   protocol test and a completed scenario review are distinct pieces of
   evidence.

For each detailed scenario, use this format:

```text
Scenario:
Legacy: <path>:<symbol> → <callback> → <command/driver/store>
Expected: <entry point, defaults, UI states, result and failure behavior>
GPUI: <path>:<symbol> → <handler> → <shared contract>
Evidence: <tests and their results, or source inspection>
Gap: <specific missing behavior or agreed difference>
```

## A1. Startup and first run

- **Legacy:** [App](../ui/src/App.tsx) gates the entire main shell on
  `settings.onboarded`. [Onboarding](../ui/src/screens/Onboarding.tsx)
  shows Welcome, Find your computers, and Save your first computer in that
  order. Skip and Open my library persist completion. Save on a discovery
  row completes onboarding and routes to `Library.addDiscovered`, which
  opens a new draft and waits for Save.
- **GPUI:** [onboarding](../crates/deskvnc-gpui/src/library/onboarding.rs)
  gates the first render, stores theme and completion, and hands discovered
  profiles to the normal host editor. [Discovery](../crates/deskvnc-gpui/src/library/discovery.rs)
  feeds mDNS and the user-triggered scan through the existing registry and
  scanner.
- **Evidence:** Legacy branches and CSS roles reviewed in source. Windows
  build and Rust contract suite are the current automated checks. The
  onboarding window, keyboard traversal, and live discovery remain to be
  verified on each desktop platform. Import of the previous viewer's settings
  remains open.

## Application and library

| Leaf | Legacy scenario and callback | GPUI entry point and contract | Open comparison |
| --- | --- | --- | --- |
| A2 | [Native menu](../src-tauri/src/menu.rs) builds platform menus and dispatches commands to the active window. | [Menu commands](../crates/deskvnc-gpui/src/library/app_menu.rs) and [key dispatch](../crates/deskvnc-gpui/src/library/input.rs) share enablement and actions. macOS uses the platform menu. Windows and Linux draw the menu in GPUI. | Native Windows/Linux menus, macOS app hide/services behavior, dynamic native check marks, disconnected enablement, full keyboard navigation, update operations and unsupported session actions. |
| A3 | [TabStrip](../ui/src/components/TabStrip.tsx), [SplitView](../ui/src/components/SplitView.tsx), [App](../ui/src/App.tsx) own tab commands and session windows, while [SaveTabHostDialog](../ui/src/components/SaveTabHostDialog.tsx) adopts the session and its accepted credentials. | [Tabs](../crates/deskvnc-gpui/src/library/tabs.rs) and [session windows](../crates/deskvnc-gpui/src/library/session_windows.rs) use stable session IDs and shared drivers. Repeat connections reuse a live tab or window by saved profile, or by normalized endpoint for unsaved connections. [Workspace](../crates/deskvnc-gpui/src/library/workspace.rs) and [pane view](../crates/deskvnc-gpui/src/library/pane_view.rs) run split, picker, focus, grid and move commands without reconnecting the session. Group grids can save their arrangement, including split ratios, from the tab menu. Tabs can be reordered by dragging. | Saving a layout against a different group, exact window cycling, adoption of previously accepted credentials and the dedicated save dialog. |
| A4 | [CredentialUnlock](../ui/src/components/CredentialUnlock.tsx), [About](../ui/src/screens/About.tsx) and [App](../ui/src/App.tsx) surface application messages, unlock and build information. | [Unlock](../crates/deskvnc-gpui/src/library/unlock.rs), [overlays](../crates/deskvnc-gpui/src/library/overlays.rs) and [About](../crates/deskvnc-gpui/src/library/about.rs) wire the vault, notification actions and shared build provenance. | Platform visual verification, update status and legacy equalization of toast timing and actions. |
| L1 | [Library](../ui/src/screens/Library.tsx), [ScanButton](../ui/src/components/ScanButton.tsx) and [RDP import](../src-tauri/src/commands/rdpfile.rs) define toolbar modes, scan menu and import. The legacy split button sizes to its label, including the running count. | [Catalog](../crates/deskvnc-gpui/src/library/catalog.rs), [toolbar](../crates/deskvnc-gpui/src/library/catalog_view.rs) and [scan picker](../crates/deskvnc-gpui/src/library/scan_picker.rs) load persisted sort/modes and route the scan and import to existing crates. GPUI reserves a fixed width at each toolbar breakpoint and implements keyboard traversal inside the network picker. | Verify keyboard focus and the remaining toolbar controls across platforms. Imported RD Gateway access tokens are reported in the import notice and excluded from new profile persistence. |
| L2 | [QuickConnect](../ui/src/components/QuickConnect.tsx) interprets endpoints, offers saved/nearby/recents, and opens connections with optional adoption. | [Quick Connect](../crates/deskvnc-gpui/src/library/quick_connect.rs) invokes [target parsing](../crates/remote-session/src/target.rs) and shared driver startup. Recent endpoints are capped at eight. | Protocol chooser and result ranking edge cases, persisted adoption of ad hoc usernames, plus Get Help in B1. |
| L3/L4 | [Sidebar](../ui/src/components/Sidebar.tsx), [HostTile](../ui/src/components/HostTile.tsx) and [Library](../ui/src/screens/Library.tsx) implement filters, tile/row actions, previews, selection and organization. | [Catalog view](../crates/deskvnc-gpui/src/library/catalog_view.rs), [organizer](../crates/deskvnc-gpui/src/library/organizer.rs) and [host actions](../crates/deskvnc-gpui/src/library/host_actions.rs) use store groups/tags/favorites, bulk actions, Wake-on-LAN and image assets. Tiles expose actions on hover or selection and reflect an established session. | Legacy reachability states and preference, saved preview cadence across multiple windows, exact row actions and compact density. |
| L5/L6 | [Library](../ui/src/screens/Library.tsx), [ScanButton](../ui/src/components/ScanButton.tsx) and [CommandPalette](../ui/src/components/CommandPalette.tsx) compose scan progress, nearby actions, palette and editing prompts. | [Discovery](../crates/deskvnc-gpui/src/library/discovery.rs), [catalog view](../crates/deskvnc-gpui/src/library/catalog_view.rs) and [command palette](../crates/deskvnc-gpui/src/library/command_palette.rs) share discovery registry and catalog handlers. | Compare saved/discovered deduplication and selection semantics under live discovery. Confirm entries, focus and keyboard traversal by platform. |
| L7a–f | [HostDialog](../ui/src/components/HostDialog.tsx), [SavedCredentials](../ui/src/components/SavedCredentials.tsx) and [host commands](../src-tauri/src/commands/hosts.rs) guard protocol fields and credential writes. | [Editor](../crates/deskvnc-gpui/src/library/editor_view.rs), [protocol fields](../crates/deskvnc-gpui/src/library/editor_protocols.rs), [credential picker](../crates/deskvnc-gpui/src/library/saved_credentials.rs) and [editor login](../crates/deskvnc-gpui/src/library/editor_login.rs) use profile blobs and separate secret storage. SSH key fields offer the platform file picker. | Exact advanced controls and defaults, detected SSH key suggestions, provider-specific Boundary fields and saved SFTP configuration. Verify that every supported legacy field has a consumer in the selected driver. |

## Session and support

| Leaf | Legacy scenario and callback | GPUI entry point and contract | Open comparison |
| --- | --- | --- | --- |
| V1/V2 | [Session](../ui/src/screens/Session.tsx), [SessionOverlays](../ui/src/components/SessionOverlays.tsx), [useSession](../ui/src/hooks/useSession.ts) and [session commands](../src-tauri/src/commands/session.rs) supervise connect/reconnect and prompts. The login form closes on submission and a new credential request reopens it after rejection. | [Session overlays](../crates/deskvnc-gpui/src/library/session_overlay.rs) show the driver phases. [Sign-in](../crates/deskvnc-gpui/src/library/view.rs) renders only an unanswered request and returns to the connection status as soon as the answer is queued. Saved desktop authentication failures can retry without reusing the saved password. The RDP prompt submits the domain with the login. Login persistence waits for protocol acceptance. | Verify rejection and cancellation against real peers. Compare changed-key detail, remaining failure diagnoses and connection-info fields. |
| V3/V4 | [Session](../ui/src/screens/Session.tsx), [SessionToolbar](../ui/src/components/SessionToolbar.tsx) and [TabStrip](../ui/src/components/TabStrip.tsx) share viewport focus, toolbar actions, display switching and connection status. | [Session input](../crates/deskvnc-gpui/src/library/session_input.rs) follows the active pane and window, releases held keys when focus leaves and respects view-only and Boundary consent. [Toolbar](../crates/deskvnc-gpui/src/library/toolbar.rs) drags between the top and bottom, wraps, pins and collapses. Monitor and cursor controls use the existing viewport. The toolbar shows Displays when the session reports multiple screens. The menu marks the current screen and lists backing dimensions. Selectable Apple layouts offer Separate Windows and Join Windows in the same menu. Choosing a display returns to the session window. Fit and zoom remain separate. The View menu also exposes supported RDP resolutions. | Side docking and placement persistence, explicit shortcut-capture permissions and OS shortcut interception, pinch zoom and edge panning, clipboard/transfer drag and drop, and window-follow behavior with different DPI. |
| V5 | [FilePanel](../ui/src/components/FilePanel.tsx) and [file commands](../src-tauri/src/commands/files.rs) coordinate dual panes, SFTP sidecar, conflict policy and queue; graphical sessions can also open a tunnel terminal. | [Files](../crates/deskvnc-gpui/src/library/files.rs) opens the SFTP sidecar with explicit connect, shared SSH host-key verification, browsing, user-picked transfer paths, progress and cancellation. Remote new-folder and rename actions validate the path. Deleting a file or empty folder requires an explicit confirmation. [Session tools](../crates/deskvnc-gpui/src/library/session_tools.rs) can open an SSH terminal for the graphical host. | Local pane and mutations, recursive delete, queue concurrency, overwrite confirmation, drag/drop, Boundary files, persistent sidecar settings and the terminal drawer layout. |
| S1–S3 | [SshSession](../ui/src/screens/SshSession.tsx), [SshTerminal](../ui/src/components/SshTerminal.tsx) and [SSH commands](../src-tauri/src/commands/ssh.rs) send PTY commands, show output and handle SSH identity prompts. | [Terminal widget](../crates/deskvnc-gpui/src/library/terminal_view.rs), [terminal screen](../crates/remote-terminal/src/lib.rs) and [SSH trust](../crates/deskvnc-gpui/src/library/ssh_trust.rs) connect the real SSH driver to the shared lifecycle. | Drag selection, link opening, mouse reporting, IME/native text composition, exact scrollback and fonts, and reconnect/status comparison against a real peer. |
| B1 | [BoundaryConnect](../ui/src/components/BoundaryConnect.tsx), [Boundary commands](../src-tauri/src/commands/boundary.rs), [GetHelp](../ui/src/components/GetHelp.tsx) and [SupportOverlay](../ui/src/components/SupportOverlay.tsx) cover helper and host. | [Helper dialog](../crates/deskvnc-gpui/src/library/boundary.rs) passes a short-lived invitation to the Boundary driver in memory. Saved machine IDs run through normal startup. [Get Help](../crates/deskvnc-gpui/src/library/support.rs) chooses a display and connection mode, starts sharing on request, issues an invitation/code and asks for viewing or control permission. GPUI observes remote control consent and displays direct/relay status. | Provider account setup, unattended host listener and pairing management, tool consent/activity, session indicator outside the dialog and negotiated H.264. The GPUI helper advertises the tile stream and manual controls, and closing the host dialog ends sharing. |
| B2/B3 | [AgentConnect](../ui/src/components/AgentConnect.tsx), [AgentRequests](../ui/src/components/AgentRequests.tsx), [AgentWall](../ui/src/components/AgentWall.tsx) and [agent commands](../src-tauri/src/commands/agent.rs) connect the runtime agent plane and surface permissions and takeover. | The GPUI catalog has the sidebar entry. | Port the plane composition, explicit registration, scope/approvals, activity, permission changes, user takeover, wall and navigation. |

## Preferences

Source controls and defaults are in [Preferences](../ui/src/screens/Preferences.tsx)
and [SettingsContext](../ui/src/state/SettingsContext.tsx). The [GPUI
preferences](../crates/deskvnc-gpui/src/library/preferences.rs) read and write
the Rust store and invoke the same actions as the Library controls.
Both dialogs use a 760 × 560 layout with a fixed navigation column and
scrolling page content. GPUI caps the dialog at the viewport minus its
margins on smaller windows and resets the page scroll when changing sections.

| Leaf | Wired behavior | Open comparison |
| --- | --- | --- |
| P1 | Toolbar confirmation, thumbnail capture, live previews, compact grid and ad hoc host adoption. | Language, compact list density and legacy settings import. |
| P2 | System, Light and Dark palettes with an app-wide preference shared by open windows. | Per-platform visual and live OS appearance change checks. |
| P3 | Tabs/windows, multiple sessions, VNC lossless refresh, reconnect policy and RDP defaults for new connections. | Retry Wake-on-LAN and legacy bounded-retry comparison. RDP requests PCM when configured but GPUI audio output is still open. |
| P4 | Scaling, zoom, selected display and quality can be restored by endpoint. Defaults for new endpoint sessions and floating toolbar visibility are persisted. | Pinch zoom and lock, edge panning and gray levels. |
| P5 | Wheel direction, remote pointer default and standard/dot/hidden local cursor. | Keyboard layout, text composition, shortcut capture and clipboard typing. |
| P6 | Manual send and receive. The approved GPUI policy starts disabled. A user can opt in for a specific VNC/RDP endpoint, enabling paste synchronization and remote clipboard updates during active remote input. | Focus-arrival sync and the legacy global preferences. |
| P7 | SFTP offers Keep Both, Resume and Skip for destination conflicts. | Overwrite confirmation and saved file preferences. |
| P8 | Credential backend status, unlock and saved credentials. | Strict pinning preference comparison. Both GPUI certificate and SSH handling stop when a trusted key changes. |
| P9 | mDNS, scan lookup, RDP scan and never-relay options. | Legacy reachability UI and support listener integration. |
| P10 | The update page shows the installed and latest versions and last check, with separate offline and rate-limit states. The stable GitHub Releases check caches results and the automatic notification offers a Release page action. | Compare date localization, notification duration and system notification delivery. |
| P11 | The Library shows the agent status entry. | Agent runtime and preferences. |

## UI tree audit

The follow-up pass compares all 39 numbered [UI tree](GPUI_UI_TREE.md)
entries with the GPUI source. Windows demo captures at 1500 × 940 cover
Library, Edit Host, Authentication required, master-password creation,
and the connected graphical session. Interaction and other screen states
are checked against source. Contract tests cover the shared behavior
described in [Verification](#verification).

### Application and Library

| Leaf | What a user can encounter in GPUI |
| --- | --- |
| A1 | First run follows the three legacy steps. GPUI opens the installed viewer's data directory when no GPUI database exists, and continues using its own database when both exist. A second launch requests restoration and activation of the existing window. Verify Skip, Save from discovery, restart with the same profile and activation of a minimized window. Settings previously held by the interface still need comparison. [Startup](../crates/deskvnc-gpui/src/main.rs), [onboarding](../crates/deskvnc-gpui/src/library/onboarding.rs), [published viewer startup](../src-tauri/src/lib.rs) |
| A2 | Windows and Linux draw the menu bar in GPUI. Connection → Connect and Wake act on the selected host, and View offers Displays and RDP Resolution where supported. Pass System Shortcuts to Remote, the global input-release binding, the tray with recent hosts and native menu check-state behavior remain open. [Menu definitions and dispatch](../crates/deskvnc-gpui/src/library/app_menu.rs), [published viewer tray](../src-tauri/src/tray.rs) |
| A3 | Tabs, separate windows and split workspaces have normal entry points. GPUI split panes now have a compact header with connection state, maximize and close actions. Add to saved hosts opens the generic editor. Legacy uses a dedicated save dialog with an option to retain an accepted credential. [GPUI panes](../crates/deskvnc-gpui/src/library/pane_view.rs), [legacy pane header](../ui/src/components/PaneHeader.tsx), [GPUI tab action](../crates/deskvnc-gpui/src/library/tabs.rs), [legacy save dialog](../ui/src/components/SaveTabHostDialog.tsx) |
| A4 | Unlock and About have GPUI screens. Shared notices use a four-second timeout and support Unlock, Undo hosts and Release page. Compare notice lifetimes, About layout and dismiss behavior. [GPUI notices](../crates/deskvnc-gpui/src/library/overlays.rs), [About](../crates/deskvnc-gpui/src/library/about.rs) |
| L1 | The toolbar shortens the search hint and hides Help and Import .rdp at its width thresholds. Scan uses a stable two-part button. The network menu handles arrows, Home, End, Enter and Escape, marks the previous scan and restores logical focus to Scan. Verify visible focus and shortcut reachability at each width. [GPUI toolbar](../crates/deskvnc-gpui/src/library/catalog_view.rs), [scan picker](../crates/deskvnc-gpui/src/library/scan_picker.rs), [legacy scan menu](../ui/src/components/ScanButton.tsx) |
| L2 | Quick Connect shortens its address hint at narrow widths. It shows saved and nearby computers, keeps recent entries and scrolls the active keyboard suggestion into view. The chooser cycles VNC, RDP, SSH and Boundary. Changing protocol keeps a typed port. Quick-connect adoption saves the endpoint after the first frame or a ready terminal. Username persistence and exact suggestion ranking remain open. [GPUI quick connect](../crates/deskvnc-gpui/src/library/quick_connect.rs), [legacy suggestions](../ui/src/components/QuickConnect.tsx) |
| L3 | Group and tag organization use menus and selection actions. Legacy also supports dropping selected hosts on groups or tags. The AI Agents label has no click handler. [Sidebar organization](../crates/deskvnc-gpui/src/library/organizer.rs), [legacy Library](../ui/src/screens/Library.tsx) |
| L4 | GPUI marks a host with a connected local session and reveals tile actions on hover or selection. Legacy has Online, Unreachable and Status unknown states, a Live/bandwidth indicator and drag selection. Verify the list row actions and focus affordances. [GPUI host results](../crates/deskvnc-gpui/src/library/catalog_view.rs), [legacy host tile](../ui/src/components/HostTile.tsx) |
| L5 | Discovery, cancellation and add/connect are wired. The network picker highlights the previous scan and shows the previous custom range. Saved and discovered deduplication uses protocol, normalized address and port in GPUI. Verify display when a host is advertised under multiple names or ports. [Scan picker](../crates/deskvnc-gpui/src/library/scan_picker.rs), [catalog deduplication](../crates/deskvnc-gpui/src/library/catalog.rs) |
| L6 | Command Palette includes Refresh Library and Help & keyboard shortcuts. Multi-select provides move, tag and delete through menus. The group/tag prompts and selection bar need a keyboard and mixed-selection pass. [GPUI palette](../crates/deskvnc-gpui/src/library/command_palette.rs), [legacy palette actions](../ui/src/screens/Library.tsx) |
| L7 | New/Edit Host uses a scrollable body and persistent footer. Saved GameStream profiles and Quick Connect now open a native Sunshine session with focused keyboard, absolute mouse, wheel and view-only controls. At connect, the viewer selects 720p or 1080p at 60 fps from the window’s physical pixel dimensions. Windows prefers HEVC Main on a compatible Sunshine host and D3D11 display adapter, and retries with H.264 if the host or hardware decoder rejects HEVC. F9 identifies the active decoder. macOS prefers a VideoToolbox surface, with OpenH264 as the portable fallback. During short presentation stalls, the viewer decodes queued pictures in order and can skip displaying an intermediate picture when its replacement is ready. The viewer plays the host’s stereo Opus stream at 48 kHz independently of video presentation. F9 includes audio receive and playback diagnostics. Windows saves new Sunshine pairings as per-user DPAPI-encrypted files and reads existing Credential Manager pairings. [Editor](../crates/deskvnc-gpui/src/library/editor_view.rs), [driver registry](../crates/deskvnc-gpui/src/main.rs) |
| L7a | New Host and Edit Host use a width capped at 720 points, a single row of protocol names and paired login fields. The Auto screen mode retains the virtual-display warning. Keyboard traversal reaches common inputs and selectors, protocol-specific text fields, Advanced, Cancel and Save. The host editor receives keys even when opened over a session. Verify scrolling focused controls into view, validation placement and the import notice at narrow sizes. [GPUI key routing](../crates/deskvnc-gpui/src/library/input.rs), [legacy Host Dialog](../ui/src/components/HostDialog.tsx) |
| L7b | VNC options include security, Mac session, quality, scaling, keyboard mode, tunnel and Wake-on-LAN MAC. The tunnel key supports a typed path and Browse. GPUI places Screen mode under the VNC address. New hosts and Quick Connect default to Auto. Saved Standard profiles retain their choice. Auto prefers [Apple High Performance](ARCHITECTURE.md#apple-screen-sharing-high-performance) with one virtual SDR display and falls back to Standard when unavailable. The session toolbar shows the negotiated mode and its status menu explains a fallback. The option selects four-strip HEVC 4:4:4 when a hardware probe succeeds, with single-picture H.264 as the compatibility path. F9 identifies the selected video codec. On macOS, High Performance plays stereo audio on the default output device and F9 reports decoded, missing and dropped audio units. Windows imports H.264 DXVA textures into the GPUI scene and presents HEVC strips through the shared framebuffer. The legacy editor also suggests detected keys. [GPUI VNC fields](../crates/deskvnc-gpui/src/library/editor_graphical.rs), [legacy KeyFileField](../ui/src/components/HostDialog.tsx) |
| L7c | The RDP form offers audio and screen options. The driver emits PCM samples. The GPUI viewer has no RDP audio consumer and the legacy dispatcher emits audio format metadata. The baseline trace found no legacy path from PCM samples to an output device. Compare RD Gateway and security settings with a real peer. [GPUI RDP fields](../crates/deskvnc-gpui/src/library/editor_protocols.rs), [GPUI event handling](../crates/deskvnc-gpui/src/viewer.rs), [legacy audio dispatch](../src-tauri/src/commands/session.rs) |
| L7d | GPUI exposes SSH auth, WSL, multiplexer and terminal options. The key field supports a typed path and Browse. Multiplexer detection and detected-key suggestions remain open. [GPUI SSH fields](../crates/deskvnc-gpui/src/library/editor_protocols.rs), [legacy Host Dialog](../ui/src/components/HostDialog.tsx) |
| L7e | Boundary profiles accept a machine ID or address. The generic GPUI editor lacks the legacy provider-aware endpoint guidance and provider setup flow. [GPUI editor](../crates/deskvnc-gpui/src/library/editor_view.rs), [legacy provider setup](../ui/src/components/BoundaryProviderSetup.tsx) |
| L7f | Saved credentials can be linked, created and edited. The key field supports Browse and the fields and footer participate in keyboard traversal. Verify editing a linked key that several profiles share and inline validation. [GPUI saved credentials](../crates/deskvnc-gpui/src/library/saved_credentials.rs), [legacy editor](../ui/src/components/HostDialog.tsx) |

### Sessions, support and agents

| Leaf | What a user can encounter in GPUI |
| --- | --- |
| V1 | Connecting, reconnect countdown and disconnected actions exist. Reconnect after a saved VNC or RDP password rejection skips that password. An RDP security refusal can open the saved profile's advanced settings. Cancel in the login form sends cancellation to the driver. Verify both transitions with real peers. [GPUI reconnect](../crates/deskvnc-gpui/src/library.rs), [legacy disconnected actions](../ui/src/components/SessionOverlays.tsx) |
| V2 | Sign-in, trust and Mac-sharing prompts exist. The RDP prompt includes an optional domain in its keyboard traversal. A changed certificate key ends the connection with an instruction to verify the identity. Legacy has a dedicated comparison prompt. System-shortcut permission UI remains open. [GPUI prompts](../crates/deskvnc-gpui/src/library/view.rs), [GPUI changed-key handling](../crates/deskvnc-gpui/src/viewer.rs), [legacy credential prompt](../ui/src/components/CredentialPrompt.tsx), [legacy certificate prompt](../ui/src/components/CertPrompt.tsx) |
| V3 | Focus gates ordinary remote input and blur releases it. Scaling, monitor projection, local cursor styles and RDP resizing have GPUI routes. Gesture zoom and edge panning, native system-shortcut interception and file drag/drop are open. DPI and cross-monitor resizing need live verification. [GPUI session input](../crates/deskvnc-gpui/src/library/session_input.rs), [legacy session](../ui/src/screens/Session.tsx) |
| V4 | The toolbar has a drag handle, top and bottom docking, pinning, collapse, a connection-status popup and a dedicated pointer menu. The separate F9 panel reserves room at the toolbar edge and scrolls inside the session viewport. Legacy also offers side docking, placement persistence and more scaling controls. Compare those features and the connection-info fields. [GPUI toolbar](../crates/deskvnc-gpui/src/library/toolbar.rs), [metrics panel](../crates/deskvnc-gpui/src/library/metrics_overlay.rs), [legacy toolbar](../ui/src/components/SessionToolbar.tsx) |
| V5 | GPUI SFTP browses the remote side and uses OS prompts for local paths. Legacy has two panes, a queue and drop affordances. GPUI starts the SSH sidecar via a terminal session. Legacy uses a drawer. Recursive delete, Boundary transfer and persistent file options need separate parity work. [GPUI file panel](../crates/deskvnc-gpui/src/library/files.rs), [legacy file panel](../ui/src/components/FilePanel.tsx), [legacy session drawer](../ui/src/screens/Session.tsx) |
| S1 | GPUI renders a VT frame with keyboard input, scrolling and resizing. Copy takes the frame's text. Legacy terminal supports text selection, links, mouse reporting and native composition through its terminal widget. [GPUI terminal](../crates/deskvnc-gpui/src/library/terminal_view.rs), [legacy terminal](../ui/src/components/SshTerminal.tsx) |
| S2 | SSH first-contact trust prompts for fingerprint approval. The GPUI preflight surfaces an error on changed identity. Legacy displays a dedicated changed-key prompt. SSH and graphical credential prompts share the GPUI form. [GPUI SSH trust](../crates/deskvnc-gpui/src/library/ssh_trust.rs), [legacy SSH host-key prompt](../ui/src/components/SshHostKeyPrompt.tsx) |
| S3 | SSH uses the shared connection overlays and displays a reattach notice. Verify retry and stale terminal output through a failed reconnect and a multiplexer reattach. This pass establishes the dispatch path from source. [GPUI viewer](../crates/deskvnc-gpui/src/viewer.rs), [legacy SSH session](../ui/src/screens/SshSession.tsx) |
| B1 | Invitation entry and host sharing are present, including display choice, request approval and Take Back Control. Legacy has provider setup, unattended pairing management and an out-of-dialog support indicator. GPUI's current help dialogs lack those entry points. [GPUI help receiver](../crates/deskvnc-gpui/src/library/support.rs), [GPUI helper](../crates/deskvnc-gpui/src/library/boundary.rs), [legacy support overlay](../ui/src/components/SupportOverlay.tsx) |
| B2 | The local transport, JSON-RPC loop and bounded screen observations used by `dvv` live in `agent-plane`. GPUI and the published viewer share the session facts that feed consent checks. Boundary tool, input and clipboard consent expire when the connection ends or restarts. GPUI still needs to connect session events to agent observations and port the dispatcher, registration, permissions UI, request queue and takeover flow. Boundary's human helper controls belong to B1. [Shared transport](../crates/agent-plane/src/rpc.rs), [screen mirror](../crates/agent-plane/src/mirror.rs), [session facts](../crates/remote-session/src/facts.rs), [legacy Agent Connect](../ui/src/components/AgentConnect.tsx), [legacy requests](../ui/src/components/AgentRequests.tsx) |
| B3 | GPUI has no Agent Wall or agent-driven session navigation. The footer displays a fixed status string. [GPUI footer](../crates/deskvnc-gpui/src/library/catalog_view.rs), [legacy Agent Wall](../ui/src/components/AgentWall.tsx) |

### Preferences

| Leaf | What a user can encounter in GPUI |
| --- | --- |
| P1 | General has the main toggles, including library density and quick-connect adoption. The language selector and legacy settings import are absent. The compact preference changes grid geometry in both versions. Compare exact card widths and gaps. [GPUI preferences](../crates/deskvnc-gpui/src/library/preferences.rs), [legacy General](../ui/src/screens/Preferences.tsx), [legacy Library](../ui/src/screens/Library.tsx) |
| P2 | System, Light and Dark use one app-wide preference. A theme selection refreshes already-open windows and separate session windows observe changes in system appearance. Verify propagation on each platform. [Theme update](../crates/deskvnc-gpui/src/library/onboarding.rs), [session window creation](../crates/deskvnc-gpui/src/library/session_windows.rs) |
| P3 | Window mode, retry duration, VNC sharpening and RDP defaults are wired. Legacy exposes a Wake-on-LAN retry toggle. The baseline trace found the stored preference and its control, with no retry-side consumer for it. GPUI has an explicit Wake action. RDP output audio remains open as in L7c. [GPUI Connections preferences](../crates/deskvnc-gpui/src/library/preferences.rs), [legacy Preferences](../ui/src/screens/Preferences.tsx) |
| P4 | The GPUI Session page offers toolbar hiding and defaults for scaling and quality. Pinch lock, pan at edges and gray-level choices are missing there. [GPUI Session preferences](../crates/deskvnc-gpui/src/library/preferences.rs), [legacy Preferences](../ui/src/screens/Preferences.tsx) |
| P5 | The GPUI Input page has scroll direction, remote cursor visibility and standard/dot/hidden local cursor. View Only and Refresh have session actions. Global keyboard layout, dictation and paste-typing options remain open. [GPUI Input preferences](../crates/deskvnc-gpui/src/library/preferences.rs), [legacy Preferences](../ui/src/screens/Preferences.tsx) |
| P6 | **Agreed policy difference.** GPUI starts clipboard sync disabled and enables it per VNC/RDP endpoint. Legacy has a global Clipboard page and focus-arrival push. GPUI offers the per-host dialog from the session menu and supports deliberate paste and remote updates under the approved scope. [GPUI clipboard policy](../crates/deskvnc-gpui/src/library/clipboard.rs), [legacy Clipboard preferences](../ui/src/screens/Preferences.tsx) |
| P7 | GPUI has per-panel Keep Both, Resume and Skip. Legacy has a Files page with an overwrite-confirmation preference. GPUI has no matching global page or overwrite choice. [GPUI transfer options](../crates/deskvnc-gpui/src/library/files.rs), [legacy Files preferences](../ui/src/screens/Preferences.tsx) |
| P8 | GPUI exposes backend status, unlock and saved credentials. Legacy has a Strict pinning setting in this section. GPUI handles changed identity as a blocking error and has no corresponding preference. [GPUI Security preferences](../crates/deskvnc-gpui/src/library/preferences.rs), [legacy Security preferences](../ui/src/screens/Preferences.tsx) |
| P9 | Name lookup, RDP scanning, mDNS and never-relay options are exposed. Legacy shows a probe preference and reachability UI. GPUI marks established sessions and nearby discovery without periodically probing saved hosts. The baseline trace has not established a periodic legacy probe path. [GPUI Network preferences](../crates/deskvnc-gpui/src/library/preferences.rs), [legacy Network preferences](../ui/src/screens/Preferences.tsx) |
| P10 | GPUI shows the installed version, the latest version, the last check and separate offline/rate-limit messages. The automatic notice can open the validated release page. The timestamp uses the OS time zone and an English format. Verify live update results and legacy system notification behavior separately. [GPUI updates](../crates/deskvnc-gpui/src/library/updates.rs), [legacy Updates preferences](../ui/src/screens/Preferences.tsx) |
| P11 | Legacy shows Agents preferences when the agent plane is on. GPUI has no matching plane or settings. [GPUI Preferences sections](../crates/deskvnc-gpui/src/library/preferences.rs), [legacy agent preferences](../ui/src/screens/Preferences.tsx) |

### Remaining migration work

- Application and Library. Match the menu's states and shortcuts, the saved
  session dialog, drag organization and selection, and legacy settings import.
- Graphical sessions. Complete changed-key prompts, OS shortcut permissions,
  toolbar docking, viewport gestures and the SFTP panel with local pane and
  queue. Verify RDP display modes and credential retry with actual peers.
- SSH, support and agents. Match terminal interactions and host-key prompts.
  Port Boundary provider setup and unattended pairing, the agent plane and
  its permissions, takeover and session navigation.
- Preferences. Complete the open controls in P1–P11 while keeping the agreed
  per-host clipboard policy and explicit file deletion confirmation.

## Desktop cutover

`deskvnc-gpui` builds independently of the published viewer. Root Cargo
commands select the [native workspace members](../Cargo.toml). The desktop
and mobile applications based on the previous shell have explicit build
entry points. The [CI dependency check](../.github/workflows/ci.yml) inspects
the default Cargo graph on Windows, macOS and Linux, including build and dev
dependencies. The manual [native package workflow](../.github/workflows/provenance.yml)
builds the GPUI executable and its `dvv` companion from the same commit and
packages them using WiX and NSIS on Windows,
Cargo Packager and linuxdeploy on Linux, and the system disk-image tool on
macOS. It smoke
tests the Windows MSI contents with the loopback VNC fixture, checks the
Linux and macOS package layouts, and runs `dvv version` from the extracted
MSI, Debian package and macOS bundle. This workflow produces artifacts for testing.
The published binaries still use the previous viewer. The mobile app has its
own UI, manifest and release workflows. Its frame and input codec comes from
[`remote-frame-ipc`](../crates/remote-frame-ipc/src/lib.rs).

| Area | Evidence and cutover status |
| --- | --- |
| Install and update | [Desktop release](../.github/workflows/release.yml) still builds and signs the previous viewer. [Release verification](../.github/workflows/verify-built-release.yml) expects the Windows installers, Linux packages and universal macOS bundle with `dvv`. The [native packaging script](../scripts/package-gpui.py) prepares GPUI artifacts for testing. The [update client](../crates/app-update/src/lib.rs) still points to the upstream release channel. Production signing, notarization, a native update channel and the installed upgrade remain to be verified. |
| Existing data | [Native startup](../crates/deskvnc-gpui/src/main.rs) reuses the installed viewer's database and its data directory in place for a fresh GPUI installation. Existing GPUI databases take precedence. Contract tests exercise both branches. Keychain access under the installed app identity and import of interface-owned preferences remain open. |
| Desktop integration | GPUI implements single-instance focus handoff. Direct launches using the existing background mode minimize the new viewer or leave an existing viewer alone. Windows keeps separate instances for separate desktop sessions and transfers foreground permission on a foreground relaunch. macOS also handles launch requests from Finder and the Dock. Contract tests cover ownership and activation requests. Window restoration and background launch still need visual checks. The tray with recent hosts and the global input-release shortcut remain in the published viewer. |
| Feature parity | The open rows above include runtime agent permissions and takeover, unattended Boundary/provider setup, the full SFTP panel and SSH terminal interactions. These are currently incomplete in GPUI. |
| Verification | Keep the published viewer's UI suite and [packaged agent tests](../.github/workflows/agents-e2e.yml) until equivalent native coverage is in place. The native contract and loopback checks exercise individual behaviors. Installed-app and real-peer coverage remain open. |

The source baseline at the top of this document remains the reference for
the remaining scenarios. The signed desktop release and the installed-agent
end-to-end tests still build the previous viewer. Remove its source directories
and workspace membership when those consumers have moved.

## Verification

The Windows packaging check built the GPUI viewer and `dvv`, produced the
MSI and NSIS installers, and expanded the MSI into an administrative image.
Both extracted executables matched the native build by SHA-256, and the
extracted `dvv version` reported the workspace version. This check uses no
installed viewer or agent configuration.

The Windows [capture harness](../scripts/capture-gpui.py) rendered the L1/L4
Library, L7 Edit Host, V2 sign-in, A4 master-password and V4 connected
session in the light theme. A second check at 1040 × 780 exercised the
Library and host editor at the compact window size, connected to the local
test VNC peer, checked that pixels reached the viewport, and exercised a
refused connection. The harness verifies that adoption after a first frame
saves the endpoint and a refused attempt leaves no new host. The foreground
window stayed the same. The captures use isolated data and send no mouse
or keyboard input.

The A4 and V1/V2 credential forms share the dialog frame, lock explanation,
full-width labeled fields and feedback. The sign-in checkbox keeps the
legacy order in the form. Its helper describes the acceptance requirement
because GPUI may use either a keychain or an encrypted credential file.
L1 uses explicit corner radii on the painted segments. Host editing uses the
shared checkbox and exposes a scrollbar when its content exceeds the dialog.
Preferences uses a distinct switch like the legacy UI.

Shared contract tests cover VNC presentation, input projection, credential
request routing, password rejection classification, RDP domain formatting,
quick-connect port overrides, VT screen state, tunnel profile storage and
interrupted credential-vault unlock. The checked paths use fake peers or
local fixtures. Native window behavior, live VNC/RDP/SSH/Boundary peers and
platform GPU paths need their own verification before marking scenarios
complete. Separate legacy and GPUI application data directories support
side-by-side testing.

The Windows contract run passed 64 tests and skipped the hardware DXGI test.
The desktop packaging pass moved frame IPC coverage to the shared contract
suite and added installed-data selection cases. The Windows suite passed
85 tests and skipped the DXGI case. The MSI was extracted and its viewer
matched the native release build byte for byte. The packaged viewer showed a
first frame and a refused-connection message against the local fixture.
The cutover check resolved the native dependency graph for Windows x64, Linux
x64 and ARM64, and macOS x64 and ARM64. The Windows native release executable
passed both the first-frame and refused-connection loopback checks without
taking focus. The cross-platform dependency check does not exercise installed
apps or real network peers.
The Windows build links against the existing local vendored OpenSSL build
when the available Perl only supports Cygwin paths. The GPUI check now runs
on all three operating systems in CI. A Linux cross-check uncovered the
removed libc alias used by the GPUI tar dependency, and the patched xattr
crate checks against the Linux target. Full Linux and macOS cross-checks from
Windows need the target C toolchains.

The migration baseline still owns the Apple Screen Sharing performance
investigation and the separate native GameStream work outside this review.
