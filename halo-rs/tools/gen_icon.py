# Generates assets/app.png (64px, for Slint window icons) and
# assets/app.ico (multi-size, embedded into the exe by build.rs).
# Design: Fluent blue rounded square + white battery glyph, readable at 16px.
from PIL import Image, ImageDraw
import os

BLUE = (0, 103, 192, 255)
WHITE = (255, 255, 255, 255)

def draw_app_icon(size: int) -> Image.Image:
    s = 256  # master canvas
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)

    # rounded-square app tile
    m = 12
    d.rounded_rectangle([m, m, s - m, s - m], radius=56, fill=BLUE)

    # battery: body + terminal nub, centered
    bx0, by0, bx1, by1 = 56, 88, 176, 168  # body
    d.rounded_rectangle([bx0, by0, bx1, by1], radius=18, outline=WHITE, width=14)
    # nub
    d.rounded_rectangle([bx1 + 6, 108, bx1 + 30, 148], radius=8, fill=WHITE)
    # charge fill (80%)
    d.rounded_rectangle([bx0 + 16, by0 + 16, bx0 + 16 + 84, by1 - 16], radius=8, fill=WHITE)

    # lightning bolt over the fill, cut in blue
    bolt = [(118, 70), (92, 130), (114, 130), (102, 186), (146, 112), (122, 112), (140, 70)]
    d.polygon(bolt, fill=BLUE)

    return img.resize((size, size), Image.LANCZOS)

out = os.path.join(os.path.dirname(__file__), "..", "assets")
os.makedirs(out, exist_ok=True)

png = draw_app_icon(64)
png.save(os.path.join(out, "app.png"))

ico_sizes = [16, 24, 32, 48, 64, 128, 256]
frames = [draw_app_icon(x) for x in ico_sizes]
frames[-1].save(os.path.join(out, "app.ico"), format="ICO",
                sizes=[(x, x) for x in ico_sizes])
print("written app.png + app.ico")
