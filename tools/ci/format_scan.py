#!/usr/bin/env python3
"""The repository's formatting scan, used by `tools/pr_ready.py` and CI.

    python3 tools/ci/format_scan.py          # show every unformatted file
    python3 tools/ci/format_scan.py --fix    # format them

Checks every `.rs` file of the workspace's packages and their local dependencies by path, in batches side by side. `cargo fmt --all` follows `mod`
lines instead, one file after another on one core, and so misses the gameplay modules the build derives (`.game-area`),
the API and vocabulary files a build script includes, and the generator's and wire loopback's fixtures. Every batch
runs, so one run shows every unformatted file; the exit status is 1 if there is any. The launcher is a separate
workspace with its own check, and vendored packages (`third_party/`) keep their own formatting.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# Files outside those packages that are held to the same formatting: fixtures, and what a `#[path]` includes.
DISCOVERED = ("packaging/**/*.rs",
              "docs/modding/examples/*/src/**/*.rs",
              "crates/horizon-mod-wasm/tests/fixture/**/*.rs",
              "crates/horizon-mod-wasm/tests/mixed-output-fixture/**/*.rs",
              "crates/horizon-mod-api-gen/dispatch-tests/src/fixtures/*.rs",
              "crates/horizon-mod-api-gen/dispatch-tests/src/fixtures/*/*.rs",
              "crates/horizon-mod-wasm/wire-loopback/tests/wire_loopback/*.rs")
# By path, so each file once: no child modules followed. The option is unstable, as is the variable that allows it.
RUSTFMT = ["rustfmt", "--config", "skip_children=true"]
EDITION = "2024"
# Small batches keep every core busy until the end.
BATCH = 50
# Below CreateProcessW's 32,767-unit limit, with room for rustfmt wrappers.
COMMAND_BUDGET = 30_000


def command_units(command: list[str]) -> int:
    return len(subprocess.list2cmdline(command).encode("utf-16-le", errors="surrogatepass")) // 2 + 1


def packages(root: Path) -> tuple[dict[Path, str], dict[Path, str]]:
    """The folder and edition of each workspace package and of the local packages they depend on, as
    `cargo fmt --all` finds them, and of each target's root file, which can lie outside its package."""
    found, targets = {}, {}
    todo = [root.resolve() / "Cargo.toml"]
    while todo:
        manifest = todo.pop()
        if manifest.parent in found:
            continue
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path", str(manifest)],
            cwd=root, encoding="utf-8"))
        for package in metadata["packages"]:
            found[Path(package["manifest_path"]).parent.resolve()] = package["edition"]
            targets.update({Path(target["src_path"]).resolve(): target["edition"] for target in package["targets"]})
            todo += [Path(dependency["path"]).resolve() / "Cargo.toml" for dependency in package["dependencies"]
                     if dependency.get("path")]
    return found, targets


def package_files(root: Path) -> dict[str, str]:
    """Each of those packages' Rust files that Git tracks or would add, and its edition."""
    editions, targets = packages(root)
    listed = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
                                      "*.rs", "Cargo.toml", "*/Cargo.toml"], cwd=root)
    paths = [root.resolve() / os.fsdecode(path) for path in set(listed.split(b"\0")) if path]
    folders = editions.keys() | {path.parent for path in paths if path.name == "Cargo.toml"}
    files = {}
    for path in paths:
        if path.suffix == ".rs" and path.is_file():
            # The nearest manifest's package: one nested in a package's folder is not part of it.
            edition = targets.get(path) or editions.get(
                next((folder for folder in path.parents if folder in folders), None))
            if edition:
                files[path.relative_to(root.resolve()).as_posix()] = edition
    return files


def commands(root: Path, files: dict[str, str], *, fix: bool = False) -> list[list[str]]:
    """The rustfmt commands that cover `files` (path -> edition): at most BATCH files and COMMAND_BUDGET units each."""
    discovered = {path.as_posix(): EDITION for pattern in DISCOVERED
                  for path in (found.relative_to(root) for found in root.glob(pattern))
                  if "target" not in path.parts}  # what building a fixture workspace leaves there
    files = discovered | files
    batches = []
    for edition in sorted(set(files.values())):
        start = [*RUSTFMT, "--edition", edition, *([] if fix else ["--check"])]
        batches.append([*start])
        for path in sorted(path for path in files if files[path] == edition):
            held = len(batches[-1]) - len(start)
            if held >= BATCH or held and command_units([*batches[-1], path]) > COMMAND_BUDGET:
                batches.append([*start])
            batches[-1].append(path)
    return batches


def main(arguments=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--fix", action="store_true", help="format the files instead of checking them")
    args = parser.parse_args(arguments)

    def run(command):
        return subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    failed = 0
    with ThreadPoolExecutor(max_workers=os.cpu_count()) as pool:
        for result in pool.map(run, commands(ROOT, package_files(ROOT), fix=args.fix)):
            sys.stdout.buffer.write(result.stdout)
            failed += result.returncode != 0
    sys.stdout.flush()
    if failed:
        print("format_scan: some files are not formatted or could not be read; the details are above. "
              "`python3 tools/ci/format_scan.py --fix` formats them.", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
