#!/usr/bin/env python3
"""Reuse Cargo's cached workspace artifacts without hiding changed checkout inputs.

Run after restoring target and before Cargo. Preserve an input's old mtime only
when its Git object (including its mode) and checkout conversion settings match.
Tree objects cover directory inputs to build scripts, including additions and deletions.
Commit dates alone are not safe: a newly merged change can have an older author or
committer date. The cache tracks the selected custom filter name, not changes to that
filter's command or output under the same name.

Every job that builds in a shared persistent target must run this first, or its
artifacts outlive a snapshot that no longer describes them. The snapshot's name
carries a version: renaming it discards every runner's old snapshot once, so
targets left with another tree's artifacts are judged afresh.
"""

import argparse
import errno
import json
import os
from pathlib import Path
import subprocess
import tempfile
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
                                          and type(old[1]) is int for old in previous.values()):
        return previous
    print(f"::warning::{snapshot.name} is damaged: ignored, every source file is dated now")
    return {}


def worktree_tree(root):
    """The Git tree of the files as they are now, uncommitted and untracked ones included (ignored ones are not),
    written through a new index, so the checkout's own stays as it was."""
    with tempfile.TemporaryDirectory() as scratch:
        env = {**os.environ, "GIT_INDEX_FILE": os.path.join(scratch, "index")}
        # From HEAD with no file dates, so `add` reads every file: a copy of the checkout's index would carry its
        # assume-unchanged and skip-worktree flags, and an edit under one would get main's date.
        for command in (["read-tree", "HEAD"], ["add", "--all"]):
            subprocess.run(["git", *command], cwd=root, env=env, check=True)
        return subprocess.check_output(["git", "write-tree"], cwd=root, env=env, text=True).strip()


def config_value(root, key, *options):
    result = subprocess.run(["git", "config", *options, "--get", key], cwd=root, capture_output=True)
    if result.returncode == 1:  # unset
        return None
    result.check_returncode()
    return result.stdout.strip().decode("utf-8").lower()


def checkout_conversion(root):
    """The effective line-ending settings, including the host's default for native line endings."""
    autocrlf = config_value(root, "core.autocrlf", "--type=bool-or-str") or "false"
    eol = config_value(root, "core.eol") or "native"
    if eol == "native":
        eol = "crlf" if os.linesep == "\r\n" else "lf"
    return json.dumps([autocrlf, eol])


def checkout_attributes(root, paths):
    """Read the effective conversion attributes in one Git call without reading the files themselves."""
    if not paths:
        return {}
    conversion_attributes = (b"text", b"eol", b"crlf", b"working-tree-encoding", b"ident", b"filter")
    # --all omits unspecified attributes, so a literal value "unspecified" remains distinguishable.
    fields = subprocess.check_output(
        ["git", "check-attr", "--all", "-z", "--stdin"],
        cwd=root, input=b"\0".join(paths) + b"\0",
    ).split(b"\0")[:-1]
    attrs = {}
    for path, attribute, value in zip(fields[::3], fields[1::3], fields[2::3]):
        if attribute in conversion_attributes:
            attrs.setdefault(path, {})[attribute] = value.decode("utf-8", "surrogateescape")
    return {
        path: [(attribute.decode("ascii"), values[attribute]) for attribute in conversion_attributes if attribute in values]
        for path, values in attrs.items()
    }


def agreed(snapshots):
    """The entries every snapshot holds with the same identity, each at its newest date: a folder may hold builds
    from other content (another feature selection's), made before the date it recorded, which an older date would
    pass off as current. A newer one only rebuilds. A file they disagree on is left out, so it is dated now."""
    previous, *others = [load(snapshot) for snapshot in snapshots]
    for other in others:
        previous = {name: [old[0], max(old[1], other[name][1])] for name, old in previous.items()
                    if name in other and other[name][0] == old[0]}
    return previous


def restore_and_snapshot(root, snapshot, worktree=False, also=()):
    if worktree:
        tree = worktree_tree(root)
    else:
        # The object IDs describe the checkout only while its tracked inputs are clean.
        subprocess.run(["git", "diff", "--exit-code", "HEAD", "--"], cwd=root,
                       check=True, stdout=subprocess.DEVNULL)
        tree = "HEAD"
    entries = subprocess.check_output(
        ["git", "ls-tree", "-r", "-t", "-z", tree], cwd=root,
    )
    entries = [entry.split(b"\t", 1) for entry in entries.split(b"\0") if entry]
    conversion = checkout_conversion(root)
    attributes = checkout_attributes(root, [name for metadata, name in entries if metadata.startswith(b"100")])
    previous = agreed([snapshot, *also])
    root = str(root)
    current = {}
    restored = 0
    for metadata, name in entries:
        # Parse mode/kind/oid on bytes (ASCII); only names need decoding.
        mode, kind, oid = metadata.split()
        # Do not follow symlinks or enter submodules. Cargo's source files and
        # directory watches live in the checkout, not wherever a link points.
        if kind == b"commit" or mode == b"120000":
            continue
        # Legacy file identities lack the conversion context and cannot match.
        identity = f"{mode.decode()} {oid.decode()} {conversion}"
        if attrs := attributes.get(name):
            identity += " " + json.dumps(attrs)
        name = name.decode("utf-8")
        path = os.path.join(root, name)
        stat = os.stat(path)
        old = previous.get(name)
        mtime = old[1] if old is not None and old[0] == identity else None
        if mtime is not None:
            try:
                if stat.st_mtime_ns != mtime:
                    os.utime(path, ns=(stat.st_atime_ns, mtime))
            except (OverflowError, OSError) as error:
                if isinstance(error, OSError) and error.errno not in (errno.EINVAL, errno.EOVERFLOW):
                    raise
                print(f"::warning::{snapshot.name}: unusable cached mtime for {name!r}; refreshing it")
                mtime = None
            else:
                restored += 1
        if mtime is None:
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
    parser.add_argument("--worktree", action="store_true",
                        help="judge the files as they are now, not HEAD's (testbox.yml: a session's synced tree)")
    parser.add_argument("--also", type=Path, action="append", default=[],
                        help="another target's snapshot: only content both agree on gets a date back (testbox.yml)")
    args = parser.parse_args()
    restore_and_snapshot(Path.cwd(), args.snapshot, args.worktree, args.also)
