#!/usr/bin/env python3
"""Compile published native mods against this checkout's mod API, and name each one the change broke.

    published_mods.py [--base REVISION] [--work DIR] [--download-only]

The mods are those of `published-mods.toml`. Their sources go into one Cargo workspace whose `horizon-*` dependencies are
this checkout's crates, and `cargo check` compiles them all. Those that don't compile are compiled again with REVISION's
crates (default HEAD^1): one that compiles there was broken by the change, and fails the run, with the errors that say at
which call. One that doesn't was broken before, and is only named.
"""
import argparse
import concurrent.futures
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
import urllib.request
import zipfile
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parents[2]
# A path dependency on a game crate, however the mod spells the way to its SDK.
SDK_PATH = re.compile(r"""(["'])[^"'\n]*?crates/(horizon-[a-z0-9-]+)/?\1""")
# Errors shown of each mod: the first ones name the calls, the rest often follow from them.
SHOWN = 12
# What a package may weigh, as downloaded and again unpacked, and how many files it may hold: the game's own limits for a
# native mod. The largest on the list has 2 MiB, 4 MiB unpacked and 2,700 files.
MAX_BYTES = 64 << 20
MAX_FILES = 65_536


def download(mod: dict, packages: Path, *, limit: int) -> Path | None:
    """The mod's package, from `packages` or its URL, or None when it can't be had or is over `limit` bytes. A file of
    another hash is refused."""
    path = packages / f"{mod['sha256']}.hmod"
    if path.exists() and path.stat().st_size <= limit and hashlib.sha256(path.read_bytes()).hexdigest() == mod["sha256"]:
        return path
    for _ in range(3):
        try:
            with urllib.request.urlopen(mod["url"], timeout=60) as answer:
                data = answer.read(limit + 1)
                if len(data) > limit:
                    print(f"{mod['id']}: {mod['url']} is over {limit} bytes", file=sys.stderr)
                    return None
        except OSError:
            continue
        if hashlib.sha256(data).hexdigest() != mod["sha256"]:
            raise SystemExit(f"{mod['id']}: {mod['url']} is not the file published-mods.toml pins")
        path.write_bytes(data)
        return path
    return None


def unpack(package: Path, into: Path) -> None:
    """The package's files; its art and sounds stay out, as no source includes them but by name (`include_bytes!`)."""
    with zipfile.ZipFile(package) as archive:
        # The sizes the package declares: zipfile extracts no more of an entry than that.
        entries = archive.infolist()
        if len(entries) > MAX_FILES or sum(entry.file_size for entry in entries) > MAX_BYTES:
            raise SystemExit(f"{package.name}: over {MAX_FILES} files or {MAX_BYTES >> 20} MiB unpacked")
        for name in archive.namelist():
            path = PurePosixPath(name)
            if path.is_absolute() or ".." in path.parts or "\\" in name:
                raise SystemExit(f"{package.name}: unsafe path {name!r}")
            # A mod can't bring settings for Cargo or rustup.
            if path.parts[0].startswith(".") or path.name in ("Cargo.lock", "rust-toolchain", "rust-toolchain.toml"):
                continue
            archive.extract(name, into)


def package_name(manifest: Path) -> str:
    return tomllib.loads(manifest.read_text(encoding="utf-8-sig"))["package"]["name"]


def toml_value(value: object) -> str:
    """A value `tomllib` read, as TOML; a table becomes an inline one, which Cargo reads the same."""
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{toml_value(key)} = {toml_value(item)}" for key, item in value.items()) + " }"
    if isinstance(value, list):
        return "[" + ", ".join(map(toml_value, value)) + "]"
    if isinstance(value, str):
        # JSON's escapes are TOML's too, but TOML wants DEL escaped as well.
        return json.dumps(value, ensure_ascii=False).replace("\x7f", "\\u007f")
    if isinstance(value, bool):
        return str(value).lower()
    return str(value)


def prepare(manifest: Path, crates: Path, needs: list[str]) -> None:
    """Point the mod's Cargo.toml at `crates`, and at the mods it needs, as the launcher does, and take it out of a
    workspace of its own. It is edited as data: a mod may spell its tables in any way TOML has."""
    text = SDK_PATH.sub(lambda found: json.dumps(f"{crates}/{found[2]}"), manifest.read_text(encoding="utf-8-sig"))
    cargo = tomllib.loads(text)
    cargo.pop("workspace", None)
    for mod in needs:
        name = package_name(manifest.parent.parent / mod / "Cargo.toml")
        cargo.setdefault("dependencies", {})[mod] = {"path": f"../{mod}", "package": name}
    manifest.write_text("".join(f"{toml_value(key)} = {toml_value(value)}\n" for key, value in cargo.items()),
                        encoding="utf-8")


def lay_out(sources: Path, workspace: Path, tree: Path, mods: list[str]) -> dict[str, str]:
    """A workspace of `mods` and the mods they need on `tree`'s crates: each Cargo package's name and its mod."""
    shutil.rmtree(workspace, ignore_errors=True)
    workspace.mkdir(parents=True)
    needs, waiting = {}, list(mods)
    while waiting:
        mod = waiting.pop()
        if mod in needs:
            continue
        manifest = tomllib.loads((sources / mod / "horizon-mod.toml").read_text(encoding="utf-8-sig"))
        needs[mod] = [name for name in manifest.get("dependencies", {}) if (sources / name).is_dir()]
        waiting += needs[mod]
        shutil.copytree(sources / mod, workspace / mod, symlinks=True)
    for mod, wanted in needs.items():
        prepare(workspace / mod / "Cargo.toml", tree / "crates", wanted)
    (workspace / "Cargo.toml").write_text(
        f"[workspace]\nresolver = \"3\"\nmembers = {json.dumps(sorted(needs))}\n")
    # The game's versions of the crates they share.
    shutil.copy(tree / "Cargo.lock", workspace / "Cargo.lock")
    return {package_name(workspace / mod / "Cargo.toml"): mod for mod in needs}


