"""Rendered sky regression for native 0.2 packs (Pillow, developer GPU test).

Run 'python end_sky.py packs DIR' and pack each generated directory with
horizon-shader pack DIR/NAME --out NAME.hshader. In a disposable world with
the HUD hidden, capture each pack at 960x600 looking into clear sky in both
dimensions (pitch -36 in the Overworld, 4 in the End). Save the settled
frames as DIR/NAME/{overworld,end}.png, then run 'python end_sky.py check DIR'.
"""

import argparse
from pathlib import Path

from PIL import Image


def fixture(root, name, enabled, half):
    root.mkdir(parents=True, exist_ok=False)
    manifest = (
        f'schema=1\napi="0.2"\nid="{name}"\nname="Sky test"\nversion="1"\n'
        '[sky]\nfile="sky.wgsl"\nclouds=false\n'
    )
    if enabled:
        manifest += "end_sky=true\n"
    if half:
        manifest += "scale=0.5\n"
    (root / "horizon-shaders.toml").write_text(manifest, encoding="utf-8")
    (root / "sky.wgsl").write_text(
        "fn sky(i: SkyInput) -> vec4f {\n"
        "    return select(vec4f(0.,1.,0.,1.), vec4f(1.,0.,1.,1.), frame.dimension == 1);\n"
        "}\n",
        encoding="utf-8",
    )


def check(path, expected):
    # Tone mapping and dithering change intensity across the sky.
    with Image.open(path) as image:
        if image.size != (960, 600):
            raise ValueError(f"{path}: expected 960x600")
        sky = image.convert("RGB").crop((0, 0, 960, 100))
    hits = 0
    for count, (r, g, b) in sky.getcolors(96000):
        matches = {
            "green": g > 90 and max(r, b) < 20,
            "magenta": min(r, b) > 90 and g < 20,
            "vanilla": 0 < g <= r < b < 90,
        }
        if matches[expected]:
            hits += count
    print(f"{path}: {expected} {hits}/96000")
    if hits < 0.95 * 96000:
        raise ValueError(f"{path}: expected {expected} sky")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("packs", "check"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    for enabled in (False, True):
        for half in (False, True):
            name = ("zon" if enabled else "zoff") + ("half" if half else "")
            root = args.directory / name
            if args.mode == "packs":
                fixture(root, name, enabled, half)
            else:
                check(root / "overworld.png", "green")
                check(root / "end.png", "magenta" if enabled else "vanilla")


if __name__ == "__main__":
    main()
