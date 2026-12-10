# Boundary speed, round two: acknowledgements, capture and input, the encoder

Measured 2026-12-10 on a Windows 10 laptop with a GT 750M (i7-4980HQ, four
cores, a 2880 by 1800 screen at 200% sent at 1920 by 1200, NVIDIA driver
382.05). "Before" is the tip of `feat/boundary-speed` (the idle repaint fix);
"after" is `feat/boundary-speed-2`.

## How it was measured

* The host is `remote-bench host --bind 127.0.0.1` on the real screen in the
  signed in session, with `BOUNDARY_STATS` set.
* The stage (`bench-stage --size 720x450 --pos 0,0 --borderless`) runs in
  the same session and dials the measuring client, `remote-bench run
  --proto boundary --listen 127.0.0.1`, which connects to the host over
  loopback on the same laptop. Client, stage and host share the four cores,
  so the numbers are worse than with the client on another machine.
* Each run waited for the console to have been idle for two minutes.
* Typing is the stage's typing scene: 40 keys, from the key leaving the
  client to the client drawing the cell it filled.
* `shadow_rate` (an example in `boundary-platform`) times the encoder alone
  on a scrolling 1920 by 1080 screen, with nothing else on the screen.

## Results

### Typing, input to picture (ms)

| build | runs | p50 | p90 |
|---|---|---|---|
| before | 4 | 86, 91, 92, 104 | 96, 116, 127 (one run lost 18 keys) |
| capture on its own thread, whole screen shrunk | 1 | 78 | 92 |
| capture on the input thread, part shrunk | 1 | 76 | 106 |
| after, both | 2 | 68, 75 | 75, 97 |

About 15 to 20 ms off the middle. The host's own count of input to captured
screen stays near 50 ms in every build: most of it is the stage drawing the
key and Windows presenting it, which the host does not control.

### Moving pictures (one run each, OpenH264)

| | before | after (capture thread only) |
|---|---|---|
| scroll, pictures seen of those drawn | 13.7 of 57.7 a second | 13.1 of 58.6 |
| scroll latency p50 / p90 | 139 / 187 ms | 146 / 187 ms |
| motion, pictures seen | 7.9 of 57.4 a second | 5.3 of 47.6 |
| motion latency p50 / p90 / p99 | 202 / 248 / 302 ms | 250 / 326 / 802 ms |
| still: first picture / sharp | 188 / 254 ms | 254 / 408 ms |
| host encode per picture | 123 ms | 161 ms |

One run each, and the encoder dominates both: the host spent 120 to 160 ms
on each 1920 by 1200 picture with the client and the stage on the same
cores. Alone (`shadow_rate`), OpenH264 takes 31 to 33 ms a picture here, 26
to 27 pictures a second at 3 Mbit/s. These rows do not show a difference
between the builds that a second run would not swing; the encoder is what
to fix for them.

### Still screen

The host's pacer timed each acknowledgement when its sender next looked,
which on a still screen is the next capture. Over loopback with a blinking
caret it read the round trip as 498 to 517 ms and the link as 15 to 26
kbit/s. Acknowledgements are now timed as they are read. Not measured again
after the change.

## What each change is, and how to turn it off

* Acknowledgement deadline (`session.rs`, `answer`): a helper silent about
  what is in flight for 15 s ends the session as a lost link, so the helper
  connects again. The reported stall (twelve updates in flight, no
  acknowledgements, for good) was not reproduced in five one minute runs on
  a still screen, with today's watch client and with the one from before it
  stopped searching for the stage on every update. The helper acknowledges
  from its session task, not from the watch client's loop, so a slow client
  alone cannot stop acknowledgements; the host simply had no limit.
* Capture thread (`Desktop::capture_thread`, Windows only):
  `BOUNDARY_CAPTURE_THREAD=0` turns it off.
* Part shrinking (`damage::scaled_region`, `dxgi.rs`):
  `BOUNDARY_REGION_SCALE=0` turns it off.

## Media Foundation on the GT 750M

The host now says once a session which encoder it uses, and why Media
Foundation was not used. On this laptop NVIDIA's H.264 Encoder MFT takes the
H.264 output type and then refuses every NV12 input type, its own offered
one included (`MF_E_INVALIDMEDIATYPE`), and it still did with a D3D11 device
manager and NV12 textures. That path was taken back, untested anywhere it
helps. With this driver the way to the hardware encoder is NVENC directly,
not Media Foundation.

## Not done, and why

* Empty polls of 15.6 ms: with capture on its own thread an empty poll holds
  up only that thread, and Desktop Duplication returns as soon as a frame is
  drawn, so the rounding no longer delays input or a change.
* Pipelining encode and send: the host's own counts show writes take 0.0 ms;
  sending never waits. The time goes to encoding, and one H.264 stream is
  encoded a picture at a time, so pipelining would not raise the rate.
* GPU NV12 conversion: tied to a Media Foundation encoder that works, which
  this laptop does not have.
* Adaptive resolution, encoder speed feedback and region video: these are
  what would raise the moving picture rate here (the encoder takes 30 ms a
  picture alone, 120 ms or more under load), but each needs the helper to
  draw video smaller than the screen or in part of it, which the wire does
  not carry yet.
* Pointer: the stage's pointer marker was never read on this laptop at
  200%, so there are no pointer numbers.
* Most stage runs ended with "Support session ended" after their first
  scene, in both builds. Not investigated.
