"""Live Windows regression for restoring artwork from the mini-player.

Run from the repo root with a built executable, Python, Pillow and pywin32.
Only a disposable, muted guest profile is used. Requires the public chart.
"""
import ctypes
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from PIL import Image, ImageChops, ImageStat
import win32api
import win32con as wc
import win32event
import win32gui as gui
import win32process
import win32ui

user = ctypes.windll.user32
user.SetProcessDPIAware()


def wait_for(check, description, timeout=12):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        result = check()
        if result:
            return result
        time.sleep(0.08)
    raise RuntimeError(f"Timed out waiting for {description}")


def window(proc):
    if proc.poll() is not None:
        raise RuntimeError(f"Client exited with {proc.returncode}")
    found = []

    def visit(hwnd, _):
        if (win32process.GetWindowThreadProcessId(hwnd)[1] == proc.pid
                and gui.IsWindowVisible(hwnd) and gui.GetClientRect(hwnd)[2] >= 400):
            found.append(hwnd)
        return True

    gui.EnumWindows(visit, None)
    return found[0] if found else None


def click(hwnd, x, y):
    pos = x | y << 16
    for msg, flags in [(wc.WM_MOUSEMOVE, 0), (wc.WM_LBUTTONDOWN, 1), (wc.WM_LBUTTONUP, 0)]:
        gui.PostMessage(hwnd, msg, flags, pos)
        time.sleep(0.04)


def key(hwnd, code):
    flags = 1 | (user.MapVirtualKeyW(code, 0) << 16)
    gui.PostMessage(hwnd, wc.WM_KEYDOWN, code, flags)
    time.sleep(0.04)
    gui.PostMessage(hwnd, wc.WM_KEYUP, code, flags | 0xC0000000)
    time.sleep(0.17)


def capture(hwnd):
    if user.IsHungAppWindow(hwnd):
        raise RuntimeError("Client stopped processing Windows messages")
    _, _, w, h = gui.GetClientRect(hwnd)
    handle = gui.GetWindowDC(hwnd)
    dc = win32ui.CreateDCFromHandle(handle)
    mem = dc.CreateCompatibleDC()
    bitmap = win32ui.CreateBitmap()
    bitmap.CreateCompatibleBitmap(dc, w, h)
    previous = mem.SelectObject(bitmap)
    try:
        if not user.PrintWindow(hwnd, mem.GetSafeHdc(), 3):
            raise RuntimeError("PrintWindow failed")
        return Image.frombytes("RGB", (w, h), bitmap.GetBitmapBits(True), "raw", "BGRX")
    finally:
        mem.SelectObject(previous)
        gui.DeleteObject(bitmap.GetHandle())
        mem.DeleteDC()
        dc.DeleteDC()
        gui.ReleaseDC(hwnd, handle)


def sample(image, bounds):
    return image.crop(bounds).resize((10, 10), Image.Resampling.BOX)


def distance(first, second):
    return sum(ImageStat.Stat(ImageChops.difference(first, second)).mean) / 3


def exercise(hwnd):
    main, mini = (960, 640), (400, 88)
    full_box = (318, 79, 642, 403)
    mini_box = (18, 18, 70, 70)
    strip_box = (34, 560, 78, 606)
    time.sleep(0.6)
    if capture(hwnd).size != main:
        raise RuntimeError("This test needs a 960x640 logical viewport at scale 1")
    click(hwnd, 640, 307)  # Enter as a guest.
    wait_for(lambda: max(ImageStat.Stat(capture(hwnd).crop((326, 146, 364, 184))).stddev) > 10,
             "first chart cover")
    time.sleep(0.3)
    click(hwnd, 345, 164)
    time.sleep(1.7)
    key(hwnd, ord("K"))  # Pause before switching, so no timed advance is involved.
    key(hwnd, ord("W"))
    time.sleep(0.45)
    original = sample(capture(hwnd), full_box)
    click(hwnd, 800, 16)
    wait_for(lambda: gui.GetClientRect(hwnd)[2:] == mini, "mini-player")
    wait_for(lambda: distance(sample(capture(hwnd), mini_box), original) < 14,
             "initial matching mini artwork")
    for _ in range(5):  # Several tracks in the chart can share one album cover.
        click(hwnd, 372, 46)
        time.sleep(0.75)
        current = sample(capture(hwnd), mini_box)
        if distance(current, original) > 30:
            break
    else:
        raise RuntimeError("No second distinct chart cover was available")
    click(hwnd, 360, 14)
    wait_for(lambda: gui.GetClientRect(hwnd)[2:] == main, "restored window")
    wait_for(lambda: distance(sample(capture(hwnd), full_box), current) < 14,
             "the current cover in the expanded player", 3)
    key(hwnd, wc.VK_ESCAPE)
    wait_for(lambda: distance(sample(capture(hwnd), strip_box), current) < 14,
             "the current cover in the bottom bar", 3)
    print("PASS: expanded artwork and bottom bar match the new mini-player cover")


