"""Grab a Slint window into a PNG.

PrintWindow with PW_RENDERFULLCONTENT works for the software renderer, so this
captures what the flyout really draws instead of the desktop compositing result.

    python tools/shot.py HaloBattery out.png
"""

import ctypes
import ctypes.wintypes as wt
import sys

from PIL import Image

user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32

# Without this the script is DPI-unaware and every rect it reads comes back
# virtualised (504x438 becomes 336x292 on a 150% display).
try:
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
except AttributeError:
    pass

PW_RENDERFULLCONTENT = 0x00000002
BI_RGB = 0
DIB_RGB_COLORS = 0


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wt.DWORD),
        ("biWidth", wt.LONG),
        ("biHeight", wt.LONG),
        ("biPlanes", wt.WORD),
        ("biBitCount", wt.WORD),
        ("biCompression", wt.DWORD),
        ("biSizeImage", wt.DWORD),
        ("biXPelsPerMeter", wt.LONG),
        ("biYPelsPerMeter", wt.LONG),
        ("biClrUsed", wt.DWORD),
        ("biClrImportant", wt.DWORD),
    ]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wt.DWORD * 3)]


def grab(title: str) -> Image.Image:
    hwnd = user32.FindWindowW(None, title)
    if not hwnd:
        raise SystemExit(f"window not found: {title!r}")

    rect = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    w, h = rect.right - rect.left, rect.bottom - rect.top
    if w <= 0 or h <= 0:
        raise SystemExit(f"empty window rect {w}x{h}")

    src = user32.GetWindowDC(hwnd)
    mem = gdi32.CreateCompatibleDC(src)
    bmp = gdi32.CreateCompatibleBitmap(src, w, h)
    gdi32.SelectObject(mem, bmp)

    if not user32.PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT):
        # Older window procedures only honour the legacy flag.
        user32.PrintWindow(hwnd, mem, 0)

    info = BITMAPINFO()
    info.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    info.bmiHeader.biWidth = w
    info.bmiHeader.biHeight = -h  # top-down
    info.bmiHeader.biPlanes = 1
    info.bmiHeader.biBitCount = 32
    info.bmiHeader.biCompression = BI_RGB

    buf = ctypes.create_string_buffer(w * h * 4)
    gdi32.GetDIBits(mem, bmp, 0, h, buf, ctypes.byref(info), DIB_RGB_COLORS)

    gdi32.DeleteObject(bmp)
    gdi32.DeleteDC(mem)
    user32.ReleaseDC(hwnd, src)

    return Image.frombuffer("RGBA", (w, h), buf, "raw", "BGRA", 0, 1).convert("RGB")


def drawn(img: "Image.Image") -> bool:
    """False for a frame that is still half-painted.

    A window that was just resized answers PrintWindow with the old content in
    the top part and an uninitialised (black) surface below it. Checking the
    colour count alone does not catch that: the top half has plenty of colours.
    """
    w, h = img.size
    small = img.convert("L").resize((max(w // 8, 1), max(h // 8, 1)))
    pixels = list(small.getdata())
    dark = sum(1 for p in pixels if p < 8)
    return dark / len(pixels) < 0.01


if __name__ == "__main__":
    import time

    title = sys.argv[1] if len(sys.argv) > 1 else "HaloBattery"
    out = sys.argv[2] if len(sys.argv) > 2 else "shot.png"
    for attempt in range(16):
        img = grab(title)
        colors = img.getcolors(maxcolors=1 << 20) or []
        if len(colors) > 8 and drawn(img):
            break
        time.sleep(0.4)
    img.save(out)
    print(f"{out}: {img.size[0]}x{img.size[1]}, {len(colors)} distinct colours")
