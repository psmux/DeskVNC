# Boundary across Windows secure desktop switches

What a helper sees when a UAC prompt, the lock screen or the Ctrl+Alt+Del
screen takes the input while someone is signed in, and when the person's own
desktop comes back.

## Method

`tools/bench/secure-desktop.ps1` runs on the Windows machine being measured,
from an elevated shell:

* `remote-bench host` runs as the signed in person, as the app in the tray
  does, and `remote-bench secure-helper` runs as SYSTEM in the same session,
  as the service's copy does (`--secure-desktop` in the app).
* `remote-bench watch` connects as a helper and logs every update with the
  wall clock, the picture's brightness and a hash, and every desktop notice.
* Each round starts `notepad` with `-Verb RunAs` in the person's session,
  waits for `consent.exe`, sends Escape through Boundary, and checks the
  prompt went. A SYSTEM `taskkill` backs Escape up, and any elevated notepad
  that came of a round is ended.

`tools/bench/secure_desktop_tables.py events.log watch-all.log` turns the
logs into the timings: the desktop notice after `consent.exe` started, the
first and the last update of the prompt, Escape to the prompt gone, the
notice and the first and last update back on the desktop, and black
updates.

## Results

Measured on a Windows laptop with a GT 750M (i7-4980HQ, 2880x1800 sent at
1920x1200), with two other builds using the CPU at the same time.

| | before (main at 0.36.16) | after, no SYSTEM copy |
| --- | --- | --- |
| Session through 10 prompts | ends at the first prompt, 300 to 420 ms after `consent.exe` starts | survives all 10 |
| Helper told the secure desktop has the input | never | every prompt |
| Picture during the prompt | none, the session is gone | last picture held |
| Input during the prompt | none | dropped, with a notice saying why |

The "before" row is the measurement from the shared brief, taken the same way
with the same watch client.

## With the SYSTEM copy (release candidate, 2026-12-10)

Same laptop, the host bound to loopback (`--bind 127.0.0.1`), the prompt
raised by starting an elevated `cmd /c exit`, 6 rounds, the machine
otherwise idle. Times in ms; "consent" is when `consent.exe` started.

The first run found a bug: the host runs without administrator rights, as
the app in the tray does, and could not open the SYSTEM copy's process to
check who served the pipe. It took the SYSTEM copy for an impostor, held
the last picture for the whole prompt and refused Escape ("The secure
desktop pipe is not served by DeskVNC Support's service"); a SYSTEM kill
closed each prompt after 4 s. The check now asks the pipe itself (server
session and owner, see `trusted_pipe` in `boundary-platform/src/secure.rs`).

| | p50 | worst |
| --- | --- | --- |
| Helper told the secure desktop has the input, after consent | 340 | 362 |
| Prompt visible at the helper, after consent | 380 | 399 |
| Prompt visible, after the notice | 37 | 41 |
| Prompt sharp, after consent | 446 | 471 |
| Escape through Boundary to the prompt gone | 118 | 128 |
| Escape to the helper back on the desktop (first picture) | 210 | 330 |
| Back on the desktop, sharp after the notice | 106 | 125 |
| Black pictures sent | 0 of 12 switches | |
| Escape failed | 0 of 6 | |

Against the prototype in the brief (prompt visible 533 / 579, sharp 590 /
661, black first frame on 11 of 12 switches), the prompt shows about 150 ms
sooner and no black picture is sent.