def broken(output: str, names: dict[str, str]) -> dict[str, list[str]]:
    """Each mod's Cargo errors, including the location and source line when available."""
    found: dict[str, list[str]] = {}
    for line in output.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("reason") != "compiler-message":
            continue
        diagnostic = message["message"]
        if diagnostic["level"] != "error":
            continue
        mod = names.get(message["target"]["name"]) or next(
            (mod for name, mod in names.items() if f"/{mod}#" in message["package_id"]), None)
        if mod is None:
            continue
        error = diagnostic["message"]
        span = next((span for span in diagnostic["spans"] if span["is_primary"]), None)
        if span is not None:
            source = span["text"][0]["text"].strip() if span["text"] else ""
            error = f"{span['file_name']}:{span['line_start']}: {error}\n        {source}"
        found.setdefault(mod, []).append(error)
    return found


def check(workspace: Path, target: Path) -> tuple[int, str, str]:
    # The game's sources use what a stable compiler refuses without this, as the launcher's builds do.
    env = {**os.environ, "CARGO_TARGET_DIR": str(target), "RUSTC_BOOTSTRAP": "1", "CARGO_TERM_COLOR": "never"}
    # A lint is no break: only errors count.
    env["RUSTFLAGS"] = f"{env.get('RUSTFLAGS', '')} --cap-lints=warn".strip()
    done = subprocess.run(["cargo", "check", "--workspace", "--lib", "--keep-going", "--message-format=json"],
                          cwd=workspace, env=env, capture_output=True, text=True)
    return done.returncode, done.stdout, done.stderr


def failing(sources: Path, workspace: Path, tree: Path, mods: list[str], target: Path) -> dict[str, list[str]]:
    """The mods that don't compile on `tree`, with their errors. Ends the run when Cargo failed for another reason."""
    names = lay_out(sources, workspace, tree, mods)
    code, output, said = check(workspace, target)
    found = broken(output, names)
    if code and not found:
        raise SystemExit(f"Cargo could not check the mods:\n{said[-4000:]}")
    return found


def report(broke: dict[str, list[str]], before: list[str], total: int) -> str:
    lines = []
    for mod, errors in sorted(broke.items()):
        lines.append(f"{mod} compiled before this change and doesn't now:")
        lines += [f"    {error}" for error in errors[:SHOWN]]
        if len(errors) > SHOWN:
            lines.append(f"    … and {len(errors) - SHOWN} more")
    if before:
        lines.append(f"Broken before this change already: {', '.join(sorted(before))}")
    lines.append(f"{total} published native mods checked, {len(broke)} broken by this change.")
    if broke:
        lines.append("What a published SDK has keeps its shape: give what is new a name of its own "
                     "(docs/design/mod-api/direction.md).")
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default="HEAD^1")
    parser.add_argument("--work", type=Path, default=ROOT / "target" / "published-mods")
    parser.add_argument("--download-only", action="store_true", help="fill the package folder and compile nothing")
    args = parser.parse_args()
    listed = tomllib.loads((ROOT / "tools/ci/published-mods.toml").read_text())["mod"]
    work = args.work.resolve()
    packages, sources, target = work / "packages", work / "sources", work / "target"
    packages.mkdir(parents=True, exist_ok=True)
    shutil.rmtree(sources, ignore_errors=True)
    with concurrent.futures.ThreadPoolExecutor(16) as pool:
        found = dict(zip([mod["id"] for mod in listed], pool.map(
            lambda mod: download(mod, packages, limit=MAX_BYTES), listed)))
    missing = sorted(mod for mod, package in found.items() if package is None)
    if len(missing) * 2 > len(found):
        raise SystemExit(f"Most mods could not be downloaded: {', '.join(missing)}")
    if args.download_only:
        # Only what the list pins stays, so the cache holds nothing else.
        for path in packages.iterdir():
            if path.stem not in {mod["sha256"] for mod in listed}:
                path.unlink()
        return 0
    for mod, package in found.items():
        if package:
            unpack(package, sources / mod)
    mods = [mod for mod, package in found.items() if package]
    broke = failing(sources, work / "head", ROOT, mods, target)
    before: list[str] = []
    if broke:
        base = work / "base-tree"
        shutil.rmtree(base, ignore_errors=True)
        subprocess.run(["git", "archive", "--format=tar", f"--output={work / 'base.tar'}", args.base], cwd=ROOT,
                       check=True)
        shutil.unpack_archive(work / "base.tar", base, filter="fully_trusted")
        before = [mod for mod in failing(sources, work / "base", base, list(broke), target) if mod in broke]
    text = report({mod: errors for mod, errors in broke.items() if mod not in before}, before, len(mods))
    if missing:
        text += f"Not checked, as they could not be downloaded: {', '.join(missing)}\n"
    print(text, end="")
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a") as out:
            out.write(f"### Published native mods\n\n```text\n{text}```\n")
    return 1 if len(broke) > len(before) else 0


if __name__ == "__main__":
    sys.exit(main())
