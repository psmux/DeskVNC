"""Capture a DeskVNC demo or H.264 playback window without giving it focus."""

import argparse
import ctypes
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager, nullcontext
import os
from pathlib import Path
import socket
import sqlite3
import struct
import subprocess
import tempfile
import time

from PIL import Image, ImageStat
import win32api
import win32con
import win32gui
import win32process
import win32ui

ROOT = Path(__file__).resolve().parents[1]
DEMO_TITLE = "DeskVNCViewer visual check"
PLAYBACK_TITLE = "DeskVNC H.264 playback"
SCREENS = ("library", "list", "favorites", "empty", "new", "edit", "session",
           "authentication", "unlock", "loopback", "refused")


def find_window(pid, title):
    windows = []

    def match(hwnd, _):
        if (win32process.GetWindowThreadProcessId(hwnd)[1] == pid
                and win32gui.GetWindowText(hwnd) == title):
            windows.append(hwnd)

    win32gui.EnumWindows(match, None)
    return next(iter(windows), None)


def print_window(hwnd):
    left, top, right, bottom = win32gui.GetWindowRect(hwnd)
    width, height = right - left, bottom - top
    handle = win32gui.GetWindowDC(hwnd)
    source = win32ui.CreateDCFromHandle(handle)
    capture = source.CreateCompatibleDC()
    bitmap = win32ui.CreateBitmap()
    bitmap.CreateCompatibleBitmap(source, width, height)
    capture.SelectObject(bitmap)
    try:
        if not ctypes.windll.user32.PrintWindow(hwnd, capture.GetSafeHdc(), 2):
            raise RuntimeError("PrintWindow did not capture the demo window.")
        return Image.frombytes("RGB", (width, height), bitmap.GetBitmapBits(True), "raw", "BGRX")
    finally:
        capture.DeleteDC()
        win32gui.ReleaseDC(hwnd, handle)
        win32gui.DeleteObject(bitmap.GetHandle())


@contextmanager
def rfb_fixture(data):
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(15)
        (Path(data) / "rfb-port").write_text(str(listener.getsockname()[1]))
        with ThreadPoolExecutor(max_workers=1) as pool:
            served = pool.submit(serve_rfb, listener)
            try:
                yield served
            finally:
                listener.close()


@contextmanager
def refused_fixture(data):
    with socket.socket() as endpoint:
        # Keep the port reserved with no listener until the viewer exits.
        endpoint.bind(("127.0.0.1", 0))
        (Path(data) / "rfb-port").write_text(str(endpoint.getsockname()[1]))
        yield


