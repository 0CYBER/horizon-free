#!/usr/bin/env python3
"""List workspace crates whose lib target runs doctests, as deterministic JSON.

Prints a sorted JSON array of crate names on stdout, one line, e.g.
`["horizon-core", "horizon-world"]`. Only workspace members are considered:
dependencies from outside the workspace never appear. A crate is listed when
it has a lib target whose `doctest` flag in `cargo metadata` is not `false`
(a missing flag counts as enabled, matching cargo's default).

Why this exists: an explicit `cargo test --doc` overrides a per-crate
`[lib] doctest = false` (measured on cargo 1.100, issue #24427), so
workspace-wide `--doc` pays an empty rustdoc pass for crates that have no doc
examples at all. Passing this helper's output as explicit `-p` selections
instead runs the doctest pass only where doctests can exist, without editing
any crate's Cargo.toml: a crate that later gains `doctest = false` drops out
on its own, and one that loses it comes back.

Wire-up (a follow-up, deliberately not done by this change; pr_ready.py and
ci.yml are owned by other work):

    names = json.loads(subprocess.check_output(
        [sys.executable, "tools/ci/doctest_crates.py"], text=True))
    if names:  # an empty list must skip the call, not run a workspace --doc
        ["cargo", "test", "--doc", *(arg for name in names for arg in ("-p", name))]

Expected saving is removal of one empty Doc-tests pass per skipped crate,
about 0.15s per crate warm (wave-2 W2-10 measurement); no saving is claimed
until that wiring lands and is measured.

Usage: doctest_crates.py [--manifest-path PATH]

Exit codes: 0 on success (the JSON array is printed), 1 when cargo metadata
cannot be loaded or parsed, 2 on command-line misuse (argparse).
"""
import argparse
import json
import subprocess
import sys

# Target kinds / crate types that name a library target in cargo metadata.
LIB_KINDS = frozenset({"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"})


class MetadataError(RuntimeError):
    """cargo metadata could not be read, run, or parsed."""


def crates_with_doctests(metadata):
    """Sorted names of workspace crates with a lib target whose doctest is not false.

    `metadata` is a parsed `cargo metadata --format-version 1` document.
    Raises ValueError when the document lacks the fields the answer needs.
    """
    if not isinstance(metadata, dict):
        raise ValueError("cargo metadata is not a JSON object")
    packages = metadata.get("packages")
    if not isinstance(packages, list):
        raise ValueError("cargo metadata has no 'packages' list")
    members = metadata.get("workspace_members")
    if not isinstance(members, list):
        raise ValueError("cargo metadata has no 'workspace_members' list")
    by_id = {}
    for package in packages:
        if isinstance(package, dict) and isinstance(package.get("id"), str):
            by_id[package["id"]] = package
    names = set()
    for member_id in members:
        package = by_id.get(member_id)
        if package is None:
            raise ValueError(f"workspace member {member_id!r} is not in 'packages'")
        name = package.get("name")
        if not isinstance(name, str) or not name:
            raise ValueError("a workspace package has no 'name'")
        for target in package.get("targets") or []:
            if not isinstance(target, dict):
                continue
            kinds = set(target.get("kind") or []) | set(target.get("crate_types") or [])
            if kinds & LIB_KINDS and target.get("doctest") is not False:
                names.add(name)
                break
    return sorted(names)


def load_metadata(manifest_path=None):
    """Run `cargo metadata --no-deps --format-version 1` and return the parsed document."""
    command = ["cargo", "metadata", "--no-deps", "--format-version", "1"]
    if manifest_path:
        command += ["--manifest-path", str(manifest_path)]
    try:
        result = subprocess.run(command, capture_output=True, text=True, check=True)
    except FileNotFoundError:
        raise MetadataError("cargo not found on PATH") from None
    except subprocess.CalledProcessError as error:
        detail = (error.stderr or "").strip()
        raise MetadataError(
            f"cargo metadata failed (exit {error.returncode})" + (f": {detail}" if detail else "")
        ) from None
    try:
        return json.loads(result.stdout)
    except ValueError:
        raise MetadataError("cargo metadata output was not valid JSON") from None


def main(argv=None, loader=load_metadata):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest-path", default=None,
                        help="path to a Cargo.toml to read metadata for (default: cargo's discovery)")
    args = parser.parse_args(argv)
    try:
        names = crates_with_doctests(loader(args.manifest_path))
    except (MetadataError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(json.dumps(names))
    return 0


if __name__ == "__main__":
    sys.exit(main())
