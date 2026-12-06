#!/usr/bin/env python3
"""Generate a flash/tone reference or measure it in a camera recording using FFmpeg."""
import argparse
import math
import re
import statistics
import subprocess
from pathlib import Path


def ffmpeg(*args):
    return subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", *map(str, args)],
        check=True, stdout=subprocess.PIPE, text=True,
    ).stdout


def generate(path):
    video = ("color=c=black:s=640x360:r=60:d=12,"
             "drawbox=x=160:y=60:w=320:h=240:color=white:t=fill:"
             "enable='gte(mod(n,120),60)*lt(mod(n,120),63)'")
    audio = (r"aevalsrc=0.1*sin(2*PI*1000*t)*gte(mod(n\,96000)\,48000)"
             r"*lt(mod(n\,96000)\,50400):s=48000:d=12")
    ffmpeg("-n", "-f", "lavfi", "-i", video, "-f", "lavfi", "-i", audio,
           "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-bf", "0",
           "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le", "-ac", "2",
           "-movflags", "+faststart", path)


def pulses(path, stream, filters, key):
    # Both runs preserve the container timestamps, including different track starts.
    metadata = "metadata" if stream == "v" else "ametadata"
    output = ffmpeg("-copyts", "-i", path, "-map", f"0:{stream}:0",
                    f"-filter:{stream}", f"{filters},{metadata}=print:key={key}:file=-",
                    "-f", "null", "-")
    samples = [(float(t), float(v)) for t, v in re.findall(
        rf"pts_time:([^\s]+)[^\n]*\n{re.escape(key)}=([^\s]+)", output)]
    if not samples:
        raise ValueError(f"No {stream} measurements in {path}")
    values = sorted(v for _, v in samples)
    floor = values[len(values) // 2]
    peak = values[int(.99 * (len(values)-1))]
    if stream == "a":
        if not math.isfinite(peak) or peak - floor < 10:
            raise ValueError("No distinct 1 kHz beeps above background")
        threshold = max(peak - 9, floor + 6)
    else:
        if peak - floor < 25:
            raise ValueError("No distinct flashes in the selected screen region")
        threshold = (peak + floor) / 2
    starts = []
    start = None
    for time, value in samples:
        if value > threshold and start is None:
            start = time
        elif value <= threshold and start is not None:
            if .01 <= time - start <= .18:
                starts.append(start)
            start = None
    return starts


def measure(path, crop):
    flashes = pulses(path, "v", f"crop={crop},signalstats", "lavfi.signalstats.YAVG")
    beeps = pulses(path, "a", "aresample=48000,bandpass=f=1000:t=h:w=250,"
                   "asetnsamples=n=240:p=0,astats=metadata=1:reset=1:"
                   "measure_perchannel=none:measure_overall=RMS_level",
                   "lavfi.astats.Overall.RMS_level")
    offsets = []
    remaining = set(beeps)
    for flash in flashes:
        nearby = [t for t in remaining if abs(t - flash) < .75]
        if len(nearby) == 1:
            offsets.append(1000 * (nearby[0] - flash))
            remaining.remove(nearby[0])
    if len(offsets) < 3:
        raise ValueError(f"Only {len(offsets)} unambiguous pairs in {path}; need at least three")
    median = statistics.median(offsets)
    print(f"{path}: {len(offsets)} pairs ({len(flashes)} flashes, {len(beeps)} beeps), "
          f"sound minus picture {median:+.1f} ms median, "
          f"{min(offsets):+.1f} to {max(offsets):+.1f} ms")
    return median


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("generate").add_argument("file", type=Path)
    capture = commands.add_parser("measure")
    capture.add_argument("file", type=Path)
    capture.add_argument("--baseline", type=Path, help="Camera recording of local playback")
    capture.add_argument("--crop", default="iw/4:ih/4:(iw-ow)/2:(ih-oh)/2",
                         help="FFmpeg w:h:x:y inside the flashing area, same for both recordings")
    args = parser.parse_args()
    try:
        if args.command == "generate":
            generate(args.file)
        else:
            offset = measure(args.file, args.crop)
            if args.baseline:
                baseline = measure(args.baseline, args.crop)
                print(f"Additional offset against local playback {offset-baseline:+.1f} ms")
    except (ValueError, FileNotFoundError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
