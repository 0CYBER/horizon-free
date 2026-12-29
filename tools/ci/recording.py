#!/usr/bin/env python3
"""The stored recordings that the Nightly's tuned builds use (docs/tuned-build.md, "In the Nightlies").

    python3 tools/ci/recording.py fetch linux FILE            # game-build.yml: FILE, when a usable one is stored
    python3 tools/ci/recording.py pack linux play.profdata    # after tools/tuned_build.py: the file to upload

The recordings are assets of the release `recordings` of horizon-rust/horizon-recordings, made by recordings.yml.
recordings.json names one for each system, with its SHA-256, so a new one reaches players only through a reviewed pull
request. Taking a system out of it makes its builds normal ones again.
"""
import argparse
import datetime
import hashlib
import http.client
import json
import lzma
import os
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
STORED = Path(__file__).with_name("recordings.json")
RELEASE = "https://github.com/horizon-rust/horizon-recordings/releases/download/recordings/"
# The systems that tools/tuned_build.py was measured on, by their names in game-build.yml.
SYSTEMS = ("linux", "windows")
# An older one still works, but after a week only half of what runs most still has its counts (docs/tuned-build.md).
OLD_DAYS = 7
# Far more than a recording needs. More could end the build for want of memory, which `fetch` can't catch.
MAX_PACKED = 256 << 20
MAX_RECORDING = 1 << 30


def rust_version() -> str:
    return (ROOT / "tools/ci/rust-version").read_text(encoding="utf-8").strip()


def download(url: str) -> bytes:
    for attempt in range(3):
        try:
            with urllib.request.urlopen(url, timeout=120) as answer:
                packed = answer.read(MAX_PACKED + 1)
                if len(packed) > MAX_PACKED:
                    raise ValueError(f"{url} is larger than {MAX_PACKED} bytes")
                if answer.length:  # only a read of everything raises this by itself
                    raise http.client.IncompleteRead(packed, answer.length)
            return packed
        except (OSError, http.client.HTTPException):
            if attempt == 2:
                raise
            time.sleep(5)


def unpack(packed: bytes) -> bytes:
    unpacking = lzma.LZMADecompressor(memlimit=256 << 20)
    recording = unpacking.decompress(packed, max_length=MAX_RECORDING + 1)
    # What `pack` writes is one stream: anything after it would be lost here.
    if len(recording) > MAX_RECORDING or not unpacking.eof or unpacking.unused_data:
        raise ValueError(f"the recording isn't one whole stream of at most {MAX_RECORDING} bytes")
    return recording


def fetch(system: str, out: Path, manifest: Path, rust: str, today: datetime.date) -> str | None:
    """Write the system's recording to `out`; or why the build has to be a normal one, and then there is no `out`."""
    try:
        out.unlink(missing_ok=True)
        return checked(system, out, json.loads(manifest.read_text(encoding="utf-8")), rust, today)
    except Exception as error:  # a recording only makes the game faster: nothing wrong with one may stop a Nightly
        out.unlink(missing_ok=True)
        return f"the stored recording can't be used: {error!r}"


def checked(system: str, out: Path, stored: dict, rust: str, today: datetime.date) -> str | None:
    entry = stored.get(system)
    if entry is None:
        return "no recording is stored"
    if entry["rust"] != rust:
        return f"the stored recording is from Rust {entry['rust']}, this build uses {rust}"
    days = (today - datetime.date.fromisoformat(entry["made"])).days
    if days < 0:
        return f"the stored recording is from {entry['made']}, which is yet to come"
    packed = download(RELEASE + entry["file"])
    if hashlib.sha256(packed).hexdigest() != entry["sha256"]:
        return f"{entry['file']} is not the file that recordings.json names"
    recording = unpack(packed)
    print(f"the recording of {entry['commit'][:10]}, {days} days old")
    if days > OLD_DAYS:
        print(f"::warning::the {system} recording is {days} days old: make a new one (docs/tuned-build.md)")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(recording)
    return None


def pack(system: str, recording: Path, commit: str, rust: str, today: datetime.date) -> tuple[Path, dict]:
    """The packed recording beside `recording`, and its entry in recordings.json."""
    packed = lzma.compress(recording.read_bytes())
    digest = hashlib.sha256(packed).hexdigest()
    # Named after its content: an old Nightly's commit still finds its own.
    file = recording.with_name(f"{system}-{digest[:16]}.profdata.xz")
    file.write_bytes(packed)
    return file, {"file": file.name, "sha256": digest, "commit": commit, "rust": rust, "made": today.isoformat()}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=("fetch", "pack"))
    parser.add_argument("system", choices=SYSTEMS)
    parser.add_argument("file", type=Path)
    args = parser.parse_args()
    today = datetime.datetime.now(datetime.timezone.utc).date()
    if args.what == "fetch":
        problem = fetch(args.system, args.file, STORED, rust_version(), today)
        if problem:
            print(f"::warning::a normal build, not a tuned one: {problem}")
        elif output := os.environ.get("GITHUB_OUTPUT"):
            # The workflow tunes on this word only, not because there is a file.
            with open(output, "a", encoding="utf-8") as file:
                file.write("usable=true\n")
        return 0
    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, check=True, capture_output=True, text=True).stdout.strip()
    stored = json.loads(STORED.read_text(encoding="utf-8"))
    file, stored[args.system] = pack(args.system, args.file, commit, rust_version(), today)
    STORED.write_text(json.dumps(stored, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n")
    print(f"upload {file} to the release `recordings` of horizon-recordings, and open a pull request with {STORED.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
