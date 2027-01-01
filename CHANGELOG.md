# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

While the version stays below 1.0, minor releases may contain breaking changes
to stored data and to the IPC contract between the Rust core and the frontend.

## [Unreleased]

### Fixed

* Mac: DeskVNC could freeze when the keyboard was handed to a remote screen and
  taken back at almost the same moment, for example by clicking into a session
  and straight out again.

## [0.37.13] (2027-01-01)

### Added

* Boundary: the Displays menu lists the displays of a computer with unattended access and two or more of them, and choosing one shows it. The computer sends one display at a time. The choice is remembered for that computer and put back on the next connection. Both computers need this version.
* Phone app: a Boundary computer with several displays has a Display button in the session toolbar to choose which one to see. The choice is remembered.
* DeskVNC Support: when the display being shown is unplugged, the session goes on with the main one. It used to end.

### Changed

* Boundary: the Displays menu no longer offers guessed cuts of the picture, which is always one whole display.

### Fixed

* DeskVNC Support: unattended access on a computer with more than one display could show the wrong one. It took the first display the system listed, which on Windows can be a virtual display or a second screen. It now shows the main display.
* Linux: zbus is updated past RUSTSEC-2026-0752, where a D-Bus service could stop answering.

## [0.37.12] (2026-12-30)

### Added

* Typing an address in the connect bar now checks what is there. VNC, Remote Desktop, Boundary and SSH are tried on their usual ports, and what answers is listed under the field with the computer's name while you type. Enter uses the first of them, or the saved computer when it is one you already have. Only complete private IPv4 addresses are checked while typing; a name or a public address is checked when you press Enter. The address field in an empty pane does the same.
* `boundary:`, `rdp:`, `ssh:` and `vnc:` work in front of an address without the two slashes, in the desktop and phone apps, and the protocol button beside the field now includes Boundary.

### Fixed

* A bare IP address was always tried as VNC on port 5900. A computer with only DeskVNC Support or Remote Desktop timed out, with nothing to say that another way in was open. When nothing answers at all, the bar now says so within two seconds.
* Switching the protocol button to RDP or SSH for a bare address still dialled port 5900.
* Linux: zbus and zvariant are updated past RUSTSEC-2026-0740 and RUSTSEC-2026-0741, where a message on D-Bus could use up the app's memory or cut it off from the desktop's portals and keyring.

## [0.37.11] (2026-12-29)

### Fixed

* On a Mac, Cmd+Tab, Cmd+W and every other Command shortcut could stop working in all applications. With "Pass system shortcuts to remote" on for a computer, a session to it that connected while another application was in front took the shortcuts anyway, and kept them until DeskVNC had been clicked and left again. DeskVNC now takes them only while its own window is in front, and checks that for every shortcut. The same wait for the window applies on Linux.
* Ctrl+Alt+Shift+Esc gave the keyboard back but left "Pass system shortcuts to remote" on, so the next connection took it again. It now turns the setting off.
* Phone app: the keyboard could come up without being asked for. Going to another app and back brought it up again, and so did a tap on the screen after closing a keyboard that floats. It now opens in a session only from the keyboard button or Keyboard in the toolbar. On Android the system tells the app when the keyboard opens and closes, where the app used to guess from the room left on screen. A three finger tap no longer opens it, and the sign in sheet waits for a tap on the field.
* Linux: zbus is updated past RUSTSEC-2026-0724, where one odd message on D-Bus could cut the app off from the desktop's portals and keyring.
* A session setting turned on and off again in the same session was remembered as on.

## [0.37.10] (2026-12-26)

### Added

* Zooming a session shows the percentage in the corner for a few seconds, with a Fit to window button that puts the view back to how it was fitted before. It also shows on connecting to a computer that was left zoomed.

### Fixed

