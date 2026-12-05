# Contributing to DeskVNCViewer

Thanks for considering it. This document covers what you need to build the
project and what a reviewable change looks like.

For security problems, do not open an issue. See [SECURITY.md](SECURITY.md).

## Getting set up

Use **Rust 1.95 or newer** and the platform C/C++ toolchain. The
[desktop CI workflow](.github/workflows/ci.yml) lists the development packages
for Linux. Windows uses the MSVC toolchain and macOS uses the Xcode command
line tools. Building the vendored TLS backend requires Perl and make or nmake.

```sh
cargo run --locked -p deskvnc-gpui
```

Protocol crates can be built and tested independently of desktop UI libraries.

```sh
cargo test -p vnc-core
```

## Before you open a pull request

For native desktop changes, run the formatting, lint and contract checks.

```sh
cargo fmt --all -- --check
cargo clippy --locked -p deskvnc-gpui -p deskvnc-contract-tests --all-targets -- -D warnings
cargo test --locked -p deskvnc-contract-tests
```

The [CI workflow](.github/workflows/ci.yml) also runs the shared crate suites
and the published viewer's UI tests. Some ignored tests require hardware, the
OS credential store or a real server. Report any such coverage you exercised.

## How the code is organised

```
crates/
  deskvnc-gpui/        Native desktop entry point, windows, views and session composition
  deskvnc-contract-tests/  Public contract tests for the native desktop and shared crates
  remote-core/         Protocol neutral session contract: options, events, commands,
                       stats, the ProtocolDriver trait. Depends on no protocol crate.
  remote-session/      Driver selection, connection lifecycle and credential routing
  remote-input/        Viewport projection and remote input state
  remote-terminal/     Terminal screen state and input encoding
  remote-video-decode/ Shared video decoders
  remote-video-render/ Ordered framebuffer updates and presentation contracts
  remote-pixel/        Pixel format conversion and resampling. No dependencies at all,
                       so a codec crate can take it without acquiring tokio.
  rdp-pdu/             RDP wire formats: Reader/Writer, BER, PER, DER, X.224, MCS, GCC,
                       security headers, capability sets, fast path framing. No I/O.
  rdp-codecs/          RDP bitmap decoders as pure functions over caller owned buffers.
  rdp-auth/            CredSSP, SPNEGO, NTLMv2. Pure state machines over byte slices.
  rdp-core/            RDP session, connection state machine, channels, lifecycle.
  vnc-core/            RFB protocol, encodings, security, input, clipboard, session
  vnc-transport/       TCP, TLS with trust-on-first-use pinning, SSH tunnel
  vnc-discovery/       mDNS, subnet scan, banner fingerprint, name resolution, Wake-on-LAN
  vnc-store/           SQLite host profiles, keychain credentials, thumbnails
  vnc-files/           SFTP file transfer
  vnc-input-capture/   Platform global input capture
```

Preserve the following boundaries.

- **Protocol crates are UI agnostic.** `rdp-pdu`, `rdp-codecs` and `rdp-auth`
  also stay free of runtime and I/O dependencies. The workspace rules in
  `crates/rdp-pdu/tests/workspace_rules.rs` cover these boundaries.

- **The RDP stack is written here, the cryptography never is.** No third party
  RDP, CredSSP, SPNEGO, NTLM or Kerberos crate may be depended on, vendored or
  copied from. Every cipher, hash, MAC and key derivation is a call into a vetted
  crate; what this workspace owns is the order those calls happen in. A
  construction with no vetted crate behind it is a question for the maintainers,
  not something to write.
- **Keep the desktop media path in process.** Apply dirty rectangles in
  protocol order and keep platform surface imports behind the presentation
  adapter. Avoid full-frame serialization across process boundaries.

Source comments cite an internal specification as `PRD/NN §S`. Those documents
are not in this repository. The citations record why a decision was made; treat
them as provenance, and do not feel obliged to add new ones.

## Style

- Rust is formatted with `cargo fmt`. No hand formatting.
- Clippy runs with `-D warnings` on the library crates. Fix the lint rather than
  allowing it, unless you can explain why in a comment.
- **Do not use em dashes or en dashes** in code, comments, documentation, or
  commit messages. Use commas, colons, parentheses, or separate sentences. Use a
  plain hyphen for numeric ranges.
- Comments should say *why*, not restate *what*. The existing code leans on this
  heavily, particularly around protocol quirks and platform workarounds. Match
  that.
- Keep the parsers boring. See the invariants in
  [SECURITY.md](SECURITY.md#notes-for-reviewers) before touching decoders.

## Changes that need tests

For the GPUI migration and shared code changed as part of it, follow the
[contract test rules](AGENTS.md#contract-tests). The examples below describe
the legacy suites.

- **Any decoder or parser change.** Add a case with real or hand built bytes.
  `crates/vnc-discovery/src/dnsmsg.rs` shows the pattern for wire format
  fixtures, including how to keep length fields consistent when you edit them.
- **Any credential or storage change.** `crates/vnc-store/src/creds.rs` has
  round-trip and negative tests, plus one asserting that secrets never reach the
  SQLite file.
- **Any protocol handshake change.** `crates/vnc-core/tests/` drives a mock
  server.

Bug fixes should come with a test that fails before the fix.

## Pull requests

- One logical change per PR. Split refactors away from behaviour changes.
- Explain what a reviewer should look at, and what you tested. If you could not
  test something (no Windows machine, no server that speaks RA2), say so
  plainly. That is much more useful than silence.
- Interoperability reports are welcome on their own. If you find a server this
  client mishandles, an issue naming the server, its version, and what went
  wrong is a real contribution.

## Licensing of contributions

Contributions are dual licensed under Apache-2.0 and MIT, matching the project.
Submitting a pull request means you agree to that. There is no CLA.

## Reporting bugs

Include your platform and OS version, the app version, the VNC server and its
version, and what you expected against what happened. For a graphical session
report, include the Connection metrics overlay (`F9`) and the protocol or
server details. See [Diagnostics](docs/DIAGNOSTICS.md) for probe coverage.

Scrub hostnames, addresses, and credentials before pasting logs into a public
issue.
