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
| `vnc-core`, `rdp-core`, `ssh-core`, `boundary-driver` | Protocol framing, negotiation, and protocol-owned state. A future GameStream driver follows the same boundary. |
| `remote-video-decode` | Client video decoding with the existing software implementations first, then hardware and compute backends. Codec routines that already have independent homes, such as `rdp-codecs`, stay there. |
| `remote-video-encode` | Host-side video encoding behind a separate interface. Add this crate when moving host encoder code. Desktop viewers do not need an encoder to show a session. |
| `remote-video-render` | Surface import, ordered updates, GPU composition, presentation and transfer metrics. Platform backends sit behind this boundary. |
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
    Framebuffer -->|Full BGRA snapshot| Adapter["deskvnc-gpui / latest completed image"]
    Adapter -->|Texture upload| View["GPUI / window"]
```

All server rectangles are applied in order. The window can skip completed
snapshots when presentation lags. This baseline converts and uploads a full
frame when the framebuffer changes and accepts frames up to 4096 pixels per
axis. Audio output remains a separate migration step.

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
reuse it and return a native GPU surface. The next Windows GPU step is to
submit Annex B directly to a Media Foundation transform and compose its NV12
surfaces alongside the other rectangles.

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

The child window composes through DWM as a separate video surface. This
path supports the dedicated playback pane. In-scene GPUI composition,
overlays on top of the video, and live GPU integration remain separate work.
Live VNC currently uses the software framebuffer path.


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

- [ ] Apple Screen Sharing. Compare Apple Standard and DeskVNC with the same
  host, route, display geometry, and workload. Confirm the encoding Apple
  actually negotiates. Implement Standard's adaptive DCT/MVS (1011) and
  compressed 16-bit color (1002) with bounded decoding and lossless RFB
  fallback. Evaluate High Performance separately as a UDP media path using
  the shared video, audio, and input subsystems.
