"""Reproduce the transparent-flyout report: launch --demo, grab the desktop
region under the window rect (real compositing, unlike PrintWindow), save PNG.
"""
import ctypes
import ctypes.wintypes as wt
import subprocess
import sys
import time
from pathlib import Path

from PIL import ImageGrab

user32 = ctypes.windll.user32
try:
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
except AttributeError:
    pass

exe = Path(__file__).resolve().parent.parent / "target" / "release" / "halo-battery.exe"
out = Path(__file__).resolve().parent / "repro.png"

proc = subprocess.Popen([str(exe), "--demo"])
img = None
for _ in range(30):
    time.sleep(0.5)
    hwnd = user32.FindWindowW(None, "HaloBattery")
    if hwnd:
        rect = wt.RECT()
        user32.GetWindowRect(hwnd, ctypes.byref(rect))
        w, h = rect.right - rect.left, rect.bottom - rect.top
        if w > 100 and h > 100:
            time.sleep(1.0)
            img = ImageGrab.grab(bbox=(rect.left, rect.top, rect.right, rect.bottom))
            break
proc.kill()
if img is None:
    print("window never appeared")
    sys.exit(1)
img.save(out)
print(f"saved {out} {img.size}")
