# Makes kino's app icons: a photo of a mannequin or a marble statue, turned into its negative inside
# a film shape and printed in two inks with halftone dots and grain. Photo credits (all CC0) are in
# THIRD_PARTY_NOTICES.md; the icons are original kino artwork, AGPL-3.0-only.
#
# Hand-run on a Mac from the repository root (needs Python with numpy and Pillow):
#   python3 scripts/app-icons.py
# Writes assets/app-icons/<icon>.webp for all six, and from the default one assets/kino-icon.png
# and assets/kino-icon.icns.
import math
import subprocess
import tempfile
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

ASSETS = Path(__file__).resolve().parent.parent / "assets"
DEFAULT = "countdown"
# Everything is drawn at this size and scaled down at the end.
N = 2048
# Every pixel's place in the icon, from 0 to 1.
Y, X = np.mgrid[0:N, 0:N] / N


# Photos ------------------------------------------------------------------------------------------

def crop(photo, cx, cy, side, turn=0, pad=0):
    """A gray square of a photo around (cx, cy), after turning the photo by `turn` degrees."""
    image = Image.open(ASSETS / "app-icons" / "photos" / f"{photo}.jpg").convert("L")
    image = image.rotate(turn, Image.BICUBIC, center=(cx, cy), fillcolor=pad)
    half = side / 2
    box = (int(cx - half), int(cy - half), int(cx + half), int(cy + half))
    return image.crop(box).resize((N, N), Image.LANCZOS)


def tone(image, low, high, gamma):
    """Sharpens the photo and stretches it from `low` (black) to `high` (white)."""
    image = image.filter(ImageFilter.UnsharpMask(24, 72, 0)).filter(ImageFilter.UnsharpMask(3, 80, 0))
    x = np.clip((np.asarray(image) / 255 - low) / (high - low), 0, 1) ** gamma
    return x * x * (3 - 2 * x) * 0.6 + x * 0.4


# Shapes: 1 inside, 0 outside ---------------------------------------------------------------------

def soft(distance, width=0.0012):
    """1 where `distance` is positive, with a smooth edge."""
    return np.clip(distance / width + 0.5, 0, 1)


def polygons(*shapes):
    mask = Image.new("L", (N * 2, N * 2), 0)
    draw = ImageDraw.Draw(mask)
    for points in shapes:
        draw.polygon([(x * N * 2, y * N * 2) for x, y in points], fill=255)
    return np.asarray(mask.resize((N, N), Image.BOX)) / 255


def box(cx, cy, w, h):
    return [(cx + x * w / 2, cy + y * h / 2) for x, y in ((-1, -1), (1, -1), (1, 1), (-1, 1))]


def either(a, b):
    """In one shape but not in both."""
    return a + b - 2 * a * b


# Printing ----------------------------------------------------------------------------------------

def negative(photo, mask):
    return photo * (1 - mask) + (0.97 - photo * 0.94) * mask


def two_inks(x, dark, middle, light):
    """Prints a gray picture as halftone dots and grain, from `dark` through `middle` to `light`."""
    grain = np.random.default_rng(3).normal(0.5, 0.25, (N, N))
    rows, cols = np.mgrid[0:N, 0:N]
    slant, period = math.cos(math.radians(45)), 13.0
    u = (cols * slant + rows * slant) * math.pi / period
    v = (rows * slant - cols * slant) * math.pi / period
    dots = (np.cos(2 * u) + np.cos(2 * v)) / 4 + 0.5
    x = x + (dots - 0.5) * 0.42 * (4 * x * (1 - x))
    grain = Image.fromarray((np.clip(grain, 0, 1) * 255).astype("uint8"))
    grain = np.asarray(grain.filter(ImageFilter.GaussianBlur(1.3))) / 255
    x = np.clip(x + (grain - 0.5) * 0.42, 0, 1)[..., None]
    dark, middle, light = (
        np.array([int(ink[i : i + 2], 16) / 255 for i in (1, 3, 5)]) for ink in (dark, middle, light)
    )
    inked = np.where(x < 0.5, dark + (middle - dark) * x * 2, middle + (light - middle) * (x * 2 - 1))
    return Image.fromarray((np.clip(inked, 0, 1) * 255).astype("uint8")).resize((1024, 1024), Image.LANCZOS)


# The six icons -----------------------------------------------------------------------------------

def countdown():
    """The sweep and rings of a film leader."""
    photo = tone(crop("curls", 350, 338, 580, -9, 8), 0.05, 0.86, 1.05)
    distance = np.hypot(X - 0.5, Y - 0.5)
    angle = (np.degrees(np.arctan2(X - 0.5, 0.5 - Y)) + 360) % 360
    mask = (angle < 128).astype(float)
    mask = either(mask, soft(0.40 - distance))
    mask = either(mask, soft(0.27 - distance))
    return two_inks(negative(photo, mask), "#1C0B0E", "#A8383F", "#F6DEDA")


