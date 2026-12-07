# DeskVNC architecture and protocol reference

This document is the detailed technical reference for DeskVNC: the full protocol
feature list, the security model, the crate layout, and the build and packaging
notes. It was the project README through v0.22.0 and is preserved here because
the detail is valuable to contributors and to anyone evaluating the client's
protocol coverage. The README now leads with what the tool is for; this file is
where the engineering detail lives.

---

# DeskVNCViewer

A desktop client for Windows, macOS and Linux, built with Rust and GPUI.
Shared protocol drivers emit ordered updates in process. The desktop client
applies them through the presentation crate and draws the result in GPUI.

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

> **Status: pre-1.0, under active development.** The protocol core is well
> covered by tests and interoperability work is ongoing. The published viewer
> and the native client have separate build paths during the migration. See
> [the parity review](GPUI_PARITY.md) and [the changelog](../CHANGELOG.md).

## Installing

Prebuilt binaries for macOS, Windows and Linux are on the
[latest release](https://github.com/psmux/DeskVNC/releases/latest).

See [the installation guide](INSTALL.md) for platform packages, checksum
verification and permissions.

## Features

This inventory describes the shared protocol stack and published viewer.
Check [scenario parity](GPUI_PARITY.md) for native desktop coverage.

### Protocol

- **RFB 3.3 through 3.8**, with version negotiation.
- **Encodings**: Raw, CopyRect, RRE, Hextile, Zlib, ZRLE, Tight, and Open H.264.
- **Pseudo-encodings**: Cursor, Cursor With Alpha, X Cursor, VMware Cursor,
  Desktop Size, Extended Desktop Size, Desktop Name, Extended Clipboard, Fence,
  Continuous Updates, LastRect, Extended Mouse Buttons, and the QEMU key, LED
  state, and pointer motion extensions.
- **Adaptive quality**: Auto, High, Medium, Low, and Black and White presets.
  Auto tunes JPEG quality and subsampling against measured throughput.
- **Remote resize** through Extended Desktop Size, so the server follows your
  window.

The native VNC path uses [software H.264 decoding](#live-vnc-h264-compatibility-path).
The Windows [surface probe](#windows-h264-surface-probe) validates a separate
hardware decode and presentation path.

### Authentication and transport

- **None**, **VncAuth**, **VeNCrypt** (including the X509 subtypes),
  **RealVNC RSA-AES (RA2)**, **Apple Diffie-Hellman** for macOS Screen Sharing,
  **MS-Logon**, and Tight security negotiation.
- **TLS through rustls** with trust-on-first-use certificate pinning. A changed
  certificate is surfaced rather than silently accepted.
- **SSH tunnelling** for the RFB connection, per host profile. The session runs
  over a `direct-tcpip` channel of an SSH login, which reaches servers bound to
  the remote machine's own loopback and encrypts the session even when the VNC
  server itself offers nothing. Authentication is a saved passphrase, your
  ssh-agent, or a key file. Host keys are trust-on-first-use, pinned in the same
  store the file-transfer sidecar uses, so trusting a machine once covers both.
  No local forwarded port is opened: the channel is the session's byte stream,
  so nothing else on your machine can reach it.

VncAuth is DES based and truncates passwords to 8 characters. That is a flaw in
the protocol, not this client. Prefer VeNCrypt or RA2 where the server offers
them.

### Credentials

- **OS keychain** storage: Keychain Services on macOS, Credential Manager on
  Windows, Secret Service on Linux.
- **Encrypted-file fallback** for headless or locked-keyring environments, using
  XChaCha20-Poly1305 under an Argon2id derived key, with the KDF parameters
  bound as additional authenticated data so they cannot be downgraded.
- Secrets never touch the profile database. A test asserts that saving a host
  writes nothing sensitive into the SQLite file or its write-ahead log.

### Discovery

- **mDNS** browsing for `_rfb._tcp` and `_ard._tcp`.
- **Subnet scan** with RFB banner fingerprinting, rate limited to stay polite on
  shared networks.
- **Name resolution** over mDNS, LLMNR, NetBIOS, and MS-RPC, so hosts show up
  with real names instead of bare addresses.
- **Wake-on-LAN** for saved hosts with a configured MAC address.

Every discovery response is parsed as hostile input. Any host on the network can
answer these queries and the result is rendered in the interface.

### Session and interface

- **Host library** on SQLite with friendly names, groups, tags, live
  thumbnails, connection history, and double-click connect. Computers are
  selected the way files are, with Cmd/Ctrl-click, Shift for a run, or a
  marquee sweep, and a selection can be dragged onto a group or a tag in the
  sidebar to file the whole lot at once.
- **QuickConnect** address bar: type `host`, `host:1`, `host:5901`, `host::5901`,
  `[::1]:5901`, or a `vnc://` link and press Enter. Nothing has to be saved
  first, and typing the address of a host you did save connects through that
  profile so its settings and password still apply.
- **Command palette** for keyboard-driven navigation.
- **Windows or tabs**: each session opens in a window of its own, or, with
  "Show sessions as tabs in one window" in Preferences, as a tab in the library
  window that you switch between the way you switch browser tabs.
- **Display modes**: fit, aspect-fit, 1:1, and custom zoom, all HiDPI correct.
- **Input**: full mouse and keyboard, scancode mode via the QEMU extension,
  and three-tier shortcut pass-through so host and guest shortcuts coexist.
  Global capture uses platform APIs and needs Accessibility permission on macOS.
- **Extended Clipboard** with UTF-8, RTF, and HTML, falling back to Latin-1 for
  older servers.
- **File transfer** over SFTP with a dual-pane browser and drag and drop.
  Remote filenames are validated before they are used to build local paths.
- **Automatic reconnect** with fast first retry, then backoff with jitter, while
  preserving session state.
- **System tray** and global shortcuts.

## Architecture

```
crates/
  remote-core/         Protocol agnostic session contract: options, events, commands, state
  remote-pixel/        Pixel format conversion, no dependencies at all
  vnc-core/            RFB protocol, encodings, security, input, clipboard, session, reconnect
  vnc-transport/       TCP and TLS (rustls) with trust-on-first-use pinning
  vnc-discovery/       mDNS, subnet scan, banner fingerprint, name resolution, Wake-on-LAN
  vnc-store/           SQLite host profiles, keychain credentials, thumbnails
  vnc-files/           SFTP file transfer and SSH tunnelling (russh)
  vnc-input-capture/   Platform global input capture
  deskvnc-gpui/        Desktop entry point, windows, menus and session views
```

Each protocol implements `remote_core::ProtocolDriver` and feeds the same
session contracts. Protocol crates can be built and tested independently of
the desktop UI. Dirty rectangles, decoded frames and input stay in process.
`vnc-core` re-exports shared types such as `Rect` for existing callers.

Shared wire parsers and software framebuffer operations are written in safe
Rust. Platform APIs that require `unsafe` sit behind adapters such as
`vnc-input-capture` and `remote-video-windows`. Validate remote geometry and
coded data before handing them to those adapters.

Source comments cite an internal specification as `PRD/NN §S`. Those documents
are not part of this repository. The citations record why a decision was made,
so treat them as provenance rather than links. Public technical notes live in
`docs/`.

## GPUI desktop migration

The desktop application uses GPUI for windows, controls and layout. Session
and media crates are independent of UI frameworks. Keep dependencies directed
toward the shared contracts and assemble implementations at the desktop entry
point. The [mobile app](../mobile/README.md) has its own build and release path.

| Crate | Responsibility |
| --- | --- |
| `remote-core` | Session commands, events, and driver contracts. |
| `remote-session` | Connection lifecycle, authentication prompts, cancellation, routing, and the session state and permissions observed by desktop consumers. |
| `remote-terminal` | Bounded PTY screen state, VT input encoding and scrollback for native terminal views. |
| `vnc-core`, `rdp-core`, `ssh-core`, `boundary-driver`, `gamestream-core` | Protocol framing, negotiation, and protocol-owned state. |
| `remote-video-decode` | Client video decoding with the existing software implementations first, then hardware and compute backends. Codec routines that already have independent homes, such as `rdp-codecs`, stay there. |
| `remote-media-transport` | SRTP/SRTCP packet protection and replay tracking. Session negotiation, socket lifetime and codec packetization are caller responsibilities. |
| `remote-video-encode` | Host-side video encoding behind a separate interface. Add this crate when moving host encoder code. Desktop viewers do not need an encoder to show a session. |
| `remote-video-render` | Surface import, ordered updates, GPU composition, presentation and transfer metrics. Platform backends sit behind this boundary. |
| `remote-video-hevc` | Checked HEVC Range Extensions access units and synchronous VideoToolbox or NVIDIA NVDEC hardware decoding. |
| `remote-video-windows` | Headless Media Foundation decoder and same-device D3D11 conversion probe. |
| `remote-audio` | Shared PCM playback, device selection, buffering, and format conversion. Protocol-specific audio decoding produces PCM or uses shared codec code when it has multiple consumers. |
| `remote-input` | Focused input routing, key and button lifetime, aspect-fit coordinate mapping, and backpressure policy. |
| `vnc-input-capture` | Existing OS-level capture for shortcut passthrough. Keep it reusable across protocols. |
| `desktop-instance` | Per-user launch ownership and activation requests. The GPUI shell restores and activates the existing window. |
| `agent-plane` | Agent leases, input dispatch, observations, and the local `dvvp.v1` listener, framing and JSON-RPC transport. The viewer supplies request handlers and user consent. |
| `deskvnc-gpui` | Desktop UI and assembly of the runtime, media, and input implementations. |
| `deskvnc-contract-tests` | External tests of publicly observable behavior. See [the agent instructions](../AGENTS.md#contract-tests). |

These are ownership boundaries for the migration. Add crates as their first
implementation moves in. Keep wire parsing and stream ordering with the
driver. Allow the decode-to-render contract to carry a CPU buffer or a
GPU-owned surface with explicit lifetime and synchronization. The render
backend can use the GPU surface directly and record any upload, readback,
GPU copy, or cross-adapter transfer. Ordered rectangle updates retain their
ordering and resynchronization behavior across backends.

### Native VNC slice

Build the Windows development binary with `cargo build --locked -p deskvnc-gpui`.
The GPUI viewer prefers an existing GPUI library, then looks for the published
viewer's library using the same SQLite schema. A second launch activates the
window already serving that library. It supports saved hosts, grid and list views,
search, sorting, favorites, .rdp profile import, and address-based quick
connect. The host editor stores protocol and credential references. The
first session provider is VNC, with in-session authentication and server
fingerprint approval. OS-backed credential resolution runs away
from the UI thread when a saved VNC host uses it.

Graphical sessions forward ordinary input when the session pane is focused
in an active window and the driver is connected. Focus loss, resize,
authentication prompts and reconnect release held input. The profile's
view-only setting keeps input locked for that host. The GPUI adapter uses
focused window events and local keyboard layout keysyms. The contract test
drives the same input router into the VNC driver over an in-memory stream and
checks that releasing input ends a held drag and releases the remote keys.

For visual checks on Windows, run the capture script after building the viewer.
It requires Python with Pillow and pywin32.

```powershell
python scripts/capture-gpui.py --output target/gpui-visual library edit list favorites empty new session
```

The script uses a fresh SQLite library for each screen, starts the window
hidden, shows it behind existing windows without activation, and captures
only that window. The session scenario feeds a fixture frame to the shared
renderer through an in-process demo driver. Demo profiles use example
addresses and bypass the network and system credential storage.
Capture `loopback` to exercise Quick Connect with the production VNC
driver over an ephemeral TCP port on 127.0.0.1. The script checks visible
pixels from both an H.264 rectangle and a Raw rectangle and confirms that
the connected endpoint was saved. The `refused` capture uses a bound port
with no listener and checks that the failed endpoint was not saved.

To open the demo interactively yourself, run
`target/debug/deskvnc-gpui.exe --demo library target/gpui-demo`.

```mermaid
flowchart LR
    Wire["RFB"] --> Driver["vnc-core / driver"]
    Driver -->|RGBA, JPEG, H.264, CopyRect| Framebuffer["remote-video-render / CPU framebuffer"]
    Framebuffer <-->|JPEG and H.264 to RGBA| Decode["remote-video-decode"]
    Framebuffer -->|BGRA snapshot of changed tiles| Adapter["deskvnc-gpui / latest completed image"]
    Adapter -->|Upload changed textures| View["GPUI / window"]
```

All server rectangles are applied in order in one software framebuffer capped
at 32 Mi pixels (128 MiB at four bytes per pixel). The window can skip
completed snapshots when presentation lags. GPUI uses one image for desktops
up to 4096 pixels per side. Larger desktops use 1024-pixel tiles with a
one-pixel overlap for filtering. Only tiles that intersect damage are rebuilt.
The cap on the size of one GPUI image is independent of the desktop size.

### Apple Screen Sharing Standard encodings

Preferences → Connections selects the encoding offer for new encrypted Apple
Screen Sharing sessions. The desktop defaults to Auto, which offers 1011,
1002, Zlib, ZRLE, CopyRect and Raw in that order. The server chooses from
this list. Full offers Zlib first and Thousands offers 1002 first for
explicit comparisons. See the [wire format measurements][apple-rfb].

The GPUI viewer uses Apple's push delivery for encrypted sessions. It arms the
whole desktop with `AutoFrameBufferUpdate` at interval zero on connect and
after display announcements. It leaves the cadence of dirty regions and
Adaptive refinements to the Mac. Full refresh remains available. The shared
driver also supports request delivery for existing callers.

On an established Apple push view, the desktop waits up to 4 ms for adjacent
partial updates before taking a snapshot. A single Mac capture can arrive
as several RFB updates with no shared frame marker. The short wait groups
nearby strips without changing wire pacing. Other protocols still drain only
updates already queued, and a control event ends either batch.

The VNC driver owns negotiation and length-prefixed RFB framing. Thousands
inflates RGB555 in its own connection-scoped zlib stream. The 1011 adapter
passes Adaptive bodies to `remote-video-decode::apple_mvs`, which keeps the
quantization tables, tile coefficients and cache for that connection. It
emits ordered RGBA bands and copies to the same framebuffer used by other
VNC encodings. A copy reads the shared framebuffer, including earlier
rectangles in the same update. A decode error terminates the current
connection so its partial codec state cannot carry into a reconnect.

[apple-rfb]: https://github.com/andrewtheguy/zdesk/blob/1bfdb3ea6b82ef3fbd45ba90580962fd57f10ddb/docs/apple-vnc-889.md#apples-own-framebuffer-encodings

#### Standard viewer parity

This compares the current GPUI desktop with the documented and measured
behavior of the macOS Standard client. Dynamic virtual-display resolution,
system audio and HDR belong to [High Performance][apple-modes]. Test and
source coverage establish each DeskVNC path. A matched live comparison is
still required for perceptual equivalence.

| Behavior | Native Screen Sharing Standard | DeskVNC desktop | Difference and reason |
| --- | --- | --- | --- |
| Physical desktop and repaint cadence | Shares the physical desktop and arms Apple push with interval zero. | Same delivery request in encrypted Apple sessions. The viewer applies strips in wire order and groups nearby partial updates before presentation. | The renderer still uploads a CPU snapshot. A matched workload is required to compare cadence, transients during a drag and input-to-paint latency. |
| Full quality | Offers lossless Zlib first. | `Full (Zlib)` offers the same first encoding. | Compare actual-size pixels against the native client. Identical encoding alone does not establish identical presentation. |
| Adaptive quality | Offers MVS and Thousands ahead of standard RFB encodings. Sends coarse tiles followed by refinements. | `Auto` offers those codecs. Contract tests exercise pixel reconstruction, refinements and tile copies. | Compare the sharpness reached after motion settles on the same display. |
| Quality switch during a session | View menu switches Adaptive and Full in the active session. | Session and the floating toolbar offer Adaptive and Full. The driver sends the encoding list and rearms Apple push at an update boundary. Connection-scoped decoders keep their state. | Native-server checks for a switch in both directions during motion are pending. |
| Display geometry | A counted v5 layout reports the transmitted framebuffer size, even if it is different from the main screen. | The parser uses those dimensions when the v5 header and count agree, with the older record-based interpretation for legacy layouts. | Covered with selected and combined display fixtures. Live comparison is pending. |
| Physical monitor selection | `SetDisplay` selects one physical display or the combined desktop. The replying layout confirms the selection. | The display picker sends `SetDisplay` on supported Apple layouts, then follows the selection reported by the server and rearms push. | Display switching, hotplug and reconnect still need a native multi-display run. |
| Combined and separate display views | The native client can show the combined desktop or place the physical displays in separate windows. | View → Displays opens separate windows backed by one Apple connection and one framebuffer. Each uses its display region. | Separate windows share the session's scale and zoom settings and can enter fullscreen independently. |
| Retina and DPI | `SetServerScaling` scales on the Mac before encoding. For mixed densities the native client can compose display regions at their point sizes. | Supported layouts negotiate server scale from the GPUI window density. Combined views project logical regions back to their own backing pixels. | Verify mixed-density coordinate mapping and live monitor DPI changes against the native client. |
| Large physical displays | Full may carry the native 5K or 6K framebuffer. | A pixel budget allows 5K, 6K and ultrawide desktops. GPUI uploads damaged tiles for surfaces wider or taller than 4096 pixels. | GPUI uses a conservative tile size. The backend's device-specific texture limits are not available through the current public GPUI API. |
| Fit, actual size, zoom, fullscreen | Provides fit, full-size view, zoom and fullscreen. | Equivalent local controls exist. | Pixel mapping and interpolation still need a matched DPI comparison. |
| Scrolling a larger viewport | The pointer can pan a larger remote screen in the modes offered by Display preferences. | Pointer-edge panning shares its viewport with drawing and input. | Compare pan speed and cursor alignment during movement in Actual Size and at higher zoom. |
| Keyboard, pointer and wheel | Includes normal input, Mac key mapping and Apple's precise scrolling where supported. | Focus-gated keyboard and pointer input, remote cursor rendering, Apple precise scroll when advertised and RFB wheel events otherwise. | Live gesture, shortcut and modifier comparisons are pending. |
| Observe and Request Control | Can observe without controlling, highlight the pointer location, and ask the remote user to grant control. | View Only suppresses local input. Login can separately ask to share an occupied Mac session. | Local input gating and initial session selection do not implement a mid-session control request or observe highlight. |
| Text clipboard | Shared clipboard and manual copy/paste. | Manual send and receive, with per-host opt-in for local text synchronization. | The explicit opt-in is a privacy decision. The Apple session carries plain text through the shared clipboard contract. |
| Images, rich pasteboard and dragging selections | Can share text and images or drag content across the screen sharing window. | Apple clipboard delivery extracts plain text. | Rich formats and drag/drop need typed clipboard data and the corresponding Apple transport and UI. |
| Drag-and-drop files and folders | Can send items in either direction by dropping them into or out of the session window. | File Transfer is a separate SFTP flow. | It requires SSH access and does not implement Apple's in-session file transport. |
| Direct connections and authentication | Network discovery, hostnames or addresses, and Mac credentials. | Nearby discovers `_rfb._tcp`. Quick Connect and saved hosts support direct VNC. The driver supports a Mac user account for sign-in and server-key verification for encrypted RFB. | The credential store and host trust prompts have platform-specific presentation. Direct connectivity is the equivalent workflow. |
| Share the occupied screen | A user may grant a request to share or control their screen. | The Apple driver surfaces the occupied-session choice and waits for sharing to be granted where the server offers it. | Address-based session selection is covered by the Apple harness. Apple Account invitations and mid-session control requests are separate flows. |
| Apple Account invitations and blocking | Can connect using an Apple Account and manage who may send sharing requests. | Direct address-based connections and the DeskVNC support workflow. | Apple Account routing, contact policy and invitations require Apple service integration outside direct Apple RFB. |
| Saved connections, groups, tabs and toolbar | Remembers connections, supports connection groups, tabs, connection info and toolbar customization. | Library profiles and groups, tabs or windows, connection info and toolbar visibility. | The GPUI library and toolbar have their own presentation. The native toolbar editor and exact grouping behavior are separate UI parity work. |

Validate Standard with the same Mac, physical display, route, quality and
pixel mapping. Compare Full at actual size to establish a lossless reference.
Compare Adaptive during a drag and after the screen settles. Replay identical
decoded rectangles to compare framebuffer pixels independently of window
scaling. The published layout descriptions disagree on some field offsets and
rectangle semantics. The counted v5 form and legacy form are distinguished
before interpreting geometry. Display selection and server scaling use the
counted form and only apply confirmed geometry.

#### Standard visual parity ledger

This ledger tracks the move from Apple's Standard viewer to DeskVNC desktop.
It covers image delivery, presentation and the controls that affect what the
user sees. Request Control, shared clipboard improvements and file transfer
are deferred. Apple Account integration is out of scope. High Performance
remains separate from Standard.

| Item | Work | Acceptance |
| --- | --- | --- |
| 1. Repeatable comparison | Use the same Mac, physical display, network route, quality and effective pixel mapping. Run the existing benchmark with the same Apple push delivery as GPUI. Compare each viewer in its own run so two viewers do not compete for the same host. | Retain a repeatable workload with a static text pattern, scrolling, fast window dragging and an idle settle period. Record source and displayed dimensions, update cadence, long gaps and input-to-visible latency for Full and Adaptive. Pair screenshots or recordings at the same effective scale. |
| 2. Wide and high-resolution desktops | Replace the fixed 4096 desktop side limit in [`SoftwareDesktop`](../crates/remote-video-render/src/desktop.rs) with a checked pixel and memory budget. Choose texture sizes from the presentation backend's actual capabilities. Split the presentation surface when one texture cannot fit. Keep framebuffer coordinates and ordered copies across texture edges. | Present 5120 × 1440, 5120 × 2880, 6016 × 3384 and 7680 × 2160 at their received resolution on supported hardware. Verify updates and copies across texture boundaries. Decline unsupported sizes with a clear error while keeping allocation and queued frame memory bounded. |
| 3. Physical display selection | Complete the `SetDisplay` path using the confirmed display ID and framebuffer size from Apple layouts. Populate the display menu from the Mac's display list and rearm push after a confirmed change. The counted v5 geometry parser and contract fixtures are already in place. | Switch between two physical displays and the combined desktop. The menu and pointer coordinates follow the confirmed layout. Reconnect and hotplug converge on an available display. |
| 4. Retina and mixed densities | Add `SetServerScaling` for the supported physical display layouts. Apply the scale reported in the layout to both presentation and input. Compose mixed-density regions with the same point geometry as the native viewer. | Test 1× and 2× remote displays, mixed-density layouts and moving the local window between displays with different DPI. Text remains sharp at the intended scale and clicks land correctly at the edges of every region. |
| 5. Full and Adaptive in an open session | Replace the generic Apple quality controls with a native Full / Adaptive transition. Preserve decoder state across the transition and keep push armed. | Switch both ways during movement and after the screen settles. Full converges to the lossless reference. Adaptive resumes refinements and cached tile copies. The session keeps updating and accepts input. |
| 6. Viewport and display views | Align Fit, Actual Size, zoom, fullscreen and pointer-edge panning. Use the same transformed viewport for painting and hit-testing. Support combined and separate display views backed by the same Apple session. | At Actual Size, a source pixel maps to one physical output pixel. The user can reach every edge of a remote image larger than the window. Cursor, clicks and zoom remain aligned in windowed, fullscreen and separate-display views. |
| 7. Scrolling and cursor feedback | Compare Mac pointer coordinates, cursor updates and scroll behavior with the native viewer. Route Apple's precise scrolling on supported servers and keep classic RFB wheel events for other servers. | Cursor shape and position stay aligned during motion, zoom and display changes. Slow and fast scrolling, including horizontal scrolling, produce the same direction and comparable movement as the native client. |
| 8. Visual regression and final comparison | Compare Full framebuffer output at 1:1, then compare Adaptive while moving and after refinement. Use the presentation and timing evidence from item 1 to isolate remaining decoder, scaling or frame delivery differences. Exercise resize, display change, lock, wake and reconnect. | Full reproduces the reference framebuffer pixels on the test fixture. Adaptive settles to comparable detail on the same display. Compare p95 and p99 input-to-visible latency and update gaps against the spread of repeated native runs. Look for additional stale strips, partial presentation and blank desktops after transitions. Record the platform and display configurations exercised. |

The contract suite checks Apple input messages, decoded rectangles, wide
surfaces and copies across tile edges, and pointer projection through a panned
or mixed-density viewport. A Windows GPUI loopback run displayed 5120 × 1440,
5120 × 2880, 6016 × 3384 and 7680 × 2160 with both initial content and an
incremental right-edge update. The controlled native reference run is pending.
The delegated MacBook Pro test process lacked Accessibility and screen
capture permission, so it opened no Screen Sharing session and captured no
motion. Display switching, Retina, quality transitions and motion parity
therefore still need matched live measurements.

The [Standard follow-up][apple-standard-follow-up] records the live symptoms,
the native comparison and the remaining acceptance checks. F9 and the
benchmark record MVS decode time after the payload is in memory. Compare it
with the gap before the next update header, snapshot cost and presentation
timings when profiling a reproducible drag. Track High Performance separately
from this Standard work.

[apple-standard-follow-up]: https://github.com/iXab3r/DeskVNC/issues/4

See [Apple's viewer guide][apple-viewer], the [measured display and scaling
behavior][apple-displays], and the [independent layout fixture][apple-layout-fixture].

[apple-viewer]: https://support.apple.com/en-sg/guide/mac-help/mh14066/mac
[apple-modes]: https://support.apple.com/en-ie/guide/mac-help/mchl1883115d/27/mac/27
[apple-displays]: https://github.com/andrewtheguy/zdesk/blob/1bfdb3ea6b82ef3fbd45ba90580962fd57f10ddb/docs/apple-vnc-889.md#displays
[apple-layout-fixture]: https://github.com/kitknox/rootshell-vnc/blob/93d900fdebafef20239df732f0a72cb071b29796/Tests/RFBTransportTests/Support/AppleDisplayInfo2TestPayload.swift

### Apple Screen Sharing High Performance

The [native media comparison and receiver experiments](APPLE_SCREEN_SHARING_MEDIA.md)
trace connection setup, codec selection, strip ordering, keyframes and display corruption.

The [High Performance integration][apple-high-performance] uses the Apple RFB
connection for authentication and media negotiation. Apple sends video and
audio on separate UDP legs. The [measured wire reference][apple-media-wire]
describes the encoding-1010 control replies, the AES-256 SRTP profile and the
H.264 packetization used when offered a single video tile.

`vnc-core::apple::media` parses the media control replies and reconstructs
single-tile H.264 pictures from ordered RTP packets. Type-18 sample descriptions
supply the parameter sets, and the shared video decoder checks the completed
Annex B picture against its display size. A sequence gap discards incomplete
and dependent pictures until an IDR with parameter sets arrives. The receiver
requests that IDR on detecting loss and limits repeated PLI feedback to one per
250 ms. After the first authenticated video packet, the receiver also sends a
standalone SRTCP RCTL report every 50 ms. It echoes the video RTP timestamp,
counts received packets, and estimates queue growth from the 24 kHz media
clock. F9 shows the reports sent, the longest assembled-picture gap, time spent
waiting for a keyframe, and keyframe requests in the sample. GPUI publishes a
complete picture as soon as it is ready. Within one refresh
of publication it can decode a superseded picture for prediction only if
another full picture is already queued. Full-display H.264 writes directly
into the software framebuffer.
`remote-media-transport` authenticates and decrypts the incoming packets before
assembly and can protect SRTCP feedback using the opposite direction's key.
Contract fixtures exercise that path through OpenH264 and cover lost packets,
rollover, replay rejection and tampering.

`MediaSetup` exercises the opening exchange on the shared Apple record layer.
It checks the ServerInit command bitmap before requesting one SDR virtual
display, sends `SetDisplayConfiguration` before `SetEncodings`, and waits for
both the virtual layout and the UDP port announcement. It writes one
`0x1c` offer. Before starting the receiver it checks the AVConference audio
capability, video payload, tile count and any dimensions in the answer.
The contract fixture runs this exchange against an encrypted mock peer. The
GPUI host editor offers Auto and Standard beside the VNC address. Auto is the default for new profiles and Quick Connect. It tries High Performance on a direct Apple connection with a compatible encrypted login. A missing capability, rejected offer or unavailable UDP stream can trigger one fresh Standard connection with the negotiated login method. Saved profiles retain their previous preference. Production binds
both UDP legs to the same local and peer addresses as the authenticated TCP
connection. Media keys and replay state belong to that session.

| Wire behavior | Evidence and DeskVNC status |
| --- | --- |
| Version and input | DeskVNC negotiates RFB 003.889, uses backing-pixel coordinates and converts the middle and right buttons to the native order. Screen Sharing Standard retains its existing version negotiation. |
| Display and port order | Record captures show the display configuration first. The 4K backing, 1920×1080 logical mode and UDP announcement were observed on a physical Mac. The Mac returned the virtual layout only after DeskVNC advertised DisplayInfo (0x44d) alongside DisplayLayout (0x451). |
| Encryption | The offer contains both directions' SRTP keys. DeskVNC writes it through the Apple record stream, including when a native viewer would use a cleartext session. |
| Offer profile | After a local hardware decode probe, the viewer offers HEVC PT 100 with four strips. Other clients offer H.264 PT 123 with one picture. Each offer includes the audio leg. A rejected HEVC configuration or a sustained failure to produce a display can retry once with AVC on a fresh encrypted connection. |
| Answer and media lifetime | DeskVNC checks answer framing, authenticates the video source, sends SRTCP receiver reports on both legs and requests an IDR after loss. A new port announcement requires fresh layout confirmation and new keys. Contract tests exercise repeated negotiation. A startup deadline covers missing ports, answer or first picture. Afterward, authenticated video RTP and SRTCP reports drive a separate timeout. A brief interruption can recover with a picture request. Sustained video loss reaches Standard in Auto. |

The original Windows `remote-bench apple-media --profile <saved-host>` measurements used the pinned
Apple RSA/SRP profile in view-only mode and OpenH264. The physical Mac sent a single 3840×2160 SDR stream whose
SPS declares five reference frames. A ten-second view-only run painted 44
pictures with a mean decode and RGBA conversion time of 23.68 ms. This was an
uncontrolled desktop scene. A separate opt-in `--move-pointer` run sent one
button-free move to (1280,720) in backing pixels. The target region changed
in the decoded stream. The Mac did not echo the coordinates on RFB.

Windows keeps feeding the DXVA decoder when it buffers an input picture. The
software decoder can show the first IDR while hardware output warms up. After
a hardware failure the software decoder restarts from an independent picture,
and F9 shows the reason for the switch. Contract tests check that a moving
window in a synthetic 4K five-reference stream restores the exposed background
on both paths.

On macOS the High Performance session authenticates the separate audio RTP stream, decodes 48 kHz stereo AAC-ELD using CoreAudio and sends PCM directly to the media stream’s default output queue, independently of GPUI frame processing. The viewer reports receive and playback counters in F9. See the [macOS audio measurements](APPLE_SCREEN_SHARING_MEDIA.md#macos-stereo-playback). Windows hardware decoding has
local AVC and compositor coverage. The HEVC path reorders authenticated packets within a bounded window, runs one ordered hardware decoder off the receive loop and updates individual strip textures in GPUI. See the [HEVC session results](APPLE_SCREEN_SHARING_MEDIA.md#deskvnc-hevc-receiver) for the MacBook hardware run and Windows coverage. Host-initiated display changes remain open.

For native comparisons, record the client and host macOS builds, authentication
branch, encryption policy, display mode, and ordered message types and fields.
Replace session identifiers and remove credentials and media keys from fixtures.
Use the native transcript to confirm or revise each observed difference before
claiming parity for that macOS build.

[apple-high-performance]: https://github.com/iXab3r/DeskVNC/issues/6
[apple-media-wire]: https://github.com/andrewtheguy/zdesk/blob/1bfdb3ea6b82ef3fbd45ba90580962fd57f10ddb/docs/apple-vnc-889.md#the-media-stream-high-performances-picture-and-sound

### Live VNC H.264 compatibility path

The viewer advertises RFB encoding 50 alongside standard VNC encodings
when the connection supports advertising it. The server chooses an encoding
for each rectangle. Each H.264 rectangle carries an Annex B access unit
and a context slot from the driver. The shared decoder checks picture
geometry and compressed input bounds before dispatching to OpenH264. The
renderer processes the resulting RGBA and the following CopyRect in wire
order. The supported stream is progressive 8-bit 4:2:0 AVC with one picture
per access unit, no B slices, and a visible H.264 tile up to 4096 x 2160.
A fresh context starts at an IDR with in-band SPS and PPS. Context resets and
reconnects discard the corresponding reference pictures.

If H.264 validation or decoding fails, the viewer stops consuming H.264 and
asks the VNC driver to renegotiate standard encodings and fetch a full frame.
Other rectangles continue through the ordered framebuffer. The test suite
exercises negotiation, a real encoded tile followed by CopyRect, and fallback
on a single in-memory RFB connection after a VNC password prompt.
The session toolbar reports H.264 after the first decoded picture and
reports the fallback if the decoder has to switch back to standard encodings.

This path decodes and composes on the CPU, then uploads a GPUI snapshot. The
checked Annex B input is independent of OpenH264, so a platform decoder can
reuse it and return a native GPU surface. Apple High Performance uses this interface for
whole-display pictures on Windows. Mixed Tight H.264 rectangles and CopyRect
continue to use the ordered software framebuffer.

### Live connection metrics

In a GPUI session, **F9** or **Stats** toggles the metrics over the remote
image. Compare received RFB updates, BGRA snapshots and newly painted images
per second while the remote desktop is moving. Compare the longest gaps
between incoming updates and between paints. A long driver delivery wait
can indicate a full event queue behind the driver.

The panel separates the RFB rectangle future's active poll time from its
suspended time. Suspension includes socket reads and scheduling. Local
samples also separate JPEG/H.264 decoding, framebuffer application, the BGRA
snapshot, and the wait and CPU submission time for GPUI paint. GPUI paint
submission can include atlas work. It does not measure GPU completion or
monitor presentation. RFB does not expose host capture or encode timestamps.
Network latency carries its source, since a request-to-update estimate also
contains non-network work.

### Native GameStream video

On the GPUI desktop, open a saved GameStream host or enter
`gamestream://hostname` in Quick Connect. The first connection displays a
PIN for the Sunshine host. DeskVNC verifies the host proof and keeps the
paired client identity and the SHA-256 fingerprint of the host certificate.
Windows protects each new pairing with current-user DPAPI and atomically
stores the encrypted file in the viewer's data directory. It reads older
pairings from Credential Manager. Other platforms use their OS credential
store. Existing entries that contain the full host certificate still work.
It launches the published Desktop application, or resumes that application
when it is already running. A different running application produces an error.

The viewer negotiates 8-bit SDR video at 60 fps. On Windows it opens a Media Foundation HEVC Main decoder on the compositor’s D3D11 adapter, then selects HEVC if Sunshine also advertises it. GPU surfaces stay on the adapter through presentation. Other hosts and decoders use H.264. An HEVC negotiation or decode failure retries once with H.264 using the existing pairing. F9 shows the active codec and decoder. The viewer requests 1920×1080 at 20 Mbps when both physical window dimensions exceed 1280×720 at connection time, and 1280×720 at 10 Mbps otherwise. The selected dimensions also drive decoder validation and pointer coordinates.
Sunshine's encrypted RTSP negotiates the media ports. The driver receives
RTP, reassembles frames and requests a keyframe on loss. On macOS,
`remote-video-macos` requests hardware VideoToolbox decode and returns a
retained NV12 surface to GPUI. Screenshots read pixels back on demand.
`remote-video-render` falls back to OpenH264 when hardware is unavailable.
Set `DESKVNC_GAMESTREAM_DECODER=software` to force the H.264 CPU path on Windows or macOS.
The driver maps focused keyboard, absolute mouse, button and scroll commands to encrypted reliable control messages. View-only and focus loss release held input. The audio receiver decrypts negotiated RTP audio, briefly holds out-of-order packets (up to 15 ms) and decodes 5 ms stereo Opus to 48 kHz PCM. The audio socket has its own receiver and sends PCM directly to the playback worker. Headless callers can still receive audio events. The default output begins with a 30 ms reserve and increases the refill target by 15 ms after an underrun, up to 100 ms. F9 reports the Opus payload bitrate, packet loss and concealment, delivery drops, buffered audio and device errors. A capability check is available via
`deskvnc-gpui --gamestream-probe HOST [PORT]`.

For a view-only check from a terminal, run
`deskvnc-gpui --gamestream-capture HOST PORT OUTPUT.png [720p|1080p]`. It opens the
same host identity as the viewer, prints a PIN on first pairing, plays
the audio stream, saves a decoded desktop frame after five seconds of video
and reports the video and audio counters. It runs without opening a window
or capturing local input.

#### Pair a new Windows laptop

1. On the laptop that will share its desktop, install Sunshine using the
   Windows installer. With the default service installation it starts in the
   background. Open `https://localhost:47990` in a browser **on that laptop**.
   At first setup, choose a username and password for the local Sunshine
   management page and save them in your password manager.
2. Sign in to the management page and open **PIN**. Keep it open. On the
   Mac, open the laptop's GameStream profile in DeskVNC. On a shared tailnet,
   use the laptop's Tailscale DNS name or IP when creating the profile.
3. Enter the four digits shown by DeskVNC into the PIN page on the laptop.
   If prompted for a device name, enter a recognizable label such as
   `DeskVNC MacBook`, then submit. If DeskVNC has timed out, reconnect and
   submit the new PIN. Later connections with the saved identity use the
   existing pairing. Each new client identity needs its own pairing.

An existing installation that asks for a login has already been configured.
Check the browser's saved passwords for `localhost:47990`. If the owner
chooses to replace forgotten credentials, Sunshine provides the local
`--creds` command. [Sunshine setup guide](https://docs.lizardbyte.dev/projects/sunshine/latest/md_docs_2getting__started.html)
and [credential recovery](https://docs.lizardbyte.dev/projects/sunshine/latest/md_docs_2troubleshooting.html).

### Windows H.264 surface probe

`remote-video-windows` reads a bounded, fixed-size local H.264 MP4
through Media Foundation. Its DXGI path accepts only NV12 decoder
surfaces from the selected D3D11 device. It keeps the Media Foundation
sample alive until the GPU fence completes. The video processor converts
the visible rectangle to a BGRA texture on that same device. The
software path packs the decoded NV12 sample in CPU memory and explicitly
uploads it to the same converter. Coded macroblock padding is included in
the upload count and cropped when producing the visible image.

```powershell
New-Item -ItemType Directory -Force target/gpui-video
ffmpeg -f lavfi -i testsrc2=size=1920x1080:rate=60 -frames:v 180 -c:v libx264 -preset fast -crf 20 -pix_fmt yuv420p -bf 0 -g 60 -movflags +faststart target/gpui-video/h264-1080p60.mp4
cargo run --locked -p remote-video-windows --example h264_probe -- target/gpui-video/h264-1080p60.mp4 0 both 5
```

The example alternates CPU and DXGI order between runs. Its CSV reports
wall time, first sample time, and warm per-sample throughput and
percentiles after 12 warm-up frames for recordings with more than 12
frames. Sample timing covers the decoder read through the
BGRA conversion fence. The CSV counts application-level pixel
uploads and readbacks. Driver-internal transfers, asynchronous
pipeline depth, swapchain presentation, and display timing are
outside these measurements.

To verify that the decoder used hardware rather than only allocated
a DXGI surface, sample the Windows GPU Engine counter for the probe
process and its `VideoDecode` engine. Media Foundation applies DXVA
when the selected decoder supports it and receives a D3D device manager.
[Microsoft Source Reader documentation](https://learn.microsoft.com/en-us/windows/win32/medfound/mf-source-reader-d3d-manager)

### H.264 playback in the Windows viewer

The Windows viewer can play a local recording in a dedicated GPUI window.
GPUI lays out the toolbar and video area. The video area owns a child
Win32 window with a DXGI flip-model swap chain. Media Foundation and the
video processor use the same D3D11 device as that swap chain. The video
processor writes BGRA directly into its back buffer. The decoded sample
is held through the conversion fence, then DXGI submits the buffer to DWM.
Playback is paced by media timestamps and retains the final frame while the
pane is open.

```powershell
target/debug/deskvnc-gpui.exe --play-h264 target/gpui-video/h264-1080p60.mp4
python scripts/capture-gpui.py --recording target/gpui-video/h264-1080p60.mp4 --output target/gpui-video/player
```

Use `--adapter INDEX` to select a DXGI adapter. The screenshot script
waits for submission of a short recording and checks that the video area
contains rendered pixels. DXGI's submitted count is a count of presents,
distinct from the monitor's displayed-frame count. The capture itself is
an external visual check. Playback does not require pixel readback.

For live Apple High Performance H.264 on Windows, the GPUI viewer sends each
validated Annex B access unit to a dedicated Media Foundation worker on the
window's DXGI adapter. The decoder uses NV12 DXVA surfaces. A D3D11 video
processor writes directly into a new BGRA texture and the producer waits for
its conversion fence before publishing it. GPUI imports that immutable texture
as an ordinary image sprite, so clipping, remote cursor, overlays and detached
views use the same scene as the software path. Screenshots, thumbnails and
an incompatible compositor can request a CPU readback. A decoder failure
switches to OpenH264 and requests an independent picture if needed.
The separate child window remains the presentation path for local MP4 playback.


### Migration checkpoints

1. Share driver lookup and session startup with the current desktop shell. Move
   profile resolution, prompts, lifecycle and cancellation out as the native
   shell takes ownership of those flows.
2. Build the Windows GPUI vertical slice with the current library and host
   editor layout, a test VNC session, and native input. Compare it with the
   current desktop build using the same workload.
3. Validate recorded H.264 playback through a native GPU surface. Measure
   uploads, readbacks, GPU and cross-adapter copies, frame pacing, dropped
   frames, and p95/p99 latency. Develop platform backends independently and
   retain the CPU compatibility path.
4. Port RDP and shared audio playback, then SSH, Boundary, and the remaining
   desktop integrations. Keep runtime-agent permissions and human takeover
   as contract tests. Replace the desktop release pipeline after parity on
   Windows, macOS, and Linux.
5. Add native GameStream using the shared session, video, audio, and input
   paths. The separate Moonlight bridge provides a comparison against the same
   host and application.

## Building

See [the development prerequisites](../CONTRIBUTING.md#getting-set-up).

```sh
cargo run --locked -p deskvnc-gpui
cargo build --locked --release -p deskvnc-gpui
```

### Workspace checks

The native desktop checks run alongside the shared crate suites in
[CI](../.github/workflows/ci.yml).

```sh
cargo fmt --all -- --check
cargo clippy --locked -p deskvnc-gpui -p deskvnc-contract-tests --all-targets -- -D warnings
cargo test --locked -p deskvnc-contract-tests
```

Tests that touch the real OS keychain or a live VNC server are marked
`#[ignore]`. Run them deliberately with `cargo test -- --ignored`.

### Packaging

The native build produces a standalone executable. See
[the native package workflow](../.github/workflows/provenance.yml) for GPUI
test packages and [the cutover checks](GPUI_PARITY.md#desktop-cutover) for
the work on production installers, code identities and user data.

## Contributing

Bug reports, interoperability findings, and pull requests are all welcome. If
you have hit a server this client mishandles, an issue naming the server and its
version is genuinely useful on its own.

Start with [CONTRIBUTING.md](../CONTRIBUTING.md).

For security issues, do not open a public issue. See
[SECURITY.md](../SECURITY.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT License ([LICENSE-MIT](../LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this work by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.

### Deferred after desktop parity

- [ ] Complete the [Apple Screen Sharing Standard visual parity ledger](#standard-visual-parity-ledger).
- [ ] Complete the [Apple High Performance session integration][apple-high-performance]
  using the shared video, audio, and input subsystems.