* The terminal of a host behind an SSH tunnel timed out, while Files worked (#154). The terminal took the host's saved login but not its tunnel, so it dialled the computer directly, which only the tunnel's server can reach. It now goes through the tunnel the way Files does, reconnects included, and when it cannot reach SSH it says which computer it was trying from.
* Pinching on a trackpad zoomed far too fast to stop at a useful size (#158). A pinch arrives as many small events a second and each one zoomed by about 10%, however little the fingers had moved, so the view ran to 25% or 400% almost at once. It now zooms by as much as the fingers moved. It also starts from the size on screen, where before a pinch out of a fitted view first jumped to 100%, and it keeps the spot under the pointer in place. A mouse wheel notch with Ctrl or Cmd held still zooms by about 10%.

## [0.37.9] (2026-12-21)

### Fixed

* RDP sessions to gnome-remote-desktop dropped after a few minutes with "the graphics channel could not decompress" and a zgfx match distance out of range (#157). The graphics channel's decompressor read the two longest reach match codes with the wrong number of bits and did not know the three longer ones at all, so any server whose compressor refers back more than about 1.3 MB failed. FreeRDP 3.34 and later compress that way, and gnome-remote-desktop uses FreeRDP. The table now matches the published one.

## [0.37.8] (2026-12-19)

### Fixed

* Closing a connection while it was in full screen left the window in full screen with the library in it. On Windows and Linux full screen also hides the title bar and the menu, and the way out (the toolbar's full screen button and Ctrl+Alt+Enter) belongs to the session, so there was no way to leave full screen or even close the window (#156). The window now leaves full screen, and gets its menu back, when the library comes to the front.

## [0.37.7] (2026-12-18)

### Fixed

* DeskVNC Support on Windows, with the service answering for the computer: a helper who was not paired was turned away within a second with "The person at that computer did not answer", because the service has no window to ask in and dropped the question. The service now passes the question to the Support app in the tray of the person signed in, which raises its usual "Approve this helper?" window and sends the answer back. Ticking "Let them connect any time" pairs the helper as before. With nobody at the desktop, the helper is told to use the unattended password or be paired. When DeskVNC itself is running, it asks instead, over whatever screen is open, and the Support app in the tray stays quiet, so only one window asks. If DeskVNC is closed, the Support app asks.
* The host editor's Add Host and Save Changes buttons stay in view at the bottom of the dialog. On a long form, such as adding a nearby Boundary computer, they sat below the fold with no visible scroll bar on macOS.

## [0.37.6] (2026-12-17)

### Changed

- Scrollbars sit in their own strips beside the remote picture instead of over its edge, so a taskbar along the bottom of the remote screen is no longer half hidden (#139).

## [0.37.5] (2026-12-15)

### Added

* DeskVNC Support on Windows keeps the computer reachable through its
  service, and this is now the default: "Keep this computer reachable
  through the service (recommended)" in the Unattended access card and on
  the Permissions page, and in DeskVNC's Get help. The service answers
  helpers before and after anyone signs in, through sign in, lock, unlock
  and UAC prompts, even if the app in the tray is closed, and never hands
  the computer's ID over, so a helper's session no longer drops at sign in.
  Screen and control, the secure desktop, windows that run as
  administrator, the clipboard both ways, sound, and commands and files all
  work from it. The app stays the place for settings, invitations and who
  is connected.
* "Helper commands and files run as": the person signed in (the default),
  the person with full administrator rights (applied by an administrator,
  as for windows that run as administrator), or the system account (only
  for helpers an administrator allowed, as before). Files a helper writes
  belong to the person, and `~` is their own folder. With nobody signed
  in, commands wait, or run as the system account only where an
  administrator allowed it.
* The desktop app can be shown in Japanese (#149). Preferences ▸ General ▸
  Language lists 日本語, and Follow System picks it on a computer set to
  Japanese. It covers the same screens and native menus as Simplified
  Chinese; anything not translated yet appears in English. In Japanese the
  interface puts Japanese fonts ahead of the Chinese ones, so Windows draws
  it in Yu Gothic UI rather than Microsoft YaHei UI, and lines break between
  phrases rather than in the middle of a word.
* The Files window can go to another drive (#153). The path above each pane
  can be typed by hand: click an empty spot of it, its pencil button, or press
  Ctrl+L, then Enter goes there and Escape keeps the folder as it was. A
  path that cannot be read says why under it. On Windows the local pane's
  root lists the computer's drives, and a Windows server reached over SFTP
  lists its drives at its root too, so D: and E: are a click away. A Windows
  path such as D:\Shared can be typed for either pane. Linux and macOS panes
  are as they were.

### Changed

* Select all in the unattended access permissions now includes running
  commands as the system account, with its administrator question folded
  into the one Select all question.

### Fixed

* After a restart a helper could lose the computer once the person signed
  in and not reach it again: the copy at the sign in screen stepped aside
  for an app that never came, or for one that had been displaced on the
  relay. It now steps aside only for an app that asked within the last few
  seconds, the service starts the app again if it ends (waiting 30 seconds,
  then longer each time), and when nobody has answered for 15 seconds while
  somebody is signed in, the service answers again itself.
* The service could start a second copy at the sign in screen before the
  first had ended, so two copies fought over the ID. It now waits for the
  old one to end.
* A listener that loses its relay registration, as when another copy takes
  the ID for a moment, registers again within seconds instead of waiting
  on the relay client's own backoff.
* The terminal of a VNC or RDP host with an SSH login saved for file transfer
  signs in with that login (#154). It used the SSH agent instead, and failed
  with "no ssh agent is available" where the Files window worked. The
  terminal now signs in exactly as the Files window does: on the same port,
  with the same user, password, key file, agent or saved credential.
* Going up from a folder at the top of a Windows drive in the Files window
  opens the drive's root, and from there the list of drives, instead of
  failing with "path must be absolute".

## [0.37.4] (2026-12-12)

### Added

* DeskVNC Support now comes inside DeskVNC. Every DeskVNC package carries the
  matching DeskVNC Support (beside the app on Windows, inside the app on
  macOS, in the package's lib folder on Linux), so nobody has to find,
  download and update it on their own. When DeskVNC starts, the first time
  after its installer too, it brings every DeskVNC Support already on the
  computer up to that version: the person's own copies directly, and the
  copy that runs now is replaced by the updated one, so there is still only
  one. Nothing is downloaded: the newer program is the one inside DeskVNC,
  and no copy is ever taken back to an older version.
* Windows: the DeskVNC Support service updates itself when DeskVNC asks, with
  no UAC prompt. It copies the new program next to itself under Program
  Files, checks there that Windows trusts its signature, that the same
  publisher signed it and the service, and that it is newer, then puts it in
  place and restarts. An unsigned build, or a service from before this, is
  updated with one administrator prompt instead, from Get help's Update it
  button.
* Linux: installing or updating the DeskVNC deb or rpm also updates the sign in
  screen service's copy of DeskVNC Support, since the package installs as
  root anyway.
* Get help and DeskVNC Support's Permissions page say "DeskVNC Support X,
  updated with DeskVNC", or what is left with a button to finish it. With no
  DeskVNC Support installed, Get help uses the copy DeskVNC carries for
  everything Support does, and offers the one click Set up for the service.

### Changed

* The release notes no longer ask DeskVNC users to download DeskVNC Support
  separately. It is still attached on its own for computers that only need
  to receive help.
* macOS: the login window copy and, on Linux from the AppImage, the sign in
  screen service still need an administrator password once per update,
  asked for by Get help's Update it button. Those copies are owned by root.
* Windows: a helper allowed every window now reaches every window on that
  computer, as the person there does. With DeskVNC Support's service set up,
  all of the helper's clicks and keys go through the service's copy that
  runs as the system account, on whichever desktop has the input: windows
  opened with Run as administrator, UAC prompts (Yes and No both), the lock
  screen, and Windows' own error messages shown by csrss.exe, such as
  "Application Error ... Click OK", which used to swallow a click without a
  word. Input no longer depends on which window Windows says is in front, a
  check that could change between the look and the click. Without the
  service, or with the permission unticked, input is typed as before and
  the helper is told plainly what it cannot reach.
* The permission is now called "Control every window, including ones that
  run as administrator" and stays on by default. Permissions shows one row
  saying whether helpers can use all of them, in DeskVNC Support and in
  DeskVNC's Get help.
* Ctrl+Alt+Del from a helper now works on Windows: the service's copy sends
  it with SendSAS, and setting up the service allows services to do so.
* DeskVNC's viewer, when its Get help hosts a session itself, can use the
  same path when both programs carry the same publisher's signature.

## [0.37.3] (2026-12-12)

### Fixed

* Windows: updating DeskVNC Support with Set up failed with "Windows did
  not allow it, or it was cancelled", and left the service stopped, when the
  person's own app was running from the installed copy, because that file
  was locked. Setup now moves the running copy aside, puts the new one in
  its place, starts the service again and has the new app take over from
  the old one. Copies moved aside are deleted by the next setup.

## [0.37.2] (2026-12-12)

### Added

* Scrollbars in the session view (issue #139). When the remote desktop is
  bigger than the window, at 1:1, zoomed in, or a row of monitors served as
  one wide picture, a horizontal and a vertical bar appear along the edges.
  Drag the thumb, click the track to move a window's width, or turn the wheel
  over a bar. Ctrl+Shift+wheel (Cmd+Shift on a Mac) scrolls the view from
  anywhere over the desktop; the plain wheel still scrolls the remote. They
  sit over the picture, so the canvas never changes size because of them,
  and they never take the keyboard. Turn them off under Scaling on the
  toolbar, View in the menu bar, or Preferences, Session.
* Fit height, a new scaling mode: the desktop's height fills the window and
  the rest runs off to the side, starting from the left edge. A computer
  whose desktop is wider than 2.5 to 1 (two or more monitors side by side)
  and that has never had a scaling mode chosen now starts in it instead of
  Aspect fit, which shrank three 1080p monitors to a strip a third of the
  window high. Ordinary screens keep Aspect fit.
* The Displays menu now offers each monitor of an even row or column when
  the server does not describe its layout, as TightVNC does not: a
  5760x1080 desktop gets Display 1, 2 and 3 at 1920x1080 each, and the
  toolbar button shows which one is up, such as 2/3. The split is only made
  when every share is a whole number of pixels in a common monitor shape
  (16:9, 16:10, 4:3, 5:4 or 21:9). A server that sends its screen list
  through ExtendedDesktopSize still has its own layout used as before.

## [0.37.1] (2026-12-12)

### Fixed

* "Start DeskVNC Support when I sign in" now starts the installed copy, the
  one the service runs under Program Files, else the person's own installed
  copy, and only then the copy that ticked the box. Before, it kept whatever
  copy was running at the time, so a computer could go on starting an old
  0.36 download from the Downloads folder after the service had installed
  0.37. An entry that names another copy, or one that is gone, is pointed at
  the right one when the app starts and when the service is set up or
  updated. The same applies to the macOS launch agent (Applications first)
  and the Linux autostart file (the copy `--install` made). If that ever
  fails, the settings say what the entry starts and offer Fix it.
* Only one DeskVNC Support runs per person. A newer version, or at the same
  version the installed copy, asks the running one to quit and takes over,
  ending it after six seconds if it does not go; any other copy brings the
  running one forward and exits. A copy from before this change is found by
  its program name and ended the same way. The service, the copy at the sign
  in screen, the SYSTEM copy that shows the secure desktop and one shot
  steps such as setup are never counted.
* While DeskVNC Support runs, DeskVNC's own Get help no longer answers
  unattended connections for the same computer ID. Support, which the
  service backs at the sign in screen and the lock screen, is the one that
  answers; Get help says so and still shows and changes the same settings.
  DeskVNC's own sign in entry is pointed at the running copy too.
* DeskVNC Support refuses an option it does not know, with a message and
  exit code 2, instead of opening as the app. DeskVNC's Get help no longer
  runs a copy of Support to ask about it unless that copy says, in its
  file, that it knows the question: each program now carries its version
  for that, and on Windows a version resource as well. An installed copy
  from before this is shown as "Update DeskVNC Support" with a link to get
  the new one.
* A helper typing into a window that runs as administrator, or into a UAC
  prompt, on a computer whose DeskVNC Support service is out of date or
  not set up, now reads what the person there can do about it rather than
  a system error. Support on that computer says when its service runs an
  older version and offers to update it.
* Windows: the Firewall row said Missing even when the rules were in place,
  because the check read the rule without the line that names the program.

### Changed

* DeskVNC Support has a Permissions page beside Settings, reached from the
  top bar and from the home screen. It shows at a glance whether unattended
  access is on, with its switch when it is off; what is set up on this
  computer with "Set up everything that is missing" on top; what the
  computer allows; each paired helper with a line saying what they may do
  and an Edit button that opens their list; and what the password allows.
  The Unattended access card under Settings keeps the switch, the ID and
  starting at sign in, and links to the page.
* DeskVNC's Get help has the same Permissions section: the full list for
  the computer, for each paired helper and for the password, where it had
  only two boxes per helper, plus the setup rows and the one Set up button,
  which run through the installed DeskVNC Support (`--status-json`,
  `--set-up`) so the rules are the same. Without Support installed it says
  what that would add and links to it. "Open DeskVNC Support" opens Support
  on its Permissions page (`--permissions`).
* Get help now does everything DeskVNC Support does for the person being
  helped: the approval asks whether the helper may see what they copy, and
  the sharing panel can turn that on or off; "Let the helper hear this
  computer's sound" and "The helper hears the sound this computer plays";
  Share again where the desktop's remembered permission left the clipboard
  out; the banner for a helper still connected from the sign in screen,
  with End their session, and the commands helpers ran as the system
  account; the offers to set up, or update, the copy at the sign in screen;
  and the notice to choose what the password allows. Helpers paired with
  the password at the sign in screen are saved by Get help too when
  Support is not running. The files and rules for the sign in screen copy
  now live in one shared place (`boundary_provision::handover`).

## [0.37.0] (2026-12-11)

### Added

* Sound in Boundary support sessions. What the shared computer plays comes
  to the helper as Opus, 10 ms a packet, on QUIC datagrams, so a lost packet
  is concealed and never holds up the screen. Every session starts muted,
  and while muted the shared computer captures and sends nothing. The
  session toolbar has a speaker button to unmute and mute, and Preferences,
  Session has "Play sound from support sessions" to start unmuted, off by
  default. Windows computers send what they play through WASAPI loopback of
  the default output, following it when it changes; Macs on macOS 13 and
  later send it through ScreenCaptureKit, leaving out DeskVNC Support's own
  sounds. Sound plays on Windows and macOS helpers; Linux helpers do not
  play it yet.
* The person at the shared computer sees "The helper hears the sound this
  computer plays" while sound goes out, and can untick "Let the helper hear
  this computer's sound" in the sharing panel, or press Stop sound beside an
  unattended helper, to stop it for the rest of the session.
* The helper holds 20 to 80 ms of sound, more only while packets arrive
  late, and lines it up with the video, which now carries the time each
  screen was taken. Video leaves room for sound in its bit rate while sound
  plays. Older helpers and older support apps are unaffected: sound is
  offered only in the grant and asked for only by a helper that reads it.
* Boundary keeps a Windows session through UAC prompts, the lock screen and
  the Ctrl+Alt+Del screen while someone is signed in. Before, the first UAC
  prompt ended the session within half a second. Now the service's SYSTEM
  copy shows the secure desktop to a helper who is allowed to see it and
  types there for them, the helper is told when the secure desktop has the
  input, and the last picture stays up while the new desktop is drawn,
  rather than a black one. A helper who is not allowed keeps the last
  picture of the person's desktop and is told why their input goes nowhere.
* DeskVNC Support: one screen for unattended access that lists everything a
  helper may do, each with a checkbox, a plain description and Select all:
  control, the lock screen, sign in screen and UAC prompts, windows that run
  as administrator, helper tools, the clipboard and sound, plus starting
  before anyone signs in and the firewall. Confirming sets up everything
  that needs an administrator in one step, so Windows asks once, and the
  screen keeps showing what is allowed and what is missing, with a button
  that fixes it. On macOS it shows Screen Recording and Accessibility and
  opens the right pane of System Settings.
* The unattended password has its own list. Everything is ticked but helper
  tools until the person chooses, and a helper who connects with the
  password is paired with exactly that list, so it comes back without the
  password and shows under Paired helpers, where each permission can be
  changed. Computers set up before keep the old rule (viewing and control)
  until the person opens the new list; a one time notice offers it.
* Running a helper's commands as the system account at the sign in screen
  and while locked (Windows) is a permission, off by default, never part of
  Select all, asked a second time, and granted only by an administrator, in
  a file the person's own programs cannot change. Every command run that way
  is logged and shown on the sharing screen.
* Windows, macOS and Linux: the elevated setup lets DeskVNC Support through
  the firewall (Windows Firewall rules for the program, the macOS
  application firewall, ufw or firewalld where one is on), so no firewall
  prompt blocks direct connections.
* File transfer for VNC and RDP hosts over SSH (#135). The host editor has an
  "SSH login for file transfer" section under Advanced: a user name, an SSH
  port, and a password, a key file, the SSH agent or a saved credential. The
  password or key passphrase goes into the keychain or the encrypted file like
  every other host secret, and is kept apart from the desktop's own password.
  Saved credential is the first choice, with "New saved credential…" right
  there, and the SSH port can be set for it too. A password or passphrase
  typed in the section can be kept as a named saved credential instead
  ("Save as a saved credential", named `user@address` unless you change it),
  so the next host can pick it rather than having it typed again. Switching
  a new host from SSH to VNC or RDP keeps the SSH login you typed as that
  host's file transfer login instead of dropping it.
* When nothing saved signs in, the Files panel asks for the SSH user name and
  password instead of stopping at "no ssh agent is available". Ticking "Save
  as a saved credential named" keeps the login, once it works, as a saved
  credential (named `user@host` unless you change it) that the host's file
  transfer then uses and any other host can pick. A host whose file transfer
  uses a credential kept in a password manager keeps that link.
* A host that connects through an SSH tunnel whose server is another machine
  gets its files through that same server, so a computer behind NAT that is
  only reachable through the tunnel has file transfer too.
* Forget saved password. The host editor has it under the password box for a
  saved host that has one, on VNC, Remote Desktop, SSH and Boundary hosts,
  and the library's right click menu has the same item. Before, the only way
  to remove a saved password was to delete the host. Both ask first and say
  what goes: the host's own passwords (VNC, Remote Desktop and its gateway,
  SSH, file transfer, Boundary unattended) and any key passphrase. The user
  names and the domain stay saved, so the next connection asks for the
  password only. The
  key icon goes out at once. If the store cannot do it (a locked encrypted
  file, say) the editor and the library say so instead of pretending it
  worked.
* A host that signs in with a saved credential is never changed by this: the
  credential lives on its own and other hosts may use it. Such a host offers
  Stop using the saved credential instead, in the editor and in the right
  click menu, and the credential stays saved.

### Changed

* Full screen on the desktop app now shows only the remote desktop (#104).
  With a session in front, the tab strip, the agent status bar at the bottom
  and the pane header of a lone session step aside, on macOS, Windows and
  Linux. The floating toolbar stays, with the way back out and a new Show tabs
  button; moving the pointer to the top edge also brings the tabs back for a
  moment, drawn over the desktop so the remote is not resized. Preferences,
  Session, "In full screen, show tabs and status bar" keeps the old layout.
* A network scan now says what it sends before it starts, and asks (#134). The
  first Scan network, Find computers on my network, Scan this network or
  onboarding scan opens a short notice: the scan connects to every address on
  ports 5900, 3389 and 5940, network monitoring tools report that as a port
  scan, so check with whoever runs the network first. Cancel sends nothing.
  Scan with "Don't ask again" ticked stops the notice; Preferences, Network,
  "Ask before scanning the network" brings it back. DeskVNC still never scans
  on its own. The README has a section on exactly what a scan sends.
* Boundary on Windows captures the screen on a thread of its own, so typing
  and clicks no longer wait behind a capture, and shrinks only the part of a
  large screen that changed, on the GPU. On a Windows laptop with a GT 750M,
  typing to picture fell from about 90 ms to about 70 ms in the middle.
  `BOUNDARY_CAPTURE_THREAD=0` keeps the old single thread, for comparison.
* Boundary video can cover only the part of the screen that moves, and can
  be sent at half size and stretched back by the helper when the encoder or
  the link cannot keep up with the whole screen. Helpers that do not ask for
  it ("h264-area") get whole screen video as before. `BOUNDARY_VIDEO_AREA=0`
  and `BOUNDARY_VIDEO_SCALE=1` turn each off, for comparison.
* The host ends a Boundary session whose helper has stopped acknowledging
  screens, rather than holding it open, and times each acknowledgement when
  it arrives, which on a still screen it had read hundreds of milliseconds
  late.
* The host logs which video encoder a session uses, and why Media Foundation
  was not used where it was not. Media Foundation encoders that take pictures
  only on the GPU now get a D3D11 device and NV12 textures, and an encoder
  that refuses the colour description or the input type it was given gets
  its own.
* Windows: the service starts the app in the tray the moment somebody signs
  in, instead of waiting up to two minutes for the Run key, and starts it as
  administrator, with no prompt, when helpers may control windows that run
  as administrator.
* The copy at the sign in screen no longer steps aside the moment somebody
  signs in or unlocks on Windows. It keeps answering as the same ID, and
  keeps a helper's session on the same connection, until the app in the
  tray has started and nobody is connected to it.
* Unattended access answers on the local network at once at startup rather
  than after waiting up to 12 seconds for the relay, nudges the relay every
  3 seconds for the first minute when the network is not up yet, and listens
  again within 3 seconds in the first minutes after a failure.
* The Windows service follows sign ins, sign outs, locks and unlocks as they
  happen (session change notifications) instead of once a second.

### Fixed

* A UAC prompt reached a Boundary helper only when the app in the tray ran
  as administrator. Without administrator rights the app could not open the
  service's SYSTEM copy to check it, took it for an impostor, held the last
  picture and refused every key. It now checks the pipe instead: served from
  this session and owned by the system account, which only the SYSTEM copy
  can make it.
* A still Boundary screen kept sending video. With Task Manager open on an
  idle Windows desktop the host sent a picture and dozens of settle tiles
  every two seconds, and the helper saw the screen flicker. Only cells whose
  pixels changed now count as changed, on Windows and on X11, and DeskVNC
  Support's own window draws only when what it shows changes, not on a
  timer.
* A Boundary host that was short of CPU for a moment could end a session
  with "Helper stopped responding" while the helper was fine. It now counts
  only the time it was awake to hear the helper.
* "Allow the helper's tools" ticked on DeskVNC Support's sharing screen after
  the helper was paired changed that session only, so after a restart the
  helper's agent was told the tools had been taken back. The tick (and the
  clipboard one) is now kept in the paired helper's entry. A helper whose
  tools are allowed but who connected at the sign in screen, where tools
  would run as the system account, is handed to the app in the tray once the
  person signs in, so its tools work without anyone allowing them again.
* A window that runs as administrator in front on Windows swallowed every
  click and key from a helper without a word. The helper is now told why and
  how the person there can allow it, in DeskVNC and DeskVNC Support, and an
  agent gets `INPUT_BLOCKED` with that reason instead of its input vanishing.
  Where the helper may, input goes past that window through the service's
  SYSTEM copy.
* The Files panel says plainly when it cannot reach SSH on the computer (or
  when the tunnel's server cannot), and what to check, in place of a bare
  connection error.
* Turning off "Discover computers automatically (mDNS/Bonjour)" in
  Preferences now stops the Bonjour listening. Before, the switch was saved
  but nothing read it.

### Security

* p521 0.14.1 and ecdsa 0.17.1, for RUSTSEC-2026-0662. serde and
  pin-project-lite move off versions that were yanked.

## [0.36.16] (2026-12-09)

### Fixed

* RDP "Server identity has CHANGED" that would not go away (#111). Deleting a
  host left the server keys trusted for its address behind, so a host added
  again at the same address, or the same `.rdp` imported again, met the old
  key on its first connection. Deleting the last saved host at an address and
  port now forgets those keys too, and the next connection asks as a first
  visit. Forget saved key also finds keys stored under another spelling of
  the address.
* The changed identity dialog shows the key you trusted before next to the
  one the server presents now, both in the same colon form. Trust new
  identity is enabled by ticking "I know why this server's identity changed",
  with a line under the button saying so, in place of a phrase that had to be
  typed exactly. Cancel is still the default.
* Trusted keys are stored in the colon form shown on screen. Keys stored by
  older builds in other forms still match as before.

## [0.36.15] (2026-12-08)

### Added

* Password managers, Bitwarden first. Nothing changes unless you add one:
  passwords you type into DeskVNC are still kept in the system keychain, or
  in the encrypted file where there is none, and with no password manager
  added DeskVNC runs nothing to do with them.
* Preferences, Security, Password managers: Add Bitwarden. DeskVNC suggests
  where the `bw` program is, you confirm the path in a system dialog, and
  from then on it only ever runs that program. The list of added managers is
  kept with your saved passwords, not in the settings database.
* A saved credential can then be kept in Bitwarden instead of DeskVNC. Choose
  Stored in: Bitwarden when you add or edit one and pick the item; DeskVNC
  keeps only which item it is and reads the user name and password from
  Bitwarden each time you connect. It works for VNC, RDP and SSH hosts that
  sign in with a password, and for the Files panel of such an SSH host.
  `bw` has to be installed and signed in once with `bw login`.
* When you add a saved credential from a host's editor, logins whose address
  matches the host are listed before you type, and picking one for a host
  with no address fills the address (and the port, when the item's link is
  for this protocol or names none).
* On a host whose saved credential is kept in Bitwarden, ticking Remember
  after a failed sign in saves what you typed for that host, but the next
  connect still uses the Bitwarden item until you pick another credential.
* A Bitwarden login only goes to the computers its own URIs name, on the port
  they name. Used for any other address or port, DeskVNC asks first in a
  system dialog ("Use the Bitwarden login "..." for host:port?", with Use it
  and Don't use) and remembers Use it. Preferences lists what you approved
  and lets you take it back.
* When an RDP server redirects a session that signed in with a Bitwarden
  login, the login only follows it to the same host, to a host the item's
  URIs name, or to one you approved for it. Anywhere else the session stops
  and says where the server tried to send it; connect there directly to
  approve it.
* Connecting while Bitwarden is locked opens a small unlock window over the
  one you are using. The master password goes to `bw` and is not saved.
  Bitwarden locks again after 15 minutes unused, when the computer sleeps
  and when DeskVNC quits. Change on its row in Preferences changes the idle
  time or where `bw` is, after a system dialog that shows both values. The
  unlock window has no menu bar.
* A saved credential whose password manager was removed says so, and asks
  you to choose again or keep the login in DeskVNC.

### Security

* Hardening: a saved host's password, RD Gateway password, SSH key
  passphrase and SSH tunnel are now used only when the address and port
  being dialled are that host's own. A host edited while one of its sessions
  is open is refused on Reconnect, with a message asking to open it again
  from the library. The Files panel, the terminal and the WSL Detect button
  check the address the same way and sign in without the stored secret when
  it differs.
* An agent never sees an unlock window or an approval dialog and cannot
  approve a login for a host. Its connect fails instead, and `hosts.list`
  only reports a Bitwarden credential as stored while Bitwarden is unlocked.
* A connect whose Bitwarden item cannot be read fails and says why. It never
  falls back to a password DeskVNC keeps or to a prompt.

### Fixed

* An RDP host whose Windows account has no password can now connect: tick "This account has no password" in the host editor or at the sign in prompt, and if Windows refuses it by policy the message names the setting to change (#124).
* Escape closes only the dialog on top. With the master password dialog open
  over the host editor, Preferences, a session or its file panel or terminal,
  one Escape used to close both.

### Known limitations

* The toolbar terminal, an SSH tunnel's own login, the WSL list and the phone
  app do not read password managers; they ask.
* An SSH key credential is kept in DeskVNC only.
* A credential kept in Bitwarden cannot be copied onto its hosts when you
  delete it; its hosts ask instead. Nothing in Bitwarden is changed.
* The add, remove and approval dialogs are in English for now.
* Bitwarden's master password reprompt on an item is not honoured.

## [0.36.14] (2026-12-05)

### Changed

* Agents now see a "connection" where they used to see a "limb": one open,
  live link from DeskVNCViewer to a machine. A saved machine is still a host.
  The tool is `dvv_connections` and every tool takes `connectionId`. In a
  shell the command is `dvv connections`. Tool descriptions, messages, hints
  and the server's instructions say connection too.
* The old names keep working for a couple of releases so scripts do not
  break. `dvv_limbs` still answers but is no longer in the tool list, and
  `dvv limbs` still runs. `limbId` is still accepted; a call that gives
  `connectionId` and `limbId` naming different connections is refused.
  Results carry `connectionId` (and `connection_id` in observations and
  cards) beside the old `limbId` and `limb_id`, with the same value.
  `dvv_limbs` still returns its list under `limbs`, and `dvv_open` still
  returns its card under `limb`.
* The error codes `LIMB_GONE` and `TOO_MANY_LIMBS` keep their names, since
  clients match on them. Only their messages changed. The socket protocol
  between `dvv` and the app is unchanged, so an older `dvv` and a newer app
  (or the reverse) still work together.

## [0.36.13] (2026-12-05)

### Added

* Groups and tags can now be renamed and deleted (#115). Each group in the
  sidebar has a "…" button (shown on hover and on keyboard focus) and a right
  click menu with "Rename group…" and "Delete group…". Tags get the same from
  a right click, or from the pencil beside the Tags heading, which turns a
  click on a tag into "edit this tag" until you press it again. A tag's
  colour can be changed in the same dialog.
* Renaming a group onto the name of a group next to it, or a tag onto the
  name of another tag, asks first and then merges the two. The hosts move
  across and the old one goes away.
* An empty group or an unused tag is deleted after a plain confirm. A group
  that still holds hosts asks where they go, another group or no group, and
  never deletes a host. A tag in use says how many hosts it comes off before
  it is deleted. Subgroups are kept too: they follow the hosts into the
  group picked, or move up one level when the hosts go to no group.
* Every rename, merge and delete ends in a toast with Undo.
* Context menus can now be used from the keyboard: the first item takes the
  focus, the arrow keys move, Enter picks and Escape closes.
* Phone app: full screen during a session. Android's status bar and
  navigation bar hide while the computer's screen shows, so the picture gets
  the whole display. Settings and the session's Touch and screen sheet offer
  Always, Sideways (the default) and Never. A swipe in from an edge brings
  the bars back for a moment, and the navigation bar shows while the phone
  keyboard is up so Back stays one tap away. A camera cutout is kept clear
  rather than drawn under.
* Phone app: the extra keys bar can be turned off. Extra keys in Settings and
  in the Touch and screen sheet picks With keyboard (as before), Always or
  Never. With Never, a keyboard that has its own Ctrl, Esc, Tab and arrows
  gets the whole height, and Keys in the toolbar still brings the bar up
  when it is wanted.

### Changed

* Phone app: the toolbar pill with the computer's name shrinks to a small
  tab at the top edge a few seconds after the toolbar was last used, and the
  connection badge goes with it while the connection is good. A tap on the
  tab opens the toolbar. With the keyboard up sideways the tab now stays,
  where the pill used to vanish until the keyboard closed.

### Fixed

* Phone app: on Computers, Help someone and Settings, a page scrolled up
  no longer slides under the clock and signal icons. The space for the
  status bar used to scroll away with the page; it now stays put in the
  page's own colour.
* Connecting to a Windows server farm (an RD Connection Broker that hands
  you on to a session host, often behind one forwarded port) stopped on the
  first try with "server identity changed". The broker's certificate, trusted
  a second earlier, was compared against the session host's. After a
  redirection the target's certificate is now judged on its own: if it is the
  same key it is accepted, otherwise you are asked about it like any new
  computer. Trusting it lasts for that session and no longer overwrites the
  saved certificate of the address you dialled. Refs #111.
* A Remote Desktop server whose certificate really did change ended in a
  dialog with only a Close button. It now opens the changed identity prompt,
  where you can check the new fingerprint and trust it by typing the
  confirmation phrase, or cancel.
* The "server identity changed" message printed the saved fingerprint as bare
  hex and the new one with colons, so the two looked like different kinds of
  value. Both are now shown with colons. Comparison was never affected.

## [0.36.12] (2026-12-02)

### Fixed

* A Boundary tab offered only the close commands when right clicked, so a
  computer opened by machine ID could not be kept, and a saved Boundary
  computer could not be renamed from its tab. A tab opened by machine ID now
  offers "Add to saved hosts", and a tab of a saved Boundary host offers
  "Edit saved host". A session reached through an invitation still offers
  neither: it names no computer to come back to.
* Every Boundary tab read "Boundary support", however the computer was
  reached. A saved host's tab now keeps the name it was saved under. DeskVNC
  Support now tells the helper its computer's name when it lets them in, so
  an unsaved computer's tab, an invitation's included, is called by that
  name. A computer with an older DeskVNC Support opened by machine ID is
  called "Boundary" and the start of its ID.

### Added

* The route a Boundary session takes is shown in the session toolbar, beside
  the latency: LAN, VPN or Internet for a direct connection, or Relay when it
  goes through an iroh relay. Hovering it, or opening the connection status,
  gives the whole route with the address the other computer answers at, such
  as "Direct over the LAN, 192.168.1.20:5940". VPN means the shared range
  mesh VPNs use (100.64.0.0/10); Internet means iroh punched a direct path
  across the internet.
* Phone app: a choice of pointer in trackpad mode. Settings, under
  Touching the remote screen, and the touch sheet in a session (tap the
  computer's name, then Trackpad) offer Ring, the soft circle the app always
  drew and still the default, Dot, None and Bold. None leaves just the
  pointer with nothing round it. A pick in the session shows at once.
* Phone app: a Screen fit setting, for how the computer's screen sits on the
  phone. Fit shows the whole screen in its own shape and stays the default,
  as before. Fill width makes it as wide as the phone and leaves the rest a
  drag away, which helps with a wide desktop on a phone held sideways.
  Stretch fills the phone and gives up the desktop's shape. Original shows
  one computer pixel per phone pixel, the sharpest it gets, and pans. It is
  in Settings next to Pointer, and in a session in the sheet the toolbar's
  Trackpad or Touch button opens (now called Touch and screen), where a pick
  applies at once. Pinch zoom works from all four, and a tap lands on the
  pixel under your finger in each. While the phone keyboard is up a
  stretched picture keeps its real shape, since the short space above the
  keyboard would squash it flat, and it stretches again once the keyboard
  closes.

### Fixed

* Phone app: the computer's screen could show stretched tall for a moment,
  or longer on a busy phone, when the keyboard closed. The picture's canvas
  took its size on screen from the page's layout, which grows the instant
  the keyboard goes, while its pixels kept the old, shorter size until the
  next resize callback came round and the next frame was drawn. In between,
  the browser scaled the old picture to the new box, more down than across.
  Turning the phone did the same the other way. The canvas now has no size
  of its own in the style sheet: its size on screen and its pixels are set
  together from one measure, and the picture is drawn at the new size in
  the same step. That still left about half a second of stretch on Android,
  which keeps showing a canvas's last frame scaled to its new size until
  the GPU has a new one. So the canvas is now as tall as the phone's screen
  and the space above the keyboard just clips it. Opening or closing the
  keyboard no longer resizes it at all; only turning the phone does.

* Phone app on Android: the keyboard kept coming back after you closed it.
  Once it had been opened, closing it with Back or the keyboard's own hide
  key left the hidden typing field focused, and Android's WebView shows the
  keyboard again after any tap the page handles itself and after any mouse
  click while a text field has focus. So every tap, drag or click on the
  computer's screen popped it up again. The app now notices the keyboard
  going away, takes that as you closing it, and lets go of the field. It
  only opens from the keyboard button, the toolbar or a three finger tap.
  Turning the phone with the keyboard up still keeps it up.

## [0.36.11] (2026-12-01)

### Added

* Update checks (#102). Preferences has an Updates tab, and the app menu
  (Help on Windows and Linux) has Check for Updates. The tab shows the
  installed version and the newest stable release, and a button opens that
  release's page on GitHub, where you download it the way you installed it.
  Drafts and prereleases are skipped, and versions are compared by semver.
  "Automatically check for updates" is on by default and asks the GitHub
  Releases API once a day, with an ETag so a repeat check is nearly free; it
  sends nothing but the request itself, and switching it off stops all of
  it. A new release gets one notification, plus a notice in the window, and
  clicking either opens the release page. Being offline or GitHub's rate
  limit are shown quietly in the tab and never as a dialog. The app does not
  download or install anything itself.
* Phone app: the SSH tunnel's private key can be picked from a file (#104).
  Choose file next to Paste opens the system picker on Android and iOS and
  reads the key into the same field a pasted key goes to, so it is kept in
  the Keystore or Keychain the same way. A file that is empty, larger than
  any key (32 KB) or not text is turned away before it is read in. The key
  is then checked the way a connect will load it: the field says when it
  needs its passphrase, when the passphrase given does not open it, and when
  the file is the public half or not a key this app reads (OpenSSH, PEM and
  PuTTY .ppk are).

### Fixed

* Phone app: in touch mode, resting a finger on a scrollbar thumb or a
  window title for half a second and then pulling it now drags with the
  left button. It used to right click and ignore the rest of the touch.
  A long press without a move still right clicks, now when the finger
  lifts, the way RealVNC's touch panel and AVNC confirm a long press.
* Phone app: in trackpad mode the press that starts a tap and drag may
  come up to 300 ms after the tap (Android's own double tap time, up from
  260 ms), so a slightly slow "tap, then press and drag" no longer clicks
  and moves the pointer instead. Slow finger moves now move the pointer
  slower than the finger, and the part of a step below one desktop pixel is
  carried over, so the pointer can stop on a scrollbar a few pixels wide
  with the whole desktop showing, and a slow move while zoomed in moves it
  at all.
* Phone app: an RDP server key approved at the "First time connecting"
  prompt is now kept for the rest of the session. An automatic reconnect
  used to dial with the keys the session started with, met the same key as
  unknown and asked about it again.
* Phone app: the touch tips card shows once per touch mode. It was only
  remembered when "Got it" was pressed, so a card closed with Back, or one
  that was open when the connection dropped, came back on every reconnect.
* VNC: a password typed into a prompt that stayed open until the server
  gave up on the connection (about two minutes against TigerVNC) is now
  sent on a fresh connection. The app used to reconnect, ask for the
  password again and drop what had been typed.
* Phone app: closing the phone keyboard no longer leaves a white panel
  over the bottom of the session for a moment. The page and the Android
  WebView behind it now take the session's black while the session is on
  screen, so the strip the keyboard leaves is black until the page catches
  up.

* Phone app: Ctrl, Alt and the system key from a soft keyboard that has its
  own modifier keys, such as LeanType or HeliBoard, now reach the computer
  (#104). Such a keyboard keeps Ctrl to itself and sends the next key with
  Ctrl only as a flag, so Ctrl+C went out as a plain C, or not at all when
  Android could not name the key under Ctrl. The flag's modifier is now
  pressed around the key, unless a Bluetooth or USB keyboard already pressed
  it on its own keydown, Shift is held around Tab, the arrows and combos
  (Shift+Tab, Shift+arrow, Ctrl+Shift+T), and Ctrl+Enter and Ctrl+Backspace
  go to the computer as combos. Typing with Gboard is unchanged.
* Phone app: a Mac could show only a black screen (#104). The phone always
  asked a Mac for a separate session, so a Mac at its login window, or one
  someone else was using, opened an empty virtual display instead of its
  screen. The phone now asks which session to take, as the desktop app does:
  share the screen of the person at the Mac (they are asked to accept, and
  the phone says it is waiting for them) or log in separately. With nobody
  logged in at the Mac there is nobody to ask, so the phone and the desktop
  both take the Mac's own screen and show its login window, whatever the
  host is set to. A separate session now tells the Mac the size of the
  display it should have, as Apple's own viewer does.
* A Mac reached with the classic VNC password or the older type 30 login is
  no longer sent the one pixel request DeskVNC uses to time the link, or a
  second encoding list when the quality changes. A Mac keeps only the last
  update request it was sent, so that one pixel request could take the
  place of the request for the whole picture, and the screen stayed black
  or froze. It went out a second after connecting whenever the first
  picture had not arrived yet, which a phone on Wi-Fi meets more often than
  a desktop next to the Mac.
* Phone app: it fell behind a busy VNC desktop (issue #104). Every update
  went to the app's screen as its own message, with its JPEG tiles turned
  into raw pixels first, and Android takes each message through a fetch of
  its own. Against a TigerVNC desktop on an Android emulator a terminal
  scrolling full screen made 30 to 40 MB of pixels a second, one message
  could take 430 ms to arrive, and whatever the screen had not taken yet
  waited in a queue. On a phone slower than the computer that queue only
  grew, so the picture showed the computer as it had been seconds before.
  Now at most two messages are on the way. Updates that arrive in between
  are merged into the next one, and a tile that a later tile paints over is
  dropped before it is decoded or copied, so a slow phone shows fewer,
  newer pictures instead of every old one in turn.
* Phone app: the SSH key passphrase is checked while it is typed. It was
  only checked when the field lost focus, and Android's back key hides the
  keyboard without that, so "protected by a passphrase" could stay on
  screen after the right one was typed.

## [0.36.10] (2026-11-29)

### Added

* The desktop app can be shown in Simplified Chinese (#97). Preferences ▸
  General has a Language setting. It starts on Follow System, which picks
  Chinese on a computer set to Simplified Chinese and English everywhere
  else; anything not translated yet appears in English. The library window,
  its tabs and quick connect, the host editor, Preferences, the password,
  certificate and host key prompts, and the native menus and tray menu are
  translated, and so is the choice a Mac offers when someone is using it.
  The session toolbar and the other windows are still English
  for now. SSH, VNC, RDP, SFTP and addresses such as `ssh://` are left as
  they are. The text lives in one catalog file per language under
  `ui/src/i18n/locales/`, keyed by the English, so another language is one
  more file. Chinese characters use PingFang SC on macOS, Microsoft YaHei on
  Windows and Noto Sans CJK SC (or Source Han Sans, or WenQuanYi) on Linux.
* Connecting to a Mac that someone else is logged in to now offers the same
  choice as Apple's Screen Sharing: ask that person for permission to share
  their screen, or log in to a separate session of your own. While the Mac
  waits for them to accept, the window says so and offers to cancel the
  request, and the connect timeout does not cut the wait short. If they
  decline, or the request times out, the window says that too and does not
  keep dialling them. Each computer in the library can remember the answer,
  under Advanced, "When someone is using the Mac" (issue #95).
* A Mac whose screen changes hands during a shared session (a login, a lock,
  a user switch) is asked for the whole picture again, so the view does not
  freeze.
* Saved credentials (#98). Save a user name and password, or an SSH key file
  with its passphrase, once under a name, and pick it in the host editor's
  new Credential list for as many hosts as use it. A host points at the saved
  credential rather than holding a copy, so changing the password in one
  place changes it for every host on their next connect. Only credentials
  that work for the host's protocol are offered: a password for VNC, Remote
  Desktop and SSH, a key for SSH. "Enter for this host only" keeps the old
  per host user name and password. Saved credentials are listed under
  Preferences, Security, where they can be added, edited and deleted, and
  "New saved credential" in the host editor makes one without leaving it.
  Passwords and passphrases are kept in the system keychain (or the encrypted
  file where there is none), like a host's own. Deleting one names every host
  that uses it and offers to keep a copy on each of them, or to let them ask
  for a password on the next connect. Existing hosts keep their own
  credentials and are not changed by the upgrade.

### Changed

* The phone app keeps taking a separate session on such a Mac, as before,
  until it has a way to show the choice.

### Fixed

* On the phone, opening the keyboard in a session could leave the screen
  black, with nothing to show where or what you were typing. The picture
  kept its zoom relative to the space left above the keyboard, so it shrank
  with that space: held sideways only a sliver a few pixels tall was left,
  and upright a zoomed in view could slide the field you were typing in off
  the screen. Now the picture keeps its size, fills at least the width, and
  keeps the pointer (where you last tapped) in view. Held sideways the key
  bar drops its tabs, the picture runs up under the status bar and the
  toolbar pill steps aside while the keyboard is up. Closing the keyboard
  brings back the view you had. Turning the phone with the keyboard up no
  longer makes the app think it closed.
* Held sideways with the keyboard up, the add computer steps had their
  header and Continue button fill the space left, so the field you were
  typing in could not be seen. The steps now scroll as one piece then, and
  the field scrolls into view.
* Turning the phone with the sign in sheet open and the keyboard up left the
  password field under the keyboard. It now scrolls back into view.

## [0.36.9] (2026-11-28)

### Added

* The phone app can reach a VNC or RDP computer through an SSH tunnel, as the
  desktop app has done per host for a long time (#91). Edit the computer,
  open More options and switch on "Connect through SSH": the SSH computer
  (empty means the computer itself), its port and user name, and a password
  or a pasted private key with its passphrase. The password or key is kept in
  the iOS Keychain or the Android Keystore, apart from the computer's own
  sign in. The first connect shows the SSH computer's key fingerprint to
  confirm, and a key that changes later stops the connect. The computer's
  address is reached from the SSH computer, so `localhost` means that
  machine, which is how a VNC server listening only on its own loopback is
  reached.

### Fixed

* Quick connect on the phone to `address:3389` said "Nothing answered" for an
  RDP computer the desktop app found at once, an xrdp server and a Windows PC
  alike, on the Android emulator's network and wherever the RDP server's
  first reply takes more than 200 ms to come back. The RDP probe waited only
  200 ms for the server's Connection Confirm, a wait that was raised to a
  second for the VNC banner long ago and missed here. Quick connect now waits
  as long for the RDP reply as for the connect, like the VNC and Boundary
  probes, and the network scan waits a second, as it does for VNC.
* The connection badge in a phone session kept its green "Good connection"
  bars while the link was down and the session was reconnecting, next to a
  "Reconnecting, hold on" banner, because it was coloured from the last
  stats taken before the drop. It now turns red and reads "Connection lost,
  trying again" until the session is back.
* The welcome pages on the phone covered the screen, but the computers list
  and the tab bar under them stayed reachable by TalkBack, a hardware
  keyboard and UI automation. They are now inert until the welcome pages are
  skipped or finished, as they already were under the add computer wizard
  and a session. Skip on the welcome pages is now a 48 dp target, the size
  Android asks for.
* DeskVNC Support on macOS keeps its data in
  `~/Library/Application Support/com.psmux.deskvnc.boundary`. A data folder
  from an earlier build moves there the first time the app starts, so
  pairings carry over.
* A double tap on the phone zoomed in instead of double clicking, in direct
  touch mode as well as trackpad mode, whenever the whole remote screen was
  showing, so an icon or a file could not be opened without pinching in
  first (#91). A double tap is now always a double click. In direct touch
  the first tap clicks at once and the second lands on the same spot as the
  first, so the computer counts a double click even when the finger comes
  down a few pixels away; a third quick tap makes a triple click. In
  trackpad mode both clicks go at the pointer. Pinch zooms, in both modes.
* A tab's right click menu had no way to save its machine once that machine
  was in the Library. "Add to saved hosts" only showed on a session opened
  with no saved host behind it, and the automatic save had already put most
  machines there under the server's desktop name. Opening one again, from its
  tile or by an agent asking for it by name, gave the tab that host, and the
  menu offered only the close commands, so there was no way from the tab to
  name it or keep the password it signed in with. Such a tab now offers "Edit
  saved host", the same dialog, which renames the host, can store the password
  the session used, and links to the full editor. A tab with no saved host
  still offers "Add to saved hosts".

## [0.36.8] (2026-11-26)

### Fixed

* Codex found none of DeskVNC's tools. `tools/list` carried the cache hints
  `ttlMs` and `cacheScope`, which only the 2026-07-28 revision of MCP has, to
  clients that opened with `initialize` on an earlier one, and its scope was
  "shared" where the schema allows only "public" or "private". Codex 0.171
  refused the whole answer. The hints now go only to clients on 2026-07-28,
  with scope "public" (#87).
* Turning AI agents off in DeskVNCViewer now also stops agents from opening
  it. OpenCode, Claude Code and Codex start `dvv mcp` from their own settings
  whether DeskVNC is running or not, and the first time an agent asked for a
  machine `dvv` opened the app, even with agents switched off, so switching
  them off looked like it did nothing (#72). The app now leaves a note in its
  data folder while agents are off, and `dvv` reads it before it starts
  anything; the agent is told agents are off. Starting an agent and listing
  its tools never opened the app, and a test now covers every request an MCP
  client sends at startup.
* `dvv setup` writes the Claude Code skill into `$CLAUDE_CONFIG_DIR/skills`
  when that is set, and the Codex entry and skill into `$CODEX_HOME`, which is
  where those agents read them (#73).
* `dvv setup` no longer rewrites a skill that has not changed, so a launch
  with nothing to do really changes no file (#73).
* DeskVNC Support no longer runs out of threads and open files during a DNS
  outage. Each name lookup through the system resolver holds a thread until
  the resolver answers, which on a Mac with a dead resolver took about a
  minute, and the connection layer asked again every few hundred
  milliseconds and gave up on each try after three seconds. The lookups it
  gave up on kept their thread and socket, so the copy at the sign in screen
  grew past 250 threads, hit the 256 open file limit and could not listen
  again. Now a name has at most one lookup running however often it is
  asked for, every caller shares its answer, answers are kept for a short
  while, the fallback DNS client is shared the same way so it no longer
  opens hundreds of sockets at once, and the copy at the sign in screen waits longer each time before it
  listens again, up to a minute.

### Added

* Add to saved hosts, in the right click menu of a tab opened without a saved
  host: quick connect, a typed address, a machine from Nearby or one an agent
  opened by address. It asks for a name, starting from the desktop name the
  server reported, and can also save the password the session signed in
  with, kept in the credential store like every other saved password. The
  host gets the session's protocol, address and port, and the tab becomes a
  tab of that host without dropping the connection: it takes the saved name,
  reconnects with the stored password, and its activity shows on the host's
  tile. When a host is already saved for that address and port the dialog
  says so and offers to open or update it instead of adding a second one.
* "Connect agents automatically" in the AI Agents panel. On by default; off,
  a launch writes nothing into any agent's config while the plane still
  serves `dvv`. `DVV_NO_SETUP=1` in the app's environment does the same (#73).
* "Remove from my agents" in the AI Agents panel while agents are off, and
  `dvv setup --remove [agent]` in a terminal, take out the MCP entries and
  skills `dvv setup` added. Only entries that run a `dvv` are touched (#72).
* DeskVNC Support on Linux now shows and drives a sign in screen on Wayland,
  GDM's default on Ubuntu, Fedora and Debian, and the lock screen of a Wayland
  session. GNOME refuses every screen sharing request there, so the sign in
  screen service reads the picture from the graphics card as root (the way
  `ffmpeg -f kmsgrab` does) and types and clicks through a virtual keyboard
  and pointer, and hands both to the copy running as you over a socket only
  you can open. Intel and AMD cards keep the screen in a tiled layout; the card
  itself untiles it through EGL and OpenGL ES, loaded only when needed, so
  where Mesa's EGL is missing the service says why in its log and to the
  helper as before. The pointer is drawn in, the largest lit screen is the one
  shown, and text is typed through the keyboard layout the system is set to
  (`/etc/default/keyboard` or localed's), not always as US (#77).

### Changed

* The sign in screen copy of DeskVNC Support on macOS is set up only from a
  copy signed through Apple by the DeskVNC team. Before, the copy only had to
  meet the signature requirement of the app that asked, which an app signed
  ad hoc or by another team also meets for itself. The release build now
  carries the team it is signed by, and the copy must meet that team's
  requirement as well. The setup also stops before it changes anything when
  the app that asked is not signed through Apple. A build made from source
  without `DESKVNC_TEAM_ID` says it cannot set up the sign in screen copy.
* The sign in screen copy of DeskVNC Support on macOS runs as root, and it
  no longer follows links when it reads or writes in the person's data
  folder. Its log, the unattended lock, the paired helpers and the machine
  key are opened only when they are plain files belonging to that person,
  reached without following a link on the way. It no longer makes the data
  folder or a machine key there, files it made before are handed back to
  the person, and the settings it reads are capped at a megabyte.
* The same hardening on Windows, where the service starts the sign in screen
  copy as SYSTEM. It now reaches the person's data folder from the root of
  the drive one folder at a time, never through a symbolic link, a junction
  or a mount point, and opens its log, the lock, the paired helpers and the
  machine key only when each is a plain file with one name, belonging to the
  person, SYSTEM or the Administrators group. It no longer makes the data
  folder itself.
* The sign in screen copy of DeskVNC Support on macOS now runs from a copy
  only an administrator can change. Switching "Also before anyone signs in"
  on copies the whole signed app to `/Library/Application Support/DeskVNC
  Support/`, checks that the copy carries the app's own signature and that it
  and every folder above it belong to root, and only then points the launch
  agent at it. It runs with root's own home folder and is given the person's
  home apart, so nothing it keeps lands in the person's home. Switching it
  off removes the copy too. A Mac set up by an earlier version keeps running
  the app in Applications until the app offers to move it, which it does the
  first time it opens, and after an update the app offers to update the copy.
  `sudo boundary --install-login-screen` and `--uninstall-login-screen` do the
  same from a terminal.

## [0.36.7] (2026-11-25)

### Added

* DeskVNC Support on Linux can now be reached at the sign in screen, as the
  macOS and Windows apps already could. Until now it only ran inside the
  session of the person who installed it, so after a restart or a sign out
  nobody could connect until somebody signed in again. The "Also before anyone
  signs in" switch, or `deskvnc-support --install-service` in a terminal, sets
  up a systemd service that follows the session on the screen. At the display
  manager's sign in screen on Xorg (LightDM, SDDM, GDM with Wayland off) it
  shares that screen with your paired helpers and the unattended password
  only, without tools or the clipboard, and runs as you rather than as root.
  Once somebody signs in it steps aside and their own app answers; switching
  user brings it back. A sign in screen on Wayland, GDM's default, cannot be
  shared yet: the service says so in its log and to any helper who connects,
  with the setting that turns Wayland off there. `--uninstall-service` takes it
  away again.

### Fixed

* On Android 15 and later, with the phone held sideways, the status bar lay
  over the session's connection badge, the toolbar pill and the keyboard
  button, and a tap on their top edge went to the system. Android's web view
  reports only the camera cutout as the safe area, so the app now measures
  the status bar and the gesture bar itself and every screen keeps clear of
  them.
* Typing an address with a port, such as `10.0.2.2:5901`, into the phone's
  quick connect could say "Nothing answered" while `vnc://` with the same
  address connected. Before connecting the app checks what is listening, and
  it gave the server only 200 ms to say hello; x11vnc can take half a second.
  Quick connect and the nearby scan now wait longer for that first reply.
* The phone's status bar icons were dark over the black session screen with
  the light theme, and never changed when the phone switched between light
  and dark mode. They now follow what is drawn under them: light over the
  session, and matching the theme elsewhere. The same applies on iPhone.
* Updated the `cookie` crate to 0.18.3 for RUSTSEC-2026-0594.
* Fast typing with Gboard on the phone could reach the computer with words
  swapped round, such as "words. ok here" for "words here. ok". The app
  emptied its hidden text field every 32 characters and cancelled Backspace
  keys, so Gboard's idea of the caret fell out of step with the field, and
  its next double space or suggestion landed at an old position. The field
  now changes only by the keyboard while someone types.
* Tapping a Gboard suggestion just after Enter rewrote the end of the line
  already sent ("hello", Enter, "hero" gave "helro"). Such a rewrite is now
  dropped and the new line starts clean.

## [0.36.6] (2026-11-23)

### Added

* The phone app has a round keyboard button at the bottom right of a session.
  A tap brings up the keyboard and a second tap hides it, and after Android's
  Back hid the keyboard one tap brings it back. Drag it anywhere; it settles
  against the nearer side, keeps its place after you turn or fold the phone,
  and moves up out of the way when the keyboard and key bar show. Settings,
  Feel, "Keyboard button" hides it.

### Fixed

* RDP to Ubuntu with GNOME Remote Login (Settings, System, Remote Desktop,
  Remote Login) now reaches the desktop after you sign in at the login
  screen. GNOME hands the connection over to your own session with a
  redirection that names no address, only a routing token and one time
  credentials meant for RDSTLS, a sign in DeskVNC did not speak. It now
  reconnects to the same computer, presents the token, and signs in with
  RDSTLS. The one time credentials are used for that connection only and
  never replace the ones saved with the host (#59).
* Boundary, on a screen shared for viewing only (GNOME with Allow Remote
  Interaction left off): ticking control just as the helper came in could
  leave the box ticked with nothing said. The host marked the person's tick
  as seen together with its own change to control a moment earlier. Only
  its own change is marked seen now, so the tick goes back off with the
  reason, as it does later in the session.
* On a Retina Mac, a Remote Desktop session to Windows came up with every
  word and icon at half size, and resizing the window did not change the
  remote resolution. The desktop was asked for at the window's physical
  pixel size with 100% scaling. The session now sends the screen's own
  scale with it (200% on a Retina display), so Windows draws things the size
  they are on the Mac, and a new host keeps the remote desktop matched to
  the window as it is resized, the way Windows App does. Hosts with a
  resolution already set keep it. A new host setting, "Match this screen's
  scaling", turns the scale off for a host that should stay at 100%. When a
  server does not change its resolution to match the window, the picture is
  scaled to fit and a notice says so. VNC's "Remote resize" now asks for the
  window's size in points on a Retina screen for the same reason (#60).
* With "resize remote to fit" on, an agent's clicks could land off target.
  The agent activity strip grew when an agent started driving and shrank
  when it stopped, and a single pane gained and lost its header the same
  way, so the remote desktop was resized between the agent's screenshot and
  its click. While agents are turned on, the strip and the pane header now
  keep one height whether or not an agent is driving. The strip is one line
  by default, with a small chip per machine an agent drives. The cards are
  still there behind a new preference, "Show a card for each machine an
  agent drives", which keeps the strip taller at one fixed height (#52).
* A TigerVNC server left on its defaults (`x0vncserver`, `Xvnc` or
  `vncserver` with `SecurityTypes=TLSVnc,VncAuth`) could not be reached at
  all. DeskVNC chose VeNCrypt, found only TLSVnc inside it, which it cannot
  speak, and gave up. It now connects again with VncAuth, the way RealVNC's
  viewer does. A server that offers nothing but TLSVnc gets a message naming
  the SecurityTypes setting to change, and the phone no longer calls that a
  failed sign in or a bad identity (#56).
* When an Android phone cannot reach a computer, the error now also points
  at the Nearby devices permission. Android 17 drops DeskVNC's connections
  to the local network without it, and the connect just times out.
* A Mac with "Also before anyone signs in" switched on could not be reached
  after a restart. DeskVNC Support started at the sign in screen before macOS
  let it near the screen and ended without an error, and macOS started it
  again only after a failure. It is now started again whenever it ends, for
  as long as the app is there. Switch the setting off and on once to pick
  this up on a Mac set up before.
* On Android 17 the phone app asked for the Nearby devices permission once,
  at launch, and never again. When that prompt was missed or refused, every
  computer on the same Wi-Fi sat on "Finding the computer" until it timed
  out. The app now asks when it is needed: when Nearby looks around, and when
  you connect to a computer on your network. When the permission is still
  off, it says so straight away, with an Open settings button, instead of
  waiting for a timeout (#56).

* A Boundary session to a Mac at its sign in screen or lock screen ended on
  the helper's first click, with "no connection could be established (failed
  creating event source)", and again after every reconnect, so the helper
  could not even watch. Input that cannot reach the computer is now dropped
  and the screen goes on being shared. DeskVNC Support tries again every two
  seconds, so control comes back by itself once someone at the Mac unlocks
  it. On a Mac that cannot make an event source of its own, input now uses
  the session's shared one instead.
* At a Mac's sign in screen, DeskVNC Support showed the screen but every
  click and key was dropped: macOS refused to let it reach the window server
  before anyone signed in. Support now carries the marker macOS looks for,
  as Apple's own screen sharing does, and the helper can click, open the
  menus there and type into the password field.
* On a Mac with no monitor attached, a helper who reached the sign in screen
  after somebody signed out was cut off with "The selected display is no
  longer connected". The display is now found when the helper arrives.
* The viewer and the phone app say why typing and clicks are not landing,
  such as a Mac at its lock screen, and take the message down when they land
  again. DeskVNC Support tells only viewers that ask for it, so older viewers
  are unaffected.
* After a Boundary session had ended, the next key or click reported "Input
  queue is full or disconnected", which hid why the session ended. It now
  gives the session's own reason.

## [0.36.5] (2026-11-20)

0.36.4 was built but never published: Apple refused to notarize it until an
updated developer agreement was signed. Its changes and those of 0.36.3, both
listed below, are part of this release. Among them, the DeskVNC Support copy
buttons put the invitation and the computer's ID on the clipboard again.

### Fixed

* A tampered credentials file could ask for so much memory and so many passes
  that unlocking hung. Costs above 1 GiB, 64 passes or 64 lanes are now
  refused as a malformed file. Everything DeskVNC writes is far below that.
* A Boundary session could show an old screen after video. Once the screen
  settled, the computer sent only the tiles video had drawn wrong, and when
  those sat in opposite corners the viewer took them for a whole screen. The
  next refresh, which comes every time an agent reads the screen after a
  minute away, then painted the screen from before the video over the window
  and the agent's mirror: a closed Launchpad or an earlier page came back in
  blocks. The viewer now counts a screen as whole only when the tiles really
  cover it.

## [0.36.4] (2026-11-16)

0.36.3 was built but never published. Its changes, listed below under
0.36.3, are part of this release.

### Fixed

* On Android 17 the phone app could not reach any computer on the local
  network. Connect sat on "Finding the computer" and Nearby found nothing,
  because the app never asked for Android's new local network permission. It
  now asks once, at first launch.
* A computer that never answers is tried once more and then the error is
  shown with Try again, instead of "Trying again" forever.
* The desktop app no longer pops a Paste button over the tab strip. It came
  from reading the clipboard when a session window took focus while the
  clipboard held no text, such as a screenshot or a copied file.
* Display 1 and Display 2 now show whole monitors when the two are different
  sizes. Each detected monitor keeps its own height, the join between them is
  found from the empty area beside the shorter one, and detection runs again
  when the desktop changes size.
* Nearby on the phone shows the address of a computer that has no name,
  instead of "A computer".

### Added

* The phone connects by typing a name or address at the top of Your
  computers. It works out on its own whether the computer offers Remote
  Desktop, screen sharing (VNC) or Boundary, asks once if it offers more than
  one, and remembers the choice. The step by step setup is still behind +.
* Both apps save every computer you connect to, under the best name known
  (the name the network announces, the Windows name, or the name the server
  gives itself, then the address). Passwords are kept only when you choose
  Remember. "Save computers I connect to" in Settings or Preferences turns it
  off.
* Boundary to an address on your network or VPN connects straight to that
  computer, with no relay and no address directory. A saved computer known by
  its ID tries its last direct address first. The connection details show
  whether the route is direct or through a relay, and "Never use relays"
  keeps Boundary off relays altogether.

## [0.36.3] (2026-11-15)

0.36.2 was built but never published. Its changes are part of this release.

### Security

* DeskVNC asks you to trust an RSA-AES server's key before it sends your
  user name and password. It used to send them first and ask afterwards, so
  a man in the middle on the very first connection could read them. The
  same now holds for VeNCrypt X.509 servers, whose certificate was trusted
  in the same order. A refused key gets nothing, and a pinned key still
  connects without a prompt.
* A server that offers both RSA-AES and VeNCrypt now gets RSA-AES. VeNCrypt
  only reveals its subtypes after it is chosen, and a server offering bare
  Plain there received the password in clear text.
* After a server refuses a saved password, Try again asks for a new one
  instead of sending the refused password again, and the saved one is
  forgotten.

### Fixed

* Enter from the Android keyboard reaches the remote computer while a word
  is still being composed, and typed text and keys arrive in the order they
  were typed. Letters could arrive swapped and Enter could get ahead of
  them. Dragging no longer lags behind the finger on a slow connection.
* Back while "Leave" is asked closes the question and keeps the session.
* The trust prompt calls a bare RSA key a key, not a certificate.
* The demo card no longer lands on top of a saved computer after a restart.

* On Android, taps, clicks, drags, scrolling, Enter, Backspace and the key
  bar now reach the remote computer over VNC, RDP and Boundary. Android
  hands the app's input to Rust as JSON rather than raw bytes, the input
  command took only raw bytes, and the error was dropped, so only typed text
  got through in 0.36.0 and 0.36.1. Snapshot and the computer thumbnails
  had the same fault. If input still fails the session now says so.
* The phone's clipboard works on Android: Copy to this phone, Paste from
  phone and every Paste button. A refused copy or paste says what to do.
* Android's Back button in a session asks before leaving and closes sheets
  first. It used to close the whole app.
* The keyboard on Android no longer covers sign in fields and their buttons.
* When the other side ends a Boundary session the phone says so, instead of
  saying the connection was paused because the app was in the background.
* Cancel at a sign in prompt goes back quietly instead of showing an error.
* Help someone on the phone takes a pasted invitation, and its wording
  matches what DeskVNC Support shows.
* A server that closes during the RSA-AES key exchange is no longer reported
  as a wrong password. The key's details say "RSA-AES server key" instead of
  naming RealVNC, since TigerVNC and wayvnc use it too.
* After a failed RDP sign in, the retry does not ask again about the
  certificate you just trusted.
* VNC servers that use RSA-AES (security types 5 and 129) connect again.
  Each RSA encrypted challenge now carries its two byte length the way
  TigerVNC and NeatVNC send it, and RA2_256 uses a 32 byte random instead of
  16. Before this every such login stopped with "RA2 server random has the
  wrong length". Tested against wayvnc 0.8 on a Raspberry Pi for both types.
  Thanks to protonforest for the report and the fix (#42, #43).
* DeskVNC Support copies and pastes through the system clipboard. The Copy
  invitation button, the code's Copy button, Cmd+C on selected text and
  pasting a code into Support all went to a clipboard inside the app, so
  nothing reached other apps (#41). This affected Windows and Linux too. A
  Copy button now says "Copied" or "Could not copy", and the Get help dialog
  in the viewer says so as well when a copy fails.
* An RDP user name with an `@` in it goes out whole and with no domain, to
  the computer and to an RD Gateway, even when the host has a domain set.
  That covers the broker style names some `.rdp` files carry (#20).

### Added

* An Arch Linux package, `deskvncviewer-bin`. The PKGBUILD lives in
  `packaging/aur/` and builds with `makepkg -si`; each release also has the
  PKGBUILD attached. See docs/INSTALL.md (#40).

## [0.36.1] (2026-11-11)

### Fixed

* Typing into a Windows computer over Boundary no longer drops or swaps
  characters. Keys that arrived while Support was capturing the screen were
  typed back to back, and Notepad on Windows 11 reads a typed character late,
  so "0123456789" could come out as "3333456789". Support now leaves at least
  20 ms after each character on Windows, and 60 ms after a space or line
  break. Of 446 characters typed into Notepad, 0.35.3 got 50 wrong and this
  release none, with or without load. Long text takes longer to appear: 446
  characters took about 16 s, against 5 s before. A typed letter also no
  longer sends a stray key release the computer never saw pressed.
* One wheel click scrolls one notch. A helper sent three per click, which
  scrolled nine lines in Notepad instead of three.
* When the far side stops a `dvv type` partway, the message says to type only
  what was left, and quotes it. It used to repeat the far side's advice to
  send the same call again, which typed the start a second time.
* `dvv limbs` drops a Boundary session as soon as the person ends it, the
  same moment `dvv status` reports it gone. It listed it for about 15 s more.

## [0.36.0] (2026-11-11)

### Added

* DeskVNC for phones. An Android app is attached to every release as
  `DeskVNC-Android-<version>.apk`, signed with the same key each time so a new
  copy installs over the old one. It connects to VNC, RDP and Boundary
  computers and uses the same look as the desktop app. The iPhone app goes
  through the App Store. See docs/INSTALL.md.
* RDP can reach older servers such as Windows Server 2008 R2 and 2012 that
  only offer TLS 1.0 or CBC cipher suites. Turn on legacy TLS for that host;
  nothing the server says can switch it on. The same certificate checks and
  pins apply. Thanks to quenode (#36).

### Fixed

* Dragging the floating toolbar to the right edge of the window broke every
  session after that with "Minified React error #185", because the toolbar
  kept growing into the room it was given. Its width no longer depends on
  where it sits, and a saved position from 0.35.3 opens normally (#35).

### Changed

* Dependencies moved to their latest releases, among them the RustCrypto
  crates, rsa 0.10, russh 0.65, rusqlite 0.41 (fixes RUSTSEC-2026-0459),
  eframe 0.37 and windows 0.62. Stored passwords and keys read back byte for
  byte.

## [0.35.3] (2026-11-09)

### Fixed

* An agent could not type on a computer running DeskVNC Support for Windows or
  macOS for up to twenty seconds after the screen moved, and not at all while
  it kept moving. The graphics encoder there made H.264 that the agent's own
  decoder ran out of buffers on, so its picture went stale and typing was
  refused. Support now asks Media Foundation and VideoToolbox for Constrained
  Baseline, checks what they really produced, and encodes in software when
  they do not comply. The agent's picture also asks for a fresh screen as soon
  as it loses its place. Baseline video is somewhat larger on the wire.
* With control off on a Boundary computer, typing is refused with the same
  view only reason a click gets, instead of asking the agent to look again.
* `dvv open` named a session id the caller never passed. It now opens an
  unsaved machine by its address, accepts a limb id, and says what it was
  given.

## [0.35.2] (2026-11-08)

### Fixed

* A running network scan could not be stopped. While a scan runs, the Scan
  network button now reads Stop scan with its progress, and clicking it,
  pressing Escape on it or choosing Stop scan in the command palette ends the
  scan within a fraction of a second. Hosts already found stay in the list,
  and closing the window that started a scan stops it too.

## [0.35.1] (2026-11-08)

### Added

* The Scan network button has its own arrow. It lists every network this
  computer can reach, with its range and how many addresses it covers: the
  LAN, VPNs, the ranges Cloudflare WARP routes, ranges behind a gateway, and
  Docker or other virtual bridges last. Pick one to scan only that, or type a
  range. Anything larger than a /22 asks first, anything larger than a /16 or
  outside private address space is refused, and the last pick is remembered.

### Fixed

* A large scan set up every connection it would ever make at the start and
  held them all in memory. It now starts a new one only as another finishes,
  so memory stays flat: a /16 went from about 268 MB to under 10 MB in the
  same time.
* The scan's progress bar read full when the scan was only a third done.

## [0.35.0] (2026-11-08)

### Added

* macOS Screen Sharing, natively. DeskVNC logs in to a Mac with Apple's SRP
  sign in (security types 33 and 36), falls back to the older Diffie Hellman
  login (type 30) where that is all a Mac offers, and runs the whole session
  inside Apple's encrypted channel. Picture, keyboard, pointer, macOS
  shortcuts and clipboard both ways work against macOS 26, with no extra
  virtual display added to the Mac. Tested against a real Mac.
* Clipboard over Boundary. A helper's copied text can be pasted on the
  computer they help while they have control, and the person can tick "Also
  let them see what I copy" (off by default, per helper for unattended
  access, never at the sign in screen). Works on Windows, macOS, Linux X11
  and GNOME Wayland, in DeskVNC Support and in the DeskVNC viewer, including
  `dvv_clipboard`. Older peers carry on exactly as before.
* On GNOME, DeskVNC Support asks for the clipboard in the sharing prompt and
  explains when a permission remembered by an older version leaves it out,
  with a Share again button.
* `deskvnc-support --help` and `--version` print and exit.

### Changed

* `deskvnc-support --install` copies the program under `~/.local/share`, so
  the menu entry keeps working after the unpacked folder is deleted.
* Support says invitation, not code, when no code service is set, and the
  expiry line counts down.
* A refused Mac login says when the password was right but the account is not
  allowed under Remote Management, Options.
* dvv can see and drive a desktop up to 6K, and status answers on any size.
  Limbs an agent only looked at no longer use up its four limb allowance.
* A DeskVNC viewer helping from Linux asks a Boundary computer for tiles
  instead of H.264. WebKitGTK decodes video on the GPU with no software
  choice, and on an older AMD card that locked the graphics card.
* A Boundary helper's clipboard goes to the other computer only when the
  helper pastes or presses Send clipboard, never just because control was
  granted or the window regained focus.

### Fixed

* The Linux viewer's Boundary picture froze for up to a minute while the
  screen moved, because WebKitGTK refused the video format and every picture
  until the next keyframe was dropped.
* A helper ending a session normally showed as a red "connection lost" error.
  Support now says "They ended the session".
* dvv offered control on a Boundary computer that lets the helper only watch.
* A Mac on macOS 26 froze after the first picture. The first full picture of
  a 4K Mac now arrives in about two seconds instead of twenty.
* A Mac's host key prompt came back after every automatic reconnect.
* GNOME restored a remembered view only share silently, so a helper given
  control could only watch. Support now asks again.
* A helper given a view only grant is told it can only watch; its input is
  refused instead of ending the session.
* Control ticked while the desktop was still opening never reached the helper.
* "Your screen is being shared" no longer shows while GNOME's prompt is open,
  and Cancel in that prompt is no longer blamed on a missing portal.
* A typed paste into a host could turn its letters into shortcuts.
* Plainer wording when a helper drops or a prompt times out, a stale "Helper
  stopped responding" after a helper reconnects, and a long error that ran out
  of the window.
* The quick connect bar could switch an address to RDP when Connect was
  clicked, and a suggestion under the pointer won on Enter.
* `dvv_open` with slot 1 opened slot 0, a status read logged a typing refusal
  four times a second, and a finished clipboard request stayed "in flight".

## [0.34.1] (2026-11-07)

### Added

* Releases carry one SHA256SUMS.txt covering every file, the viewer installers
  included.
* DeskVNC Support on Linux ships a .desktop file and icon. Run
  `./deskvnc-support --install` once after unpacking and the dock shows the
  DeskVNC icon. It writes only under your own home folder.
* On GNOME Wayland, Support reminds the person to switch on Allow Remote
  Interaction when they allow control, since GNOME's dialog starts with it off.

### Changed

* Support calls itself DeskVNC Support in its window, header, notifications and
  messages.
* The Windows agent pipe is named per user and per login session, so a viewer
  in a second session (an RDP login, say) no longer takes the plane from the
  console's agents. Update DeskVNCViewer and dvv together.
* `dvv_wait` reports `clampedMs`, `limitMs`, a measured `waitedMs` and its
  outcome as JSON fields.

### Fixed

* DeskVNC Support for Linux is built on Ubuntu 22.04 again, so it starts on
  Debian 12 and Raspberry Pi OS. The 0.34.0 build needed glibc 2.39.
* Support no longer redraws ten times a second while idle. On a machine with no
  graphics driver that kept a quarter of a core busy.
* The Approve this helper notification goes away once the question is answered
  or withdrawn.
* A helper is told the screen is locked or asleep when GNOME refuses to share
  it for that reason, instead of being told a portal service is missing.
* Support keeps the desktop from going idle while a helper is connected, so a
  view only session no longer ends when GNOME blanks the screen.
* On Wayland a session ends with a reason when GNOME takes the shared screen
  away on lock, blanking or a display change, instead of freezing.
* VNC clipboard text reaches apps behind libvncserver 0.9.14 servers such as
  x11vnc, which announce extended clipboard without notify and drop provided
  text.
* `dvv_close` ends a session an agent opened and works on an available limb.
* A machine saved after dvv started opens once instead of being dialled twice.
* `dvv_clipboard get` returns the text the machine last copied.
* Terminal limbs refuse screen reads and text waits in terminal terms and point
  at `dvv_run`, and an SSH limb attaches without a mirror.
* An agent's file sidecar signs in to an SSH host the way the host was saved.
* A deep probe returns the server's refusal and reason instead of an empty
  list.

## [0.34.0] (2026-11-07)

### Added

* RD Gateway. An RDP host can connect through a gateway over its HTTP
  transport, over WebSocket, or over the older RDG_OUT_DATA and RDG_IN_DATA
  pair. It signs in with NTLM, the computer's account, a separate gateway
  account or an imported PAA cookie, and asks before trusting the gateway's
  certificate.

* Import a `.rdp` file into a new host from the Library, the command palette
  or the File menu. Screen mode, size, smart sizing, audio, clipboard, the
  account and an RD Gateway come across.

* RDP licensing. DeskVNC completes the licensing exchange instead of
  declining it and keeps the issued licence per server, so a Per Device
  Session Host records the device and stops warning that the session ends in
  sixty minutes.

* When no keyring can store passwords (a Linux desktop with no default
  keyring, for example), DeskVNC asks once for a master password for its own
  encrypted file and saves the password that was waiting for it. Preferences >
  Security says where passwords are kept, and a failed save is shown instead
  of dropped.

* The RDP and RD Gateway trust prompts show the certificate's Thumbprint
  (SHA-1, as Windows shows it) and its SHA-256 next to the public key hash,
  so an admin can match what a Windows dialog says.

* Switching on unattended access in DeskVNC Support also sets it up at the
  sign in screen, so the computer can be reached after a restart without a
  second checkbox.

* DeskVNC Support asks for attention when a helper waits for approval, and a
  background start no longer hides the question.

* The agent mirror decodes Boundary video, so an agent can see a screen that
  is moving.

* `dvv_click`, `dvv_type` and `dvv_key` take `look`: the action waits for the
  screen to change and then settle, and returns the picture in the same call.
  One call where an agent made three. On a short PowerShell job on a Windows
  laptop that went from 12 calls and 15.4 s to 4 calls and 11.1 s, and each
  call saved is one fewer turn of the agent's own model.

* The fast lane, an experiment in `tools/fastlane` with its own reader,
  `deskvnc-sense`. The agent writes a plan once; a loop with no model in it
  carries the plan out over a table of the screen's controls read through UI
  Automation, finding each control by name and waiting only when a step says
  what the screen should show. No model is needed; the open jevos decision
  model can be set to break ties. Two chained missions on a Windows laptop
  (web lookups, Calculator, Excel, Word, PowerPoint, Notepad, filing) passed
  16 skills of 16 in 6.3 minutes and closed every window they opened.

* Linux builds for 64-bit ARM: a deb, an rpm and an AppImage of the viewer,
  and DeskVNC Support as `DeskVNC-Support-Linux-aarch64.tar.gz`. They run on a
  Raspberry Pi 4 or 5 with 64-bit Raspberry Pi OS and on other ARM64 Linux.

### Changed

* `dvv mcp` starts DeskVNCViewer only when an agent asks for saved machines or
  opens one, and starts it minimised. Starting the server, `tools/list` and
  `dvv_limbs` no longer open a window. `DVV_NO_START=1` turns starting it off.

* Every Rust and npm dependency is on its newest compatible release, which
  clears the vite, launch-editor and unic advisories.

* The release workflow pins every action to a full commit hash.

### Fixed

* A helper connects again within seconds when DeskVNC Support on the other
  computer quits, restarts or is stopped by the system. It used to wait for a
  timeout, and on 0.32 it never came back. Boundary also connects again when
  the computer restarts and waits for a busy one instead of ending.

* A Boundary computer answers every helper. A second helper on the same
  invitation is told someone is already asking, a prompt goes away when its
  helper leaves, and unattended knocks that arrive together are each served.

* SFTP uploads no longer truncate the file they just wrote to zero bytes.

* The Files panel and the session terminal sign in with the SSH user and port
  saved on the host instead of the local user on port 22.

* An RDP session survives a reactivation (a resize, or a reconnect on the
  server) with its dynamic channels open. The next channel request used to
  end it as a protocol violation.

* Text typed or dictated into an RDP session no longer turns into repeats of
  its last character when the remote window is busy.

* Clipboard pushes to x11vnc and other libvncserver servers no longer drop the
  connection, and copying the same remote text twice delivers it twice.

* `dvv_screen` works against x11vnc and TigerVNC, which split updates at any
  pixel and left tiles along those edges unknown.

* Unattended access shows as on once DeskVNC answers for the computer, instead
  of Starting for as long as it runs.

* Session > File Transfer is greyed out on an SSH tab and says why. It used to
  stay enabled and do nothing.

* dvv attaches a limb again when its connection to the viewer was replaced.

* `screen-stable` and `screen-changed` ignore changes the size of a blinking
  caret or a ticking clock. A screen with PowerShell open never counted as
  still before, so every wait ran to its timeout: 91 s of a 157 s install.

## [0.33.0] (2026-10-30)

### Changed

* Boundary paces what a computer sends by what the helper's acknowledgements
  say about the link: the quickest round trip lately and the rate that
  actually arrives. It used the congestion window before, which on a link
  that queues deeply (a VPN tunnel, a home router) let seconds of screens wait
  in the queue. Video now lowers its rate within a round trip of the link
  slowing and climbs back when it recovers, and its ceiling is 16 Mbit/s
  rather than 6 now that the pacing keeps the queue short.

* An Intel Mac whose hardware H.264 encoder makes only keyframes, as the AMD
  encoder of a 2020 iMac does, encodes Boundary's video in software. Each
  picture was a whole keyframe before, three to twenty five times the size.
  Across the ocean to such an iMac, scrolling went from 16 to 18 screens a
  second at 25 to 28 Mbit/s to 20 to 25 at about 3 Mbit/s.

* VNC to a Mac with a screen larger than 4K starts in 16-bit colour under
  Auto. macOS Screen Sharing offers no JPEG to other clients and cannot
  change colour depth during a session, and a 5K iMac's whole screen was
  12.9 MB at 32 bits against 5.0 MB at 16.

### Fixed

* The helper's window draws an Intel Mac's Boundary video again. Apple's
  software encoder writes no count of reordered pictures, so WebKit's
  decoder held four pictures back, the window waited half a second for each
  one and drew none, and the screen froze while video piled up behind it.
  The computer now says in every keyframe that nothing is reordered, and
  each picture comes out of the decoder in 2 to 9 ms.

* A Mac sharing its screen over Boundary no longer quits when the helper
  types. Releasing a letter or digit key asked the keyboard layout for a
  key code from a worker thread, which macOS 15 answers by stopping the app
  with an illegal instruction, and the session ended with it. Letters and
  digits now go by their fixed key codes.

* DeskVNCViewer no longer naps. With its window behind another, macOS slowed
  it until it read a Boundary session four seconds late; the computer on the
  other end filled its queue, and the screen froze and then raced to catch up
  when the window came back to the front.

* A window switch or the first screen of a scroll over Boundary goes out at
  once again. After a quiet spell it waited one or two round trips for room,
  200 to 470 ms on a link to Florida, and then the whole screen was sent
  sharp a second time, 479 KB, because the computer gave up on its own copy
  of the video after 50 ms. It now waits up to 250 ms for that copy and sends
  only the tiles that are wrong.

* The screen sharing indicator macOS animates in the menu bar no longer slows
  Boundary down. Its updates, under 8 KB each, kept half of the allowed
  updates in flight on their way.

* VNC to a Mac on the Low or Black and White preset no longer fails to
  connect. macOS Screen Sharing closes the connection when asked for any
  8-bit colour format, so a Mac gets 16-bit colour instead.

## [0.32.0] (2026-10-25)

### Added

* When agents ask for a machine you are using, DeskVNCViewer shows one small
  panel in the corner of the window listing every one of them: which agent,
  which machine, what it says it wants the machine for, how long it has
  waited, and when it gets the machine anyway if you stop typing. It does not
  take the keyboard from the session you are typing in, and a second agent
  asking adds a row rather than a second panel. Answer each one, or all at
  once: let it use the machine now, say not now, or mute requests for 5
  minutes, 15 minutes, an hour, or until you take your hands off. While
  muted, a small badge says so, counts the agents that asked, and unmutes. If
  the window is in the background, one system notification says an agent is
  asking. Agents are told your answer: waiting for you, not now, or muted
  until a time.

* Boundary sends a screen that is moving as H.264 video while most of it
  changes, as when a page scrolls, a window is dragged or a video plays,
  at 60 screens a second. Once it stops, the computer sends sharp tiles for
  the parts the video drew visibly wrong, which it knows by decoding its own
  video: about a quarter of the bytes of the whole screen it sent before,
  and on the screen 35 ms after the last moving picture instead of 110. The
  computer encodes with VideoToolbox on a Mac (Apple silicon and Intel), a Media
  Foundation hardware encoder on Windows, and OpenH264 otherwise, at a bit
  rate that follows the link. The viewer decodes it in hardware. From India
  to an Intel iMac in the US, with a 300 ms round trip, a moving screen went
  from 15 to 27 screens a second to 54, at less than half the bits, with
  the pointer lag p90 from 0.5 to 0.9 s down to 0.37 s. Older viewers and
  older computers keep getting tiles.

* A Boundary computer can be reached by its address, the way a VNC or RDP
  machine is. Type `192.168.1.20`, `box:6000` or `boundary://box` in quick
  connect or in a saved computer's address field. A computer with unattended
  access on now listens on port 5940 (UDP for the session, TCP to say which
  machine it is), so any network that routes to it works: a LAN, a VPN, a
  forwarded port. `ID@address` pins the machine so the address cannot hand
  you a different one. Pairing or the unattended password still decides who
  gets in. If port 5940 is taken the computer still answers by ID. A bare
  machine ID typed into quick connect now opens it over Boundary too.
* DeskVNC Support shares a Wayland desktop on Linux. GNOME and KDE ask once
  through the desktop's sharing prompt; with "Remember this selection" ticked
  later sessions start without asking, so unattended access works there too.
  Switch on "Allow Remote Interaction" in GNOME's prompt for the helper to
  control the computer. Characters the keyboard layout has no key for, such
  as € on a US layout, cannot be typed on GNOME or KDE.
* Scan network lists Boundary computers beside VNC and RDP machines, with
  their own icon and a Boundary badge. The scan reads the one line a
  computer with unattended access answers on TCP 5940 and writes nothing
  back. While unattended access is on, the computer also announces itself on
  the local network (`_boundary._udp` over mDNS, with its ID, port and name),
  so it is still found when port 5940 was taken or a firewall drops the TCP
  probe. A double click on a found computer connects with its ID pinned, on
  the port it was found on. The probe can be turned off with the
  `probe_boundary` setting, like `probe_rdp`.

### Fixed

* DeskVNCViewer kept running but stopped taking agent connections once it ran
  out of open files ("Too many open files"). It now raises its own limit at
  start and keeps listening after an error.
* The first agent tool call after DeskVNCViewer restarted failed with "Broken
  pipe". `dvv` now sends a request that never got out again, once, on a new
  connection.
* A saved Boundary computer with a port other than 5940 is now dialled on
  that port. The port was dropped on the way to the connection.

* A Mac with unattended access on now answers helpers even when DeskVNC
  started while its screen was asleep. A sleeping screen lists no display, so
  a copy started then (after an update, a restart, or a quit and reopen) never
  began listening and kept saying no display was found. It now listens at
  once, picks the screen when a helper arrives, and wakes it if it is off.
  The screen then stays on while the helper is connected; before, a locked
  Mac switched it off again after thirty seconds and the helper saw black.
* Opening a second Boundary computer no longer freezes the first one. Every
  tab bound its own endpoint with the same helper identity, and the relay
  keeps one connection per identity, so it dropped the older tab ("another
  endpoint connected with the same endpoint id"). Sessions now share one
  endpoint.
* Agents no longer hold machines they have stopped using, and no longer stop
  for good because somebody clicked a pane. DeskVNCViewer now keeps one
  control lease per session that every agent and the person at the window
  share, and frees it on a timer: an agent that sends no click or key for 30
  seconds lets go, and one somebody else is waiting for lets go after 8. A
  person takes the machine by typing or clicking in it, not by selecting or
  looking at the pane, and agents may have it back 20 seconds after their last
  input. An agent connection that ends lets go of everything it held.
* Two agents on one machine now take turns. The second one used to replace
  the first one's attachment; now it waits in a queue and gets the machine
  when the first lets go or stops acting.

### Changed

* On Windows, DeskVNC Support reads the screen through Desktop Duplication
  and sends only the parts Windows says changed. Reading a screen went from
  29 ms to 2.3 ms on our test PC, which keeps up with 60 screens a second.
* On an X11 desktop, DeskVNC Support reads the screen through shared memory
  and only when the X server says something was drawn, so a still screen is
  not read at all. Pointer to screen lag while a third of the screen kept
  changing went from 36 ms to 19 ms in our test. The Linux build no longer
  needs libxcb.
* Agent tools wait for the machine instead of failing. A click, key or typed
  text takes the control lease itself and waits up to 25 seconds for it, and
  `dvv_control` acquire waits by default (`waitMs`, `dvv control acquire
  --wait-ms`). A refusal says who has the machine, whether that is a person or
  which agent, how long since their last input, and when it frees up.
  `dvv_limbs`, `dvv_status` and `dvv_control` status show the holder, how long
  it has held the machine, how long it has been idle, and who is waiting.

* Boundary sessions are much more responsive across long distances. Measured
  from India to two iMacs in the US, a pointer move now shows up in about
  one network round trip (270 to 380 ms) instead of 0.6 to 1.3 s, and a busy
  screen updates 11 to 18 times a second instead of about once. The host now
  sends only the parts of the screen that changed, keeps sending without
  waiting a round trip after each screen, captures as soon as input arrives
  instead of on the next tick, and on a Mac takes each new screen from
  ScreenCaptureKit as it is drawn, up to sixty a second. What DeskVNC adds on
  top of the network is now 13 to 25 ms. The first screen arrives about a
  second sooner.
  Both sides still work with older copies, which get whole screens as before.

## [0.31.1] (2026-10-21)

### Fixed

* DeskVNC could grow for days and then crash when a window stopped taking
  the screen updates sent to it, which happened most on links that kept
  dropping. Frames for such a window are now held back, and the whole screen
  is fetched once when it starts taking them again.
* A computer that reports an impossible screen size, or sends a picture far
  bigger than the space it is meant to fill, is refused instead of making
  DeskVNC try to allocate gigabytes and crash.
* On a link that keeps dropping and coming back, DeskVNC now connects again
  at once after each drop. It used to wait out its longest delay, fifteen
  seconds or more, because no connection had lasted a full minute.
* A computer opened by its ID (Boundary) connects again by itself when the
  link drops, the way VNC, RDP and SSH sessions already did. It never does
  when the person at that computer ended the session or turned you away.
* A dead link to a Boundary computer is noticed in 15 seconds instead of 30.
* When the computer you are helping ends the session because of a problem at
  its end, such as a Mac without Screen Recording permission for DeskVNC,
  you now see that reason instead of "connection lost".
* An RDP connection stuck writing to a dead network link is stopped when its
  session ends, instead of lingering.

### Added

* DeskVNC writes a log, and a record of any crash, to
  `~/Library/Logs/com.deskvncviewer.desktop` on macOS,
  `%LOCALAPPDATA%\com.deskvncviewer.desktop\logs` on Windows and
  `~/.local/share/com.deskvncviewer.desktop/logs` on Linux, so a problem can
  be looked into after it happens.

## [0.31.0] (2026-10-18)

### Added

* Right-click any tab for Close tab, Close other tabs, Close tabs to the left,
  Close tabs to the right, and Close all tabs, as in a web browser. Right-click
  the Library tab for Close all tabs. The menu key, or Shift+F10, opens the
  same menu on the tab with focus.
* When there are more tabs than fit, arrows appear at each end of the strip
  and scroll it, and an ordinary mouse wheel over the tabs scrolls them
  sideways. The arrow at an end with nothing past it is dimmed.

## [0.30.0] (2026-10-17)

### Added

* **Get help** in DeskVNC. Someone who already has DeskVNC can now be helped
  without downloading DeskVNC Support. It has everything that app offers the
  person being helped: a short code or a full invitation, the approval dialog,
  control and the helper's tools as separate choices with a list of what the
  tools did, letting a helper connect any time, and unattended access with
  paired helpers, a password, and starting DeskVNC at sign in.
* The approval and a banner naming whoever is connected show over the whole
  DeskVNC window, and the window comes forward when a helper asks to be let in.
* The **Get help** dialog lists every helper connected unattended, each with
  its own banner and its own End and Stop buttons.
* Unattended access works before anyone signs in. On Windows, switching on
  "Also before anyone signs in" in DeskVNC Support installs a small service
  that starts a host on the sign in screen and on a locked screen, and hands
  over to the signed in app once someone is in. On macOS a login window agent
  does the same, except on a Mac with FileVault, which has no screen to show
  until the disk is unlocked. At the sign in screen nobody is there to approve,
  so only paired helpers and the password get in, and a helper's tools stay off.
* Up to eight helpers can be connected unattended at the same time. A ninth is
  told the computer already has eight helpers connected.
* DeskVNC Support writes unattended connections, refusals and why each session
  ended to a log beside the machine ID.

### Changed

* The **Boundary support** button is now **Help someone**, so it is clear it
  is for connecting to another person, and it accepts a short code as well as
  an invitation.
* DeskVNC and DeskVNC Support on the same computer share one computer ID, one
  list of paired helpers and one connection setting. Only one of them answers
  unattended connections at a time; if both have it switched on, DeskVNC takes
  over when DeskVNC Support quits.
* Closing the DeskVNC Support window while unattended access is on keeps it in
  the tray, so the computer stays reachable. It used to pop back up.

### Fixed

* Agents were refused typing with SCREEN_CHANGED on a screen where nothing had
  moved. Some VNC servers, wayvnc on a Raspberry Pi among them, resend large
  unchanged parts of the screen around a blinking cursor, and every resend
  counted as a new window. The check now counts the pixels that changed, so a
  cursor or a clock does not trip it and a window opening still does.
* A long `dvv type` could stop partway and still report delivered. On a
  Raspberry Pi a 150 character command arrived as its first 24 characters. The
  result now says how many characters went and quotes the rest, nothing after
  a refused key is typed, and a busy session is waited out instead of losing
  keys.
* An agent driving `dvv` from a shell could be served by an older `dvv` left
  running from before an upgrade. Each `dvv` binary now keeps its own
  background holder.
* `cargo tauri build` on macOS puts `dvv` in the app, as the release build
  always did. An app built that way and copied to Applications had no `dvv`,
  so every agent configured for it failed to start the DeskVNC tools.
* RDP clipboard to and from Windows (#9). Windows ignored every clipboard
  message from DeskVNC, because the clipboard channel was not opened with its
  header shown, which Windows requires and xrdp does not. Text now goes both
  ways with Windows 10 and 11.
* The credential prompt starts with Remember ticked when the host already has a
  saved password, so reconnecting does not quietly forget it (#9). The host
  editor shows the saved login as well.
* An unattended session that ended kept its "is connected" banner, in DeskVNC
  and in DeskVNC Support, because the end of the session was never reported.
  A second unattended helper in DeskVNC also ended the first.
* A helper paired from the ask dialog did not show in Paired helpers until the
  window was reopened.
* The Windows apps start on a Windows that has no Visual C++ redistributable.
* DeskVNC Support opens on a Windows where OpenGL is only 1.1, such as a
  virtual machine or a remote session, by using Direct3D or Vulkan instead.
* An agent's limb whose relay had stopped now reattaches, instead of every
  action settling as link lost.

## [0.29.0] (2026-10-15)

### Added

* Connecting to a Boundary computer by its machine ID works on a fresh install.
  A helper that is not paired and has no password is no longer turned away:
  the person at that computer is asked, as they are for an invitation, and can
  pair the helper so it comes straight in next time.
* New Host offers Boundary next to VNC, RDP and SSH, with a machine ID field in
  place of address and port, so a Boundary computer is saved and reopened like
  any other.
* A VNC host shows a User name field when it needs one: Apple Screen Sharing,
  the VeNCrypt types that take one, and Auto against a Mac. The name is saved
  with the host and used at connect without a prompt (#9).
* On macOS, DeskVNC Support notices when it runs from Downloads as a
  translocated copy and moves itself to Applications with one click.

### Fixed

* Boundary showed a still picture on slow links. Each screen had 750 ms to
  arrive at one end and 2 s at the other, so on a cellular uplink nearly all
  of them were thrown away. Screens now go as JPEG, a tenth the size, to a
  helper that takes it, an unchanged screen is not sent again, and a slow
  screen is allowed to finish.
* A Boundary session opened view only and ignored the mouse and keyboard. The
  window saved its own "view only until allowed" state as the person's choice
  and read it back next time. Agents were blocked by the same thing.
* A burst of pointer moves on a slow Boundary link ended the session. Surplus
  moves are now dropped instead.
* Boundary computers never got a thumbnail in the Library, because the picture
  was taken once, before the first Boundary screen had arrived.
* RDP clipboard sharing (#9): text copied on the server never reached this
  computer, the clipboard stopped working after a server reactivated the
  session, and some servers that open the clipboard early failed to connect.
  The per host "Share my clipboard" switch is now honoured for RDP, and the
  local clipboard is offered again after a reconnect.
* Credentials typed at a prompt were lost when a connection, including one
  through an SSH tunnel, failed or dropped (#9). A VNC password that the
  server accepted is saved even if the session drops before its first frame,
  an automatic reconnect no longer asks again, a reconnect after a wrong
  password keeps the user name, and "Remember" stays ticked between attempts.
* A host switched to "VNC password only" now uses the password typed after the
  switch, not one saved earlier under Apple auth.
* `dvv_run` returns the command's output and exit status; it reported only that
  the command was delivered.
* DeskVNC Support for Intel Macs, built with a newer Xcode, failed to launch
  for want of a Swift runtime path.

### Security

* rustls is updated to 0.23.46 for RUSTSEC-2026-0346, 0347, 0348 and 0349.

### Changed

* Both ends of a Boundary session should be on 0.29.0 for JPEG screens and the
  approve on screen flow. Older copies still connect, with PNG screens.

## [0.28.0] (2026-10-13)

### Added

* `dvv_run` and `dvv_files` work over a Boundary support session, with no SSH
  on the far side. DeskVNC Support runs the command itself and answers with the
  process's own exit status and output, and file operations travel over the
  session.
* DeskVNC Support asks the person being helped, separately from viewing and
  control, whether the helper's tools may run commands and copy files. It is
  off until they tick it, they can turn it off at any time, and each command
  and file operation is listed on their screen as it runs. For unattended
  access it is a setting on each paired helper, off for helpers paired before
  this release, and an unattended password never grants it.
* An agent can attach to a Boundary session once that consent is given, and is
  stopped the moment it is taken back.

### Changed

* A command that passes its timeout on a Boundary computer ends with everything
  it started, not just its shell.
* Both ends of a Boundary session need 0.28.0 for commands and files. An older
  DeskVNC Support still works for viewing and control, and an agent is told to
  update it rather than left waiting.

## [0.27.11] (2026-10-08)

### Added

* A Linux build of DeskVNC Support is attached to the release, as an x86_64
  binary in a tarball.

### Changed

* The Boundary crates are compiled, linted and tested in CI on Linux, macOS
  and Windows, so a platform break shows up before a release.

## [0.27.10] (2026-10-07)

### Changed

* The Windows downloads are now code signed by Open Source Developer Godwin
  Josh, through Certum. That covers the setup exe, the MSI, the app inside them,
  dvv and DeskVNC Support. SmartScreen may still ask once while the new
  certificate builds a reputation.

## [0.27.9] (2026-10-05)

### Added

* Unattended access in DeskVNC Support. During a session the person being
  helped can let that helper connect any time, and the helper's computer is
  told this computer's ID to save. An Unattended access section turns it on or
  off, shows the ID, lists paired helpers and whether each may control, sets or
  removes an unattended password, and starts the app at sign in. While a helper
  is in with nobody's approval, a red banner says who, and one button ends it.
* DeskVNC opens paired and unattended Boundary computers from the Library like
  any other machine, with one lasting helper identity so a computer that paired
  it recognises it next time. The Boundary dialog adds a computer by its ID,
  with an optional password kept in the keychain.
* A Windows build of DeskVNC Support is attached to the release alongside the
  macOS one.

### Changed

* DeskVNC Support opens on the screen people know from other remote support
  tools: Allow remote control on the left with one button and a large code or
  invitation to copy, Control remote computer on the right with a partner code
  field and a Connect button, a status bar at the bottom, and everything else
  behind Settings. It uses DeskVNC's colours and the system font, in light or
  dark with the operating system.
* The partner field in DeskVNC Support also takes a computer's ID for
  unattended access, and the app keeps a lasting helper identity so pairing
  works from it too.
* With a code service configured, the short code appears on its own as soon as
  the invitation exists, instead of after a second button press.

### Fixed

* On a scaled Windows display a helper's pointer landed in the wrong place;
  clicks now go where the helper clicked.
* Boundary name lookups ask the operating system first. iroh's own resolver
  timed out on a Windows PC with a VPN and a disconnected Wi-Fi adapter.

## [0.27.8] (2026-10-04)

### Fixed

* On macOS and Linux, agents installed through nvm, fnm, Volta, asdf, mise,
  Homebrew or npm are found and connected when the app is opened from the
  Dock or a desktop menu, which gives it a bare PATH.
* The Linux AppImage connects agents to a copy of `dvv` that stays put, and an
  agent starts the AppImage itself when the app is closed.
* An agent starts the app after it crashed or was killed on macOS and Linux.
  The socket it left behind used to be taken for a running app.
* `dvv hosts | head` and similar no longer end in a broken pipe panic.
* The skill sends OpenCode, Claude Code and Codex to the `dvv_` tools, which
  hand over the screenshot directly. A model following the shell route saved
  pictures where OpenCode would not read them without asking the user.
* The agent plane no longer tries to put its socket at the root of the
  filesystem when `XDG_RUNTIME_DIR` is set but empty.

## [0.27.7] (2026-10-04)

### Changed

* AI agents work with nothing to set up. The agent plane is on unless you
  switch it off in the AI Agents panel, and off is remembered.
* Each time DeskVNCViewer starts it connects the agents installed on the
  computer: OpenCode, Pi, Claude Code and Codex. An agent installed later is
  picked up on the next launch, or at once with Connect now in the panel.
* After an update, every agent is pointed at the new `dvv` on the next launch.
  Before, an agent kept calling the `dvv` of the version it was set up with.
* An agent can be used with DeskVNCViewer closed. `dvv` starts it when it is
  needed.
* Pi finds `dvv` without any change to PATH: it is placed beside the `pi`
  command.

## [0.27.6] (2026-10-03)

### Fixed

* AI agents can drive machines on Windows. The agent plane had no Windows
  transport, so the app would not start it and `dvv` refused every call. Both
  now use a named pipe that only the user who started DeskVNCViewer can open.
* The Windows and Linux installers include `dvv`. Before this release only the
  macOS bundle carried it.
* Pi and other shell driven agents work on Windows. `dvv open` no longer hangs
  when its output is read, and a machine stays held between commands, including
  one first picked up from `dvv limbs`.
* An agent started before DeskVNCViewer, or before a machine was saved, can
  open that machine. It used to be refused for the whole session.
* Typing no longer drops characters or Shift on a Windows desktop. Text goes at
  250 characters a second unless the agent asks for a speed.
* A screenshot after a minute or more of quiet works again instead of failing
  for the rest of the task.
* `dvv setup` finds OpenCode, Pi and Claude Code on Windows and writes paths
  they can run. The Connect Claude Code button finds `claude.exe`.
* `dvv open` accepts a machine's saved name as well as its id, and `dvv type`
  takes `--wpm`.
* CI passes again on Rust 1.99, and now tests the agent crates on every
  platform.

## [0.27.5] (2026-09-26)

### Fixed

* macOS release bundles now include the universal `dvv` executable. Release
  checks verify that it runs, contains both architectures and has a valid signature.
* Windows Cargo manifests now use LF on checkout, matching Tauri and preventing
  a false dirty stamp caused by line ending rewrites.
* Release builds require a clean checkout and the committed Cargo lockfile.
  Generated sidecars and installer output no longer affect the dirty stamp.
* Both SSH views support native clipboard copy and paste with Cmd+C/V or
  Ctrl+Shift+C/V. Pasting preserves terminal newline and bracketed paste handling.
* The capture indicator detects a helper that exits unexpectedly, and the same
  session can restart capture. The Windows shortcut fix remains in v0.27.4.
* Corrected the maximum limb ID length for Boundary and included limb identity
  tests in CI.
* Updated codec iteration for the current Rust lints so CI can run its tests.

## [0.27.4] - 2026-09-23

### Fixed

- On Windows, Alt+Tab, Win+Tab, the Windows key and the other system
  shortcuts now reach the remote computer when "Pass system shortcuts to
  remote" is on. Before, the switch showed Captured but Windows kept the
  shortcuts. The keyboard hook was installed inside the application, where
  Windows does not call it while a DeskVNC window is in front, and it was also
  removed on every window activation because WebView2 takes the keyboard focus
  from the window that owns it. The grab now runs in a small helper process
  started from the same executable. It only takes keys while the session
  window is in front, and it ends when pass-through is switched off or the
  application exits.
- Pass-through on Windows also covers Alt+F4, F10, F11 and Ctrl+W. Alt+F4
  closed the session window it was typed into, F10 opened the local menu bar,
  and F11 and Ctrl+W were this application's own menu shortcuts.
- A modifier held down in another application no longer turns a later Tab
  into a grabbed Alt+Tab that the remote never saw the Alt for. Left and right
  Shift, Ctrl and Alt are tracked separately, so releasing one no longer
  clears the other.
- The host dialog's "Capture system shortcuts by default" was saved with the
  profile but never read. A session on that host now starts with pass-through
  on. What the toolbar switch was last set to on that computer still wins.
- The pass-through help text on Windows named Ctrl+Tab and Ctrl+Space. It now
  names Alt+Tab and the Windows key.
- Black and White and Low no longer paint palette indices as grey levels
  after a pixel format switch on servers with Fence support (TigerVNC,
  TurboVNC). The colour map the server sends before answering the guard fence
  was being discarded as stale.
- Black and White mode no longer flickers at scaled sizes. Grey levels are
  now worked out per remote pixel and then filtered, rather than the other way
  round, so a one unit change in one pixel cannot flip a run of screen pixels
  between two levels. The 1-bit dither is anchored to the desktop rather than
  the window.

## [0.27.3] - 2026-09-21

### Added

- DeskVNC now includes the Boundary support transport and the macOS DeskVNC
  Support recipient app in the same source checkout and release workflow.
- Attended support can use a temporary numeric code when a shared or private
  Boundary code service is configured.

### Fixed

- Pasting into an SSH side terminal now captures keyboard, context menu and
  system paste events before the xterm input element handles them, then sends
  the text through the SSH input channel. Reported in issue #2.

## [0.27.2] - 2026-09-14

### Fixed

- **Scrolling ran backwards in every session, on every platform.** The wheel
  delta a webview reports has already been resolved by the operating system:
  macOS reports one sign with natural scrolling on and the other with it off,
  and Windows reports its own. Forwarding that delta unchanged is what makes a
  gesture on the remote desktop agree with the same gesture in every local
  window, and the input handler negated it instead. The preference controlling
  that negation defaults on, so this was not a minority with an unusual setting,
  it was everybody. The test that covered scrolling passed throughout, because
  it ran on the class default while a real session ran on the preference
  default and the two disagreed; they now agree, and three tests cover the
  setting a session actually runs with. The preference survives, relabelled:
  turning it off reverses the direction on the remote only, for anyone who
  wants that. Reported in #1.
- **The toolbar's fullscreen button advertised a shortcut that does nothing.**
  It showed Ctrl or Cmd plus Alt plus Enter, which is bound nowhere, so
  pressing it typed into the remote desktop instead. The accelerator belongs to
  the View menu item: F11 on Windows and Linux, Cmd+Ctrl+F on macOS. Both the
  tooltip and the About window's shortcut list now read it from one constant,
  so neither can drift from the menu again. Reported in #1.
- **That same button left the menu bar on screen** while F11 hid it, so the two
  ways to do one thing produced two different screens. It toggled the window
  straight from the webview and skipped the backend helper that hides the menu
  on the way in and restores it on the way out. It goes through that helper
  now, and falls back to the plain window toggle if the session has already
  gone. Reported in #1.
- **Disconnect wore a power symbol.** On a remote desktop that reads as an
  offer to shut the remote machine down, which is not a thing anybody should
  have to guess about with their hand on the mouse. It is an arrow leaving a
  frame now, and the tooltip says the machine keeps running. Reported in #1.
- **Windows CI could not run the PuTTY key tests.** The fixture directory was
  resolved from `XDG_CACHE_HOME` or `HOME` and panicked when neither was set,
  which on Windows is always: it has `USERPROFILE`. Every Windows run went red
  on the one suite whose subject, PuTTY key files, mostly comes from Windows.
  It now falls back to the local application data directory, then to the
  platform temporary directory, and it still refuses to write fixtures
  anywhere inside the repository.

### Note on the version

Patch. Nothing stored changes, the IPC contract is untouched, and no protocol
behaviour moves. One preference changes meaning rather than name: the wheel is
no longer inverted by default, so anyone who had worked around the inversion by
turning "natural scrolling" off should turn it back on.

## [0.27.1] - 2026-09-08

### Fixed

- **Claude Code could not connect to the agent server.** `dvv mcp` spoke
  only the 2026-07-28 revision of MCP, which opens with `server/discover`,
  and answered the `initialize` handshake that Claude Code and every client
  built on the official SDKs send first with method not found. The one-click
  registration in the app therefore produced a server that no installed
  client could reach, and `claude mcp list` showed it as failed. The server
  now answers `initialize` for every earlier revision (2024-11-05 through
  2025-11-25), echoing the revision the client asked for and offering the
  newest it knows to a client asking for one it does not, and takes the
  `initialized` notification in silence as the specification requires. Over
  HTTP, a request under one of those revisions is served without the
  `Mcp-Method` and `Mcp-Name` headers that only 2026-07-28 defines, and its
  `MCP-Protocol-Version` header is accepted with the revision it names. A
  request that claims 2026-07-28 is still held to that revision's rules.
  `tools/list` and `tools/call` are the same shape under every revision, so
  nothing else changes on the wire. Verified with Claude Code's own health
  check against the installed build.

### Note on the version

Patch. Nothing stored changes and the shell to webview contract is untouched.
The MCP surface gains a handshake it used to refuse, which is additive.

## [0.27.0] - 2026-09-08

Typing into a terminal on a LAN Windows desktop felt like typing over a
satellite link. Measured with the new trace (`DVV_TRACE_PROTOCOL=1` now also
stamps the webview's own timeline: key seen by JavaScript, frame received,
frame applied, frame drawn), a keystroke took a median 370 ms from the OS key
event to the painted echo, and 440 ms at the slow end, on an 8 ms link. Two
causes, both in the client.

### Fixed

- The once a second round-trip probe cost a whole screen. On a server
  without Fence the client times the link by asking, non-incrementally, for
  one pixel. Both of the author's Windows servers answer any non-incremental
  request with the entire desktop, and the pipelined request behind it with
  the entire desktop again: 136 rects and 3.7 MB decoded, twice, every quiet
  second, on a still text screen. The probe now notices that its answer was
  most of the screen twice running and switches itself off for the session;
  the passive readout that already existed carries the round-trip figure
  from then on. Over a 576 second session before the change the probe went
  out 171 times and 311 full-screen repaints came back for it. After, one
  probe and none.

- JPEG tiles were decoded on the webview's main thread. Each of those
  full-screen repaints took 89 to 116 ms inside `createImageBitmap`, on the
  thread that also has to notice the next keystroke; a keydown posted during
  one waited 63 ms to be seen by JavaScript at all. The shell now decodes
  JPEG rects natively (zune-jpeg, already in the tree for thumbnails) on the
  event forwarding task, before the update crosses into the webview. The
  same 136-rect screen applies in 1 to 3 ms as RGBA and costs about 4 ms
  more to cross the IPC. The webview decoder stays as the fallback for a
  tile that will not decode or whose size disagrees with its rect, so the
  wire format is unchanged. The agent mirror is fed from the same rects and
  gets pixels without a decoder of its own.

After both, the same keystrokes on the same host: median 51 ms from the OS
key event to the painted echo, 111 ms at the slow end, of which 30 to 40 ms
is the server noticing the change and encoding it. The client's share is
about 16 ms to the socket and 5 to 10 ms from the frame arriving to the
pixel.

- **Cmd+V did nothing in the app's own text fields on macOS, and neither did
  dictation.** Wispr Flow and its relatives insert a transcript by writing it
  to the clipboard and posting Cmd+V, and that paste never landed in a host
  name, a Connect box or a search field, while typed keys did. The menu bar
  was built without an Edit menu. A WKWebView does not perform Cmd+X, C, V, A
  or Z by itself: a key equivalent the page leaves alone is offered to the
  main menu, and the paste happens only when a Paste item with that key
  equivalent is there to send it back. The Edit menu now carries the six
  standard items. A session is unaffected, since its keyboard hook takes the
  forwarded chord before the menu is consulted, so pass-through still pastes
  on the remote and never locally.

- **Dictation now reaches the remote desktop from a Mac.** With pass-through
  off (the default), a Cmd chord is left to macOS so that Cmd+Tab keeps
  switching local windows, and that included Cmd+V: the session neither
  forwarded it nor did anything with the paste it produced, measured on the
  wire as no packet at all. Wispr Flow delivers every transcript that way,
  by writing the clipboard and posting Cmd+V, so nothing dictated at a
  session ever arrived; Ctrl+V, which is forwarded with a clipboard push
  ahead of it, was the only paste that worked. The paste that lands on the
  session's capture element is now typed on the remote, one key per
  character, which works in a field or a terminal on any remote system and
  needs no clipboard support on the server. Edit ▸ Paste picked with the
  mouse does the same. Preferences ▸ Input ▸ "Type a paste that stays on
  this Mac into the remote" switches it off for anyone who would rather such
  a paste stay local. It is on by default. Line breaks and tabs in typed
  text now go out as Return and Tab. A newline used to be sent as keysym
  0x0a, which no server maps, so a dictated paragraph arrived with its lines
  run together.

- **"Show the remote pointer" was ignored by every new session.** The
  preference was applied by an effect that ran before the session's renderer
  existed, so a fresh session always drew the remote pointer, whatever
  Preferences said, and only changing the setting while the session was open
  made any difference. The renderer now takes the stored value the moment it
  is created.

### Added

- `DVV_TRACE_PROTOCOL=1` marks the webview timeline in the same log as the
  wire trace (`trace_enabled` and `trace_marks` commands, off unless the
  variable is set; a mark costs one boolean test otherwise). `tools/keylatency`
  holds the harness that produced the numbers above: it posts real OS key
  events into the session window, reads the log, and prints one timeline per
  keystroke.

### Note on the version

Minor. Two commands are added to the IPC contract and the frame path now
carries RGBA where it carried JPEG. Nothing stored changes.

## [0.26.4] - 2026-09-08

### Changed

- **The quality presets are named for the trade they make.** They were split
  across two lists, a "Network" one (Auto / LAN / WAN) and a "Quality" one
  (Auto / High / Medium / Low / B&W), which called the same setter with the
  same five values: the same choice twice, in two vocabularies, and neither
  said what picking it costs. One list now, named for the decision: Auto
  (sharp when idle, faster under load), Sharp (best picture, never adapts),
  Balanced, Responsive (softer picture, lowest lag), Black & White. The same
  five values go on the wire, so nothing stored or negotiated changes.

  Auto is the one that does both ends, and 0.26.3 is what made it worth
  choosing: it holds the picture while the client can afford it and steps down
  while the client is genuinely saturated, then comes back. Measured against a
  video playing on a real remote desktop, a right-click menu went from 2208 ms
  to 346 ms with Auto doing that unaided.

### Note on the version

Patch. Labels, and one duplicated list removed. No behaviour, stored data or
protocol change.

## [0.26.3] - 2026-09-08

Measured on the author's machines against a real YouTube video playing on a
1920x1080 Windows desktop, with a harness that posts OS mouse events, reads the
packets off the socket, and watches the screen for the menu to appear.

### Fixed

- **A context menu took over two seconds to open while a video played on the
  remote.** The click was never slow: it reached the server in under 30 ms
  throughout. What was slow was the picture coming back, and two separate
  things caused it.

  The renderer drew every stale video frame in order. It has a per-tile check
  for "has a newer frame already repainted this region", but a video arrives as
  thousands of small dirty rectangles a second whose edges shift frame to
  frame, so they never nest exactly and the coverage set, capped at 256 regions
  for cost, was blown long before it could prove an old tile invisible. The
  queue sat 29 updates deep, about a second and a half, and a right-click menu
  waited behind all of it. Frames are now superseded by their DAMAGE BOX, one
  box per frame rather than thousands of tiles, so tens of boxes decide it and
  the cap is never reached. An older frame whose region a newer one has already
  repainted is dropped; a menu, whose damage box is elsewhere on the screen, is
  kept and drawn with the newest frame. Queue depth fell from 29 to 4 to 6.
  Barriers are unchanged: a CopyRect reads the framebuffer and an H264 rect
  carries decoder state, so the walk still stops at the first update holding
  one.

  The rest was this client's own quality brake refusing to go low enough. The
  duty-cycle cap added in 0.26.0 was capping the ladder at Medium, on the
  stated reasoning that dropping below Medium "would trade picture quality
  against a problem it cannot fix". On real hardware that was wrong: at Medium
  the duty cycle sat between 0.72 and 0.99, meaning almost no time was left for
  the person driving, and the menu took 1359 ms; forced to Low by hand on the
  same video it was 508 ms. The cap now has a second rung. Past 0.85 duty it
  drops to Low; below that it still stops at Medium and keeps the picture, so a
  window drag or an animation is not over-reacted to.

  End to end on Auto, the setting people actually use, with the video playing:
  the menu appears in 346 ms, down from 2208 ms.

### Note on the version

Patch. No stored data change, no new command, no IPC contract change.

## [0.26.2] - 2026-09-07

### Fixed

- **A machine opened by an agent landed in its own window, never in the tab
  strip.** 0.26.1 fixed `dvv open` dialling nothing at all, but did it by
  opening a window, which put every agent session outside the tabs a person
  actually works in. The shell cannot build a tab: the tab strip lives in the
  library webview, and so does the tab-or-window preference, in browser
  storage the shell cannot read. So the plane no longer guesses. It sends the
  library webview the same request a click makes (`library://agent-open`), and
  the webview runs its own `openSession`: it honours the preference,
  de-duplicates against a session already open, and mounts the viewer with the
  code that mounts every other session. The shell then finds the session by
  machine, the lookup it already uses for the window rule, and hands it to the
  agent. If the library window is closed, or does not claim the session within
  five seconds, the shell opens a window instead, so an agent still gets its
  machine.

### Note on the version

Patch. One new shell-to-webview event, no new command, no stored data change.

## [0.26.1] - 2026-09-07

Measured on the author's own machines this time, against two real VNC
servers, with a harness that posts real mouse events and reads the packets
off the socket. Every number below comes from that harness.

### Fixed

- **After every left click the remote pointer jumped to the top-left corner.**
  Clicks landed where they were aimed; the cursor then flew to the corner, and
  a right-click menu opened up there. WebKit dispatches `lostpointercapture`
  with `button = 0` and `clientX/clientY = 0` when the implicit capture taken
  on pointerdown is released, so the release handler read it as an ordinary
  left release at (0,0) and sent it. That event is a state change, not a place
  the pointer went. It now has its own listener, keyed on the event type, that
  keeps the tracked position and reconciles only the buttons. Zero phantom
  packets across every click test since.

- **A click took half a second to a second to reach the socket.** Input went
  out one IPC call per packet, each awaited before the next could be issued,
  and while the webview is drawing that answer takes around 500 ms to come
  back. A click is a press and a release, so it paid twice; a right-click menu
  waited on both. Two changes: everything pending drains into one call
  (`decode_input` has always accepted a body as a sequence of events), and the
  webview no longer waits for any answer before sending the next batch.
  Ordering, the reason it used to wait, is enforced in the shell instead:
  every call carries `x-input-seq` and is admitted once the one before it has
  been queued. Press, release, right-click and the first move of a drag now
  reach the socket in 15 to 65 ms, from 460 to 850 ms.

- **Pointer motion could overtake a press queued after it.** The coalescing
  added in 0.26.0 rewrote a replaced motion packet in place, keeping its old
  slot ahead of a later press. A replacement now moves to the tail.

- **The frame credit scheme from 0.26.0 is gone.** It held frames until the
  webview acknowledged one, buffered up to 64 MB meanwhile, and on overflow
  asked the server for a full-screen repaint, which is a bigger frame, which
  starved the credit again. On a fast LAN server that loop ran every few
  seconds and pinned the session at 13 MB/s and 68 percent duty cycle while
  the picture sat still. Frames go straight through again. The renderer keeps
  the part that helps, a bounded queue that prunes rects a later rect
  repaints, which cannot feed back into the protocol. The per-frame
  acknowledgement, a full IPC round trip competing with input, is gone with it.

- **`dvv open` had not started a session since 0.23.0.** The agent plane asked
  for a tab, and the tab parameters were handed back to a caller that could
  not build one, so every open returned a session id for a session that was
  never dialled. It opens a window now. Restoring the tab is a follow-up that
  needs the library webview to listen for it.

- **Pointer coordinates are logged on the wire** at debug level
  (`RUST_LOG=vnc_core=debug`), which is what made both the corner bug and the
  latency measurable at all.

### Note on the version

Patch: the `frame_ack` command added in 0.26.0 is removed and `send_input`
gains an optional header, both within a release nobody installed (0.26.0 was
never published; its draft is withdrawn). No stored data changed.

## [0.26.0] - 2026-09-06

### Fixed

- **Control of the remote machine was lost whenever its screen played video or
  ran a window animation.** Moving the mouse or typing appeared to do nothing
  for seconds at a time, and the delay scaled with how much of the remote
  screen was changing. A static desktop behaved normally.

  The input was never actually late. Keystrokes and pointer events reached the
  server in microseconds, as they always had. What was late was the picture.
  Frame delivery had no flow control anywhere along its length: the shell
  handed every update it decoded into a Tauri channel with a synchronous send
  that always succeeds, and every queue behind that send was unbounded, ending
  in a promise chain in the renderer that applied each update strictly in
  order and never skipped one. When the remote screen changed faster than the
  webview could draw, the backlog grew for as long as the motion lasted. The
  user was looking at a frame from several seconds ago, so their clicks did
  land, immediately, and they could not see it happen. That reads as a machine
  that has stopped responding.

  It is bounded now, at both ends. The shell keeps at most two frames in
  flight and will not send a third until the renderer acknowledges one, so the
  queue cannot grow behind a webview that is falling behind. Updates that pile
  up while it waits are merged, and then pruned: walking the merged list from
  newest to oldest, any region a later rect is about to repaint is dropped,
  because painting it would be overwritten a moment later anyway. The renderer
  does the same to its own queue. A backlog of thirty video frames collapses
  to roughly the newest one instead of being replayed faithfully and far too
  late. The renderer also no longer starts JPEG decodes for rects it is about
  to discard, which was the largest single cost on the webview's main thread
  during video.

  CopyRect and H.264 rects are never dropped, never reordered, and nothing
  older than one is dropped either. A CopyRect reads pixels an earlier rect
  wrote, and H.264 carries inter-frame state, so both act as hard barriers
  that stop the pruning walk. Getting that wrong corrupts the framebuffer
  rather than merely slowing it down.

- **Pointer motion queued up and then replayed itself.** Motion is produced
  once per animation frame, about every 16 ms, and it was drained one packet
  per IPC round trip through a strictly ordered queue. While the remote screen
  was busy that round trip grew past 16 ms, and from then on the queue grew
  for as long as the mouse kept moving. Every stale position was still
  delivered, so the remote pointer walked the scenic route through places the
  user had left seconds earlier. Keystrokes shared the same queue and
  inherited the whole delay, which is why the keyboard went with the mouse.

  Pure motion now replaces the pending motion packet instead of queueing
  behind it. Presses, releases, wheel clicks and keystrokes keep the strict
  ordering they need, because a press and its release must never be able to
  overtake each other. Dropping a stale position is safe because every pointer
  packet carries its own absolute coordinates, so a later press does not
  depend on an earlier motion packet having arrived. A burst of five hundred
  queued positions now collapses to two.

- **Automatic quality raised the quality when a video started.** The tier
  ladder decided from measured link speed alone. Video on a fast link makes
  the link measure fast, so Auto climbed to its most expensive setting a few
  seconds after playback began and then stayed there, because coming back down
  required a slow-link reading that never arrives on a LAN.

  The controller now also sees how much of each second the session spends
  handling framebuffer updates. Sustained saturation on a link that is
  demonstrably fast means the client is drowning rather than the wire being
  full, and that caps the ladder and asks for the update rate to be governed.
  Downgrades were made faster than upgrades: a load spike now costs about two
  seconds instead of seven, while the slow upgrade side keeps the session from
  oscillating. A recommendation that resolves to the settings already in force
  no longer burns the cooldown that a real downgrade needs.

- **The one mechanism that could reduce the load was switched off by the
  load.** The session's select loop polls the socket before its once-a-second
  timer, and under a continuous stream the socket is always ready, so the
  timer never fired. That timer is the only caller of the quality controller,
  so the client stopped adapting at exactly the moment adaptation mattered.
  The measurement half of that tick now runs between rects while a long update
  streams in. Nothing that changes the wire format is sent from there; a
  quality or pacing change is parked and applied at the next message boundary,
  because switching encodings partway through reading an update risks
  desynchronising the stream.

- **The client had no way to slow the server down.** Continuous updates were
  enabled the moment a server offered them and were never disabled, which
  hands pacing entirely to the server and leaves the client no lever but the
  size of each update. It can now turn continuous updates off and fall back to
  requesting one update at a time, which is the only rate control the protocol
  offers. The handshake for that is careful: a server acknowledging our own
  disable used to be indistinguishable from a fresh offer, which turned the
  stream straight back on, and an acknowledgement that never arrives now
  resumes the pipeline after two seconds rather than stranding the session.

- **Every SSH-tunnelled session paid Nagle's delay on each keystroke.** The
  direct TCP path sets `TCP_NODELAY` deliberately, and has done for a long
  time, with a comment naming the 40 ms stall on mouse movement as the reason.
  The tunnel path does not go through that code at all, and the SSH client
  library leaves the option off by default, so the fix had never applied to a
  tunnelled connection. It does now.

- **A full command queue could drop a key release.** Key events from the
  native shortcut forwarder were sent with a non-blocking send that discards
  the event when the queue is full. Discarding a press loses a keystroke.
  Discarding a release leaves a modifier held down on the remote machine,
  which is the exact failure the release-all-keys safety net exists to
  prevent. Key events now wait for room instead.

### Note on the version

Minor rather than patch. The frontend and the Rust shell now exchange a frame
acknowledgement (`frame_ack`), which adds a command to the IPC contract, and
this project treats any change to that contract as minor even when it is
additive. Nothing about stored data changed, so profiles and settings carry
over untouched.

A renderer that does not send the acknowledgement falls back to a one second
timeout, so the symptom of a mismatched frontend and shell is a session that
runs at about one frame per second rather than an error. The two halves ship
together here.

## [0.25.1] - 2026-09-02

### Fixed

- **An SSH terminal could attach at 80x24 and stay there.** A remote shell,
  and any tmux session attached in it, behaved as though it were on a small
  low-resolution screen: a full-screen program drew into a corner of a much
  larger window. The terminal reports its real size to the remote once the
  connection completes, but it was reading a measurement taken at mount, and
  when the pane had not finished laying out at that instant (a timing the
  native window hit and a browser did not) that measurement was the empty
  80x24 default. Nothing re-measured, so the stale size was what the remote
  heard for the whole session. It now measures against the settled layout at
  the moment it connects, and registers its resize handler before the first
  measurement so a later size change reaches the remote too. The terminal
  fills its window like any other, and tmux attaches at the real size.

Patch-shaped but tagged minor for the one visible behaviour change: an SSH
session without a multiplexer now echoes what you type, where before it showed
nothing.

### Fixed

- **Typing was invisible in a plain SSH shell.** The terminal asked the remote
  for a raw line discipline (no echo, no cooking), on the theory that the
  local emulator echoes keystrokes itself. It does not: xterm.js renders what
  the server sends and nothing else, so with the remote echo turned off,
  nothing echoed at all and every keystroke vanished. The remote now echoes
  and cooks the line the way it does for `ssh`, so a shell prompt behaves like
  a shell prompt: characters appear, Backspace rubs one out, Ctrl-C shows as
  `^C`. A full-screen program (an editor, tmux) still takes the terminal raw
  itself when it starts, so nothing about them changes.

  This was hidden for a long time because the default profile attaches a
  multiplexer, and tmux and psmux draw their own screen and so echo whatever
  the mode. Only a session that fell back to a bare login shell, a host with
  no multiplexer found, ever showed the blank line.

### Note on "no multiplexer found" with WSL

If a host reports no multiplexer even though tmux is installed, check whether
"Connect inside WSL" is ticked for it in the host editor. That option wraps
every command in `wsl.exe`, which is right for a Windows host you reach over
OpenSSH and land in PowerShell on. It is wrong for a host whose SSH already
drops you into a Linux shell (a Linux box, or a Windows box whose SSH default
shell is bash): the wrapper then re-enters WSL from inside it, the probe
fails, and tmux is not found. Untick it and the multiplexer is detected
normally.

## [0.24.0] - 2026-08-31

Minor: opening an SSH machine for the first time asks whether to trust it,
instead of refusing and telling you why in a sentence with no button on it.

### Added

- **A Trust button on first contact with an SSH machine.** Connecting to a
  machine nobody here has met before now shows its fingerprint, the command
  to check it against on the server, and a button that trusts it and connects.
  It is the same dialog the tunnel and the Files panel have always used, and
  the same saved key: trust a machine once and its terminal, its files and its
  tunnel are all covered.

  The decision happens before the session starts, and only for a machine with
  no saved key: that costs one key exchange with no sign-in attempt behind it,
  and a machine you have connected to before costs nothing at all.

  The dialog says "this machine" or "the SSH gateway" depending on which one
  is presenting the key, because trusting the server in front of a machine is
  not the same as trusting the machine.

### Fixed

- **An unknown host key was a dead end.** The message named the machine and
  printed the fingerprint, and the only button was Close. Nothing anywhere in
  the interface would have trusted the key, so the machine could not be opened
  at all.

- **Long text ran off the side of the disconnect panel.** An SSH fingerprint
  is forty-odd characters with no space or hyphen in it, and nothing told the
  panel it could break inside a word. The panel now wraps it, and does the
  same for a long machine name in the title.

- **Two SSH messages arrived as raw core text.** An untrusted key and a
  changed key both landed in the panel verbatim, fingerprint and all. They now
  say what happened and what to do about it: reconnect to see the fingerprint
  and decide, or forget the saved key if you know it legitimately changed.

## [0.23.0] - 2026-08-31

Minor: signing in to an SSH machine with a key is an ordinary thing to want,
and it stopped being an expert setting. The choice between a password and a
key sits in the main form now, and choosing the key is a pick from a list or a
Browse button instead of a path typed from memory.

### Changed

- **Password or key is the second thing you decide, right under the user
  name.** It used to live inside Advanced, under a heading about ssh-agents,
  which is a fine place for it if you already knew it was there. Most people
  want one of two things, a password or a key, and now they are three buttons
  at the top of the form beside the box the choice gives meaning to. The
  passphrase box relabels itself when you pick a key, because it is the same
  keychain slot either way and only the label was ever wrong.

### Added

- **The keys you already have, in a list.** The editor reads the names of the
  private keys in your `.ssh` folder and offers them, with the algorithm and
  the comment from the public half so two generated names are tellable apart.
  A key that is protected says so, and the field says where to put the
  passphrase. None of the key itself is read: the file is opened far enough to
  tell a private key from a `known_hosts` and closed again, and it is still
  the Rust side that reads it for real when you connect.

- **A Browse button.** For the key on a USB stick, or anywhere else that is
  not `.ssh`. The dialog opens at your `.ssh` folder, which macOS and Windows
  both hide from an ordinary Open dialog. The path box is still there for
  anyone who would rather type it, and it appears on its own for a path that
  is not one of the listed keys, so a browsed path is always visible and
  always editable.

### Fixed

- **`~/.ssh/id_ed25519` did not work when you typed it.** A shell expands the
  `~` before a program ever sees it, and a path typed into a text box has no
  shell in front of it, so the app went looking for a directory called `~` and
  told you there was no such file. Every piece of SSH documentation writes the
  path that way, including this app's own placeholder. It is expanded now.

- **A terminal opened beside a session in a tab could not connect.** The
  window that holds your tabs was never granted the remote-shell commands, so
  the call was refused before it reached any code that could explain itself.
  It only worked when the session had its own window.

## [0.22.0] - 2026-08-29

Minor: the three things an agent was told it could not do yet, it can do now.
It opens a machine on its own, it gets an answer back from a command it ran,
and it can read your machine library to know what there is to open. The
connect instructions carry the real path to the binary instead of a
placeholder, and there is a button that does the registration for you.

### Added

- **An agent can open one of your machines itself.** It names a saved machine
  or an endpoint and the session opens as a tab in your window, with a pane, a
  badge saying an agent is driving it, and the control that takes the wheel
  back. It goes through the same call your click goes through, which is why it
  looks like an ordinary session: it is one. The password comes out of the
  keychain on the far side of that call, exactly as it does for a click, so an
  agent names a machine and never a secret. It still cannot supply one and
  still cannot read one.

- **An agent can read your machine library.** What is saved and what discovery
  has found, with the protocol and whether a credential is stored, never the
  credential. It needs that capability on its grant, and without it the answer
  is the refusal rather than an empty list, so an empty answer means the
  library really is empty.

- **A button that registers the server with Claude Code.** It runs the command
  for you and says what came of it: registered, already registered, Claude
  Code is not installed, it refused and here is what it said. The lines to
  copy are still there, folded away, for anybody driving a different agent or
  wanting to read what the button did.

- **The connect instructions carry the real path.** An installed copy ships
  `dvv` inside the bundle, signed and notarised with everything else, and
  reports where it is, so every line in the modal is complete and runnable
  with nothing left to edit. A development build has no bundle to read it out
  of, says so in a sentence, and shows an obvious placeholder rather than
  inventing a path that would be right on one machine and wrong everywhere
  else.

### Fixed

- **A command an agent ran over SSH never answered.** The command ran, the
  exit status came back from the far side, and the reply was dropped on the
  way to the socket. The agent saw a timeout saying the command might still be
  running, on a command that had already finished. It gets the real answer now.

- **The tool descriptions claimed three things were not built.** They said
  opening a machine, listing the library and reading a command's output all
  reported not implemented. Two of those had been built and the sentence was
  never updated, which is worse than a missing feature: an agent reads that
  and does not try. The third is genuinely not served, and now says why and
  what to use instead.

## [0.21.0] - 2026-08-28

Minor: an agent can reach the application over HTTP as well as over a pipe, a
screenshot arrives as a picture rather than as text, and there is somewhere in
the interface to find all of it. The IPC contract gains fields, which is what
makes this a minor rather than a patch.

### Added

- **An AI Agents button, above Preferences, that gets somebody connected in
  about a minute.** It is the one piece of agent interface that exists while
  the plane is switched off, because the plane being invisible until you want
  it is right and leaves exactly one problem: nobody can find it. So the modal
  is the door. With the plane off it offers the switch and nothing else, on
  purpose: registering an agent against a socket that does not exist teaches
  people the feature is broken. With it on, it offers the lines to paste, a
  command to check the result, and an honest list of what an agent can and
  cannot do yet.

- **Reach it over HTTP, not only over a pipe.** Some agents cannot spawn a
  process: a hosted assistant, something in a container, something on another
  machine you own. `dvv mcp --http` listens on `127.0.0.1:7333` and prints the
  registration line with your token already in it.

  It listens on loopback and asks for a token even there. That is not
  belt and braces: any web page open in your browser can reach a port on your
  own machine, so a local listener without a token is a service every site you
  visit can drive. Requests carrying a browser `Origin` are refused for the
  same reason. Binding anywhere other than loopback takes its own flag and
  says plainly what it just exposed.

- **A screenshot is a picture now.** Reading a desktop returns a real image
  block, so a model can look at it, with the region, the dimensions and the
  scale beside it: that is what turns a point on the picture back into a
  coordinate on the remote. It used to arrive as several thousand characters
  of text, which is not something anything can look at.

- **A line saying who is driving what.** How many agents are connected, how
  many machines they are holding right now, and how many sessions are open in
  total, reading as "2 agents driving 5 of 11". Driving means an agent is
  holding the controls, not merely watching, because those are different
  things and only one of them is worth interrupting. It can be switched off
  under Preferences ▸ Agents, and neither the line nor the tab exists at all
  until the plane is on.

### Fixed

- **Reading only what changed re-read the whole screen.** The crop was taken
  from a rectangle drawn around every change at once, so two small changes in
  opposite corners covered everything between them, and asking for the cheap
  read fetched a whole desktop. It now crops to the changes themselves.

- **A screen read could not tell it was looking at a stale picture.** The
  answer carried a fixed geometry number instead of the real one, so a read
  taken across a resize looked current. It now carries the real one and a
  stale read is refused by name.

## [0.20.0] - 2026-08-28

Minor: an AI agent can now drive the machines this application has open,
over MCP or a command line, while a person watches and can take the wheel
back at any moment. Nothing changes for anyone who does not switch it on,
and it is off by default. The IPC contract gains commands and events, which
is what makes this a minor rather than a patch.

### Added

- **An agent plane, and the application is the thing that already has your
  machines open.** A new `dvv` binary speaks the Model Context Protocol on
  its standard input and output, so an assistant that knows how to load an
  MCP server can point, type, scroll and read on a real desktop or a real
  terminal. `dvv doctor` prints the exact line to install it. The same
  surface is a command line: `dvv limbs`, `dvv click`, `dvv type`,
  `dvv screen`, `dvv watch`, all with `--json` for a script.

  It attaches to the sessions DeskVNCViewer already has, rather than
  dialling out on its own. That is deliberate. The credential stays in the
  keychain, an agent cannot read one and cannot ask for one, and the
  machine an agent is driving is a machine you opened and can see.

  Off by default. With the setting off, no socket is created, no task is
  spawned, and the build is the one that shipped before. Turning it on
  needs no restart.

- **Watch it happen, and take over without asking.** A pane an agent is
  driving says so, in a badge that reads across a wall of twelve, and says
  what the agent is doing right now. A strip along the bottom of the
  library window shows every driven machine at once, including ones this
  window has never had a pane for.

  Clicking into a pane takes control. So does the stop button. Neither is a
  request and neither needs the agent's cooperation: a person outranks an
  agent, so the keyboard is released and the agent's next instruction is
  refused before it reaches the wire. The badge clears on the same frame as
  the click rather than after a round trip, because a stop button that
  spins for two seconds is not a stop button.

- **Several machines at once, of different kinds.** VNC, RDP and SSH limbs
  are driven side by side, so an agent can read a build log in a terminal
  and click through a dialog on a Windows box in the same task. The
  concurrent limit is four, and it is four because that is what the shared
  decode budget measures out at, not because four is a round number.

- **A screenshot an agent can act on.** Reading a screen returns the changed
  region by default rather than a whole frame, at native resolution, with
  the exact transform needed to turn a coordinate in the image back into a
  coordinate on the remote. Open H.264 is negotiated away first for any
  session an agent is looking at, because the decoder that makes it fast
  lives in the window and a picture assembled without it would be stale in
  exactly the region that is moving.

- **A command with a real exit code.** Running something on an SSH limb
  opens a channel of its own, so the status is the one the remote's own
  shell produced and delivered over SSH. A signal is reported as a signal
  and never as a number. Output is bounded, and when it is cut the answer
  says how many bytes and lines went missing rather than trimming in
  silence.

### Fixed

- **A held mouse button survived losing focus on a VNC session.** The
  release path let go of every key and no button, and the RFB protocol
  holds the last button state it was told, so a drag interrupted by a
  window losing focus finished wherever the pointer next went instead of
  being cancelled. A file dragged at that moment landed somewhere nobody
  chose. The RDP side had already been fixed; the VNC side now matches it,
  including releasing buttons before keys so a gesture ends the way it
  began.

- **Closing one library window stopped the other one finding machines.**
  Discovery held a single browse for the whole application, and the first
  window to close cancelled it for every window still open, with no error
  anywhere. The Nearby list simply stopped. It is now counted per window.

- **A second network scan is refused by name.** It already refused, but the
  message named nothing, so a caller could not tell which scan was in the
  way. It now says which subnet, when it started, and which window owns it.

- **The terminal bell never rang.** It was recognised, translated and
  serialised, and never once produced. It now rings, and does not ring for
  the `BEL` that ends a window title sequence, which shells write on every
  prompt.

## [0.19.0] - 2026-08-26

Minor: a tab can now be divided into panes, so several machines are on
screen at once. Nothing stored changes shape and no command gains a
field, but a tab stops being a synonym for a session, which is a change
to what the frontend means by both.

### Added

- **Split a tab into panes, and see several machines at once.** A tab
  used to hold one session filling the window. It can now be divided,
  the way tmux divides a terminal: split right, split down, split either
  of the results again, and drag the dividers to give each machine the
  room it needs. VNC, RDP and SSH mix freely, so a desktop can sit
  beside a shell on the box serving it.

  Splitting leaves an empty pane offering the two things anyone would
  want in it. Either connect something new, by saved host or by typing
  an address, or move a session that is already open, including one from
  another tab. Moving does not reconnect: the viewer is mounted once and
  the layout only decides where its box goes, so a machine dragged from
  one pane to another does not drop a frame, let alone the connection.

  `⌘⌥D` splits right and `⌘⌥⇧D` splits down. `⌘⌥` with an arrow key
  moves to the pane in that direction, chosen by what is actually beside
  it on screen rather than by how the splits happen to nest, which is
  the difference between a shortcut you can aim and one you have to
  think about. `⌘⌥W` closes a pane, `⌘⌥=` gives them all an equal share,
  and the whole set is on the Window menu with the same accelerators.
  The session toolbar grew two buttons for it.

  Splitting a pane halves that pane and nothing else, so a fourth
  machine does not rearrange the three already placed. Splitting twice
  along the same axis gives one row of three rather than a row nested
  inside a row, which is what makes dragging the middle divider move two
  neighbours instead of reflowing half the layout.

- **Ready made grids, and a group that remembers how you arranged it.**
  Window ▸ Arrange lays the tab in front out as 2, 3, 4, 6, 8, 9 or 12
  panes in one go, rather than splitting a wall of machines into
  existence one divider at a time. Whatever is already connected is kept
  and re-placed, and the rest of the panes come up empty.

  A group in the sidebar answers a secondary click with **Open as grid**,
  which connects every host in it at once and lays them out together. The
  panes appear first and fill as each connection answers, since half a
  dozen machines will not finish dialling in any particular order.

  Arrange them how you like, then **Save this layout to group**. From
  then on that group opens exactly as you left it, down to where the
  dividers sat, and the menu says so. A group that has never been
  arranged opens as an even grid in library order, which is the thing you
  then rearrange and save, so an arrangement is something a group picks
  up rather than something it has to be given first. **Forget saved
  layout** puts it back to a plain grid.

  What is remembered is the hosts, not the sessions, so it survives
  quitting the app. A saved arrangement that has drifted from its group
  (a host deleted, or new ones added) opens what still matches and says
  that it did, rather than quietly opening the wrong set of machines.

- **Each pane has a title bar once a tab holds more than one.** It names
  the machine, carries its connection status, maximises that pane and
  closes it. Drag it onto another pane and the two trade places, which is
  a swap rather than an insert: both boxes stay exactly where they are,
  so nothing else on screen jumps to make room. A single pane shows none
  of this and stays full bleed.

- **Maximise a pane and put it back**, from its title bar, by double
  clicking that bar, with `⌘⌥Z`, or from Window ▸ Maximise Pane. The
  layout underneath is untouched while a pane is blown up: the others
  keep their boxes, so they keep their framebuffers and come back
  instantly rather than reconnecting or redrawing from scratch.

### Changed

- **Only the pane you last clicked in holds the keyboard.** A window has
  one keyboard, one menu bar, one clipboard and one drag-and-drop
  target, and a split puts several sessions in front of you at once, so
  those had to stop following "which session is on screen" and start
  following "which pane has the focus". The focused pane is ringed in
  the accent colour, the menu bar shows that session's settings, files
  dropped on the window go to that machine, and the toolbar belongs to
  it and stays inside it. Every other pane keeps drawing, keeps taking
  frames, and stays connected.

  A first click into an unfocused pane moves the focus and is not passed
  on to the remote desktop. That is deliberate: the alternative is a
  stray click landing on a machine you were not typing at a moment ago.

- An RDP session opened into a pane asks the server for a desktop the
  size of that pane, rather than the size of the whole window and then
  resizing once the canvas measured itself.

### Fixed

- A shell keyboard shortcut ran twice for one keystroke whenever a
  session had the keyboard. The session's own hook answers first and
  calls `preventDefault`, but it does not stop the event, so it reached
  the shell's listener as well. This never showed up while the only such
  shortcuts were "switch to tab N", which lands in the same place
  however many times it runs.

- The toolbar's own button could not bring it back in a split. A pane
  too narrow for the open bar puts it away, and that was written as an
  override on what gets drawn rather than as a nudge: pressing the
  chevron cleared the flag, the override put it straight back, and the
  one control whose job is to recall the toolbar did nothing at all.
  Narrowing a pane now collapses the bar once and then leaves it alone,
  so asking for it works. In a pane it genuinely does not fit, an
  expanded toolbar will overhang its neighbour, which is the lesser of
  the two problems and is undone by collapsing it again.

- **The session toolbar ran off the side of its pane, and off the side of
  the window with it.** It is one flex row of two dozen controls, laid
  out with nothing to stop it growing, and clamping its top-left corner
  keeps the left of it on screen without keeping all of it on screen, so
  the controls at the far end were simply out of reach. Given a width to
  work within it now folds onto a second row, which the pill was always
  able to do and was never asked to.

- **A stray Paste menu came back over the tab strip.** The webview builds
  its editing menu from whatever is FOCUSED rather than from what was
  clicked, which is what `lib/contextMenu.ts` exists to deal with, and
  splitting a pane started leaving a real search box focused for as long
  as that pane sat empty. A field focused as a courtesy rather than by
  choice now lets go when a secondary click lands somewhere else, and
  when its pane stops being the one in use. A field the user deliberately
  clicked into keeps both its focus and its menu.

- The remote pointer could land somewhere other than where the mouse
  was. The panes are laid out against a measured box, and that box was
  measured with a `ResizeObserver`, which reports a change of size and
  says nothing about a change of position. The tab strip appears the
  moment the first session connects and pushes the whole layout down, so
  the recorded origin could stay at the top of the window while the
  panes really began below the strip. Pane rectangles are derived from
  it, the canvas fills its pane, and the pointer is mapped through the
  canvas's own rectangle, so the error carried all the way to the remote
  desktop: clicks landed on whatever was under the offset position
  rather than under the cursor. The box is now re-measured after every
  render as well, which is what catches a move.

## [0.18.0] - 2026-08-26

Minor: a new SSH authentication format, and two user-visible changes to
how a session looks in the Library. Nothing stored changes shape, no
thumbnail already on disk needs rewriting, and no command or event gains
a field: a PuTTY key is named by the same `keyPath` an OpenSSH key
already was.

### Added

- **PuTTY private keys (`.ppk`) now work anywhere a key file is
  accepted.** Point "Private key path" at a `.ppk` and it connects. This
  covers the remote shell, the SFTP file panel and the SSH tunnel, since
  all three authenticate through the same place.

  Versions 2 and 3 are both read, encrypted or not, for RSA, Ed25519 and
  ECDSA on the NIST P-256, P-384 and P-521 curves. Version 3 keys go
  through Argon2 as PuTTY specifies, with the parameters recorded in the
  file rather than assumed. The format is detected by reading the file,
  not by its extension, so a key that lost its suffix somewhere between
  Windows and here still works.

  The MAC every `.ppk` carries is verified before the key is used, which
  is also what tells a wrong passphrase apart from a damaged file, so the
  error says which one it was instead of guessing.

  DSA (`ssh-dss`) keys are refused with a message explaining why: the
  algorithm is obsolete, OpenSSH disabled it in 7.0 and removed it in
  9.8, and nothing in this build can produce a DSA signature. Accepting
  the file would only move the failure to the handshake, where nothing
  would point at the algorithm.

  Nothing new is vendored for this. The parser is about 400 lines in
  `ssh-transport`, and the crypto it needs was already in the build.

### Changed

- **Library thumbnails for SSH sessions now carry the terminal's colour.**
  A shell tile used to be flat theme foreground on theme background: the
  thumbnail was drawn from the text of each row and every attribute the
  cells carried was thrown away with it. Beside a VNC or RDP tile, which
  is literal framebuffer pixels, it read as a grey wall of text and told
  you very little about which machine you were looking at.

  The capture now walks the visible grid cell by cell and paints what
  each one says: foreground and background through all three of xterm's
  colour modes (default, the 256 colour palette, 24-bit true colour),
  plus inverse, bold, dim, italic, underline and strikethrough. The
  sixteen ANSI slots come from the app's own theme, the same ones the
  live terminal uses, so the tile and the session it came from agree.
  Cells sharing a colour are batched into one fill, so a full grid still
  costs a few dozen draws per row rather than one per cell.

### Fixed

- **A Library tile showed the desktop upside down while its session was
  live.** With "Live previews" on, a connected VNC or RDP tile flipped
  vertically the moment the first preview frame arrived, and flipped back
  when the session ended and the saved thumbnail took over.

  The two readbacks take different routes to the same pixels. The
  thumbnail capture attaches the frame texture to a framebuffer object and
  reads it with no draw, so rows come back in upload order, top-down. The
  preview renders the frame through the quad program into a small target
  first, to downscale it on the GPU. That draw maps the top of the desktop
  to the top of clip space, which is what the screen wants, but
  `readPixels` reads from the lower left, so the top scanline was the last
  row returned and every preview came back mirrored. The preview draw now
  samples the source bottom-up, which cancels the flip in the sampler
  rather than paying for a row reversing copy after the read.

## [0.17.3] - 2026-08-26

Patch: one fix. Nothing stored changes and no command or event gains a
field.

### Fixed

- **A terminal opened, printed its attach command, and then sat there.**
  The session connected, the prompt appeared, and the line that attaches
  to tmux was typed out in full and never run, so nothing happened and
  the terminal waited at the shell prompt.

  The line was terminated with a line feed. A terminal sends a carriage
  return when Enter is pressed, and that is what the shell on the far
  side waits for. `cmd.exe` on a Windows host therefore never saw a
  completed line at all. A POSIX shell only tolerated it because its line
  discipline happened to be translating one to the other, so the same
  code could look correct on one host and do nothing on another. The line
  now ends the way a keypress ends it.


## [0.17.2] - 2026-08-26

Patch: one frontend fix. Nothing stored changes and no command or event
gains a field.

### Fixed

- **Clicking a tab occasionally showed a Paste menu.** The click was
  never the cause: a secondary click anywhere in the window produced it,
  and on macOS both Ctrl+click and a two-finger trackpad tap count as
  one, so it was easy to do by accident.

  What made it a *paste* menu was where the focus was. Both kinds of
  session keep a focused, editable element to own keyboard input: a VNC
  or RDP session has the transparent composition overlay that dictation
  and IME need in the accessibility tree, and an SSH session has the
  terminal's own hidden input. A webview picks its context menu from the
  **focused** element rather than the clicked one, so with either of
  those focused the editing menu appeared over the tab strip, the
  toolbar, anywhere at all. It needed a session to be open, which is also
  the only time there are tabs to click, which is why it seemed
  intermittent.

  The native menu is now suppressed everywhere except a genuine text
  field, where Cut, Copy and Paste are the point. The session canvas
  still owns the right click it forwards to the remote desktop.


## [0.17.1] - 2026-08-26

Patch: behaviour only. Nothing stored changes shape and no command or
event gains a field.

### Fixed

- **Detaching from tmux or psmux hung up the connection.** `Ctrl-B D`
  ended the whole session instead of returning to the remote prompt.

  The attach command was run as the SSH command itself, which ties the
  connection's life to the multiplexer: the moment it exits, the channel
  closes and the connection goes with it. That is what
  `ssh -t host tmux attach` does, and it is not what anyone wants from a
  terminal. A login shell now starts and the attach is typed into it, so
  detaching behaves like `ssh host` followed by `tmux attach`: back at
  the remote prompt, still connected, free to reattach or do something
  else.

  The previous release only changed the wording of the message. The
  session still ended, which is not a fix.

- **A saved SSH password was ignored unless the profile also said to use
  one.** A host with a password in the keychain still failed with "the
  ssh agent holds no identities", because authentication was an
  exclusive choice and the default was the agent.

  Every real SSH client treats authentication as a preference order, and
  this one now does too: the configured method is tried first, then
  whatever else there is material for. Saving a password is enough to
  make it work, whatever the setting says. A method with nothing behind
  it is skipped rather than attempted and refused, which would burn a
  try against servers that count them.

- **A profile's startup command never ran.** It was stored and read and
  then never reached the far side. It now runs inside the multiplexer,
  so it is as persistent as the rest of the session, and is covered by
  tests.


## [0.17.0] - 2026-08-26

Minor rather than patch under the sub-1.0 rule in this file's own header:
the `ssh_settings` blob gains two more fields and there is a new command.

### Added

- **Connect straight into WSL.** A Windows host can be set to enter a WSL
  distribution instead of its native shell, and attach to tmux **inside**
  the distribution.

  That last word is the whole point. The multiplexer a WSL user cares
  about lives in the distribution, not on the Windows side, so the probe
  runs in there too. A probe that asked Windows whether it had tmux would
  be answering for the wrong machine, and would answer "no" on a box
  whose WSL has had tmux for years.

  The distribution can be detected rather than typed: where a host has
  saved credentials, the editor asks it which ones it has and offers
  them. Where it cannot ask, for a host with no WSL or no saved
  credential, a name can be typed instead, and a blank one means the
  default distribution. None of that is treated as an error, because
  none of it is one.

- **An SSH host tile shows its terminal.** It fell back to the
  hashed-colour placeholder before, because a terminal has no framebuffer
  to snapshot. The visible buffer is now drawn to an image and stored the
  same way a desktop's thumbnail is, so an SSH host looks alive in the
  Library like every other host. The store's existing downscale is reused
  rather than a second one invented.


## [0.16.1] - 2026-08-26

Patch rather than minor: nothing stored changes shape and no command or
event gains a field. The one contract addition is a new value in the
`symbol` vocabulary, which the contract already specifies is to be
ignored when unrecognised, so it cannot break a webview that predates it.

### Fixed

- **A terminal used only the top-left corner of its window.** The remote
  stayed at the size the profile was saved with, usually 80 by 24, so a
  full-screen program drew into a small box and left the rest of the
  window empty.

  The terminal measures itself the moment it appears and sends its size
  immediately, but the session is still connecting then: a dial, a key
  exchange, authentication, the multiplexer probe and a pty request all
  have to finish first. That first message arrived before there was
  anything to receive it and was dropped, and nothing sent another. The
  size is now sent again once the session connects, which also covers a
  reconnect, where the far side is a new pty that has never been told
  anything.

- **Detaching from tmux or psmux looked like a failure.** `Ctrl-B D`
  reported "the remote shell exited", because detaching makes the attach
  command exit cleanly and at that level a detach and typing `exit` are
  the same event.

  They mean opposite things to the person watching, and the multiplexer
  is what tells them apart: with one attached, a clean exit means the
  session is still running on the remote. It now says so. It deliberately
  does not reconnect on its own, because reattaching someone who has just
  asked to detach would make detaching impossible.


## [0.16.0] - 2026-08-26

Minor rather than patch under the sub-1.0 rule in this file's own header:
the `ssh_settings` blob gains two fields. The release exists for the fix
below, which made SSH host profiles unusable in 0.15.0.

### Fixed

- **An SSH profile ignored its username and password.** Adding a host with
  an account and a password, then connecting, failed with "no ssh agent is
  available: the ssh agent holds no identities" whatever had been typed.

  The shell loaded the saved credential correctly and then the conversion
  into the session's own options threw it away, so every SSH connection was
  attempted as agent authentication with an empty user name. The comment on
  that function asserted the shell had already turned the credential into an
  `SshAuth`; nothing did, and the claim is what made the gap look deliberate.
  The credential is now read where the comment said it already was, and four
  tests pin it, one of them named for this failure.

- **An SSH profile had no way to say how to authenticate.** There was no
  setting for it at all, so agent was not merely the default, it was the only
  possibility. Profiles now choose between the agent, a password from the
  keychain, and a key file, and the host editor asks first, above the
  multiplexer, because it decides whether the connection works at all.

- **Quick Connect could not open an SSH session.** An ad-hoc target has no
  profile, so it has no stored account and no secret, and without a way to
  ask, the only authentication that could ever succeed was an agent. A
  refused authentication now asks, reusing the credential dialog the other
  protocols already use, and retries with the answer. Only an authentication
  refusal asks: a refused dial or a changed host key are not things a
  password fixes, and a dialog for either would be one that cannot help.

  An empty user name now resolves to the local account rather than being
  sent as empty, which a server rejects outright.


## [0.15.0] - 2026-08-25

Minor rather than patch under the sub-1.0 rule in this file's own header:
the host store gains an `ssh_settings` column and two credential fields,
and the IPC contract gains SSH commands, events and a binary message
type.

### Added

- **SSH is a third protocol**, alongside VNC and Remote Desktop. A host
  profile can speak it, so an SSH machine gets a tile in the Library, an
  `ssh://` address in Quick Connect, its own session window or tab, and the
  same connection history and reconnect behaviour as any other session. It
  goes through the same `connect_session` and the same session registry, so
  it inherits all of that rather than growing a parallel copy of it.

  Per-host settings cover which multiplexer to attach to and under what
  session name, a startup command to run instead of the login shell, and the
  terminal's font size and scrollback.

- **psmux and tmux are both first class, on Linux and on Windows.** The
  default is to detect rather than assume: the app asks the far side what it
  actually has, in one round trip, and takes the best of psmux, tmux, zellij
  or screen. psmux ranks ahead of tmux, and because it speaks tmux's command
  language the two share one implementation rather than two that could drift.

  A Windows machine running OpenSSH Server is a first-class target here, not
  an afterthought. Its default shell may be `cmd.exe` or PowerShell, where a
  POSIX probe does not fail loudly, it fails *silently*: the shell errors, the
  answer is unrecognisable, and the session quietly opens a plain shell on
  exactly the machine the user most wanted persistence on. So the question is
  asked in a second dialect when the first goes unanswered, and "nothing is
  installed" is kept distinct from "I did not understand the reply".

  A remote with none of them still gets a working terminal. It is told once,
  quietly, that this session will not survive a disconnect.

- **A remote shell**, as its own module (`ssh-core`) over the SSH connection
  the Files panel and the tunnel already use. It is built around the four
  things that make running `ssh` in a window irritating:

  - **It reconnects by itself.** On the same backoff ladder as a VNC session
    (250 ms doubling to a 15 second cap, with jitter), so this is one set of
    numbers to reason about rather than two. "Reconnect now" skips the wait
    and resets the counter, for when you know the network is back.

  - **It notices a hang instead of sitting in one.** A link whose peer went
    away without closing the socket looks identical to an idle one, and TCP
    will happily wait minutes before admitting it. Keepalive probes every five
    seconds, three misses, so a dead link is called in about fifteen seconds
    and reconnected through.

  - **Your work is still there afterwards.** Reconnecting on its own gets you
    a fresh empty shell, which just makes the loss quicker to find: the remote
    PTY died with the link and took everything under it. So the session
    attaches to a multiplexer instead (`tmux` by default, `screen`, `zellij`
    or a command of your own), whose session belongs to the remote machine and
    outlives any one connection. Where the multiplexer is not installed it
    opens a plain shell and says so, rather than refusing to connect.

  - **A session cut mid-`tmux` no longer wrecks the terminal.** Programs like
    `tmux`, `vim` and `htop` switch the terminal into mouse reporting and
    bracketed paste and are expected to switch it back on exit. A severed link
    never gives them the chance, which is why moving the mouse then prints
    escape garbage at the prompt and pasting arrives wrapped in control codes.
    The session now tracks which of those modes the remote turned on and sends
    exactly what undoes them whenever the link goes away.

  Host keys are trust-on-first-use against the **same** pin store as the Files
  panel and the tunnel, so trusting a machine once covers all three; a changed
  key is the same hard stop it is everywhere else.

### Changed

- **The SSH connection code moved into its own crate**, `ssh-transport`
  (dialling, host-key pinning, authentication, tunnelling, the reachability
  probe). It was inside `vnc-files`, which would have meant a terminal
  depending on a file-transfer crate to open a socket. Nothing on the wire
  changed and no behaviour changed: `vnc-files` re-exports every name it used
  to export, and the file-transfer IPC shape is identical, which is what the
  `#[serde(flatten)]` on `FileTransferConfig` is there to preserve.

## [0.14.0] - 2026-08-25

Minor rather than patch: the stored per-host Remote Desktop settings gain a
field and lose one, and the `connect_session` IPC call takes two more
arguments.

### Added

- **A resolution setting for Remote Desktop connections**, in the connection
  dialog, the View menu and Preferences. One control with three choices: match
  this window when connecting, match it and keep matching, or a fixed size from
  1280 by 720 up to 3840 by 2160, or one you type. They are one setting rather
  than a size plus a "follow the window" switch because they are not
  independent: a fixed size that also tracked the window would stop being fixed
  as soon as the window moved.

  The default is to match the window when connecting and then leave the desktop
  alone, which is what Windows' own client does. A desktop that resizes every
  time you drag a window edge rearranges that machine's icons each time.

### Fixed

- **Every Remote Desktop session connected at 1024 by 768**, whatever the
  window size. The size was a constant with a comment saying the real one
  arrived from the shell "once the window exists"; that hand off was never
  built, so nothing ever wrote it. The shell now measures the window and the
  session asks for a desktop that fits it.

- **A 4K desktop could not be reached.** The connection request cannot carry a
  height above 2048, so a 3840 by 2160 desktop was silently cut to 2048. It now
  connects at the size the request can carry and asks for the rest over the
  Display Update channel, which has room for it.

- **Preferences' Remote Desktop defaults did nothing.** Every one of them had a
  switch, a row in the store and no consumer, so turning one on changed nothing
  and the next host still arrived with the built-in defaults. Sound, clipboard,
  multiple monitors and the new resolution setting all apply to new hosts now.

- **The floating toolbar refused to resize an RDP desktop**, saying the Display
  Update channel was not supported yet. It has been for several releases, and
  the View menu never refused the same thing, so the two disagreed.

- **A resize asked for before the Display Update channel opened was lost.**
  Harmless while dragging a window, since another follows, and wrong for a size
  that is only ever asked for once.

### Changed

- The per-host "Match the remote resolution to this window" checkbox and the
  matching preference are replaced by the resolution setting. Existing profiles
  keep their behaviour: a host with the box ticked becomes "match this window,
  and keep matching".

- `.rdp` import understands `desktopwidth`, `desktopheight` and `dynamic
  resolution` together, the way mstsc treats them. The first two were parsed,
  range checked and then discarded because no field held them.

## [0.13.4] - 2026-08-25

### Fixed

- **RDP colours, properly this time.** 0.13.2 fixed the width of the planar
  colour loss reconstruction and 0.13.3 shipped with the amount still wrong,
  which left hard edged patches of roughly the complementary hue across the
  most saturated parts of the picture: teal blotches on a red face, a teal band
  along the sand.

  The shift is one less than the colour loss level, and the non lifting form of
  the transform goes with it. The lifting form carries two halvings of its own
  and needs the full level; pairing it with the eight bit reconstruction
  introduced in 0.13.2 meant every chroma sample in the top half of its range
  overflowed and wrapped, flipping its sign.

  The check that passed 0.13.3 could not see this. A wrap stays inside 0 to
  255, so nothing clamped: it reported zero clamped tiles while 15.72% of its
  chroma was sign flipped. The check that does see it is that a correct scale
  never discards a set bit. Measured live: 2,474,934 of 15,745,024 chroma bytes
  lost a bit before, 0 of 15,728,640 after. There is now a test for that
  invariant that needs no server.

  Verified on the desktop icons rather than the wallpaper, because their
  colours are known: Chrome's blue centre and red arc, blue Edge, blue Recycle
  Bin arrows, a red Core Temp bulb, a blue ASUS gear, orange OpenVPN, a yellow
  folder. Every one of them was wrong before, in ways the photograph hid.
  Cross checked against FreeRDP, which agrees.

- **NSCodec's colour transform had the same two faults**, plus the sign of Co,
  which it defines the opposite way round from the planar codec. Its encoder
  here is rewritten as the inverse of the corrected decoder, rounding to
  nearest rather than truncating. Still unverified against a real NSCodec
  server: this crate's encoder is the only thing it has been checked against,
  which is precisely the weakness that hid both planar faults.

## [0.13.3] - 2026-08-25

### Fixed

- **A pointer press could be dropped after a reconnect.** The shell decides
  whether a pointer event is safe to shed under backpressure by comparing it
  to the last button mask it saw, and that cache survived a reconnect the
  backend's input state did not. A real press whose mask matched the stale
  value was classified as stale motion and dropped if the queue was full. It
  is now forgotten on any state change. Same family as the stuck button fixed
  in 0.13.2.

- **RDP reported no frame rate and no rectangles.** The stats overlay showed 0
  for both, and a throughput figure that was neither a rate nor in the right
  unit: the byte delta since the last tick went into a field that means bits
  per second, so it read eight times low against a VNC session and drifted
  with any late tick. Frames are now counted where every graphics path
  converges, so the legacy bitmap updates, the surface bits and the graphics
  pipeline are all covered, and rates divide by the time actually elapsed.
  Decode time is still reported as 0 rather than guessed at.

- **CI was red on `main`.** Rust 1.98 became stable and its clippy carries two
  lints the previous toolchain did not, so the test gate had been failing on
  every platform since v0.13.1. Both are cleared, and the gate was rerun
  against 1.98 itself rather than a newer local toolchain that does not raise
  them.

## [0.13.2] - 2026-08-25

### Fixed

- **RDP colours were wrong.** Large areas of the remote desktop came out in
  flat, blown out primaries over a picture that was otherwise sharp and
  correctly placed, and changing the colour depth made no difference. A
  Windows 11 host sends every 32 bpp tile with a colour loss level of 3, which
  leaves five meaningful bits in each stored chroma byte; the reconstruction
  has to happen in eight bits so the rest falls off the top, and this did it
  in sixteen and kept it. A stored `0x12` means -112 and was read as +144, so
  every strongly coloured pixel left the 0 to 255 range and clamped.

  Converting a real pixel to YCoCg and back cannot leave that range, so a
  decode that clamps has misread the stream. Against a real host, 1125 of 1921
  tiles clamped before this and none after. The client's own encoder made the
  same assumption, so the round trip test agreed with the fault; the new test
  uses the bytes the host actually sent.

- **A cancelled pointer left a button held down.** On both VNC and RDP the
  right button would stop working, then start arriving long after the gesture,
  and then ordinary left clicks would open context menus. All three are one
  stuck bit: `pointercancel` and `lostpointercapture` report no button, so the
  release path ignored them and the bit survived for the rest of the session.
  A left press then travelled as left and right together.

  Button state now follows what the browser reports as actually held, on every
  event, so a mask that drifts is corrected on the next one. A cancelled pan
  had the same hole and stopped pointer input entirely. On the RDP side,
  releasing everything now releases held buttons as well as keys, and turning
  view only on no longer remembers a mask it never sent.


## [0.13.1] - 2026-08-24

### Fixed

- **RDP showed no picture.** The first bitmap update of every session was
  rejected as malformed and ended the connection. The fast path body carries a
  two octet type field that this client skipped, so the count of rectangles was
  read as the first rectangle's left edge and the rectangle came out inverted.
  A Windows 11 host sends 162 tiles in that first update; none of them arrived.
  Verified against a real host: 155 frames and 42 cursor updates in twenty
  seconds, where 0.13.0 managed none.

  The test server had the same gap, which is why two thousand passing tests
  agreed with the fault. It now sends what a real server sends, and the twelve
  octets a Windows host actually put on the wire are a test vector.

## [0.13.0] - 2026-08-24

### Added

- **DeskVNCViewer speaks RDP.** Add a host, choose Windows Remote Desktop, and
  the port and the fields change to suit it. Quick connect takes `rdp://host`.
  Saved hosts connect, ask about the certificate the first time, ask for a
  password if none is saved, and show a desktop you can type into and click on.
  The clipboard works both ways, the remote desktop follows the window when you
  resize it, and a dropped connection retries on the same ladder VNC has always
  used.
- The whole RDP stack is written in this repository. No third party RDP,
  CredSSP, NTLM or Kerberos library is used anywhere, and a test refuses one
  from the lockfile up. Cryptography is the exact opposite: every cipher, hash,
  MAC and key derivation is a call into a vetted library, and three tests fail
  if a source file starts to look like a hand written primitive.
- Graphics arrive through the modern graphics channel: RemoteFX, ClearCodec,
  NSCodec, progressive RemoteFX, the planar and interleaved codecs, and the
  RDP 8.0 bulk decompressor. There is no `unsafe` in any of it, and every
  decoder beats the performance budget written for it.
- Network Level Authentication with NTLMv2, checked against the published test
  vectors at every intermediate value. Kerberos is implemented too, for domains
  whose policy refuses NTLM, though see the limitations below.
- Network discovery finds RDP hosts as well as VNC ones, and reads the name off
  the certificate on the connection it already opened rather than opening a
  second one. It can be turned off, and when it is off it opens nothing.
- `.rdp` files can be imported.
- A message for a case domain users actually hit: a host whose policy refuses
  NTLM now names the two Group Policy settings to change, in the words an
  administrator sees, and does not ask for the password again. Asking again
  would have spent three attempts against a lockout counter for a password that
  was never wrong.
- `docs/RDP_SPEC_NOTES.md`, which records every place the code had to choose a
  reading that only a specification vector can settle, so nobody has to
  rediscover them from a module comment.

### Changed

- **The host database gains a schema version, and the interface contract gains
  fields.** Existing profiles migrate and keep working exactly as they did, and
  a profile written by a newer build is refused with a message saying so rather
  than misread. This is what makes the release a minor one rather than a patch.
- Internals were split so two protocols can share them rather than growing a
  second copy: the session contract, pixel conversion, the reconnect ladder,
  the credential and certificate prompts, the renderer, the frame channel and
  the SSH tunnel are now common to both. The VNC side behaves as it did, and
  its tests pass without an assertion being edited.

### Fixed

- **Four faults that only a real server could find.** The first connection to a
  real Windows host found all of them in an hour. The domain parameters in the
  MCS connect were tagged as an application type rather than a plain sequence,
  which the host rejected by name. The length the host gives for its own
  greeting understates it by the two blocks it appends afterwards, and trusting
  that number cut the greeting short. A server lists its codecs with no
  identifiers assigned, which was read as four codecs colliding. And the
  priority marking on the host's first real message was compared against the
  one value this client happens to send. Every one of them passed every test in
  the suite, because the test server was written from the same misreadings.
- **A right click could do nothing, and then take effect much later.** Input
  packets were sent as independent IPC requests, and nothing made the shell
  handle two of them in the order they were issued. A press and its release
  milliseconds apart, which is what a trackpad tap and a synthesised context
  click both are, could therefore land reversed, leaving the remote holding a
  button the user had already let go of: the click appeared to do nothing, and
  only came out later when some unrelated pointer event happened to carry a
  mask without that bit. Input is now queued so no packet can overtake
  another, and a synthesised right click travels as a single packet the way a
  wheel click already did.

### Security

- Every decoder is fed bytes controlled by a remote peer, so every one has a
  test asserting that a truncated input returns an error rather than panicking,
  for every possible prefix. The codec decoders also have fuzz targets driven
  from raw bytes.
- RDP certificates are pinned under their own scheme rather than sharing the
  VNC one. A host can serve both protocols with unrelated certificates, and a
  shared row would have let one vouch for the other.
- Nothing is sent to a server whose certificate you have not approved. The
  prompt holds the connection open until you answer, and dismissing it ends the
  attempt before the first credential is built.
- A password that came from the keychain rather than from you is tried once and
  not replayed, because replaying a saved credential is how a domain account
  gets locked out.
- Locking the credential store now wipes every decrypted secret it was holding.
  It previously wiped only the key and let the decrypted entries drop, which
  left every password it had opened sitting in freed memory.

### Known limitations

RDP is new in this release and these are the edges of it.

- **It has been connected to one real machine.** A Windows 11 host, on
  2026-08-24, reaching the desktop through NLA and receiving the picture. That
  work found five faults in an afternoon that two thousand passing tests never
  could, because the mock server is built from the same reading of the
  specification as the client and agrees with every misreading. Expect more of
  them on hosts that differ: older Windows, a domain, a gateway, xrdp. `docs/RDP_SPEC_NOTES.md` names the
  two places where being wrong shows up as subtly wrong pixels rather than an
  error, and neither is settled.
- **H.264 is not used.** The client advertises graphics capability versions 8
  and 8.1, which contain no H.264, so a server will not send it. Everything
  else in the graphics channel is used.
- **Kerberos is not reachable from a running session.** The implementation is
  complete and tested against the RFC vectors, but the session does not yet
  perform the name lookup that finds a domain controller, and it is behind a
  build feature. A Kerberos only domain still fails today.
- **Audio is decoded and not played.** Where playback should happen is not
  decided yet.
- TLS 1.0 and 1.1, for Windows 7 and Server 2008 R2 hosts, is built but the
  handshake is not implemented, and the feature is off.
- Not planned: RemoteApp, printer and smart card redirection, drive
  redirection, audio input, and the RD Gateway.

## [0.12.0] - 2026-08-23

### Added

- **Hosts can be selected in bulk and dropped onto a group or a tag.** Click a
  tile, Cmd/Ctrl-click to add one, Shift-click for a run of them, or sweep a
  marquee across empty space the way you would over files. Cmd/Ctrl+A selects
  everything on screen, Escape clears it. Dragging the selection onto a group
  in the sidebar moves the whole lot; dropping it on a tag adds that tag and
  leaves the tags those hosts already carried alone; dropping it on All Hosts
  takes them out of their group. The same two moves are in a bar above the
  grid and in the right-click menu, for anyone who would rather not drag, and
  every one of them can be undone from the toast it raises. The gesture is
  built on pointer events rather than HTML5 drag and drop, which the file-drop
  handler the session window needs would have blocked on Windows.
- Three new IPC commands behind it, `set_hosts_group`, `add_tag_to_hosts` and
  `remove_tag_from_hosts`, each writing the whole selection in one
  transaction.

### Fixed

- **New groups and new tags are created again.** The Library sent only the
  name it had just asked for, but the shell deserializes a complete record, so
  every creation was rejected before it reached the database. The failure was
  then swallowed into a console warning: the dialog closed, the sidebar did
  not change, and nothing said why. The payload is now complete, and a
  creation that does fail says so in a toast.

## [0.11.0] - 2026-08-23

### Added

- **The floating toolbar can be switched off, and the app menu carries
  everything it did.** Preferences ▸ Session has a "Hide the floating
  toolbar" switch for anyone who would rather have nothing at all on top of
  the remote desktop. The View and Session menus grew to cover the whole bar
  first: scaling and zoom, the monitor list, pointer options, quality and
  gray levels, view only, shortcut pass-through and the send-to-remote
  chords, clipboard, file transfer, screenshot, refresh, and a Connection
  Info dialog with the latency and throughput figures the status button used
  to show. The menu is live rather than decorative, it shows which scaling
  mode, quality preset and monitor are actually in force, follows whichever
  session is in front, and greys the session half out when nothing is
  connected. The zoom items deliberately carry no keyboard shortcuts:
  a menu accelerator is claimed by the OS before the webview sees it, so
  Cmd/Ctrl+= and Cmd/Ctrl+- would have been stolen from every remote
  application for the life of the app.
- **Preferences ▸ Session sets the defaults for every toolbar option.**
  Scaling, quality, gray levels, view only, always-request-fresh-frames,
  shortcut pass-through, zoom lock and edge panning all have a global default
  now, which is where a computer starts before anything has been adjusted on
  it. "My pointer" joined "Show the remote pointer" under Input.

### Fixed

- **The chosen monitor is remembered, and no longer thrown away by a
  reconnect.** Picking a monitor is now kept against that computer, through a
  disconnect, a reconnect, and closing the app. It survived none of those
  before, and the reconnect case was not really about persistence: the
  selection was cleared the instant its id was missing from the list of
  monitors, and a reconnect arrives with an empty list before the server
  describes itself again, so the choice was dropped in the gap and never came
  back. The selection is now derived from a remembered intent rather than
  stored as an applied id, so a list that momentarily matches nothing shows
  the whole desktop and the monitor returns with the layout. Matching is by
  identity where there is one (a server's own screen id, or the detected
  left/right pair, which is followed even when the seam moves by a pixel
  between runs) and by rectangle otherwise, so a manual cut is never carried
  onto a desktop of another size where its id would mean a different piece of
  the screen.
- **"Always request fresh frames" never did anything.** `set_always_refresh`
  was wired up as a command and called by the toolbar, but was missing from
  the permission manifest and from both capability files, so every call was
  refused with "Command not found" and the switch moved without changing the
  session. It is allowed from the library and session windows now.
- **Menu items could act twice on one click.** The `menu://action` listeners
  resolved a turn after the effect that registered them, so a cleanup that had
  already run left the unsubscribe function to be assigned after the fact and
  the listener stayed registered for good; every re-run added another. It went
  unnoticed while the menu held only one-way actions, and would have made
  every new toggle a no-op, applied once by each listener and landing back
  where it started.
- **Everything else the toolbar changes is remembered too**, per computer:
  scaling mode, zoom, quality preset, gray levels, view only,
  always-request-fresh-frames and shortcut pass-through. Pass-through is
  re-armed quietly on reconnect, without raising the Accessibility explainer
  on its own. Ending a session no longer counts as switching pass-through
  off, which is what used to erase that setting on every disconnect.

## [0.10.0] - 2026-08-17

### Added

- **The seam between two monitors is now detected from the picture.** When
  the server describes no layout, the desktop is sampled at full resolution
  shortly after the connection settles and the one column where two side by
  side monitors visibly disagree (different wallpapers, a taskbar stopping
  dead, a letterbox band) is searched for, but only at positions where a
  monitor boundary could plausibly sit: the midpoint, or a common panel
  width from either edge. A find appears in the Displays menu as "Display 1
  / Display 2 (detected)" above the manual cuts; a miss (mirrored
  wallpapers, a window straddling the seam) keeps the manual cuts, and a
  "Detect displays again" entry re-runs the search once the seam is
  uncovered. Detection re-runs on every desktop resize and never crosses a
  server-described layout.

## [0.9.1] - 2026-08-17

### Fixed

- **Monitor selection did nothing against the servers that need it most.**
  The TightVNC family serves a multi-head desktop as one wide framebuffer and
  never says where the seams are, so 0.9.0's Displays menu could only shrug
  at exactly the "two monitors squeezed into one view" complaint it was built
  for. When the server describes no layout, the menu now offers manual cuts
  of the desktop instead: equal halves, one common monitor width (2560, 1920
  or 1440) on either side for unequal pairs, and thirds when the desktop is
  wide enough, labelled as the guesses they are. Selecting one crops the
  view exactly as a server-described monitor would.

## [0.9.0] - 2026-08-17

### Added

- **Pick a single monitor of a multi-head desktop.** The toolbar's Displays
  menu is now real: it lists every monitor the server advertises through
  ExtendedDesktopSize, in left to right order with resolutions, and selecting
  one shows just that monitor. Every scaling mode, edge panning, the drag
  pan and pointer mapping work against the selection, and the pointer cannot
  leave the selected monitor. Thumbnails, live previews and screenshots still
  capture the whole desktop. Servers that never describe their monitors keep
  the whole desktop view, and the menu says so.
- **A diagnostics toolkit for "the picture is slow"** (`docs/DIAGNOSTICS.md`).
  The interesting failures are attribution problems: the network, the server's
  encoder, our protocol behaviour, our decoder and the webview all look the
  same from inside the app. So there is now a set of small probes that stand
  outside it and measure one thing each (`tools/limbs`), plus a headless
  client (the `stall_probe` example) that runs the real vnc-core stack with no
  UI and reports the update gap distribution.
- **Connection stats say where the latency figure came from** (a fence, an
  idle probe, or the passive update pipeline readout) **and how hard the
  server is working for us** (the fraction of time spent inside framebuffer
  updates), because the sources are not comparable and a reader that treats
  them as one number draws the wrong conclusion.

### Fixed

- **The automatic quality tuner could saturate the link and never notice.**
  Compression relief on the High tier could drive Tight compression to 0,
  which does not mean "a bit less zlib", it means no zlib at all: measured
  against TightVNC on a 2880x1800 desktop, a steady 9.9 MB/s of raw
  sub-encodings on an 82 Mbit/s link. It was also self-sustaining, because
  uncompressed rects take longer to read off the wire, which kept the relief
  that caused them engaged. The ladder never asks for less than compression
  level 1 now.
- **A fast link in front of a slow server pinned quality at High while
  interactivity collapsed.** The tier choice had no term for what the chosen
  tier costs the server. Measured at 2880x1800: High bought about twice
  Medium's bandwidth and cost about twenty times its response time, 430 ms
  against 19 ms. The ladder is now capped while the server's measured
  response stays over budget, with a two minute penalty so the cap cannot
  limit cycle through the improvement its own remedy produces.
- **Latency now reads on servers without the Fence extension even when the
  screen never goes quiet.** The idle probe only samples a still screen, so a
  busy desktop could go minutes without a reading. A passive readout now
  times request to next header during busy streaks, takes the median so one
  full screen repaint cannot set the figure, and expires stale samples so an
  idle stretch cannot leave a ten minute old number standing.
- **"Always refresh" could be parked for the rest of the session by one lost
  answer.** A refresh is now recognised by damage coverage rather than exact
  size, abandoned after ten seconds, and asked less often of a server that
  answers slowly.

## [0.8.2] - 2026-08-07

### Fixed

- **The latency reading was consistently too low, never too high** ([#1]). The
  probe for servers without the Fence extension was completed by whichever
  framebuffer update arrived first, and an unrelated update is always *earlier*
  than the probe's own answer, which is why the error only ever ran one way: a
  276 ms link read as 200 ms, and a loopback connection read tens of
  milliseconds. A one-pixel probe is answered by a one-pixel update, so an
  update carrying real damage now spoils the probe instead of completing it,
  and the next quiet moment tries again. Note the figure is a round trip
  through the server's update loop, not a network ping: it includes however
  long the server takes to notice and answer, which is why even a loopback
  connection does not read as zero.
- **The connection detail panel still showed "0 ms" before anything had been
  measured** ([#1]). The toolbar was fixed in 0.8.0; the panel behind it was
  not. It now reads "-" as well.
- **Fullscreen was bound to Ctrl+F on Windows and Linux** ([#1]). The
  accelerator was written as `CmdOrCtrl+Ctrl+F`, which collapses to a plain
  Ctrl+F on those platforms, quietly taking Find away from every remote
  application. It is now F11 there, the convention on both, and stays
  Cmd+Ctrl+F on macOS.
- **Help ▸ About from a session window opened the dialog on the library
  window** ([#1]), behind the session being looked at. The shell that renders
  it is only mounted in the library window; a session window now has its own.

### Removed

- **Space-drag panning, which never worked** ([#1]). Nothing ever told the
  input handler the space bar was down, so holding it simply typed a space on
  the remote desktop. Wiring it up would have been the wrong fix: space is an
  ordinary key that belongs to the remote, and holding it to pan would stop it
  typing. Edge scrolling covers what it was meant for, and Alt+middle-drag
  still pans deliberately.

[#1]: https://github.com/psmux/DeskVNC/issues/1


## [0.8.1] - 2026-08-07

### Fixed

- **The latency reading jumped between about 1 ms and 180 ms on the same
  link** ([#1]). The round-trip probe introduced in 0.8.0 for servers without
  the Fence extension is closed by the next framebuffer update, and on a busy
  screen that update is somebody else's: one already in flight ends the timer
  almost immediately, while the probe's own answer queued behind a full
  repaint reads as hundreds of milliseconds. It now waits for a quiet moment
  before probing, when the parked incremental request means the only update
  that can arrive is the answer to the probe, and the figure is smoothed so a
  single scheduling hiccup does not throw it. An unanswered probe is
  abandoned after five seconds rather than freezing the reading.
- **Fullscreen kept the menu bar on Windows and Linux** ([#1]), so the remote
  desktop never actually filled the screen. There the menu belongs to the
  window, and it is now hidden while fullscreen and restored on the way out.
  macOS puts the menu in the system bar, which it hides for fullscreen
  windows itself. The toolbar's fullscreen button and its shortcut both still
  work with the menu gone; Escape is deliberately left alone, since it has to
  reach the remote desktop.

[#1]: https://github.com/psmux/DeskVNC/issues/1


## [0.8.0] - 2026-08-07

### Added

- **The view scrolls itself when you push against an edge** ([#1]). At 1:1 on
  a desktop larger than the window, everything past the edge was simply
  unreachable: panning existed, but only as a space-drag nobody could be
  expected to discover. Moving the pointer into the edge of the view now
  scrolls toward it, faster the closer you get, the way RealVNC does. It is
  inert whenever the desktop already fits, and it only scrolls in a direction
  that has something left to show. The remote pointer keeps up with the
  moving view rather than lagging behind it. "Pan by moving to edges" in the
  toolbar's Scaling menu turns it off, next to the pinch-zoom lock;
  space-drag panning works either way.

### Fixed

- **The Session and Connection menus did nothing at all** ([#1]). Every
  custom menu item is emitted to the frontend to be routed, and the library
  window and app shell each handled their own, but nothing ever listened for
  the session's. So Show/Hide Toolbar, Actual Size, Fit to Window, the
  Quality items, View Only, Refresh Screen, Send Ctrl+Alt+Del, Release All
  Keys, Reconnect and Disconnect were all dead from the menu bar, while the
  same actions worked from the session toolbar. Only the view in front acts,
  so the item does what you would expect with several tabs open.
- **The toolbar hid itself while the pointer was resting on it.** Auto-hide
  is driven by pointer movement, so a stationary pointer over the toolbar
  produced no events and it collapsed at exactly the moment it was being
  used. Hovering it now holds it open, and the countdown restarts when the
  pointer leaves.
- **The toolbar twitched sideways once a second.** The latency readout is
  re-measured every second and sized itself to its contents, so the whole bar
  shifted as the figure moved between "-", "9ms" and "290ms". The field now
  has a fixed width.
- **The connection status reported "0ms" on servers that cannot be
  measured** ([#1]). Round-trip time is probed with the Fence extension,
  which the libvncserver family (x11vnc among others) does not implement, so
  the figure sat at its initial zero for the whole session and was displayed
  as though it were real. Those servers are now probed with a one-pixel
  non-incremental update request, which any RFB server must answer, and the
  status shows "-" until a measurement actually exists rather than claiming
  an instant connection.

[#1]: https://github.com/psmux/DeskVNC/issues/1


## [0.7.0] - 2026-08-06

### Added

- **A Pointers menu in the session toolbar.** "Show the remote pointer" is
  now reachable while you are looking at the desktop rather than only from
  Preferences, and it is joined by a choice of how your own pointer is drawn
  over the session: the standard arrow, a small dot, or hidden entirely. The
  arrow covers the pixels under its own tip, which is exactly where the
  remote pointer sits, so with both drawn the two crowd each other; the dot
  is a ring centred on the hotspot with a light outline, which stays legible
  on dark and light desktops. Hidden leaves only the remote pointer, which is
  the closest thing to sitting at the machine itself. Both settings are
  remembered, and the remote pointer still defaults to shown.

- **"Lock zoom (ignore pinch)" in the session toolbar's Scaling menu.** A
  trackpad pinch is easy to start by accident in the middle of a two-finger
  scroll, and rescaling the view is rarely what was meant. With the lock on,
  the gesture is swallowed: it neither rescales the view nor reaches the
  remote as scroll clicks. The zoom controls in the same menu keep working,
  so this stops accidents rather than taking the feature away. The setting is
  remembered, since a gesture that gets in the way once gets in the way every
  time.


### Fixed

- **A server with no password could not be connected to at all** ([#1]). A
  stock `x11vnc` started without a password offers exactly one security type,
  "None", and the client refused it and hung up before choosing one, which is
  why the server logged `rfbProcessClientSecurityType: client gone`. Four
  separate places refused it, and VeNCrypt Plain was refused the same way, all
  gated behind an "allow insecure" opt-in that **no part of the app could set**:
  every refusal told the user to enable *"Allow an unencrypted connection" for
  this host*, a control that never existed. The client now takes the security
  type the server offers when it is the only one; that is not a downgrade,
  since anything stronger is always preferred, and it matches how VncAuth has
  been treated since the start, whose session is equally cleartext. The
  session's unencrypted badge remains the honest signal.
- **The failure was reported as "Incorrect password"** on a server that has no
  password, because any message containing "auth" was matched, including "no
  *auth*entication at all". Only messages that really mean rejected
  credentials are reported that way now.
- **The host editor's "Security type" setting did nothing.** It was written to
  the database and never read when connecting, so pinning a type (including
  "None", the workaround the old error implied) had no effect.

Why the tests were green through all of this: the shared integration-test
helper switched the insecure opt-in **on**, so the test that connects to a
"None"-only server proved nothing about the path a real session takes. It now
runs on the shipping defaults, which is what turned this red.

[#1]: https://github.com/psmux/DeskVNC/issues/1

## [0.6.1] - 2026-08-05

### Fixed

- **Two-finger tap on a Mac trackpad now right-clicks the remote desktop.**
  The gesture every Mac laptop uses for a secondary click reaches the page as
  a lone `contextmenu` event, with none of the button-2 press/release the
  client was listening for, so it produced nothing at all on the remote while
  a physical right button worked. The click is now synthesised from the
  gesture itself, and a real right button still cancels it so one gesture can
  never right-click twice.


## [0.6.0] - 2026-08-03

### Added

- **Dictation and IME text now reaches the remote desktop.** Session keyboard
  focus moved from the canvas to a hidden capture element, which is what
  dictation tools (macOS dictation, Wispr Flow), CJK input methods, and
  accessibility software need: they insert text into the focused editable
  element rather than pressing keys, and a canvas cannot receive text at all.
  Inserted and composed strings are forwarded keystroke by keystroke, synthetic
  key events that carry a whole word (the other way dictation tools type) are
  recognised and forwarded too, and ordinary typing is unaffected because
  forwarded keys never reach the element. This also makes Chinese, Japanese,
  and Korean input methods work in a session for the first time. Preferences ▸
  Input ▸ "Type text inserted by dictation tools" turns the software-insertion
  half off; accents and CJK input methods are deliberately not behind the
  switch, since those are the user typing.
- **A forwarded paste now carries the clipboard as it is at that moment.**
  Pressing Cmd/Ctrl+V (or Shift+Insert) into a session first pushes the
  current local clipboard to the remote, holding that one chord until the
  text is ordered ahead of it on the wire, with a 300 ms ceiling so a wedged
  clipboard read can never freeze typing. Previously the clipboard was only
  synced when the window regained focus, so anything that wrote the clipboard
  mid-session, dictation tools in clipboard mode, clipboard managers,
  scripts, pasted stale text on the remote. Preferences ▸ Clipboard ▸ "Push
  clipboard when pasting into the remote" is its own switch, and the master
  "Sync clipboard automatically" also gates it: with either off, nothing is
  sent implicitly.

## [0.5.0] - 2026-08-03

### Added

- **The About dialog now fingerprints the exact build.** Alongside the version
  it shows the `git describe` stamp (nearest tag, commits since, short hash,
  and a dirty marker for locally modified builds), the full commit, branch and
  commit date, the build profile and toolchain (tauri, rustc), and the machine
  it is running on (OS and version, architecture, webview engine version). A
  "Copy report for a bug ticket" button puts the whole block on the clipboard
  as preformatted text, so an issue report identifies the precise code it came
  from even when the version number hasn't moved. The stamp is compiled into
  the binary at build time and degrades to "unknown" outside a git checkout
  rather than failing the build. A small ? button in the library toolbar opens
  the dialog, and the macOS app menu's About item now opens it as well: the
  native About panel is gone, so there is exactly one About surface and it is
  the one with the fingerprint.
- **A keyboard mode: Preferences ▸ Input ▸ "Match my local keyboard layout".**
  Against a server that speaks the QEMU extended key extension, the client
  prefers scancodes, which means the *server's* layout decides what a physical
  key types; a German ö on an en-US server types `;`. The new switch suppresses
  scancodes and sends layout-aware keysyms instead, so keys type what they type
  locally. Off by default, because scancode mode is what makes remote shortcuts
  and games behave, and the two only disagree when the layouts differ. Toggling
  it mid-chord releases held keys first so nothing sticks in the old encoding.
- **AltGr, Option-composed characters, and dead keys now work.** The webview
  key path previously sent the composing modifier along with the character
  (AltGr+Q arrived as Ctrl+Alt+@ and typed nothing) and discarded dead keys
  outright, so every accented character on French, German, Spanish and Nordic
  layouts was unreachable. Composed characters are now delivered with the
  standard fake-modifier dance, the Windows AltGr pair is detected and sent as
  ISO_Level3_Shift, and dead-key sequences compose through a hidden overlay and
  arrive as the finished character.

### Fixed

- **A mid-session pixel-format switch could kill the session against
  TigerVNC-family servers.** The switch was guarded by a fence that never
  requested a response, and the decoder flipped formats immediately, so every
  rectangle still in flight was decoded in the wrong format and the connection
  died with "decompressed data exceeds cap", then reconnected, then died again:
  the window is widest on slow links, which is exactly when the Auto tuner
  triggers the switch. The fence now demands an answer and the decoder holds
  the old format until it arrives, which is the synchronisation point the
  protocol provides for exactly this.
- **Input froze for the length of every large framebuffer update.** The run
  loop read an entire update before looking at the command queue again, so on
  a slow link the remote pointer stopped for seconds and then jumped. Pointer
  and key events are now serviced between rectangles while an update streams
  in. Relatedly, when the input queue filled during a stall, *all* input was
  silently dropped, including key-ups and button releases, leaving the remote
  with stuck keys; now only stale pointer motion is shed, and state-changing
  events are always delivered.
- **Growing the remote desktop left the new area permanently blank.** Neither
  continuous updates (still scoped to the old geometry) nor the one-outstanding
  request pipeline (already spent on the old rect) covered the newly exposed
  strip. Continuous updates are re-armed and an update for the new geometry is
  requested on every real resize.
- **The automatic lossless refresh never actually sharpened anything.** The
  adaptive encodings were restored on the wire before the server had encoded
  the refresh, so the "sharp" repaint came back as JPEG, re-marked the region
  as lossy, and the cycle repeated every five seconds forever, a permanent
  bandwidth leak on idle sessions. The restore now waits until the answering
  update has been consumed. H.264 regions now count as lossy and are refreshed
  too, and cursor-shape-only updates no longer reset the idle clock that gates
  the refresh.
- **The link estimator could be fooled in both directions.** A burst left open
  across an idle gap completed with a near-zero rate and walked a gigabit LAN
  down to 256 colours; a kernel receive backlog (the normal case over an SSH
  tunnel) read as multiple gigabits and pinned full quality on a 5 Mbit link.
  Bursts must now span real wall time, stale bursts are abandoned at the
  threshold-crossing delivery too, and implausible samples are rejected.
- **Auto quality now behaves like a controller instead of a coin flip near a
  boundary.** Tier thresholds gained directional hysteresis, a genuinely slow
  fresh sample downgrades within seconds instead of waiting out a ten-second
  window maximum, the ladder no longer switches H.264 on and off (which
  restarted the codec and forced a keyframe every crossing), returning to Auto
  after a manual preset detour resyncs the tuner instead of doing nothing, the
  "client is slow" relief no longer fires on slow *links* (it read network
  wait as decode time and lowered compression exactly where compression was
  needed most), and the per-second stats divide by real elapsed time.
- **Black and White was the most expensive preset on the wire.** It negotiated
  full 32-bit colour with JPEG off and greyed the image client-side, costing
  more bandwidth than Medium while promising the opposite. It now negotiates
  the same 256-colour indexed format as Low.
- **Stuck keys and buttons, four separate ways.** Global capture forgot which
  key-downs it had swallowed, so releasing the modifier before the key left
  the key held on the remote; a key-up targeting a just-opened dialog was
  ignored; releasing the left button during a middle-drag pan was never sent;
  and a release cancelled after the coalesced pointer move was sent out of
  order. All four now release correctly.
- **Cursor fidelity.** Cursors on the 256-colour presets rendered as grey
  noise (the colour map was never applied), alpha cursors kept their
  premultiplied fringe, an alpha cursor delivered through a non-Raw encoding
  was channel-scrambled, and a hostile hotspot could push the cursor overlay
  off-target. All fixed, with the conversion now shared with the framebuffer
  path.
- **Robustness against misbehaving servers.** An unknown negative encoding now
  fails cleanly as unsupported instead of silently desynchronising the stream;
  an endless stream of empty rects under the unknown-length sentinel is
  bounded instead of growing memory without limit; and a full-screen Raw
  rectangle from a 5K/6K display (macOS Screen Sharing sends these) no longer
  trips a cap sized for 4K.
- **Renderer correctness and cost.** H.264 frames could land out of order with
  other rects (the one path that escaped the ordered apply chain); JPEG rects
  were colour-managed differently from RGBA rects and could tint; library live
  previews did a full-resolution GPU readback twice a second (now downscaled
  on the GPU, roughly a hundredth of the traffic at 4K); and the CopyRect
  scratch texture never shrank after a 4K session.
- **"Natural scrolling" in Preferences now does something.** It was stored and
  never read. It now flips wheel direction, page-mode scrolls (Firefox) are no
  longer dead, one trackpad flick can no longer fire hundreds of wheel events,
  a plain middle-click always reaches the remote instead of depending on zoom
  level, and the toolbar's Ctrl+Alt+Del and friends carry scancodes so they
  work on scancode-only hosts.

## [0.4.0] - 2026-08-02

### Added

- **"Always request fresh frames" in the session toolbar's Quality menu.** The
  manual override for a server whose damage tracking cannot be trusted: while
  it is on, the client re-fetches the whole screen every second instead of
  relying on the server to report what changed, so a picture can never stay
  stale no matter what the server forgot to send. It costs real bandwidth,
  which is why it is a switch rather than the default.
- **LAN / WAN override in the session toolbar.** The Quality menu now leads
  with a Network section: Auto (detect from the link), LAN (full quality, no
  adaptation), and WAN (save bandwidth). LAN pins full quality and disables
  the adaptive tuner entirely.

### Fixed

- **The quality settings were inverted: "High" produced the worst picture.**
  The JPEG-quality and compression pseudo-encodings are ascending on the wire
  (`QualityLevel0 = -32` … `QualityLevel9 = -23`), but both were computed
  descending, so asking for level 9 transmitted the encoding meaning level 0.
  Choosing High, or LAN, requested the most heavily compressed image the
  server could produce, and choosing Low requested a good one. Everything
  built on top inherited the inversion, including the Auto ladder, which is
  why quality appeared to *fall* as conditions improved. The formulas are now
  pinned to the literal wire constants by a test, because the old tests
  compared the buggy helper against itself and were blind to it by
  construction.
- **Fence replies tore the session down.** `ServerFence` is message type 248
  (249 is an unrelated registry entry), but the client dispatched on 249, so
  a real fence reply fell through to "unknown server message type" and killed
  the connection. Reachable on any server implementing the Fence extension,
  which the client always advertises. Round-trip time also read as 0 for the
  life of every session because of it.
- **The Low preset painted grey noise.** It asks the server for a 256-colour
  indexed format, and `SetColourMapEntries` was parsed and then discarded, so
  the decoders fell back to their grayscale identity path and drew palette
  *indices* as grey levels. The map is now handed to the decoder, which is
  what makes the automatic low-bandwidth tier usable at all.
- **Keyboard was mismapped: backspace typed "u", among others.** The client
  sent X11 keycodes (evdev + 8) where the QEMU Extended Key Event carries XT
  (PC set 1) scancodes. The two numberings differ by 8, so Backspace (X11 22 =
  0x16) arrived as the U key, and the whole main block was shifted the same
  way. The table is now real XT scancodes, including the `0xE0`-prefixed
  extended keys (arrows, Home/End, right Ctrl/Alt, Delete), which would
  otherwise hit their numpad twins.
- **Pixelated, ghosted picture on Raspberry Pi (wayvnc) sessions.** Window
  animations left the screen posterised and smeared with stale content that
  only healed under the mouse. Three causes, all fixed:
  - wayvnc loses track of damaged regions when the client is busy rendering
    during an animation storm, and never re-sends them. The client now
    requests one full repaint whenever a burst of activity settles, so the
    picture always converges to the truth within about a second of things
    going quiet, whatever the server lost.
  - The same damage loss happens around a mid-session quality change; every
    encoding switch is now followed by a full repaint request too.
  - Auto quality no longer reduces colour depth (that now belongs only to the
    explicit Low and Black & White presets), its floor rose from JPEG q2 to
    q3, and link speed is measured from stall-anchored bursts with a windowed
    maximum instead of an average of time-spent-waiting, so a slow server's
    encoder is no longer mistaken for a slow network. A Raspberry Pi on
    gigabit ethernet used to read as ~1.5 Mbit/s and got 64 colours; it now
    reads as a fast LAN and gets full quality.

- **Copying on this computer and pasting into the remote did nothing.** The
  local clipboard was only ever sent by the toolbar's "Send clipboard to
  remote" button, so pasting into the remote pasted whatever that machine
  already had. Preferences ▸ Clipboard offered "Sync clipboard automatically"
  and "Push clipboard when the window gains focus", both on by default, and
  both were wired to nothing. They now work: the local clipboard is pushed
  when a session connects and whenever you switch back to it, which is exactly
  when it can have changed, since while the session has the keyboard every
  Ctrl/Cmd+C goes to the remote. Text that just arrived *from* the remote is
  not echoed back, and an unchanged clipboard sends nothing.
- **Clipboard text never reached servers that ask before accepting it.** With
  the Extended Clipboard extension negotiated, the client pushed an unsolicited
  `provide`, which a server that advertised it wants no unsolicited data drops;
  it then asks with a `request`, which the client ignored. The client now
  announces with a `notify` and answers a `request` with the text, so both
  kinds of server receive it.

## [0.3.0] - 2026-08-02

### Added

- **SSH tunnelling for the VNC connection.** A host profile can now run its
  whole session through an SSH login (Edit Host ▸ Advanced ▸ "Tunnel over
  SSH"): the app connects to the SSH gateway, asks *it* to reach the VNC
  endpoint, and carries the session over that encrypted channel. This is what
  makes the recommended hardened setup usable, a VNC server bound to the
  remote machine's own loopback, reachable only through SSH, and it encrypts
  and authenticates the connection even when the VNC server itself offers
  nothing.
  - The gateway defaults to the VNC address and the user to your local
    username, so the common case is a single checkbox. Authentication is the
    Files panel's: a saved passphrase/password from the keychain, your
    ssh-agent, or a private key file.
  - No local forwarded port is ever opened; the channel itself is the
    session's byte stream, so no other local process can race onto the
    tunnel. Auto-reconnect re-dials through the tunnel, re-verifying the
    gateway against its pin.
  - The gateway's host key is trust-on-first-use with the same pin store the
    Files panel uses: trusting a machine once covers both. First contact
    shows a fingerprint prompt before anything connects; a *changed* key is a
    hard stop with no way to click through, exactly as everywhere else.
  - The host editor grew an SSH password / key-passphrase field alongside the
    tunnel settings, stored in the system keychain and shared with the Files
    panel.
- **`connect_session` now returns a tagged outcome** (`started` /
  `ssh-host-key-prompt` / `ssh-host-key-changed`) instead of a bare session
  id, and takes `acceptSshHostKey`; see `IPC_CONTRACT.md`. For profiles
  without a tunnel the behaviour is unchanged.

### Fixed

- Saving a password no longer erases the other credentials stored for the
  same host: `save_password` merges per field, so a host can hold a VNC
  password and an SSH passphrase (Files panel, and now the tunnel) without
  one save wiping the other.

## [0.2.0] - 2026-08-01

### Added

- **Tabbed view.** Connected computers can be shown as tabs across the top of
  the library window and switched between like browser tabs, instead of each
  one opening a window of its own. Turn it on in Preferences ▸ Connections,
  "Show sessions as tabs in one window"; it is off by default, so nothing
  changes unless you ask for it.
  - The library is the first tab and cannot be closed. Every session tab
    carries a status dot, the name the server reports for that desktop, and a
    close button; middle-click closes one too.
  - `Ctrl+Tab` and `Ctrl+Shift+Tab` move between tabs, `Cmd/Ctrl+1…9` jump
    straight to one (1 being the library), `Cmd/Ctrl+Shift+W` closes the tab in
    front and `Cmd/Ctrl+Shift+L` returns to the library. The first two and the
    last two are real menu items under Window, which is what makes them work
    while shortcut pass-through is sending everything else to the remote
    machine. The palette (`Cmd/Ctrl+K`) also lists every open session.
  - Only the tab you are looking at draws, holds the keyboard, or answers
    dropped files. The others stay connected and keep their picture up to date,
    so switching back shows the desktop as it is now, not as it was.
  - The preference decides where the *next* session goes. Sessions already
    running stay where they are, in a window or in a tab, because a live
    picture cannot be moved between the two without reconnecting. Connecting to
    a machine that is already open still finds it either way and brings it
    forward rather than starting a second session.
  - Closing the library window with tabs open shuts those sessions down
    cleanly, but skips the parting thumbnail refresh; closing a tab does not.
- **A windows/tabs switch in the library toolbar**, beside the grid and list
  buttons. It is the same preference as Preferences ▸ Connections and the two
  always agree; it is simply within reach of the moment it matters, which is
  the moment before connecting.
- **The session toolbar can be put away by hand.** A collapse button sits next
  to the pin, and `Cmd/Ctrl+Shift+M` now toggles rather than only recalling, so
  the chord that brings the toolbar back also sends it away. Previously it
  could only be waited out, and a pinned toolbar never hid at all.
- **The session toolbar can be dropped anywhere in the window**, not only along
  one of the four edges. Let go within 40px of an edge and it still docks
  flush, which keeps the tidy docked look and keeps the edge meaningful for
  which way menus open and the collapse chevron points. Its position is
  remembered, as before, and shared by every toolbar mounted in tabbed view.
  The collapsed chevron is a drag handle too, so the toolbar can be moved
  without opening it first.

### Fixed

- A key held down while switching away from a session stayed down on that
  remote desktop. Detaching the input handler unhooked its listeners without
  releasing anything, so the keyup went elsewhere and every later keystroke in
  that session arrived with the modifier still applied. Held mouse buttons had
  the same problem. Releasing is now part of detaching, which also covers the
  gesture most likely to cause it, a modifier held down while pressing the key
  that switches tabs.
- Keyboard capture (shortcut pass-through) is now released and re-armed based
  on which window actually asked for it, rather than on the window's name. The
  old rule read the session id back out of a `session-<id>` window label, which
  meant nothing owned capture in a window hosting several sessions, and focusing
  any window that was not a session window force-released the grab.

- SSH host-key pins are keyed on one canonical spelling of the host, so `::1`,
  `[::1]`, `studio.local` and the mDNS-qualified `studio.local.` are one
  machine rather than up to four. Previously each spelling earned its own
  trust prompt and its own pin. Both sides are normalized at lookup time
  rather than only on write, so pins already on disk keep matching and no
  migration is needed. A store that already holds duplicates is folded on
  load, keeping the most recently seen pin: without that, forgetting a key
  would leave a shadow pin behind that answers the next connection, and a
  disagreeing fingerprint there is a hard stop with no way through it.

- The session toolbar could be dragged almost entirely out of the window, drag
  handle and all, leaving no way to get it back. The clamp bounded the anchor
  point to 5 to 95% of the window, but the anchor was the toolbar's *centre* and
  the box hung off it, so on a 1400px window a 614px toolbar reached
  `left: -237px`. Placement is now computed as a clamped top-left corner, which
  is the thing that actually has to stay on screen. A position already stored
  off-screen is re-clamped when it loads, so a toolbar previously lost that way
  comes back rather than staying lost.
- Moving the pointer over the collapsed toolbar chevron reopened the toolbar,
  so it could not be moved past or picked up without it springing open. It now
  opens on a click, and lights up on hover instead.

## [0.1.2] - 2026-07-31

### Added

- **QuickConnect address bar**, always visible under the library toolbar. Type
  an address, press Enter, and you are connected without saving anything first.
  The feature existed before as a dialog behind `Cmd/Ctrl+T` with no visible
  entry point anywhere in the window, so in practice it could not be found.
  - Suggestions as you type, drawn from saved hosts, machines found by
    discovery, and the addresses you last quick-connected to. The last of those
    are kept in the settings blob rather than the store's `history` table,
    because that table is keyed by host id and a quick connect has no host.
  - Typing an address that a saved host already covers connects through that
    host, so its quality, view-only setting and stored password still apply.
  - `Cmd/Ctrl+T` and File -> Connect to… now focus the bar.
- **"Remember this password" now works on a quick connect.** Credentials are
  keyed by host id, so a session with no host profile had nowhere to put one:
  the tick was silently discarded and the password was asked for again on the
  next connection. Ticking it now adopts the endpoint as a saved host, stores
  the password against it, and the new tile appears in the Library while the
  session is still open. A quick connect that saves nothing still leaves no
  trace, and a repeat connect to the same endpoint reuses the host it already
  made rather than adding a second tile.

### Fixed

- An IPv6 address given as a bare literal could not be connected to. `resolve`
  joined the host and port as `{host}:{port}`, so `::1` became `::1:5900`,
  which is not a parseable address. Bare literals are now bracketed before the
  lookup.
- The same fault in the SFTP sidecar: the connection label, the SSH session
  label, and three user-visible error messages (`Connect`, `HostKeyUnknown`,
  `HostKeyChanged`) all joined host and port the same way. Its mirror image
  was there too: `russh::client::connect` and `TcpStream::connect` take
  `(host, port)` as a tuple, which accepts neither a bracketed literal nor a
  DNS name spelled that way, so a host saved as `[::1]` would connect over VNC
  while its Files panel reported the machine unreachable. Brackets are now
  added where a string is built and removed where a resolver is called.
- Matching a typed address against the saved hosts now normalizes case and a
  trailing dot on both sides, so `Studio.local`, `studio.local` and the
  mDNS-qualified `studio.local.` are one machine rather than three. There is
  one definition of that rule (`vnc_store::normalize_address`) instead of the
  session layer and the store each having their own.
- The native `Cmd/Ctrl+T` and `Cmd/Ctrl+N` menu accelerators did nothing. Both
  emitted `menu://action` to the focused window and no window listened for
  them. They are now routed to the library window and handled there, so they
  also work while a session window is in front.
- Address parsing was duplicated between the host dialog and quick connect, and
  both copies mangled IPv6: `[::1]:5901` parsed to a host of `[` or `[::1]`
  depending on the copy. There is now one parser (`ui/src/lib/address.ts`),
  which also understands `host::5901`, `vnc://` links, and rejects out-of-range
  ports instead of passing them to an IPC call that only takes a `u16`.
- The host dialog reported "address is required" for everything. It now shows
  the specific reason the address cannot be used.

## [0.1.1] - 2026-07-31

### Fixed

- Text copied on the remote never reached the local clipboard. Two independent
  faults, both on that path:
  - The Extended Clipboard handshake was half implemented. The client
    advertised the pseudo-encoding but never answered the server's capabilities
    message with its own, and never answered a `notify` (which carries no data)
    with a `request`, so servers using the modern flow had no way to hand the
    text over. A capabilities announcement also sets the notify bit, so it was
    additionally being read as an offer of data.
  - The delivery into the OS clipboard went through `navigator.clipboard`.
    WebKit only honours it while a user gesture is live, and remote clipboard
    text arrives from the socket, so the write was rejected and the rejection
    swallowed. Both directions now go through the shell
    (`set_local_clipboard` / `read_local_clipboard`).

## [0.1.0] - 2026-07-30

Everything below shipped in the `v0.1.0` build. The entries were still filed
under "Unreleased" when that tag was cut; they are grouped here rather than
moved into `0.1.1`, which contains only the clipboard fix above.

### Added

- `#![forbid(unsafe_code)]` on `vnc-core`, `vnc-transport`, and `vnc-store`,
  making the existing absence of `unsafe` compiler enforced rather than a review
  convention. `vnc-discovery` and `vnc-files` already declared it.
- In-app **About and Help** dialog with version, author, license, keyboard
  shortcut reference, and troubleshooting notes. Reachable from the command
  palette, the Help menu, and the macOS application menu.
- macOS code signing and notarization tooling under `scripts/`: self-signed
  identity setup for local development, a linker shim that keeps the code
  identity stable across rebuilds, and a packaging script that signs, notarizes,
  and staples both the `.app` and the `.dmg`.
- `docs/MACOS_SIGNING.md` explaining why an ad-hoc signed build loses keychain
  and TCC grants on every rebuild, and how a stable signing identity fixes it.
- Project documentation for public release: `LICENSE-MIT`, `LICENSE-APACHE`,
  `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, and this changelog.

### Fixed

- Text copied on the remote never reached the local clipboard. Two independent
  faults, both on that path:
  - The Extended Clipboard handshake was half implemented. The client
    advertised the pseudo-encoding but never answered the server's capabilities
    message with its own, and never answered a `notify` (which carries no data)
    with a `request`, so servers using the modern flow had no way to hand the
    text over. A capabilities announcement also sets the notify bit, so it was
    additionally being read as an offer of data.
  - The delivery into the OS clipboard went through `navigator.clipboard`.
    WebKit only honours it while a user gesture is live, and remote clipboard
    text arrives from the socket, so the write was rejected and the rejection
    swallowed. Both directions now go through the shell
    (`set_local_clipboard` / `read_local_clipboard`).
- Native menu items were inert. `menu.rs` emitted a `menu://action` event for
  every custom item, but nothing in the frontend listened for it, so
  **Settings** and **Help** did nothing when selected. The frontend now routes
  those events.
- Notarization stapled the ticket to the disk image only. An app dragged out of
  the DMG carried no ticket of its own, so its first launch on a machine without
  network access would fail Gatekeeper. The `.app` is now notarized and stapled
  before the DMG is assembled, giving both layers a ticket.

### Changed

- Dependency refresh. Rust: `russh` 0.49 to 0.62 (see Security), `rusqlite`
  0.32 to 0.40, `keyring` 3 to 4, `netdev` 0.31 to 0.45, `mdns-sd` 0.11 to
  0.20, `directories` 5 to 6, `zune-jpeg` 0.4 to 0.5, `fast_image_resize` 5 to
  6, `webpki-roots` 0.26 to 1.0. Frontend: React 18 to 19, Vite 6 to 8,
  TypeScript 5 to 7, `@vitejs/plugin-react` 4 to 6.
- CI and the documented prerequisite move to Node 22, which Vite 8 requires
  (`^20.19.0 || >=22.12.0`).
- `rand` stays at 0.8 on purpose. rand 0.9+ implements the rand_core 0.9/0.10
  traits while `rsa` 0.9 requires rand_core 0.6, and the RA2 handshake passes
  an RNG straight into `RsaPrivateKey::new`. Moving forward needs `rsa` 0.10,
  which is still a release candidate. Recorded in `.cargo/audit.toml`.
- The macOS About panel is populated with name, version, author, copyright,
  license, and project URL. It previously used `AboutMetadata::default()` and
  showed only the bundle name.
- `.gitignore` now covers `*.key`, `*.cer`, `*.p8`, `*.pfx`,
  `*.certSigningRequest`, `*.mobileprovision`, and editor directories. It
  previously covered only `*.pem` and `*.p12`.

### Security

- **Upgraded `russh` 0.49 to 0.62**, which fixes RUSTSEC-2026-0154 (unbounded
  32-bit allocation) and RUSTSEC-2026-0153 (unchecked `CryptoVec` allocation),
  both reachable from a hostile SSH peer during file transfer. Patched upstream
  in 0.60.3. The ignore entries for these were removed rather than retained, so
  a regression fails the build.
- Migrated `vnc-files` to the russh 0.62 API: `Handler` now uses
  return-position `impl Future` instead of `#[async_trait]`, authentication
  returns `AuthResult` (which distinguishes full success from partial success)
  rather than a bare bool, `PrivateKeyWithHashAlg::new` is infallible, and the
  agent hands back `AgentIdentity` values that may wrap a certificate.
- `rsa` RUSTSEC-2023-0071 (Marvin) remains accepted and documented. There is
  still no fixed release; the only newer publication is a release candidate
  carrying the same advisory. It is now present twice, directly for RA2 and
  transitively through `ssh-key`.
- Test fixtures no longer embed a real machine name captured from a developer's
  network. The mDNS packet fixture in `crates/vnc-discovery/src/dnsmsg.rs` was
  rewritten with a same-length placeholder label so all wire length fields stay
  valid and the packet remains byte exact.
- Personal signing identifiers and an Apple ID address were removed from
  `docs/MACOS_SIGNING.md`, which now reads as generic setup instructions.

### Initial implementation

Core capability at this point:

- Pure Rust RFB implementation covering protocol versions 3.3 through 3.8.
- Encodings: Raw, CopyRect, RRE, Hextile, Zlib, ZRLE, Tight, and H.264.
- Pseudo-encodings including Cursor, Cursor With Alpha, Desktop Size, Extended
  Desktop Size, Desktop Name, Extended Clipboard, Fence, Continuous Updates,
  LastRect, Extended Mouse Buttons, and the QEMU key, LED, and pointer
  extensions.
- Authentication: None, VncAuth, VeNCrypt, RealVNC RSA-AES (RA2), Apple
  Diffie-Hellman, MS-Logon, and Tight security negotiation.
- TLS through rustls with trust-on-first-use certificate pinning.
- Host library backed by SQLite, with groups, tags, thumbnails, and history.
- Credential storage in the OS keychain, with an encrypted-file fallback using
  XChaCha20-Poly1305 under an Argon2id derived key.
- LAN discovery over mDNS plus a rate-limited subnet scan with RFB banner
  fingerprinting, and hostname resolution over mDNS, LLMNR, NetBIOS, and MS-RPC.
- Wake-on-LAN.
- SFTP file transfer with a dual-pane browser and drag and drop.
- Adaptive quality presets, remote desktop resize, and automatic reconnect with
  backoff and jitter.

[Unreleased]: https://github.com/psmux/DeskVNC/compare/v0.27.8...HEAD
[0.27.8]: https://github.com/psmux/DeskVNC/compare/v0.27.7...v0.27.8
[0.27.7]: https://github.com/psmux/DeskVNC/compare/v0.27.6...v0.27.7
[0.27.6]: https://github.com/psmux/DeskVNC/compare/v0.27.5...v0.27.6
[0.27.5]: https://github.com/psmux/DeskVNC/compare/v0.27.4...v0.27.5
[0.27.4]: https://github.com/psmux/DeskVNC/compare/v0.27.3...v0.27.4
[0.14.0]: https://github.com/psmux/DeskVNC/compare/v0.13.4...v0.14.0
[0.13.4]: https://github.com/psmux/DeskVNC/compare/v0.13.3...v0.13.4
[0.13.3]: https://github.com/psmux/DeskVNC/compare/v0.13.2...v0.13.3
[0.13.2]: https://github.com/psmux/DeskVNC/compare/v0.13.1...v0.13.2
[0.13.1]: https://github.com/psmux/DeskVNC/compare/v0.13.0...v0.13.1
[0.13.0]: https://github.com/psmux/DeskVNC/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/psmux/DeskVNC/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/psmux/DeskVNC/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/psmux/DeskVNC/compare/v0.9.1...v0.10.0
[0.9.1]: https://github.com/psmux/DeskVNC/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/psmux/DeskVNC/compare/v0.8.2...v0.9.0
[0.2.0]: https://github.com/psmux/DeskVNC/compare/v0.1.2...v0.2.0
[0.1.0]: https://github.com/psmux/DeskVNC/releases/tag/v0.1.0
