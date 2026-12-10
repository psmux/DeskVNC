# Boundary speed, round three: before and after the release candidate

Measured 2026-12-10 on a Windows 10 laptop with a GT 750M (i7-4980HQ, four
cores, a 2880 by 1800 screen at 200% sent at 1920 by 1200, OpenH264 since
Media Foundation offers no usable H.264 encoder on this card). "main" is
the 0.36.16 release (b2d776b2). "release/next" is the release candidate
with the speed rounds two and three, sound and the secure desktop merged
(133c0fee; the commits after it change no host code that these scenes run).

## How it was measured

* The host is `remote-bench host --bind 127.0.0.1` from each build, on the
  real screen in the signed in session, with `BOUNDARY_STATS=1`.
* The stage (`bench-stage --size 1440x900 --pos 0,0 --borderless --top`)
  covers the whole screen and dials the measuring client, `remote-bench run
  --proto boundary --listen 127.0.0.1`, built from release/next for both
  hosts, so only the host differs. Client, stage and host share the four
  cores over loopback.
* The stage fills the screen because the desktop picture has teal in it,
  which the client takes for the stage's border; a full screen stage leaves
  nothing else to see. So "motion" and "scroll" here change most of the
  screen, unlike round two's 720 by 450 stage, and the numbers are not
  comparable with that round.
* The console had been idle for more than three minutes before each set
  of runs. Two runs of each.
* Idle: the host on the real desktop with the `remote-bench watch` client
  connected for 60 s, nothing moving but the caret.
* Typing and pointer: 40 inputs each, from leaving the client to the client
  seeing the stage's answer. Pointer is the closest this bench has to a
  round trip through the whole path. The link's own round trip on loopback
  is about 0.1 ms (from `sound_bench listen`).
* Full screen change: the stage's still scene, first picture and sharp.

## Results

### Input to picture (ms)

| | main, run 1 | main, run 2 | release/next, run 1 | release/next, run 2 |
| --- | --- | --- | --- | --- |
| Typing p50 / p90 | 111 / 142 | 111 / 137 | 86 / 113 | 92 / 110 |
| Pointer p50 / p90 | 136 / 181 | 138 / 178 | 126 / 158 | 125 / 156 |
| Inputs missed | 0 | 0 | 0 | 0 |

### Moving pictures (pictures seen of those the stage drew, a second)

| | main, run 1 | main, run 2 | release/next, run 1 | release/next, run 2 |
| --- | --- | --- | --- | --- |
| Scroll | 4.7 of 26 | 5.6 of 30 | 15.1 of 25 | 17.2 of 27 |
| Scroll latency p50 / p90 | 286 / 337 | 262 / 321 | 186 / 218 | 175 / 218 |
| Motion | 5.5 of 24 | 6.1 of 26 | 12.3 of 24 | 12.9 of 25 |
| Motion latency p50 / p90 | 303 / 341 | 275 / 337 | 221 / 252 | 217 / 249 |

The stage draws only 24 to 30 pictures a second at full screen on this
laptop, so that is the ceiling here.

### Full screen change (ms)

| | main, run 1 | main, run 2 | release/next, run 1 | release/next, run 2 |
| --- | --- | --- | --- | --- |
| First picture | 364 | 319 | 202 | 197 |
| Sharp | 428 | 379 | 257 | 260 |

### Idle minute with a helper connected

| | main, run 1 | main, run 2 | release/next, run 1 | release/next, run 2 |
| --- | --- | --- | --- | --- |
| Updates sent | 125 | 117 | 117 | 117 |
| Of them video | 2 | 2 | 2 | 2 |
| Host CPU in the minute | 3.3 s | 3.2 s | 6.0 s | 5.7 s |

Both send only the caret, about two updates a second, and no stream of
video. The release candidate spends about 2.5 s more CPU a minute (about
4% of one core) while idle; its capture runs on its own thread and polls
slightly more often (65 against 62 captures a second, from the host's
statistics). Worth a look in a later round.

`damage_watch` on the same idle desktop for 60 s: 124 new screens (the
caret), the capture said a quarter of the screen or more changed on 6 and
really changed on 2.

### Motion with the video switches (release/next)

| | run 1 | run 2 |
| --- | --- | --- |
| Default (part of the screen, shrunk when it helps) | 12.3 of 24, p50 221 ms | 12.9 of 25, p50 217 ms |
| `BOUNDARY_VIDEO_AREA=0` (whole screen) | 5.7 of 27, p50 289 ms | 5.4 of 26, p50 293 ms |
| `BOUNDARY_VIDEO_SCALE=1` (never shrunk) | 5.6 of 26, p50 296 ms | 5.4 of 25, p50 280 ms |
| `BOUNDARY_VIDEO_SCALE=2` (always half size) | 12.4 of 24, p50 211 ms | 12.1 of 24, p50 214 ms |

With the stage filling the screen, the moving part is the whole screen, so
the area alone cannot save anything: the gain comes from encoding at half
size (960 by 600), which the default chooses here as `SCALE=2` does. With
area video off the host also stops shrinking, which is why `AREA=0` falls
back to main's rate. On a desktop where only a window moves, the area
should help on its own; that needs a smaller stage on a plain background
to measure.

## Not measured

* Hardware encoding: none on this card.
* A second computer: client, stage and host share one laptop's cores.
