"""Reclaim superseded Cargo products on verify-test's private build disk after a good build.

Only consider regular files with Cargo's disambiguator, directly in deps or in
a unit output directory. Never use a path from the message stream as a deletion
target. Leave fingerprints, build scripts, arbitrary OUT_DIR contents and every
hash reported in this build alone. Cargo regenerates missing outputs on demand.
"""
import argparse
import json
from pathlib import Path
import re
import shutil

PRODUCT = re.compile(r"[\w-]+-([0-9a-f]{16})(?:\.(?:rlib|rmeta|so|a))?")
UNIT = re.compile(r"[0-9a-f]{16}")


def active_hashes(messages):
    active = set()
    finished = False
    for line in messages:
        if not line.startswith("{"):
            continue
        record = json.loads(line)
        if finished:
            raise ValueError("unexpected record after build-finished")
        if record["reason"] == "build-finished":
            if record["success"] is not True:
                raise ValueError("failed build")
            finished = True
        elif record["reason"] == "compiler-artifact":
            for name in [*record["filenames"], record.get("executable")]:
                if name and (match := PRODUCT.fullmatch(Path(name).name)):
                    active.add(match[1])
    if not finished or not active:
        raise ValueError("incomplete Cargo output")
    return active


def directory(path):
    return not path.is_symlink() and path.is_dir()


def outputs(debug):
    if not directory(debug):
        return
    if directory(debug / "deps"):
        yield debug / "deps", None
    build = debug / "build"
    if directory(build):
        for package in build.iterdir():
            if directory(package):
                for unit in package.iterdir():
                    if UNIT.fullmatch(unit.name) and directory(unit) and directory(unit / "out"):
                        yield unit / "out", unit.name


def prune(target, messages):
    active = active_hashes(messages)
    removed = 0
    for folder, unit in outputs(target / "debug"):
        for path in folder.iterdir():
            match = PRODUCT.fullmatch(path.name)
            if not match or match[1] in active or (unit and unit != match[1]):
                continue
            if not path.is_symlink() and path.is_file():
                path.unlink()
                removed += 1
    return removed


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", type=Path)
    parser.add_argument("messages", type=Path)
    args = parser.parse_args()
    if args.target.is_mount() and shutil.disk_usage(args.target).used > 40 * 1024**3:
        with args.messages.open(encoding="utf-8") as stream:
            print(f"Removed {prune(args.target, stream)} obsolete Cargo products")
