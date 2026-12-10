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

The run with the SYSTEM copy serving the prompt is not in this table yet:
the shell used for the run had lost its elevation after a restart, so the
SYSTEM copy and the SYSTEM kill could not start (see the script's new check,
which now stops before any prompt in that case). Its timings (prompt first
frame, sharp, Escape round trip, back to desktop, black frames) are what the
next run fills in.
