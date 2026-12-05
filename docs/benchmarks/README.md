# Repeated screen latency measurements

`bench-stage` draws a known pattern inside the desktop being tested. `remote-bench`
uses DeskVNC's protocol drivers, sends input to the stage, and checks the
decoded pixels after every framebuffer update. The client runs headlessly.

## macOS Screen Sharing

1. Use a dedicated test desktop or a Mac that can be reserved for a run. Open
   the Mac's saved VNC profile in DeskVNC GPUI. Select **Remember password**
   when signing in and **Trust and remember** after verifying the server
   fingerprint. The benchmark reuses the saved profile and Windows Credential
   Manager entry from the same Windows account.
2. Build the client with `cargo build --locked -p remote-bench` on Windows and
   the stage with `cargo build --locked -p bench-stage` on the Mac.
3. On Windows, run `target\debug\remote-bench.exe run --proto vnc --profile mac-mini`.
   In the Mac test desktop, run
   `target/debug/bench-stage --borderless --control <windows-address>:47800`.
   Keep the stage visible and focused in the test desktop. Its control link
   uses TCP on the private network. For a saved profile the Windows listener
   accepts a connection from an address resolved for that VNC host.

Subsequent runs reuse the same credentials and stage. The profile keeps its
verified Apple RSA/SRP key or explicitly selected RSA-AES key. A rejected
password or unverified server fingerprint ends the run.

A controller with a private credential prompt can also enroll an existing
Apple RSA/SRP profile without opening DeskVNC. Run
`remote-bench enroll --profile mac-mini --username-file <private-file> --password-file <private-file>`.
The files contain the individual values provided by the prompt. Enrollment
verifies a view-only connection before writing the OS keychain. Use a
credential prompt that manages the lifetime of those files.
If Windows Credential Manager cannot save the login, enrollment stores it
for the benchmark using Windows DPAPI. This fallback is tied to the current
Windows account and the saved endpoint. The GPUI sign-in dialog continues
to use its own credential store.

To compare Apple encoding offers, run the same `motion` scene in two fresh
sessions with `--apple-encoding zlib` and `--apple-encoding zrle`. Compare the
requested preference with the negotiated encoding in each JSON report.
The ZRLE probe omits Zlib and keeps Raw available as a fallback.
Motion-only runs use view-only VNC sessions.

## Reading the reports

- **Pointer** measures input to the corresponding marker in the decoded framebuffer.
- **Drag** holds the left button in the stage and moves a patterned panel.
  A move completes when its center and four corners arrive at the new position
  and the markers at the old position disappear. The report counts incomplete
  updates observed along the way and records each completed move's latency.
- **Motion** measures distinct source frames, missed frames and stage-to-framebuffer
  latency. The report also includes per-tick driver statistics such as
  receive rate, encoding, RFB read wait and active rectangle processing.

Saved-profile reports go to `target/benchmarks` as JSON and CSV. They contain
sample data and connection metrics. The benchmark observes the decoded
framebuffer before GPUI and does not measure GPU presentation or monitor latency.
The same stage can also be measured by the existing RDP and Boundary runners.

To check the scenarios locally using an offscreen stage and no system input,
run `remote-bench loopback --bind 127.0.0.1 --size 960x600 --scenes pointer,drag,motion --count 10 --secs 3 --out target/benchmarks`.
