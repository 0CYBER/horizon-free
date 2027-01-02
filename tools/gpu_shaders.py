#!/usr/bin/env python3
"""Compile the compute shaders of the GPU chunk loader into the .spv files the game carries.

    gpu_shaders.py              compile what changed (needs glslc and spirv-tools, of the versions in TOOLS)
    gpu_shaders.py --check      only say whether every .spv is listed with the sources beside it (needs neither)
    gpu_shaders.py --rebuild    compile every shader again, and say whether that gives the .spv files (needs both)

tools/ci/fetch_glslc.py gets those versions.

A .spv holds no game data: the game fills that in (`horizon_gpu_compute::spirv`). It says exactly what the CPU
computes: every float operation has NoContraction, and f32 rounds to even and keeps signed zeros, infinities and NaN."""
import argparse
import hashlib
import re
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FOLDERS = [ROOT / "crates/horizon-gpu-terrain/shaders"]
SOURCES = "spv/sources.txt"  # each shader's name, and the hashes of what it was made of and of its .spv

RULES = b"1"  # Raise it when `exact` or the flags of `compile_one` change: every .spv is out of date then.

# What the .spv files are compiled and checked with. Another version writes other bytes: after a change here, raise
# RULES and the packages in tools/ci/fetch_glslc.py too.
TOOLS = {"glslc": "2026.5", "spirv-val": "2026.5"}

# SPIR-V's numbers.
NAME, ENTRY_POINT, EXECUTION_MODE, CAPABILITY, FUNCTION, DECORATE = 5, 15, 16, 17, 54, 71
DEBUG = {3, 4, 6, 7, 8, 317}  # OpSource, OpSourceExtension, OpMemberName, OpString, OpLine, OpNoLine
SPEC_CONSTANTS = range(48, 51)
TYPES = range(19, 40)
# FNegate FAdd FSub FMul FDiv FRem FMod VectorTimesScalar ... Dot
ARITHMETIC = {127, 129, 131, 133, 136, 140, 141, *range(142, 149)}
NO_CONTRACTION = 42
MODES = {4461: 4466, 4462: 4467}  # SignedZeroInfNanPreserve, RoundingModeRTE: mode and its capability


def instruction(code, *operands):
    return struct.pack(f"<{len(operands) + 1}I", (len(operands) + 1) << 16 | code, *operands)


def exact(data):
    """The module with NoContraction and the float modes, without the names nobody looks up."""
    words = struct.unpack(f"<{len(data) // 4}I", data)
    body, at = [], 5
    while at < len(words):
        size = words[at] >> 16
        body.append((words[at] & 0xFFFF, words[at + 1:at + size], data[at * 4:(at + size) * 4]))
        at += size
    entry = next(operands[1] for code, operands, _ in body if code == ENTRY_POINT)
    named = {operands[1] for code, operands, _ in body if code == FUNCTION or code in SPEC_CONSTANTS}
    out, capabilities, modes, decorated = [], False, False, False
    entered = False
    for code, operands, raw in body:
        if code in DEBUG or code == NAME and operands[0] not in named:
            continue
        if code != CAPABILITY and not capabilities:
            capabilities = True
            out += [instruction(CAPABILITY, capability) for capability in MODES.values()]
        if entered and code not in (ENTRY_POINT, EXECUTION_MODE) and not modes:
            modes = True
            out += [instruction(EXECUTION_MODE, entry, mode, 32) for mode in MODES]
        entered |= code == ENTRY_POINT
        if code in TYPES and not decorated:
            decorated = True
            out += [instruction(DECORATE, o[1], NO_CONTRACTION) for c, o, _ in body if c in ARITHMETIC]
        out.append(raw)
    return data[:20] + b"".join(out)


def sources(path, seen=None):
    """The shader and every file it includes, in order."""
    seen = {} if seen is None else seen
    if path not in seen:
        seen[path] = path.read_bytes()
        for name in re.findall(rb'^[ \t]*#[ \t]*include[ \t]+"(.+?)"', seen[path], re.M):
            sources(path.parent / name.decode(), seen)
    return seen


