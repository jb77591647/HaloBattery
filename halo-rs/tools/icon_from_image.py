"""Convert the user-provided artwork into the app's icon assets.

Reads the clipboard JPEG, trims nothing (already square), and writes:
  assets/app.png  - 512x512 RGBA PNG used by the Slint window icon
  assets/app.ico  - multi-size ICO used by the exe resource (winresource)
"""
from PIL import Image
from pathlib import Path

SRC = Path(r"C:\Users\bin\.workbuddy\clipboard-images\clipboard-2026-10-20T07-20-51-218Z-2c12ee9a.jpg")
OUT_DIR = Path(__file__).resolve().parent.parent / "assets"

img = Image.open(SRC).convert("RGBA")

# Trim uniform white border if present, then center-crop to square
from PIL import ImageChops, ImageOps
bg = Image.new("RGBA", img.size, (255, 255, 255, 255))
diff = ImageChops.difference(img, bg)
bbox = diff.getbbox()
if bbox:
    img = img.crop(bbox)
w, h = img.size
side = min(w, h)
img = ImageOps.fit(img, (side, side), Image.LANCZOS, centering=(0.5, 0.5))

# Apply iOS-style rounded-corner alpha mask (JPG source has white corners)
png = img.resize((512, 512), Image.LANCZOS)
mask = Image.new("L", (512, 512), 0)
from PIL import ImageDraw
ImageDraw.Draw(mask).rounded_rectangle([0, 0, 511, 511], radius=115, fill=255)
png.putalpha(mask)
png.save(OUT_DIR / "app.png")

sizes = [256, 128, 64, 48, 32, 16]
ico_src = png.resize((256, 256), Image.LANCZOS)
ico_src.save(OUT_DIR / "app.ico", sizes=[(s, s) for s in sizes])
print("app.png", png.size)
print("app.ico", sizes)
