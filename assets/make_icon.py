# /// script
# requires-python = ">=3.11"
# dependencies = ["pillow>=11"]
# ///
"""Draws the app icon: a game disc that has been left to gather dust.

A dark blue rounded square with a shiny disc, a thick layer of dust on its upper half, and a
cobweb in the corner: games that were bought and held. Original artwork; it uses no Steam
trademark or look.

Run in the root of the repository: uv run assets/make_icon.py
Writes assets/icon.ico (16, 32, 48, 256), assets/icon.icns (32 to 1024, for macOS),
assets/icon-256.png and assets/icon-16.png.
32, 48 and 256 are scaled down from a large drawing; 32 leaves out the cobweb and the fine
grains, which would only blur. 16 is drawn pixel by pixel to stay clear.
"""

import math
import random
from pathlib import Path

from PIL import Image, ImageDraw

ASSETS = Path(__file__).resolve().parent

BG = (36, 54, 92, 255)
DISC = (206, 216, 232, 255)
EDGE = (240, 245, 252, 255)
HUB = (176, 188, 208, 255)
WEB = (233, 238, 246, 200)
SHINE = [
    (242, 177, 52, 255),  # amber
    (232, 101, 90, 255),  # coral
    (150, 110, 210, 255),  # violet
    (79, 193, 176, 255),  # teal
]
DUST = (158, 150, 138, 255)
DUST_LIGHT = (186, 178, 164, 255)
DUST_DARK = (132, 125, 115, 255)

# The design uses coordinates from 0 to 256 and is drawn SCALE times as large.
SCALE = 8
CENTER = (128, 140)
RADIUS = 90
# The lower edge of the dust: circles as (x, y, radius).
CLUMPS = [
    (48, 108, 15),
    (74, 116, 17),
    (102, 108, 14),
    (128, 120, 18),
    (156, 110, 15),
    (182, 118, 17),
    (208, 108, 15),
]


def box(x0, y0, x1, y1):
    return [round(v * SCALE) for v in (x0, y0, x1, y1)]


def circle(draw, x, y, r, **kw):
    draw.ellipse(box(x - r, y - r, x + r, y + r), **kw)


def layer(mode="RGBA"):
    return Image.new(mode, (256 * SCALE, 256 * SCALE), 0 if mode == "L" else (0, 0, 0, 0))


def draw_disc():
    (x, y), r = CENTER, RADIUS
    img = layer()
    d = ImageDraw.Draw(img)
    circle(d, x, y, r, fill=DISC)
    for start in (-62, 118):
        for i, color in enumerate(SHINE):
            angle = start + i * 13
            d.pieslice(box(x - r, y - r, x + r, y + r), angle, angle + 13, fill=color)
    circle(d, x, y, r, outline=EDGE, width=5 * SCALE)
    circle(d, x, y, r * 0.40, fill=EDGE)
    circle(d, x, y, r * 0.31, fill=HUB)
    circle(d, x, y, r * 0.15, fill=(0, 0, 0, 0))
    return img


def draw_dust(grains):
    shape = layer("L")
    d = ImageDraw.Draw(shape)
    circle(d, 128, 132, 94, fill=255)
    d.rectangle(box(0, 112, 256, 256), fill=0)
    for clump in CLUMPS:
        circle(d, *clump, fill=255)

    img = Image.new("RGBA", shape.size, DUST)
    if grains:
        rng = random.Random(5)  # The same picture every time.
        d = ImageDraw.Draw(img)
        for _ in range(260):
            x, y, r = rng.uniform(8, 248), rng.uniform(8, 248), rng.uniform(1.2, 3.6)
            circle(d, x, y, r, fill=rng.choice([DUST_LIGHT, DUST_DARK]))
    img.putalpha(shape)
    return img


def draw_web():
    img = layer()
    d = ImageDraw.Draw(img)
    angles = [math.radians(a) for a in (8, 32, 57, 82)]

    def at(angle, distance):
        return 20 + distance * math.cos(angle), 20 + distance * math.sin(angle)

    for angle in angles:
        d.line(box(20, 20, *at(angle, 92)), fill=WEB, width=3 * SCALE)
    for distance in (30, 52, 74):
        for a, b in zip(angles, angles[1:]):
            (x0, y0), (x1, y1) = at(a, distance), at(b, distance)
            # Threads sag towards the corner.
            middle = ((x0 + x1) / 2 - 3, (y0 + y1) / 2 - 3)
            d.line(box(x0, y0, *middle) + box(*middle, x1, y1), fill=WEB, width=3 * SCALE)
    return img


def draw(size, detail=True):
    img = layer()
    ImageDraw.Draw(img).rounded_rectangle(box(8, 8, 248, 248), radius=48 * SCALE, fill=BG)
    img.alpha_composite(draw_disc())
    img.alpha_composite(draw_dust(grains=detail))
    if detail:
        img.alpha_composite(draw_web())
    return img.resize((size, size), Image.Resampling.LANCZOS)


# . transparent, B background, D dust, L light and K dark grains, E edge, W disc, H hub,
# A amber, C coral, T teal
PIXELS_16 = [
    ".BBBBBBBBBBBBBB.",
    "BBBBBBBBBBBBBBBB",
    "BBBBBDDLDDBBBBBB",
    "BBBDLDDDDDKDBBBB",
    "BBDDDDKDDLDDDBBB",
    "BBDKDDDDDDDDDBBB",
    "BDDDDLDDDKDDLDBB",
    "BDLDDDDKDDDDDDBB",
    "BEDDWDDHDDWDDEBB",
    "BEWWWWHBHWWWWEBB",
    "BETTWWWHWWWWWEBB",
    "BBECCWWWWWWWEBBB",
    "BBECAAWWWWWWEBBB",
    "BBBEEAWWWWEEBBBB",
    "BBBBBEEEEEBBBBBB",
    ".BBBBBBBBBBBBBB.",
]
PALETTE_16 = {
    ".": (0, 0, 0, 0),
    "B": BG,
    "D": DUST,
    "L": DUST_LIGHT,
    "K": DUST_DARK,
    "E": EDGE,
    "W": DISC,
    "H": HUB,
    "A": SHINE[0],
    "C": SHINE[1],
    "T": SHINE[3],
}


def draw_16():
    img = Image.new("RGBA", (16, 16))
    for y, row in enumerate(PIXELS_16):
        assert len(row) == 16, f"row {y} does not have 16 pixels"
        for x, ch in enumerate(row):
            img.putpixel((x, y), PALETTE_16[ch])
    return img


def main():
    images = {16: draw_16(), 32: draw(32, detail=False), 48: draw(48), 256: draw(256)}
    images[256].save(ASSETS / "icon-256.png")
    images[16].save(ASSETS / "icon-16.png")
    order = [256, 48, 32, 16]
    images[256].save(
        ASSETS / "icon.ico",
        format="ICO",
        sizes=[(s, s) for s in order],
        append_images=[images[s] for s in order[1:]],
    )
    # Only 32 is drawn without detail here too: 64 is that size on a sharper screen.
    draw(1024).save(
        ASSETS / "icon.icns",
        format="ICNS",
        append_images=[images[32], draw(64), draw(128), images[256], draw(512)],
    )


if __name__ == "__main__":
    main()
