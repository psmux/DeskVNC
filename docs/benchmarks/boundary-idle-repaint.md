# Boundary on a still screen with the Support window open

Measured 2026-12-10 on a Windows 10 laptop with a GT 750M (i7-4980HQ, a
2880 by 1800 screen sent at 1920 by 1200), main at b2d776b2 against
`feat/boundary-speed`.

## What a helper saw

With DeskVNC Support's window on screen and a helper connected, the
helper's picture blurred and sharpened again several times a second while
nothing on the laptop moved. Agents waiting for a still screen never got
one, and a second laptop (Intel HD 5500) showed the same.

Two things together caused it:

1. The Support window drew itself again on a timer: every 100 ms while a
   helper was connected or an unattended helper was in, every second while
   a code was on show or a lock screen check was due, and every second when
   the link's state came in. Nothing in it had changed.
2. Desktop Duplication reports a window as drawn each time its program
   presents it, whether or not a pixel changed, and the host took those
   reports as changes. The window covered half the screen, so two reports
   in a row started video: a blurred picture of the whole screen, then
   sharp tiles again when it "settled", over and over.

## How it was measured

* The Support window is the host, as in the real case. It runs from a build
  of the commit measured, with a copy of a real settings folder in a folder
  of its own, so a real installation is not touched. It is driven through
  UI Automation only: Create invitation, then the bench's watch client
  (`remote-bench watch`) connects over loopback and Allow viewing and
  control is pressed. Nothing is touched for 60 s after that.
* `remote-bench watch` logs every update: rectangles, whether video, area,
  and how many pixels of the picture really changed (`moved`). A visible
  change is an update that changed more than 10 000 pixels.
* The host prints each update it sends with `BOUNDARY_STATS=2`; bytes are
  counted from those lines, leaving out the first 15 s of the session (the
  first whole screen).
* `damage_watch` (an example in `boundary-platform`) runs beside it with
  the capture code of main and counts reports of a quarter of the screen or
  more in which no pixel changed.
* Host CPU is the Support process's CPU time over the 60 s.

## Results, per minute

| | updates | video pictures | visible changes | bytes sent | host CPU | unchanged whole window reports |
|---|---|---|---|---|---|---|
| main | 483 | 465 | 48 | 3.5 MB (about 470 kbit/s) | 70.7 s | 438 |
| both fixes | 4 to 11 | 0 to 1 | see below | about 98 KB | 0.5 s | 0 |

An earlier main run on the same laptop sent 2.8 Mbit/s and showed 149
visible changes a minute; the number depends on how much of the screen the
window covers and on what else is drawn.

With both fixes, the updates left are real changes elsewhere on the screen
(the taskbar and another program's window); none came from the Support
window.

Each fix on its own, measured with the other side kept at main:

| | updates | video pictures | host CPU |
|---|---|---|---|
| capture fix only (a second host from the branch, old Support window repainting beside it) | 5 | 0 | 1.4 s |
| window fix only (a second host from main, new Support window beside it) | 6 | 1 | 1.8 s |

Either fix alone stops the flicker on this laptop. Both are kept: the
capture fix covers any program that presents unchanged frames, and the
window fix stops the Support window drawing for nothing on every platform,
which also matters to the old OpenGL driver behind it.

## Per platform

* Windows, Desktop Duplication: affected; fixed in capture. Only the 64
  pixel cells whose pixels differ are reported as changed
  (`damage::copy_changed`).
* Linux X11, XDamage: partly affected. A read with no change at all was
  already dropped, but one changed pixel in a window drawn again whole made
  the whole window count. The same cell check now applies. Covered by unit
  tests; not measured on a live X11 desktop.
* Linux Wayland (PipeWire portal) and the KMS broker, and macOS
  (ScreenCaptureKit): not affected. They report no damage, so the session
  already compares pictures tile by tile.
* The Support window fix is in the app itself and applies on every
  platform.
