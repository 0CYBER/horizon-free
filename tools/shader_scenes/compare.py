#!/usr/bin/env python3
"""Compare Horizon scene pictures with reference pictures (README.md).

  compare.py HORIZON_DIR [REFERENCE_DIR] --out REPORT_DIR [--spec SCENES.json]
             [--threshold N] [--size 64x36] [--sheets]

Both folders hold one `<scene>.png` per scene: HORIZON_DIR is what
`scenes.py run` wrote, REFERENCE_DIR (default: `reference/` beside this tool)
is where pictures from another renderer were dropped in. Pictures are
downscaled (64x36 by default) before they are compared, so animated water and
clouds count for little, and each scene gets a mean absolute difference
(0 is identical, 255 is black against white) plus black, washed-out and flat
warnings. The report is written as report.json and report.md; --sheets also
writes a side-by-side picture per scene.
"""
import argparse
import json
import math
import struct
import sys
import zlib
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
SIGNATURE = b"\x89PNG\r\n\x1a\n"
CHANNELS = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}


class PngError(ValueError):
    """A picture this tool can't read, with a message saying why."""


@dataclass
class Image:
    """A picture as 8-bit RGB, row-major, three bytes a pixel."""
    width: int
    height: int
    pixels: bytes


@dataclass
class Small:
    """A downscaled picture: one float RGB triple a pixel."""
    width: int
    height: int
    pixels: list


# ----------------------------------------------------------------------- PNG

