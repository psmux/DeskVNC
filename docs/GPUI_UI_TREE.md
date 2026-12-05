# Desktop UI tree

Source baseline: `fcf7f791439b4eaf2b5a39d2a68d691d39c98e12`.
Use the [scenario review format](GPUI_PARITY.md) on each leaf. The IDs are
review and handoff keys. Indentation records ownership in the legacy UI.
Repeated controls, such as toolbar and native-menu commands, share a scenario
with multiple entry points. Platform and protocol conditions come from the
linked source.
See the [current source audit](GPUI_PARITY.md#ui-tree-audit) for the corresponding
GPUI behavior and the remaining differences.

## UI tree

```text
DeskVNCViewer
├─ A. Application
│  ├─ A1. Startup and first run · onboarding, completion, reopening,
│  │      data upgrade and single-instance handoff
│  ├─ A2. Native menu bar · app menu on macOS, File, Edit, Connection,
│  │      View, Session, Window, Help · enablement, check state, shortcuts,
│  │      tray and global input release
│  ├─ A3. Session containers · library tab, session tabs, separate windows,
│  │      split view, pane header/picker, focus, reorder, close and save tab host
│  └─ A4. Shared overlays · notifications, credential-store unlock, About
├─ L. Library
│  ├─ L1. Toolbar · search, sort, grid/list, windows/tabs, live previews,
│  │      scan and scan menu, Import .rdp, New Host, help
│  ├─ L2. Quick Connect · Help someone, Get help, address, history, Connect
│  ├─ L3. Sidebar · Nearby, All Hosts, Favorites, Recents, groups, tags,
│  │      Agent entry and Preferences
│  ├─ L4. Host results · grid tile/list row, thumbnails/live previews,
│  │      online and security badges, selection, host and group context menus
│  ├─ L5. Discovery · progress, empty states, discovered tiles, add/connect
│  ├─ L6. Library overlays · Command Palette, group/tag name prompts,
│  │      selection bar, confirmation and error states
│  └─ L7. New/Edit Host · import notice, common fields, protocol-specific fields
│     ├─ L7a. Common · friendly name, protocol, address/port, credential,
│     │       group, operating system, tags, save/cancel
│     ├─ L7b. VNC · credentials, security, Mac session, quality, scaling,
│     │       keyboard mode, tunnel and Wake-on-LAN
│     ├─ L7c. RDP · user/domain, resolution, color depth, monitors, scaling,
│     │       fullscreen, audio, clipboard, console, NLA/TLS and RD Gateway
│     ├─ L7d. SSH · authentication and key file, WSL, multiplexer, commands,
│     │       fallback shell, font and scrollback
│     ├─ L7e. Boundary · machine ID or address and provider-dependent fields
│     └─ L7f. Saved credential picker, creation and editing
├─ V. Graphical session (VNC / RDP / Boundary)
│  ├─ V1. Lifecycle · connecting, reconnecting, disconnected,
│  │      reason/action/error overlays, retry and cancellation
│  ├─ V2. Prompts · credentials, certificate, SSH host key for the tunnel,
│  │      Mac session chooser and permission wait, shortcut-capture permission
│  ├─ V3. Display and input · viewport, cursor, capture and release, view-only,
│  │      keyboard, clipboard, drag/drop, resize and display selection
│  ├─ V4. Toolbar · status and connection info, scaling, displays, pointers,
│  │      quality, capture, clipboard, files/terminal, fullscreen, splits,
│  │      view-only, screenshot, refresh, pin, collapse and disconnect
│  └─ V5. Session tools · file panel, tunnel terminal, drop overlay and toasts
├─ S. SSH session
│  ├─ S1. Terminal · input, resize, clipboard and scrollback
│  ├─ S2. Host-key and credential prompts
│  └─ S3. Connecting, reconnecting, disconnected and failure states
├─ B. Support and agents
│  ├─ B1. Help someone / Get help · connect, provider setup, invitation
│  │      and incoming request / support overlay
│  ├─ B2. Agent connect and permissions · scope, approvals, request queue,
│  │      activity, session cards and user takeover
│  └─ B3. Agent Wall and session navigation
└─ P. Preferences
   ├─ P1. General · language, disconnect confirmation, thumbnails,
   │      live previews, quick-connect adoption, library density
   ├─ P2. Appearance · theme and its selectors
   ├─ P3. Connections · tab/window mode, reconnect and Wake-on-LAN,
   │      sharpening and RDP defaults
   ├─ P4. Session · toolbar, zoom/pan, scaling, quality, gray levels
   ├─ P5. Input · view-only, fresh frames, shortcut capture, scroll direction,
   │      keyboard layout, dictation/paste typing and cursor settings
   ├─ P6. Clipboard · automatic, focus and paste sync
   ├─ P7. Files · overwrite confirmation
   ├─ P8. Security · credential store, saved credentials, strict pinning
   ├─ P9. Network · name lookup, RDP scan, discovery, relays and online probes
   ├─ P10. Updates · automatic checks, check now, status and actions
   └─ P11. Agents · counts and agent-driven session cards
```

## Source map and parallel work

Each row owns its leaves and the corresponding public contract tests.
When a leaf invokes another branch, trace the shared command once and check
the entry point and enablement in both branches.

| Branch | Legacy source | GPUI correspondence |
| --- | --- | --- |
| A1/A3/A4 | [App](../ui/src/App.tsx), [Onboarding](../ui/src/screens/Onboarding.tsx), [TabStrip](../ui/src/components/TabStrip.tsx), [SplitView](../ui/src/components/SplitView.tsx), [PanePicker](../ui/src/components/PanePicker.tsx), [SaveTabHostDialog](../ui/src/components/SaveTabHostDialog.tsx), [CredentialUnlock](../ui/src/components/CredentialUnlock.tsx), [About](../ui/src/screens/About.tsx) | [main](../crates/deskvnc-gpui/src/main.rs), [Library and viewer lifecycle](../crates/deskvnc-gpui/src/library.rs) |
| A2 | [Native menu and dispatch](../src-tauri/src/menu.rs) | [Menu commands](../crates/deskvnc-gpui/src/library/app_menu.rs) and [key routing](../crates/deskvnc-gpui/src/library/input.rs) |
| L1–L6 | [Library](../ui/src/screens/Library.tsx), [Sidebar](../ui/src/components/Sidebar.tsx), [HostTile](../ui/src/components/HostTile.tsx), [ScanButton](../ui/src/components/ScanButton.tsx), [QuickConnect](../ui/src/components/QuickConnect.tsx), [CommandPalette](../ui/src/components/CommandPalette.tsx) | [Catalog view](../crates/deskvnc-gpui/src/library/catalog_view.rs), [catalog actions](../crates/deskvnc-gpui/src/library/catalog.rs), [profile startup](../crates/deskvnc-gpui/src/library.rs) |
| L7a–f | [HostDialog](../ui/src/components/HostDialog.tsx), [SavedCredentials](../ui/src/components/SavedCredentials.tsx), [host commands](../src-tauri/src/commands/hosts.rs), [credential commands](../src-tauri/src/commands/credentials.rs) | [Host editor](../crates/deskvnc-gpui/src/library/editor_view.rs), [profile and credential save](../crates/deskvnc-gpui/src/library.rs) |
| V1–V5 | [Session](../ui/src/screens/Session.tsx), [SessionToolbar](../ui/src/components/SessionToolbar.tsx), [SessionOverlays](../ui/src/components/SessionOverlays.tsx), [CertPrompt](../ui/src/components/CertPrompt.tsx), [CredentialPrompt](../ui/src/components/CredentialPrompt.tsx), [MacSessionPrompt](../ui/src/components/MacSessionPrompt.tsx), [FilePanel](../ui/src/components/FilePanel.tsx), [useSession](../ui/src/hooks/useSession.ts) | [Viewer](../crates/deskvnc-gpui/src/viewer.rs), [session view](../crates/deskvnc-gpui/src/library/view.rs), [input](../crates/deskvnc-gpui/src/library/session_input.rs), [metrics](../crates/deskvnc-gpui/src/library/metrics_overlay.rs) and [files](../crates/deskvnc-gpui/src/library/files.rs). |
| S1–S3 | [SshSession](../ui/src/screens/SshSession.tsx), [SshTerminal](../ui/src/components/SshTerminal.tsx), [SshHostKeyPrompt](../ui/src/components/SshHostKeyPrompt.tsx), [SSH commands](../src-tauri/src/commands/ssh.rs) | [Terminal widget](../crates/deskvnc-gpui/src/library/terminal_view.rs), [terminal screen](../crates/remote-terminal/src/lib.rs) and [SSH trust](../crates/deskvnc-gpui/src/library/ssh_trust.rs). |
| B1–B3 | [QuickConnect](../ui/src/components/QuickConnect.tsx), [GetHelp](../ui/src/components/GetHelp.tsx), [BoundaryConnect](../ui/src/components/BoundaryConnect.tsx), [BoundaryProviderSetup](../ui/src/components/BoundaryProviderSetup.tsx), [SupportOverlay](../ui/src/components/SupportOverlay.tsx), [AgentConnect](../ui/src/components/AgentConnect.tsx), [AgentRequests](../ui/src/components/AgentRequests.tsx), [AgentRequestPanel](../ui/src/components/AgentRequestPanel.tsx), [AgentWall](../ui/src/components/AgentWall.tsx) | [Boundary helper](../crates/deskvnc-gpui/src/library/boundary.rs) and [host support dialog](../crates/deskvnc-gpui/src/library/support.rs) implement invitations and human consent. The agent entry in the [sidebar](../crates/deskvnc-gpui/src/library/organizer.rs) is static. |
| P1–P11 | [Preferences](../ui/src/screens/Preferences.tsx), [SettingsContext](../ui/src/state/SettingsContext.tsx), [App](../ui/src/App.tsx) | [Native preferences](../crates/deskvnc-gpui/src/library/preferences.rs). See the [parity review](GPUI_PARITY.md#preferences) for the controls still open. |