def exercise_high_dpi(hwnd):
    """Check that the 200% minimum does not push controls below the taskbar."""
    time.sleep(0.7)
    rect = gui.GetWindowRect(hwnd)
    work = win32api.GetMonitorInfo(win32api.MonitorFromWindow(hwnd, 2))["Work"]

    def fits(r):
        return r[0] >= work[0] and r[1] >= work[1] and r[2] <= work[2] and r[3] <= work[3]

    if not fits(rect):
        raise RuntimeError(f"Initial rectangle {rect} outside {work}")
    _, _, w, h = gui.GetClientRect(hwnd)
    scale = min(2, w / 960, h / 640)
    click(hwnd, round(w / 2 + 155 * scale), round(h / 2 - 13 * scale))
    cover = tuple(round(v * scale) for v in (326, 146, 364, 184))
    wait_for(lambda: max(ImageStat.Stat(capture(hwnd).crop(cover)).stddev) > 10, "scaled chart")
    time.sleep(0.35)
    click(hwnd, w - round(161 * scale), round(16 * scale))
    wait_for(lambda: gui.GetClientRect(hwnd)[2] < w, "scaled mini-player")
    time.sleep(0.4)
    _, _, mw, mh = gui.GetClientRect(hwnd)
    click(hwnd, mw - round(mh * 40 / 88), round(mh * 14 / 88))
    wait_for(lambda: gui.GetClientRect(hwnd)[2] > mw, "scaled main window")
    time.sleep(0.55)
    restored = gui.GetWindowRect(hwnd)
    if not fits(restored) or gui.GetClientRect(hwnd)[2:] != (w, h):
        raise RuntimeError(f"Restored {restored} instead of {rect}, work area {work}")
    print("PASS: initial and restored windows at 200% fit the monitor work area")


def main():
    try:
        handle = win32event.OpenMutex(wc.SYNCHRONIZE, False, r"Local\yamusic_rs_single_instance")
    except win32api.error as exc:
        if exc.winerror != 2:
            raise
    else:
        handle.Close()
        raise RuntimeError("Close the existing client before testing")
    exe = Path(sys.argv[1] if len(sys.argv) > 1 else "target/release/yamusic-rs.exe").resolve(strict=True)
    run(exe, "1", exercise)
    run(exe, "2", exercise_high_dpi)


def run(exe, scale, check):
    with tempfile.TemporaryDirectory(prefix="yamusic-ui-") as home:
        config = Path(home, "yamusic-rs")
        config.mkdir()
        (config / "config.json").write_text(json.dumps({
            "theme": "light", "window_size": [960, 640], "volume": 0.0,
        }), encoding="utf-8")
        env = dict(os.environ, USERPROFILE=home, APPDATA=home, LOCALAPPDATA=home, SLINT_SCALE_FACTOR=scale)
        proc = subprocess.Popen([str(exe)], env=env)
        hwnd = None
        try:
            hwnd = wait_for(lambda: window(proc), "main window")
            check(hwnd)
        finally:
            if hwnd and gui.IsWindow(hwnd) and proc.poll() is None:
                gui.PostMessage(hwnd, wc.WM_CLOSE, 0, 0)
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=5)
        if proc.returncode:
            raise RuntimeError(f"Client did not close normally ({proc.returncode})")


if __name__ == "__main__":
    main()