def digest(path):
    found = sources(path)
    return hashlib.sha1(RULES + b"\0" + b"\0".join(p.name.encode() + b"\0" + found[p].replace(b"\r\n", b"\n") for p in sorted(found))).hexdigest()


def compiled(path):
    """The hash of the shader's .spv, or None without one."""
    target = path.parent / "spv" / f"{path.stem}.spv"
    return hashlib.sha1(target.read_bytes()).hexdigest() if target.exists() else None


def check_tools():
    for tool, version in TOOLS.items():
        try:
            said = subprocess.run([tool, "--version"], capture_output=True, text=True, check=True).stdout.split("\n")[0]
        except OSError:
            said = "nothing"
        # Each build words it its own way: "2026.5", "shaderc v2026.5-rc1 ...", "SPIRV-Tools v2026.5 ...".
        if not re.search(rf"(?<![\d.]){re.escape(version)}(?![\d.])", said):
            sys.exit(f"{tool} has to be {version}, not {said}: see tools/ci/fetch_glslc.py")


def compile_one(path, target=None):
    target = target or path.parent / "spv" / f"{path.stem}.spv"
    # Keep the last validated shader until both compilation and validation succeed.
    with tempfile.TemporaryDirectory(dir=target.parent) as directory:
        raw = Path(directory) / target.name
        # No -O: it may reorder arithmetic and drop functions the game calls.
        subprocess.run(["glslc", "--target-env=vulkan1.3", "-fshader-stage=compute", str(path), "-o", str(raw)], check=True)
        raw.write_bytes(exact(raw.read_bytes()))
        subprocess.run(["spirv-val", "--target-env", "vulkan1.3", "--scalar-block-layout", str(raw)], check=True)
        raw.replace(target)


def rebuild():
    """The shaders whose .spv is not what their sources give."""
    def differs(path):
        with tempfile.TemporaryDirectory() as directory:
            made = Path(directory) / f"{path.stem}.spv"
            compile_one(path, made)
            return made.read_bytes() != (path.parent / "spv" / made.name).read_bytes()
    shaders = [path for folder in FOLDERS for path in sorted(folder.glob("*.comp"))]
    with ThreadPoolExecutor() as pool:
        return len(shaders), [path for path, wrong in zip(shaders, pool.map(differs, shaders)) if wrong]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    what = parser.add_mutually_exclusive_group()
    what.add_argument("--check", action="store_true")
    what.add_argument("--rebuild", action="store_true")
    args = parser.parse_args()
    if not args.check:
        check_tools()
    if args.rebuild:
        count, wrong = rebuild()
        if wrong:
            sys.exit("The .spv files of these shaders are not what their sources give; delete them and run tools/gpu_shaders.py: "
                     + ", ".join(str(path.relative_to(ROOT)) for path in wrong))
        print(f"{count} shaders give their .spv files.")
        return
    stale = []
    for folder in FOLDERS:
        (folder / "spv").mkdir(exist_ok=True)
        listed = folder / SOURCES
        known = dict(line.split(maxsplit=1) for line in listed.read_text().splitlines()) if listed.exists() else {}
        now = {path.stem: digest(path) for path in sorted(folder.glob("*.comp"))}
        changed = [name for name in now if known.get(name) != f"{now[name]} {compiled(folder / f'{name}.comp')}"]
        old = [p for p in (folder / "spv").glob("*.spv") if p.stem not in now]
        stale += [str((folder / f"{name}.comp").relative_to(ROOT)) for name in changed] + [str(p.relative_to(ROOT)) for p in old]
        if not args.check:
            with ThreadPoolExecutor() as pool:
                list(pool.map(compile_one, [folder / f"{name}.comp" for name in changed]))
            for path in old:
                path.unlink()
            listed.write_text("".join(f"{name} {now[name]} {compiled(folder / f'{name}.comp')}\n" for name in now))
    if args.check and stale:
        sys.exit("These shaders' .spv files are out of date; run tools/gpu_shaders.py: " + ", ".join(stale))
    print(f"{len(stale)} compiled" if not args.check else "Every .spv is up to date.")


if __name__ == "__main__":
    main()
