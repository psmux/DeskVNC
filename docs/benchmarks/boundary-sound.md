# Boundary sound, first measurements

Measured 2026-12-10 on branch `feat/boundary-audio`. There was no sound in
Boundary before this branch, so there is no "before" to compare with; these
are the first numbers, taken so later changes can be measured the same way.

Machines:

* Host: a Windows laptop with an i7-4980HQ (4 cores, 8 threads), Windows
  sound output at 48 kHz, shared with other build and test jobs while these
  ran.
* Helper: an Intel Mac mini (6 cores, 8 GB), nobody signed in at its screen,
  sound played on its built in output.
* Between them: the same office network, direct QUIC path, round trip 4 to
  30 ms over the runs.

All numbers come from `crates/boundary-audio/examples/sound_bench.rs`, release
builds, with the commands below.

## Method

`sound_bench codec`: encodes and decodes 30 s of a synthetic chord with the
session's Opus settings (48 kHz stereo, 10 ms frames, restricted low delay,
96 kbit/s VBR) and times it.

`sound_bench capture 12`: on the host, plays twelve 30 ms tone bursts at
-26 dBFS through the default output, one a second, and opens the session's
capture (WASAPI loopback of the default output). Each packet is decoded and
the first sample above a quarter of the burst level is found. "Ready" is when
the packet holding the onset came out of the capture, ready to send, against
when cpal says the burst's first sample reaches the speaker. Then 10 s of a
quiet chord, and 10 s of nothing, counting packets and bytes.

`sound_bench host 300 <file> --music --motion` on the host with
`sound_bench listen <file> 300` (and `--no-sync`) on the helper: a real
session. The host plays a quiet chord for the whole run and shares a made up
1280 by 720 screen that moves every 16 ms, encoded with the machine's own
H.264 encoder, so video flows the whole time without anything on the
person's screen. The helper joins, waits 2 s, unmutes the way the DeskVNC
window does (tells the host first, opens the speakers meanwhile), plays the
sound on its speakers, feeds every video stamp to the player, and logs the
jitter buffer every 10 s. At the end it mutes, counts what still arrives, and
unmutes again with the speakers still open.

What the helper calls "delay" is how long a frame waits on the helper beyond
the fastest any packet came: jitter buffer, device buffer and any queue on
the path. Sound out on the host to sound out on the helper is that, plus the
one way trip (about half the round trip), plus the host's part from the
capture bench. "Video" is how much later than the fastest sound packet a
picture arrives, plus a fixed 12 ms for decoding and painting in the window.
"A/V" is sound minus picture: negative means sound comes before its picture.

## Results

### Codec cost, one core

| | Windows laptop (busy) | Mac mini |
|---|---|---|
| Encode, per 10 ms frame | 424 to 844 us (4.2 to 8.4 % of a core) | 84 us (0.84 %) |
| Decode, per 10 ms frame | 111 to 180 us (1.1 to 1.8 %) | 21 us (0.21 %) |
| Opus rate on music | 97 kbit/s | 97 kbit/s |

The laptop shared its cores with other builds during both runs, which is the
spread; the Mac mini figure is the codec on an idle machine.

### Host side: speaker to packet ready (Windows, WASAPI loopback)

12 bursts, 12 found.

| | ms |
|---|---|
| Ready minus speaker, p50 | 0.7 |
| Ready minus speaker, worst | 6.6 |
| Spread | -9.3 to 6.6 |

Loopback hands over the mix before the output device plays it, by about
9 ms here, so a packet can be ready before the host's own speaker sounds.
The spread is where the onset falls in its 10 ms frame.

### Bandwidth

| | |
|---|---|
| Music, Opus | 96 kbit/s, 99 packets a second |
| Music, with sound header and QUIC, UDP and IP | about 142 kbit/s (what video gives up while sound plays) |
| Music, measured at the helper (sound datagrams) | 107 kbit/s |
| Nothing playing | 0 packets, 0 bytes in 10 s |
| Muted | 0 packets from 0.5 s after muting |

### Unmute to first sound

| | First unmute | Unmute again (speakers kept open) |
|---|---|---|
| Host: capture open | 15 to 29 ms | |
| Host: first packet sent after the request arrived | 23 to 91 ms | 25 to 31 ms |
| Helper: speakers open | 60 to 196 ms | already open |
| Helper: first sound at the speaker | 92 to 222 ms | 57 to 62 ms |

The first unmute waits for the Mac's output device to open, 60 to 196 ms.
The driver keeps the device open, stopped, after a mute, so later unmutes
only wait for the host.

### Five minutes of music and moving video

Lip sync on (the default: sound waits for its pictures, within 80 ms):

| | |
|---|---|
| Packets received / played | 29965 / 29936 |
| Late | 7 |
| Recovered from the next packet or concealed one frame | 34 |
| Concealed with nothing after | 14 frames (140 ms in all) |
| Restarts (gap of 40 ms or more) | 4 |
| Dropped to keep the delay down | 13 |
| Device underruns | 0 |
| Jitter target | 60 to 80 ms (held up by video) |
| Delay on the helper | 70 to 124 ms |
| Video behind the fastest sound | 71 to 193 ms |
| A/V | -75 to +45 ms, mostly -24 to -40 |
| Helper CPU (whole process: network, Opus, playback, video receive) | 8.7 s in 309 s, 2.8 % of a core |
| Host CPU (whole process, including the made up screen and H.264) | 1.2 cores |

Lip sync off (`--no-sync`, 150 s): sound plays as early as the network
allows.

| | |
|---|---|
| Packets received / played | 14999 / 14970 |
| Late / concealed / restarts | 10 / 14 / 4 |
| Jitter target | 20 to 60 ms |
| Delay on the helper | 38 to 84 ms, mostly 44 to 52 |
| Video behind the fastest sound | 89 to 122 ms |
| A/V | -21 to -70 ms |
| Helper CPU | 4.8 s in 159 s, 3.0 % of a core |

Estimated sound out to sound out, lip sync off: about 1 ms on the host
(p50), plus 2 to 4 ms one way, plus 44 to 52 ms on the helper: about 50 ms.
With lip sync on it follows the video, 70 to 125 ms.

## What this says

* An idle desktop costs nothing: no packets while nothing plays, and none at
  all while muted.
* The jitter buffer sits at 20 to 30 ms when the path is calm, and video is
  what holds sound back when lip sync is on: with the software encoder on
  this laptop, pictures arrive 90 to 190 ms after their sound, more than the
  80 ms sound is allowed to wait.
* About once every 30 to 60 s a gap of 40 ms or more reaches the helper
  ("restarts" above) and is heard as a short drop. The capture bench shows
  none on the host alone, so the suspects are the video sharing the
  congestion window (QUIC datagrams go first in each packet, but still wait
  for the window) and the host being short of CPU while it encodes video.
  Not yet found.

## Not measured

* A Mac as the host: ScreenCaptureKit needs a person signed in at the Mac's
  screen, and the Mac mini had nobody signed in.
* A Windows helper: the second Windows machine could not run jobs here.
* Sound out to sound out with one clock: the figure above adds measured
  parts; a microphone at the helper's speaker would check it.