def serve_rfb(listener):
    # This fixture speaks normal TCP/RFB. The GUI uses the production VNC
    # driver, renderer and quick-connect handler.
    with listener.accept()[0] as peer, peer.makefile("rb") as wire:
        peer.settimeout(10)
        banner = b"RFB 003.008\n"
        peer.sendall(banner)
        assert wire.read(12) == banner
        peer.sendall(bytes([1, 1]))
        assert wire.read(1) == b"\x01"
        peer.sendall(bytes(4))
        assert wire.read(1) == b"\x01"
        pixel_format = struct.pack(">BBBBHHHBBBxxx", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
        name = b"DeskVNC loopback fixture"
        peer.sendall(struct.pack(">HH", 64, 18) + pixel_format + struct.pack(">I", len(name)) + name)
        assert wire.read(20)[0] == 0
        kind, _, count = struct.unpack(">BBH", wire.read(4))
        assert kind == 2 and 50 in struct.unpack(f">{count}i", wire.read(4 * count))
        assert wire.read(10)[0] == 3

        fixture = ROOT / "crates/deskvnc-contract-tests/tests/fixtures/h264-red-blue-32x18.264"
        idr = fixture.read_bytes()[:682]
        h264 = struct.pack(">HHHHiII", 0, 0, 32, 18, 50, len(idr), 0) + idr
        raw = struct.pack(">HHHHi", 32, 0, 32, 18, 0) + bytes([255, 0, 0, 0]) * (32 * 18)
        peer.sendall(b"\x00\x00\x00\x02" + h264 + raw)
        # Keep painting through the first statistics tick.
        blue = 220
        try:
            while kind := wire.read(1):
                if kind == bytes([2]):
                    _, count = struct.unpack(">BH", wire.read(3))
                    wire.read(4 * count)
                    continue
                assert kind == bytes([3]), f"Unexpected RFB client message {kind!r}"
                wire.read(9)
                time.sleep(0.05)
                blue = 255 if blue == 220 else 220
                update = struct.pack(">BBHHHHHi", 0, 0, 1, 32, 0, 32, 18, 0)
                peer.sendall(update + bytes([blue, 0, 0, 0]) * (32 * 18))
        except (ConnectionResetError, ConnectionAbortedError, BrokenPipeError):
            pass


def wait_for_live_frame(hwnd, process, errors):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline and process.poll() is None:
        screenshot = print_window(hwnd)
        w, h = screenshot.size
        middle = screenshot.crop((w // 4, h // 3, 3 * w // 4, 2 * h // 3))
        red = 0
        blue = 0
        for count, (r, g, b) in middle.getcolors(middle.width * middle.height):
            red += count if r > 180 and g < 80 and b < 80 else 0
            blue += count if b > 180 and g < 80 and r < 80 else 0
        if min(red, blue) > middle.width * middle.height // 20:
            return screenshot
        time.sleep(0.15)
    raise RuntimeError(f"No RFB H.264 and RAW pixels appeared in GPUI. {errors.read_text(errors='replace')}")


def capture_screen(binary, screen, output, width, height, recording=None, adapter=0):
    foreground = win32gui.GetForegroundWindow()
    with tempfile.TemporaryDirectory(prefix="deskvnc-visual-", dir=output.parent) as data:
        log = output.with_suffix(".stdout.log")
        errors = output.with_suffix(".stderr.log")
        if recording:
            title = PLAYBACK_TITLE
            command = ["--play-h264", str(recording), "--adapter", str(adapter), "--capture"]
        else:
            title = DEMO_TITLE
            mode = "loopback" if screen == "refused" else screen
            command = ["--demo", mode, data, "--capture"]
        if screen == "loopback":
            fixture = rfb_fixture(data)
        elif screen == "refused":
            fixture = refused_fixture(data)
        else:
            fixture = nullcontext()
        with fixture as served, log.open("wb") as result, errors.open("wb") as diagnostic:
            process = subprocess.Popen(
                [str(binary), *command],
                creationflags=subprocess.CREATE_NO_WINDOW,
                env={**os.environ, "GPUI_DISABLE_DIRECT_COMPOSITION": "1"},
                stdout=result,
                stderr=diagnostic,
            )
            hwnd = None
            try:
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline and process.poll() is None:
                    hwnd = find_window(process.pid, title)
                    if hwnd:
                        break
                    time.sleep(0.1)
                if not hwnd or win32gui.IsWindowVisible(hwnd):
                    error = errors.read_text(errors="replace").strip()
                    raise RuntimeError(f"Expected a hidden demo window. {error}")
                style = win32gui.GetWindowLong(hwnd, win32con.GWL_EXSTYLE)
                style |= win32con.WS_EX_NOACTIVATE | win32con.WS_EX_TOOLWINDOW
                win32gui.SetWindowLong(hwnd, win32con.GWL_EXSTYLE, style & ~win32con.WS_EX_APPWINDOW)
                win32gui.SetWindowPos(
                    hwnd, win32con.HWND_BOTTOM, 20, 20, width, height,
                    win32con.SWP_NOACTIVATE | win32con.SWP_SHOWWINDOW | win32con.SWP_FRAMECHANGED,
                )
                if recording:
                    wait_for_present(process, log, errors)
                else:
                    time.sleep({"refused": 4, "loopback": 2}.get(screen, 0.8))
                if win32gui.GetForegroundWindow() == hwnd:
                    raise RuntimeError("The demo window became active.")
                screenshot = (wait_for_live_frame(hwnd, process, errors)
                              if served is not None else print_window(hwnd))
                # The title bar alone is insufficient: reject a blank client area.
                if recording:
                    # Exclude the toolbar and letterbox to check the video itself.
                    w, h = screenshot.size
                    client = screenshot.crop((w // 4, h // 3, 3 * w // 4, 2 * h // 3))
                else:
                    client = screenshot.crop((12, 72, screenshot.width - 12, screenshot.height - 12))
                if max(ImageStat.Stat(client).stddev) < 3:
                    raise RuntimeError("The demo window did not draw its client area.")
                screenshot.save(output)
                if screen in ("loopback", "refused"):
                    check_saved_endpoint(data, expected=1 if screen == "loopback" else 0)
                unchanged = win32gui.GetForegroundWindow() == foreground
                print(f"{output.name} {screenshot.width}x{screenshot.height}, foreground unchanged: {unchanged}")
            finally:
                if hwnd and win32gui.IsWindow(hwnd) and process.poll() is None:
                    win32gui.PostMessage(hwnd, win32con.WM_CLOSE, 0, 0)
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.terminate()
                    process.wait(timeout=15)
            if served is not None:
                served.result(timeout=12)


def check_saved_endpoint(data, expected):
    db_path = Path(data) / "DeskVNC Demo" / "deskvnc.db"
    port = int((Path(data) / "rfb-port").read_text())
    with closing(sqlite3.connect(db_path)) as db:
        count = db.execute(
            "SELECT count(*) FROM hosts WHERE address = ? AND port = ?",
            ("127.0.0.1", port),
        ).fetchone()[0]
    assert count == expected, f"Expected {expected} saved endpoint, found {count}"


def wait_for_present(process, log, errors):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline and process.poll() is None:
        for line in log.read_text(errors="replace").splitlines():
            if line.startswith("DXGI submitted "):
                print(line)
                time.sleep(0.2)
                return
        diagnostic = errors.read_text(errors="replace").strip()
        if diagnostic:
            raise RuntimeError(diagnostic)
        time.sleep(0.1)
    raise RuntimeError("The clip did not finish in the capture window.")



def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/deskvnc-gpui.exe")
    parser.add_argument("--output", type=Path, default=ROOT / "target/gpui-visual")
    parser.add_argument("--width", type=int, default=2000)
    parser.add_argument("--height", type=int, default=1342)
    parser.add_argument("--recording", type=Path, help="Short local H.264 MP4 fixture")
    parser.add_argument("--adapter", type=int, default=0, help="DXGI adapter index for playback")
    parser.add_argument("screens", nargs="*", metavar="SCREEN")
    args = parser.parse_args()
    if any(screen not in SCREENS for screen in args.screens) or (args.recording and args.screens):
        parser.error("Choose --recording or valid demo screens: " + ", ".join(SCREENS))
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    ctypes.windll.user32.PrintWindow.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint]
    ctypes.windll.user32.PrintWindow.restype = ctypes.c_int
    width = min(args.width, win32api.GetSystemMetrics(0) - 40)
    height = min(args.height, win32api.GetSystemMetrics(1) - 70)
    if args.recording:
        capture_screen(args.binary.resolve(), None, args.output / "h264.png", width, height,
                       args.recording.resolve(), args.adapter)
        return
    for screen in args.screens or SCREENS:
        capture_screen(args.binary.resolve(), screen, args.output / f"{screen}.png", width, height)


if __name__ == "__main__":
    main()
