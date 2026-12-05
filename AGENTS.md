# DeskVNC GPUI migration

Follow [the desktop crate map](docs/ARCHITECTURE.md#gpui-desktop-migration)
when choosing where code belongs. Keep protocol drivers, session lifecycle,
codec implementations, video presentation, audio output, and input capture
separate. Assemble the desktop app at its GPUI entry point. Keep the desktop
dependency graph independent of browser runtimes and browser UI bridges.

Use [the source-based parity review](docs/GPUI_PARITY.md) for desktop
scenario migration. Trace the legacy UI and backend before implementing the
GPUI equivalent, and record any observable change for maintainer agreement.

## Upstream conventions

Follow [CONTRIBUTING.md](CONTRIBUTING.md) for style, testing triggers, and
review scope, and [SECURITY.md](SECURITY.md#notes-for-reviewers) for parser
and credential invariants. The contract test rules below change the location
and interface of migration tests.

- Keep protocol crates independent of UI frameworks. Keep `rdp-pdu`,
  `rdp-codecs`, and `rdp-auth` free of a runtime or I/O. Preserve the existing
  RDP dependency guard and its coverage when consolidating tests.
- Keep the in-tree RDP implementation and use vetted cryptographic
  primitives. Follow the upstream restrictions on third-party protocol
  implementations and OpenSSL dependencies.
- Keep wire parsing bounds-checked and fallible. Keep GPU and OS interop
  behind platform adapters. Validate untrusted geometry and coded data
  before dispatching decoder work or accessing GPU resources.
- Keep secrets out of SQLite and logs. Preserve ordered screen updates and
  avoid full-frame serialization across process boundaries.
- Treat references to unpublished PRDs as provenance. Resolve questions from
  tracked documentation, code, tests, and explicit maintainer decisions.

## DeskVNC runtime agents

[docs/AGENTS.md](docs/AGENTS.md) and
[skills/deskvnc/SKILL.md](skills/deskvnc/SKILL.md) document agents operating
DeskVNC sessions through `dvv`. `dvv setup` installs the latter in external
clients. Work on this repository uses this root AGENTS.md.

Keep runtime-agent setup outside ordinary development and test runs.
Obtain explicit user authorization before registering external clients,
launching interactive apps, connecting to real hosts, sending input, or
taking control. Use fixtures and mock peers for routine contract checks.
When porting the runtime agent plane, preserve user takeover and permission
behavior as public contracts.

## Contract tests

- Put all new Rust tests for the migration and shared code it touches in
  `crates/deskvnc-contract-tests/tests`. Group them by public contract.
- Inline tests are prohibited. Do not add `#[cfg(test)]` modules,
  `#[test]`, or async test functions to product crates. Keep integration
  tests out of individual product crates as well.
- Import the real crate and exercise its public API. Assert observable
  outcomes such as session events, wire or stored formats, failure behavior,
  or emitted frames and samples. Use fixtures and fake peers from the test
  crate. Do not expose private internals for tests, include product source by
  path, or add test-only features to bypass public boundaries.
- Migrate inherited coverage as its subsystem is ported. Establish equivalent
  contract coverage before removing a legacy test. Untouched legacy suites
  remain in CI during the migration.
- Run `cargo test --locked -p deskvnc-contract-tests` for contract changes.
  Report platform or hardware paths that the test run did not exercise.

## Agent handoff

For parallel implementation, give each agent ownership of a production
subsystem and the corresponding test module in the shared test crate.
Agree on shared API changes before concurrent edits. Include applicable
contract test coverage and any observable behavior changes in the handoff.