def splice():
    """Three strips of film taped across the face."""
    photo = tone(crop("hair", 341, 545, 556, -14, 3), 0.02, 0.80, 0.85)
    c, s = math.cos(math.radians(-32)), math.sin(math.radians(-32))
    along = (X - 0.5) * c + (Y - 0.5) * s
    across = -(X - 0.5) * s + (Y - 0.5) * c
    mask = soft(0.105 - np.abs(across + 0.20)) * soft(along + 0.22)
    mask = either(mask, soft(0.13 - np.abs(across - 0.10)) * soft(0.16 - along))
    mask = either(mask, soft(0.09 - np.abs(across - 0.37)) * soft(along + 0.10))
    return two_inks(negative(photo, mask), "#16060A", "#E8321F", "#FFE3D8")


def film_frame():
    """One frame of film with its sprocket holes."""
    photo = tone(crop("lash", 214, 300, 420, 0, 120), 0.12, 0.88, 1.35)
    c, s = math.cos(math.radians(-11)), math.sin(math.radians(-11))

    def tilted(points):
        return [
            (0.5 + (x - 0.5) * c - (y - 0.5) * s, 0.5 + (x - 0.5) * s + (y - 0.5) * c) for x, y in points
        ]

    holes = [box(0.5 + side * 0.375, 0.5 + row * 0.285, 0.135, 0.175) for side in (-1, 1) for row in (-1, 0, 1)]
    mask = polygons(tilted(box(0.5, 0.5, 0.53, 0.60)))
    mask = either(mask, polygons(*[tilted(hole) for hole in holes]))
    return two_inks(negative(photo, 1 - mask), "#060B24", "#2B4BD8", "#DCE6FF")


def jump_cut():
    """The same face in four slices, each a different shot."""
    edges = [0, 0.27, 0.50, 0.76, 1.0]
    shots = [(600, 395, 400), (392, 345, 430), (440, 370, 560), (470, 341, 680)]
    photo, mask = np.zeros((N, N)), np.zeros((N, N))
    for i, (cx, cy, side) in enumerate(shots):
        part = slice(int(edges[i] * N), int(edges[i + 1] * N))
        photo[:, part] = tone(crop("bald", cx, cy, side, 0, 25), 0.06, 0.84, 1.15)[:, part]
        mask[:, part] = i % 2
    return two_inks(negative(photo, mask), "#170A1F", "#8A3FA8", "#F3DDF5")


def keyframe():
    """A keyframe diamond with a smaller one on each side."""
    photo = tone(crop("window", 826, 445, 392, 0, 90), 0.18, 0.90, 1.35)
    mask = soft(0.47 - (np.abs(X - 0.5) + np.abs(Y - 0.5)))
    mask = either(mask, soft(0.26 - np.abs(X - 0.76) - np.abs(Y - 0.5)))
    mask = either(mask, soft(0.26 - np.abs(X - 0.24) - np.abs(Y - 0.5)))
    return two_inks(negative(photo, mask), "#1C0514", "#E5277A", "#FFE0EC")


def slate():
    """A clapperboard, its upper bar half open."""
    photo = tone(crop("marble", 383, 300, 480, 0, 20), 0.10, 0.88, 1.1)
    c, s = math.cos(math.radians(-15)), math.sin(math.radians(-15))
    u, v = X * c + (Y - 0.40) * s, -X * s + (Y - 0.40) * c

    def stripes(k):
        return soft(np.abs((k * 2.2) % 1 - 0.5) - 0.25, 0.006)

    mask = stripes(u + v * 0.8) * soft(0.10 - np.abs(v + 0.10))
    mask = np.maximum(mask, stripes(X - (Y - 0.4) * 0.8 + 0.12) * soft(0.10 - np.abs(Y - 0.50)))
    mask = np.maximum(mask, soft(Y - 0.597))
    return two_inks(negative(photo, mask), "#04171B", "#1B7F8C", "#D9F0EE")


ICONS = {
    "countdown": countdown,
    "splice": splice,
    "film-frame": film_frame,
    "jump-cut": jump_cut,
    "keyframe": keyframe,
    "slate": slate,
}


# Files -------------------------------------------------------------------------------------------

def on_mac_grid(art, size):
    """The art in the rounded shape of a Mac icon: 824 of 1024 px wide, with a clear margin."""
    side = round(size * 824 / 1024)
    big = side * 4
    place = np.abs((np.arange(big) + 0.5) / big * 2 - 1) ** 5
    inside = (place[None, :] + place[:, None] <= 1).astype("uint8") * 255
    shape = art.resize((side, side), Image.LANCZOS).convert("RGBA")
    shape.putalpha(Image.fromarray(inside).resize((side, side), Image.BOX))
    icon = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    icon.paste(shape, ((size - side) // 2, (size - side) // 2))
    return icon


def write_default(art):
    on_mac_grid(art, 512).save(ASSETS / "kino-icon.png", optimize=True)
    with tempfile.TemporaryDirectory() as folder:
        iconset = Path(folder) / "kino.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            on_mac_grid(art, size).save(iconset / f"icon_{size}x{size}.png", optimize=True)
            on_mac_grid(art, size * 2).save(iconset / f"icon_{size}x{size}@2x.png", optimize=True)
        subprocess.run(
            ["iconutil", "-c", "icns", iconset, "-o", ASSETS / "kino-icon.icns"], check=True
        )


if __name__ == "__main__":
    for name, draw in ICONS.items():
        art = draw()
        on_mac_grid(art, 512).save(ASSETS / "app-icons" / f"{name}.webp", quality=90, method=6)
        if name == DEFAULT:
            write_default(art)
        print(name)
