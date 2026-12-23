#!/usr/bin/env python3
"""Makes the pictures of the big changes in crates/kino-ui/whats-new.md from the app itself.

    python3 scripts/whats-new-pictures.py                    make every picture that is missing
    python3 scripts/whats-new-pictures.py --again NAME.jpg   make one again

A big change ends with its picture, and the words in the brackets say how to take it:

    ![filming 340 180 460](whats-new/2026-12-23-film.jpg)

That is a screen of the app (the names are in crates/kino-ui/src/fixtures.rs), then the left edge,
top edge and width of the part to show, on a 1440 x 900 window. Steps can come first, after a
semicolon each: `![home 340 180 460; move 700 500; wait 400](...)`.

The words are saved inside the picture, and `cargo test -p kino-ui whats_new` fails when a big
change has no picture or when its picture was made from other words. Needs ffmpeg.
"""

import argparse
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NEWS = ROOT / "crates/kino-ui/whats-new.md"
FOLDER = NEWS.parent / "whats-new"
APP = ROOT / "target/release/kino-app"
WINDOW = (1440, 900)
SIZE = (600, 456)
MARK = b"kino-shot: "
# kino's own clips, in the order the screens take them.
CLIPS = "transitions color 3d type captions hand-drawn backdrop cutout sound chart vector screen"
STEPS = {"move", "down", "up", "click", "dblclick", "drag", "scroll", "keys", "type", "wait"}


def recipe_in(picture):
    """The words a picture was made from: its first JPEG comment."""
    data = picture.read_bytes()
    if data[2:4] != b"\xff\xfe" or not data[6:].startswith(MARK):
        return None
    return data[6 + len(MARK) : 4 + int.from_bytes(data[4:6], "big")].decode()


def read_recipe(recipe):
    """Screen, left, top, width and steps; a wrong recipe ends the run."""
    shot, *steps = [part.strip() for part in recipe.split(";")]
    match = re.fullmatch(r"([\w-]+) (\d+) (\d+) (\d+)", shot)
    if not match:
        sys.exit(f"'{shot}' must be: screen left top width, for example: filming 340 180 460")
    left, top, width = map(int, match.groups()[1:])
    if left + width > WINDOW[0] or top + width * SIZE[1] / SIZE[0] > WINDOW[1]:
        sys.exit(f"'{shot}' reaches outside the {WINDOW[0]} x {WINDOW[1]} window")
    for step in steps:
        if step.split(" ")[0] not in STEPS:
            sys.exit(f"'{step}' is not a step; use one of: {', '.join(sorted(STEPS))}")
    return match[1], left, top, width, steps


def make(picture, recipe):
    screen, left, top, width, steps = read_recipe(recipe)
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        script = folder / "steps.txt"
        script.write_text("\n".join(["motion on", "wait 1700", *steps, "shot rest"]) + "\n")
        command = [APP, "--snapshot", folder, "--drive", script, "--fixture", screen]
        command += ["--theme", "dark", "--width", str(WINDOW[0]), "--height", str(WINDOW[1])]
        for clip in CLIPS.split():
            command += ["--picture", ROOT / f"crates/kino-ui/assets/studio/{clip}.jpg"]
        run(command)
        cut = f"crop=iw*{width}/{WINDOW[0]}:iw*{width}/{WINDOW[0]}*{SIZE[1]}/{SIZE[0]}"
        cut += f":iw*{left}/{WINDOW[0]}:ih*{top}/{WINDOW[1]}"
        shot = folder / "shot.jpg"
        run(
            ["ffmpeg", "-v", "error", "-i", folder / "rest.png"]
            + ["-vf", f"{cut},scale={SIZE[0]}:{SIZE[1]}:flags=lanczos,format=yuvj420p"]
            + ["-q:v", "3", "-flags:v", "+bitexact", shot]
        )
        data = shot.read_bytes()
    words = MARK + recipe.encode()
    comment = b"\xff\xfe" + (len(words) + 2).to_bytes(2, "big") + words
    picture.write_bytes(data[:2] + comment + data[2:])
    print(f"made {picture.name}: {recipe}")


def run(command):
    done = subprocess.run([str(part) for part in command], capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"{Path(command[0]).name} failed:\n{(done.stderr or done.stdout)[-1500:]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--again", metavar="NAME", help="make this picture again")
    again = parser.parse_args().again
    found = re.findall(r"^!\[(.+)\]\(whats-new/(.+\.jpg)\)$", NEWS.read_text(), re.M)
    entries = {name: recipe for recipe, name in found}
    if again and again not in entries:
        sys.exit(f"{again} is not in {NEWS.relative_to(ROOT)}")
    FOLDER.mkdir(exist_ok=True)
    due = []
    for name, recipe in entries.items():
        picture = FOLDER / name
        if name == again or not picture.exists() or recipe_in(picture) != recipe:
            due.append((picture, recipe))
    if due:
        print("Building the app...", flush=True)
        run(["cargo", "build", "--release", "--locked", "-p", "kino-app"])
    for picture, recipe in due:
        make(picture, recipe)
    for picture in sorted(FOLDER.glob("*.jpg")):
        if picture.name not in entries:
            picture.unlink()
            print(f"removed {picture.name}: no change shows it")
    print(f"{len(entries)} pictures are ready. Look at them in {FOLDER.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
