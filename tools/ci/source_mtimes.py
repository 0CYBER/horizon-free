#!/usr/bin/env python3
"""Reuse Cargo's cached workspace artifacts without hiding changed checkout inputs.

Run after restoring target and before Cargo. Preserve an input's old mtime only
when its Git object (including its mode) is identical. Tree objects cover directory
inputs to build scripts, including additions and deletions. Commit dates alone are
not safe: a newly merged change can have an older author or committer date.

Every job that builds in a shared persistent target must run this first, or its
artifacts outlive a snapshot that no longer describes them. The snapshot's name
carries a version: renaming it discards every runner's old snapshot once, so
targets left with another tree's artifacts are judged afresh.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import time


def load(snapshot):
    """The last snapshot, or none: a partly restored or damaged one (a cache entry cut short) restores nothing, so
    every input is dated now and Cargo rebuilds what it must, but the job goes on."""
    try:
        previous = json.loads(snapshot.read_text())
    except FileNotFoundError:
        return {}
    except (OSError, ValueError):
        previous = None
    if isinstance(previous, dict) and all(isinstance(old, list) and len(old) == 2 and isinstance(old[0], str)
                                          and isinstance(old[1], int) for old in previous.values()):
        return previous
    print(f"::warning::{snapshot.name} is damaged: ignored, every source file is dated now")
    return {}


def restore_and_snapshot(root, snapshot):
    # The object IDs describe the checkout only while its tracked inputs are clean.
    subprocess.run(["git", "diff", "--exit-code", "HEAD", "--"], cwd=root,
                   check=True, stdout=subprocess.DEVNULL)
    entries = subprocess.check_output(
        ["git", "ls-tree", "-r", "-t", "-z", "HEAD"], cwd=root,
    )
    previous = load(snapshot)
    root = str(root)
    current = {}
    restored = 0
    for entry in entries.split(b"\0"):
        if not entry:
            continue
        # Parse mode/kind/oid on bytes (ASCII); only names need decoding.
        metadata, name = entry.split(b"\t", 1)
        mode, kind, oid = metadata.split()
        # Do not follow symlinks or enter submodules. Cargo's source files and
        # directory watches live in the checkout, not wherever a link points.
        if kind == b"commit" or mode == b"120000":
            continue
        name = name.decode("utf-8")
        identity = f"{mode.decode()} {oid.decode()}"
        path = os.path.join(root, name)
        stat = os.stat(path)
        old = previous.get(name)
        if old is not None and old[0] == identity:
            mtime = old[1]
            restored += 1
        else:
            # The cache may have been saved after this job's checkout started.
            # Changed inputs must be newer than its artifacts, not merely new
            # relative to this checkout's start time.
            mtime = time.time_ns()
        if stat.st_mtime_ns != mtime:
            os.utime(path, ns=(stat.st_atime_ns, mtime))
        # Record the mtime just set (or already present) instead of re-statting:
        # the snapshot only feeds the next run's utime, which requests it again.
        current[name] = [identity, mtime]
    snapshot.parent.mkdir(parents=True, exist_ok=True)
    snapshot.write_text(json.dumps(current, sort_keys=True) + "\n")
    print(f"Restored mtimes for {restored} unchanged Git files and trees out of {len(current)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path, help="snapshot inside the restored target directory")
    args = parser.parse_args()
    restore_and_snapshot(Path.cwd(), args.snapshot)
