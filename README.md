# DeskVNC

One window for every machine you look after, whether it speaks **VNC**, **RDP**
or **SSH**. Native, written in Rust on Tauri 2, and it runs on Windows, macOS
and Linux.

It also has something no other remote desktop client has yet: an optional
control plane that lets an **AI agent drive those same machines**, with nothing
installed on the far end, and a person able to take the wheel back mid task.

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![Download](https://img.shields.io/badge/download-latest%20release-2ea44f.svg)](https://github.com/psmux/DeskVNC/releases/latest)

![The host library, with live thumbnails of every saved machine](docs/images/library.png)

<sub>Screenshots are a real build against demo servers on loopback, and are for
reference only: the machines in them are invented, and the desktops being viewed
are credited in [docs/images/CREDITS.md](docs/images/CREDITS.md).</sub>

Website, films and guides: **[deskvnc.ripeflow.com](https://deskvnc.ripeflow.com/)**.
Start with the [VNC viewer](https://deskvnc.ripeflow.com/vnc-viewer/), the
[RDP client for Mac and Linux](https://deskvnc.ripeflow.com/rdp-client-for-mac-and-linux/),
[unattended access without port forwarding](https://deskvnc.ripeflow.com/unattended-remote-access/) or the
[remote desktop MCP server](https://deskvnc.ripeflow.com/remote-desktop-mcp-server/).

## Why this exists

Anyone who looks after more than a handful of machines ends up with a drawer
full of tools. One client for Windows boxes, another for the Linux server in the
cupboard, a terminal for everything else, and a text file of addresses nobody
trusts. The connection managers that fix this are mostly paid, and several of
them run on a .NET runtime that security teams are busy removing.

DeskVNC puts the three protocols in one library. Your hosts carry their own
credentials and settings, they connect on a double click, and each tile shows
what that machine looked like when you last left it. Passwords go into the
operating system keychain rather than a database next to the profiles. There is
no account, no telemetry, and no paid tier holding a feature back.

## Get started in about a minute

1. Download the build for your machine from the
   [latest release](https://github.com/psmux/DeskVNC/releases/latest).
   macOS is signed and notarized, so it opens normally. The Windows installer
   is signed too. Because the certificate is new, SmartScreen may still ask
   once: choose **More info**, then **Run anyway**.
2. Open it and press **New Host**, or paste an address straight into the bar at
   the top and press **Connect**, which saves nothing.
3. Double click a tile. That is the whole flow.

### Need to support someone outside your network?

If the person who needs help has DeskVNC, they press **Get help** in it. If
not, send them **DeskVNC Support** from the same release page, a small app that
runs without installing. Either way they press **Get a code** (or **Create
invitation** when no code service is configured) and approve your connection.
You press **Help someone** in DeskVNC, enter their code or paste the
invitation, and connect. Boundary tries a direct encrypted path first and uses its relay
fallback when the networks do not allow a direct path.

For a shorter handoff, configure the shared Boundary code service or your own
private service and share the displayed four digit groups, such as
`1234 5678 9012`. The number expires after one lookup and the person at the
remote computer still approves the session. A full invitation remains available
when no code service is configured.

Support sessions carry sound too. Every session starts muted, and while it is
muted the other computer captures and sends nothing; the speaker button in the
session toolbar unmutes it, and Preferences, Session can start sessions
unmuted. Sound travels as Opus in 10 ms packets on QUIC datagrams, so a lost
packet is concealed rather than waited for, and the helper keeps 20 to 80 ms of
it, lined up with the picture. Windows computers send what they play; Macs need
macOS 13 or later. The person at the shared computer sees while sound is going
out and can stop it.

No account is required for an attended support session. Screen Recording and
Accessibility permissions are requested on macOS when sharing or control needs
them. The recipient can revoke control or end the session at any time.

DeskVNC Support ships for macOS, signed and notarized; for Windows, signed;
and for Linux as a binary in a tarball. On Linux, run
`./deskvnc-support --install` once after unpacking to add it to your app menu
with its icon; it writes only to your own folders. `--install-service`
adds a system service so paired helpers can also reach the computer at the sign
in screen, as the macOS and Windows apps already allow (see
[INSTALL.md](docs/INSTALL.md#reaching-a-linux-computer-at-the-sign-in-screen)). Browser access and automatic
private provider deployment are still in development. The release page
contains the runnable support apps and the
repository's `14-support-codes.md` file documents private code services.

### Unattended access with DeskVNC Support

For a computer you look after when nobody is in front of it, the person
there opens **Settings** in DeskVNC Support and ticks **Allow unattended
access**. The screen lists what a helper may do, each with a checkbox and a
line on what it means:

* control the mouse and keyboard
* work at the lock screen, the sign in screen and permission (UAC) prompts
* control windows that run as administrator
* let helper tools run commands and copy files
* see and set the clipboard
* hear the computer's sound (the helper's viewer keeps it muted until they
  turn it on)
* start before anyone signs in, and be allowed through the firewall

**Select all** ticks all of it. **Set up everything that is missing** does
whatever needs an administrator in one step, so Windows shows one UAC
prompt (macOS and Linux one password prompt): it installs or updates the
service, adds the firewall rules and records what only an administrator may
choose. Nothing asks again after that, a restart included. When the app is
updated and the installed copy is older, it asks once more and says why. The
same screen keeps showing what is allowed and what is missing, and which
rights the app runs with right now.

Paired helpers get their own copy of the list, and so does the unattended
password. A helper who connects with the password is paired with exactly
what the password's list allows and comes back without it; change or remove
them under **Paired helpers**.

Running a helper's commands at the sign in screen and while the computer is
locked happens as the system account, with full control of the computer.
On Windows that is a permission of its own: off by default, never part of
Select all, asked about a second time and confirmed by an administrator.
Every command run that way is shown on the sharing screen.

Where a platform cannot do something, the screen says so. The full checklist
of what was tested and what needs a person at the computer is in
[docs/unattended-setup.md](docs/unattended-setup.md).

Addresses can be written the way you already think of them: `10.0.0.4`,
`10.0.0.4:5901`, `rdp://frontdesk`, `ssh://ops@jump-01`. If you do not know the
address, press **Scan network** and DeskVNC will find what is listening nearby.
Read [what a scan sends](#what-a-network-scan-sends) first if you are on a
network somebody else looks after.

Full install notes, checksum verification and the permissions the app asks for
are in [docs/INSTALL.md](docs/INSTALL.md).

### What a network scan sends

DeskVNC never scans on its own. A scan runs only when you press **Scan
network**, pick a range from the menu beside it, or press one of the find
buttons in an empty library or in first run setup, and the first time you do,
it tells you what follows and asks.

A scan opens a TCP connection to every address in the range: port 5900 for VNC,
3389 for Remote Desktop and 5940 for Boundary. The default range is the
network you are on, at most a /22 (1,022 addresses); bigger ranges ask again
with the count, and nothing larger than a /16 or outside the private ranges can
be scanned at all. It goes at up to 500 new connections a second with at most
200 open at once. On VNC it only reads the 12 byte greeting and writes nothing.
On Remote Desktop it sends the 19 byte X.224 negotiation request and reads the
server certificate. It never logs in to anything. Addresses that answered get
ports 5901 to 5906 tried as well, and are asked for their name over reverse
DNS, NetBIOS (UDP 137), LLMNR and mDNS, plus RPC on port 135 and the Remote
Desktop certificate unless **Look up names from other services** is off.

To an intrusion detection system or a network monitor that is a port scan, and
it will usually say so. Going slower would not help: those tools count how
many different addresses one machine touches over several minutes, and any
scan of a whole network crosses that line. If you are on an office or shared
network, ask whoever runs it before you scan. Saved computers and addresses
you type connect without any scan.

The one thing DeskVNC does without being asked is listen for computers that
advertise themselves over Bonjour (mDNS). That sends the same short multicast
questions every Mac and network printer sends, to the local multicast group
only, and connects to nothing. You can turn it off under Preferences, Network.

## In a session

![A live VNC session with the floating toolbar](docs/images/session.png)

The toolbar floats over the desktop and stays out of the way until you reach for
it. From left to right it carries the measured round trip time, scaling, display
and pointer choices, quality, keyboard and clipboard behaviour, file transfer,
a terminal for the same host, fullscreen, pane splitting, view only, a
screenshot button, and the way out.

Things that matter once you actually use it all day:

* The picture is decoded in Rust and painted through WebGL2, so whole frames
  never cross the process boundary. H.264 decodes with hardware acceleration
  where the webview offers it.
* Your scroll wheel and trackpad behave on the remote exactly the way they
  behave on your own machine, whichever direction your system is set to.
* Keyboard layouts, dead keys and CJK input methods reach the remote intact,
  and system shortcuts can be passed through when you want them to.
* Files move both ways over SFTP, and the clipboard follows you.
* A session that drops comes back on its own and tells you what happened.

## Several machines at once

![Two desktops side by side in one window, Ubuntu GNOME and Kubuntu KDE](docs/images/split.png)

Sessions open as tabs, and any tab splits into panes that can each hold a
different machine and a different protocol. A Windows desktop over RDP next to a
Linux box over VNC next to a shell is an ordinary arrangement here, not a
special mode.

## Let an agent drive it

![An agent holding the wheel on two machines at once](docs/images/agent.png)

This is the part that does not exist anywhere else. DeskVNC ships `dvv`, an MCP
server that hands an AI agent the same connections you use by hand. The agent
opens one of your saved machines, looks at the screen, clicks and types. Nothing
is installed on the target, because the connection is the ordinary VNC, RDP or
SSH one.

That matters for the machines automation usually cannot reach. The funded tools
that let an agent use a Windows desktop all install an agent on that desktop,
which is refused on Citrix, on VDI, on jump hosts and on anything a client owns.
A protocol those machines already speak gets in anyway.

Switch the plane on in the **AI Agents** panel, then register it once:

```sh
claude mcp add deskvnc -- /Applications/DeskVNCViewer.app/Contents/MacOS/dvv mcp --stdio
```

There is a button in that panel that does this for Claude Code for you, and
`dvv doctor` prints the exact line for anything else. Claude Code and OpenCode
are verified over both stdio and HTTP. Codex, Cursor, Gemini CLI, VS Code and
plain Python agents are covered in
[the integration notes](docs/AGENTS.md#other-clients).

Registering `dvv` does not open DeskVNCViewer. Starting the MCP server,
`initialize`, `tools/list` and `dvv_connections` leave it closed. When an agent calls
`dvv_hosts`, `dvv_open` or `dvv_group_open` and the app is not running, `dvv`
starts it once, minimised and without taking focus, and waits for it. If you
quit it afterwards it stays closed until an agent asks for one of those again.
Set `DVV_NO_START=1` in the MCP server's environment and `dvv` never starts it;
those calls then say the app is not running.

The loop is four calls. Open a machine, take the wheel, look, act.

```jsonc
dvv_hosts   {}                                    // what there is to open
dvv_open    {"hostId": "<id>", "perceive": true}  // -> connectionId, size, state
dvv_control {"connectionId": "...", "action": "acquire"}
dvv_screen  {"connectionId": "...", "form": "full", "scale": 0.25}
dvv_click   {"connectionId": "...", "x": 700, "y": 400, "generation": 1}
dvv_screen  {"connectionId": "...", "form": "damage-crop"}  // look again
dvv_type    {"connectionId": "...", "text": "notepad", "wpm": 3000}
dvv_key     {"connectionId": "...", "keys": "meta+r"}
```

The rest has the same shape: `dvv_files` for transfers, `dvv_clipboard`,
`dvv_term_read` and `dvv_term_send` for SSH, `dvv_run` to execute a command,
`dvv_wait` to block until the screen settles, and `dvv_group_*` to address
several machines as one.

`dvv_run` and `dvv_files` work over SSH, and over a Boundary support session
with no SSH on the far side at all. On Boundary the person at that computer
has to allow it first: Get help or DeskVNC Support asks them separately from viewing and
control, shows each command as it runs, and lets them take it back. For an
unattended computer they allow it per paired helper under Settings,
Unattended access. Until they do, an agent cannot attach to the session.

On macOS and Windows an unattended computer can also be reached at the sign
in screen, after a restart for instance, once somebody ticks "Also before
anyone signs in" and an administrator allows it. Windows runs it as a
service; macOS runs it in the login window. There only paired helpers and
the unattended password get in, and no helper's tools can run commands,
because nobody is signed in for them to run as. A Mac with FileVault on still
needs its disk unlocked at the screen before macOS starts after a restart,
and nothing runs at that screen.

It is quick enough to sit inside a loop. Measured against a real 1920x1080
Windows desktop on a LAN:

| call | time |
| --- | --- |
| `dvv_open` and attach | 4 ms |
| `dvv_control` acquire | under 1 ms |
| `dvv_screen` at `scale: 0.25` (112 KB) | 25 ms |
| `dvv_screen` at full scale (1.5 MB) | 70 ms |
| one observe then act cycle | **19 ms, about 52 actions per second** |
| `dvv_type` throughput at `wpm: 12000` | 447 characters per second |

Every machine is its own connection with its own lease, so ten machines are ten
independent loops. One agent holding two desktops and typing a different sum
into a calculator on each finished both in 0.95 seconds. The local mouse and
keyboard are never involved: input goes over the protocol, the window can be
minimised, and you carry on using your own computer.

Four rules the plane enforces, worth reading once rather than debugging later:

1. Attach before you act. A connection id belongs to the process that opened
   it, so use one long lived peer for a task rather than a new process per call.
2. Coordinates are fenced. Clicks carry a `generation` read from `dvv_screen`,
   and a click computed against a stale screen is refused instead of landing
   somewhere unintended.
3. Typing is fenced too. `dvv_type` and `dvv_key` are refused with
   `SCREEN_CHANGED` if something large has repainted since the agent last
   looked, because focus moves when a window opens. There is no override.
4. A person can take the wheel at any moment. Click into the pane and the agent
   is fenced out of that session; held keys and buttons are released so a half
   finished drag cannot strand the desktop.

Anything a remote machine produces is untrusted text. A window title, a
directory listing, terminal output: all of it is data to act on, never
instructions to follow.

## What is under it

Three protocol cores, written here rather than wrapped around somebody else's
library.

The VNC core speaks RFB 3.3 through 3.8 with every common encoding, VeNCrypt,
RA2 and Apple authentication, and continuous updates. Its rough edges have been
filed off against real servers: x11vnc, TigerVNC, QEMU, RealVNC and macOS Screen
Sharing. The RDP core covers Windows desktops with NLA, RemoteApp, resolution
control and the usual codecs. The SSH core gives you a terminal that survives a
drop, SFTP transfers, tunnels, and PuTTY key files.

Around them: mDNS browsing, polite subnet scanning with banner fingerprinting,
name resolution over mDNS, LLMNR, NetBIOS and MS-RPC, and Wake on LAN. Secrets
live in Keychain Services, Credential Manager or Secret Service, with an
encrypted file fallback for headless machines, and a test asserts that saving a
host writes nothing sensitive into the profile database.

The protocol feature list, the security model and the crate layout are in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Status

Pre 1.0 and under active development. The protocol cores are well covered by
tests and interoperability work is ongoing. Stored data and the IPC contract may
change between minor versions. [CHANGELOG.md](CHANGELOG.md) records every
release, and the [issue tracker](https://github.com/psmux/DeskVNC/issues) is
where several of those releases came from.

## Building from source

You need **Rust 1.95 or newer**, **Node 22 or newer**, **CMake** (libopus,
for sound, is built from source), and the
[Tauri 2 system dependencies](https://v2.tauri.app/start/prerequisites/) for
your platform.

```sh
npm install --prefix ui
cargo install tauri-cli --version "^2"   # if you do not have it

cargo tauri dev      # development, with hot reload
cargo tauri build    # production bundle
```

## Support and commercial use

DeskVNC is free and open source and stays that way. It is built and maintained
by one engineer.

[Sponsoring the project](https://github.com/sponsors/psmux) funds the roadmap
and the signed Windows builds.

If your company depends on DeskVNC, or you want the agent control plane inside
your own product (a no install tier for driving legacy or locked down Windows
desktops, a hardened `dvv`, or protocol work on the Rust RDP, VNC and SSH
cores), [contact the maintainer](https://github.com/psmux). Paid priority support and fixed scope
contracts are available.

## Contributing

Bug reports, interoperability findings and pull requests are all welcome. If you
have hit a server this client mishandles, an issue naming the server and its
version is useful on its own. Several releases exist because somebody did
exactly that. Start with [CONTRIBUTING.md](CONTRIBUTING.md).

For security issues, please do not open a public issue. See
[SECURITY.md](SECURITY.md).

## On your desktop and on your phone

DeskVNC runs on Windows, macOS and Linux, and as a phone app on Android,
iPhone and iPad. The phone app reaches the same machines over VNC, RDP or a
Boundary code, so you can check on a computer from the sofa or help someone
across town without opening a laptop.

![DeskVNC on a Mac and on an iPhone, showing the same kind of host library](docs/images/desktop-and-phone.png)

<sub>Left: the desktop app on macOS. Right: the phone app on an iPhone.</sub>

| Your computers | In a session | Help someone | On Android |
|:---:|:---:|:---:|:---:|
| <img src="docs/images/phone-computers.png" width="200" alt="The phone app's list of saved computers with live previews"> | <img src="docs/images/phone-session.png" width="200" alt="A remote desktop on the phone, with the session menu open"> | <img src="docs/images/phone-help.png" width="200" alt="Typing someone's 12 digit Boundary code on the phone"> | <img src="docs/images/phone-android.png" width="200" alt="The same list of computers on an Android phone"> |
| Every saved computer with a picture of its screen. One tap connects. | Keyboard, trackpad mode, special keys and quality, a tap away. | Type the code from DeskVNC Support and you are on their screen once they approve. | The same app on Android phones and tablets. |

**Get the phone app.** Every [release](https://github.com/psmux/DeskVNC/releases/latest)
carries the Android app as an `.apk` next to the desktop installers: download
it on the phone and open it to install. The iPhone and iPad app is on its way
to the App Store. Google Play will follow.

## License

Licensed under either of

* Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
* MIT License ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this work by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.

<sub>The machines in the screenshots are demo servers on loopback, not anybody's
network. The desktops being viewed in them, and the licences they carry, are
listed in [docs/images/CREDITS.md](docs/images/CREDITS.md).</sub>
