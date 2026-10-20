"""Convert the user-provided artwork into the app's icon assets.

Reads the clipboard JPEG, trims nothing (already square), and writes:
  assets/app.png  - 512x512 RGBA PNG used by the Slint window icon
  assets/app.ico  - multi-size ICO used by the exe resource (winresource)
"""
from PIL import Image
from pathlib import Path

SRC = Path(r"C:\Users\bin\.workbuddy\clipboard-images\clipboard-2026-10-20T04-59-00-063Z-bc5b00c4.jpg")
OUT_DIR = Path(__file__).resolve().parent.parent / "assets"

img = Image.open(SRC).convert("RGBA")
png = img.resize((512, 512), Image.LANCZOS)
png.save(OUT_DIR / "app.png")

sizes = [256, 128, 64, 48, 32, 16]
img.save(OUT_DIR / "app.ico", sizes=[(s, s) for s in sizes])
print("app.png", png.size)
print("app.ico", sizes)