def read_png(path):
    """An 8-bit, non-interlaced PNG (grey, RGB, palette, grey+alpha or RGBA) as RGB."""
    data = Path(path).read_bytes()
    if not data.startswith(SIGNATURE):
        raise PngError(f"{path}: not a PNG")
    at, header, palette = len(SIGNATURE), None, None
    compressed = bytearray()
    while at + 8 <= len(data):
        length = int.from_bytes(data[at:at + 4], "big")
        kind = data[at + 4:at + 8]
        body = data[at + 8:at + 8 + length]
        at += 12 + length
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            compressed += body
        elif kind == b"PLTE":
            palette = body
        elif kind == b"IEND":
            break
    if header is None:
        raise PngError(f"{path}: no IHDR chunk")
    width, height, depth, color, compression, filter_method, interlace = header
    if depth != 8:
        raise PngError(f"{path}: {depth}-bit PNGs aren't supported (8-bit only)")
    if compression or filter_method:
        raise PngError(f"{path}: unknown compression or filter method")
    if interlace:
        raise PngError(f"{path}: interlaced PNGs aren't supported")
    channels = CHANNELS.get(color)
    if channels is None:
        raise PngError(f"{path}: colour type {color} isn't supported")
    if color == 3 and palette is None:
        raise PngError(f"{path}: palette PNG without a PLTE chunk")
    try:
        raw = zlib.decompress(bytes(compressed))
    except zlib.error as error:
        raise PngError(f"{path}: broken image data: {error}")
    stride = width * channels
    if len(raw) < height * (stride + 1):
        raise PngError(f"{path}: image data is too short")
    rows, previous, at = [], bytearray(stride), 0
    for _ in range(height):
        method = raw[at]
        line = bytearray(raw[at + 1:at + 1 + stride])
        at += stride + 1
        if method == 1:
            for i in range(channels, stride):
                line[i] = (line[i] + line[i - channels]) & 0xFF
        elif method == 2:
            for i in range(stride):
                line[i] = (line[i] + previous[i]) & 0xFF
        elif method == 3:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                line[i] = (line[i] + ((left + previous[i]) >> 1)) & 0xFF
        elif method == 4:
            for i in range(stride):
                left = line[i - channels] if i >= channels else 0
                up = previous[i]
                corner = previous[i - channels] if i >= channels else 0
                estimate = left + up - corner
                da, db, dc = abs(estimate - left), abs(estimate - up), abs(estimate - corner)
                predictor = left if da <= db and da <= dc else up if db <= dc else corner
                line[i] = (line[i] + predictor) & 0xFF
        elif method != 0:
            raise PngError(f"{path}: unknown row filter {method}")
        rows.append(line)
        previous = line
    pixels = bytearray()
    for line in rows:
        if color == 0:
            for value in line:
                pixels += bytes((value, value, value))
        elif color == 2:
            pixels += line
        elif color == 3:
            for index in line:
                if (index + 1) * 3 > len(palette):
                    raise PngError(f"{path}: palette index out of range")
                pixels += palette[index * 3:index * 3 + 3]
        elif color == 4:  # grey+alpha, over black
            for i in range(width):
                value = line[i * 2] * line[i * 2 + 1] // 255
                pixels += bytes((value, value, value))
        else:  # RGBA, over black
            for i in range(width):
                r, g, b, a = line[i * 4:i * 4 + 4]
                pixels += bytes((r * a // 255, g * a // 255, b * a // 255))
    return Image(width, height, bytes(pixels))


def write_png(path, image):
    """Writes an Image as an 8-bit RGB PNG."""
    if len(image.pixels) != image.width * image.height * 3:
        raise ValueError("pixels must be width * height * 3 RGB bytes")

    def chunk(kind, body):
        return (len(body).to_bytes(4, "big") + kind + body
                + zlib.crc32(kind + body).to_bytes(4, "big"))

    raw = bytearray()
    for y in range(image.height):
        raw.append(0)
        raw += image.pixels[y * image.width * 3:(y + 1) * image.width * 3]
    header = struct.pack(">IIBBBBB", image.width, image.height, 8, 2, 0, 0, 0)
    Path(path).write_bytes(SIGNATURE + chunk(b"IHDR", header)
                           + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b""))


# ------------------------------------------------------------------ comparing

def downscale(image, size=(64, 36)):
    """`image` averaged into `size`: each target pixel is the mean of its box."""
    width, height = size
    if width <= 0 or height <= 0:
        raise ValueError("a size needs positive dimensions")
    pixels = []
    for ty in range(height):
        y0 = ty * image.height // height
        y1 = max(y0 + 1, (ty + 1) * image.height // height)
        for tx in range(width):
            x0 = tx * image.width // width
            x1 = max(x0 + 1, (tx + 1) * image.width // width)
            r = g = b = 0.0
            count = 0
            for y in range(y0, min(y1, image.height)):
                row = y * image.width
                for x in range(x0, min(x1, image.width)):
                    i = (row + x) * 3
                    r += image.pixels[i]
                    g += image.pixels[i + 1]
                    b += image.pixels[i + 2]
                    count += 1
            pixels.append((r / count, g / count, b / count))
    return Small(width, height, pixels)


def mean_difference(first, second):
    """Mean absolute channel difference of two downscaled pictures, 0..255."""
    if (first.width, first.height) != (second.width, second.height):
        raise ValueError("compare pictures of the same size")
    total = 0.0
    for a, b in zip(first.pixels, second.pixels):
        total += abs(a[0] - b[0]) + abs(a[1] - b[1]) + abs(a[2] - b[2])
    return total / (len(first.pixels) * 3)


def stats(small):
    """Mean and spread of a downscaled picture's luminance."""
    values = [0.2126 * r + 0.7152 * g + 0.0722 * b for r, g, b in small.pixels]
    mean = sum(values) / len(values)
    deviation = math.sqrt(sum((value - mean) ** 2 for value in values) / len(values))
    return {"mean": mean, "deviation": deviation}


def flags(small):
    """What a picture is: black, washed out, or flat (no detail)."""
    values = stats(small)
    found = []
    if values["mean"] < 8:
        found.append("black")
    if values["mean"] > 235 and values["deviation"] < 12:
        found.append("washed-out")
    if values["deviation"] < 3:
        found.append("flat")
    return found


def scene_names(spec_path):
    """The scene names of a scene file, read without the runner's help."""
    data = json.loads(Path(spec_path).read_text())
    return [scene["name"] for scene in data.get("scenes", [])
            if isinstance(scene, dict) and isinstance(scene.get("name"), str)]


def compare_dirs(horizon_dir, reference_dir, scenes=None, size=(64, 36), threshold=10.0):
    """Per-scene differences of two folders of `<scene>.png` pictures."""
    horizon_dir, reference_dir = Path(horizon_dir), Path(reference_dir)
    if scenes is not None:
        names = list(scenes)
    else:
        names = sorted({path.stem for path in horizon_dir.glob("*.png")}
                       | {path.stem for path in reference_dir.glob("*.png")})
    entries = []
    for name in names:
        horizon_png = horizon_dir / f"{name}.png"
        reference_png = reference_dir / f"{name}.png"
        entry = {"scene": name,
                 "horizon": str(horizon_png) if horizon_png.is_file() else None,
                 "reference": str(reference_png) if reference_png.is_file() else None,
                 "difference": None, "horizon_flags": [], "reference_flags": [],
                 "over_threshold": False, "missing": None}
        if entry["horizon"] is None:
            entry["missing"] = "horizon"
        if entry["reference"] is None:
            entry["missing"] = "reference" if entry["missing"] is None else "both"
        first = downscale(read_png(horizon_png), size) if entry["horizon"] else None
        second = downscale(read_png(reference_png), size) if entry["reference"] else None
        if first is not None:
            entry["horizon_flags"] = flags(first)
        if second is not None:
            entry["reference_flags"] = flags(second)
        if first is not None and second is not None:
            entry["difference"] = round(mean_difference(first, second), 2)
            entry["over_threshold"] = entry["difference"] > threshold
        entries.append(entry)
    ranked = sorted((entry for entry in entries if entry["difference"] is not None),
                    key=lambda entry: -entry["difference"])
    compared = [entry["difference"] for entry in ranked]
    return {"horizon": str(horizon_dir), "reference": str(reference_dir),
            "size": list(size), "threshold": threshold, "scenes": entries,
            "ranked": [entry["scene"] for entry in ranked],
            "mean_difference": round(sum(compared) / len(compared), 2) if compared else None}


def markdown(report):
    """The report as Markdown."""
    lines = ["# Shader scene comparison", "",
             f"- Horizon pictures: `{report['horizon']}`",
             f"- Reference pictures: `{report['reference']}`",
             f"- Downscale: {report['size'][0]}x{report['size'][1]}",
             f"- Threshold: {report['threshold']}", ""]
    if report["mean_difference"] is not None:
        lines += [f"Mean difference over {len(report['ranked'])} compared scenes: "
                  f"**{report['mean_difference']}** (0 is identical, 255 is black against white).", ""]
    lines += ["| Scene | Difference | Horizon | Reference |", "| --- | --- | --- | --- |"]
    entries = sorted(report["scenes"], key=lambda entry: (entry["difference"] is None,
                                                          -(entry["difference"] or 0)))
    unavailable = {None: "no picture", "horizon": "no horizon",
                   "reference": "no reference", "both": "no pictures"}
    for entry in entries:
        difference = (unavailable[entry["missing"]] if entry["difference"] is None else
                      f"{entry['difference']:.2f}" + (" (over)" if entry["over_threshold"] else ""))
        horizon = (", ".join(entry["horizon_flags"]) or "ok") if entry["horizon"] is not None \
            else "missing"
        reference = (", ".join(entry["reference_flags"]) or "ok") \
            if entry["reference"] is not None else "missing"
        lines.append(f"| {entry['scene']} | {difference} | {horizon} | {reference} |")
    missing = [entry["scene"] for entry in report["scenes"] if entry["missing"]]
    if missing:
        lines += ["", f"Missing a picture: {', '.join(missing)}."]
    return "\n".join(lines) + "\n"


def resize(image, width, height):
    """The nearest-neighbour resize of an Image."""
    pixels = bytearray()
    for y in range(height):
        source_y = min(image.height - 1, y * image.height // height)
        for x in range(width):
            source_x = min(image.width - 1, x * image.width // width)
            i = (source_y * image.width + source_x) * 3
            pixels += image.pixels[i:i + 3]
    return Image(width, height, bytes(pixels))


def side_by_side(first, second, gap=8, background=(0, 0, 0)):
    """Two pictures at the same height, `first` left, a `gap` of background between them."""
    height = max(first.height, second.height)
    left = resize(first, max(1, first.width * height // first.height), height)
    right = resize(second, max(1, second.width * height // second.height), height)
    width = left.width + gap + right.width
    pixels = bytearray(bytes(background) * width * height)
    for y in range(height):
        row = y * width * 3
        pixels[row:row + left.width * 3] = left.pixels[y * left.width * 3:(y + 1) * left.width * 3]
        start = row + (left.width + gap) * 3
        pixels[start:start + right.width * 3] = right.pixels[y * right.width * 3:(y + 1) * right.width * 3]
    return Image(width, height, bytes(pixels))


def main(argv=None):
    parser = argparse.ArgumentParser(description="Compare Horizon scene pictures with reference "
                                                 "pictures (README.md).")
    parser.add_argument("horizon", help="folder of <scene>.png pictures from `scenes.py run`")
    parser.add_argument("reference", nargs="?", default=str(HERE / "reference"),
                        help="folder of <scene>.png reference pictures (default: reference/ here)")
    parser.add_argument("--out", required=True, help="report folder")
    parser.add_argument("--spec", help="scene file: compare exactly its scenes")
    parser.add_argument("--threshold", type=float, default=10.0,
                        help="difference marked as over (default 10)")
    parser.add_argument("--size", default="64x36", help="downscale before comparing (default 64x36)")
    parser.add_argument("--sheets", action="store_true", help="also write a side-by-side picture per scene")
    args = parser.parse_args(argv)
    horizon, reference = Path(args.horizon), Path(args.reference)
    if not horizon.is_dir():
        raise SystemExit(f"{horizon} isn't a folder of Horizon pictures: run `scenes.py run` first")
    if not reference.is_dir():
        raise SystemExit(f"{reference} isn't a folder of reference pictures: drop <scene>.png files "
                         "in reference/ (reference/README.md) or name another folder")
    try:
        width, height = (int(value) for value in args.size.lower().split("x"))
    except ValueError:
        raise SystemExit(f"bad --size {args.size!r}: expected something like 64x36")
    names = scene_names(args.spec) if args.spec else None
    report = compare_dirs(horizon, reference, names, (width, height), args.threshold)
    if not report["scenes"]:
        raise SystemExit(f"nothing to compare: no .png files in {horizon} or {reference}")
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "report.json").write_text(json.dumps(report, indent=1))
    (out / "report.md").write_text(markdown(report))
    if args.sheets:
        sheets = out / "sheets"
        sheets.mkdir(exist_ok=True)
        for entry in report["scenes"]:
            if entry["horizon"] and entry["reference"]:
                write_png(sheets / f"{entry['scene']}.png",
                          side_by_side(read_png(entry["horizon"]), read_png(entry["reference"])))
    print(markdown(report))
    print(f"report: {out / 'report.md'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())