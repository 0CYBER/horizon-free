#!/usr/bin/env python3
"""Print the ignored-tests shard matrix: every shard, or the ones a pull request needs.

Usage:
  ignored_shards.py --matrix --all      `matrix=`, every shard and the daily-rows legs (the daily run)
  ignored_shards.py --prepare PACKAGE [ARG...]   run what PACKAGE's tests need built first (PREPARE), with ARGs
                                                 appended (`-j2`); nothing when it needs nothing
  ignored_shards.py --matrix BASE HEAD  `matrix=`, the shards this pull request must run

The ignored-tests check is a matrix with one package per shard; this file is the single
place that names them. A shard is selected when a changed crate is its package or a
transitive dependency of it. Workspace-wide files, and any path no crate owns, select
every shard; pushes to main always run everything (the `changes` job passes --all).
crates/horizon-client holds horizon-client-lib's sources too (its [lib] path reaches
into that tree), so that directory counts for both packages; the launcher is its own
workspace (launcher/Cargo.lock) and selects nothing.
"""

import json
import subprocess
import sys
import tomllib
from functools import lru_cache
from pathlib import Path

# The repository root, appended so a script run finds `tools` without shadowing anything already importable.
sys.path.append(str(Path(__file__).resolve().parents[2]))
from tools.ci import rust_changes  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]

# One package per shard, balanced on measured shard wall times (cold per-leg target, 8 cargo jobs,
# 4 test threads, `--without-data`, Blacksmith 16 vCPU, 2026-12-15 at e80f0f25: horizon-items 68s,
# horizon-world 66s, horizon-client-render 206s, horizon-client legs 211s/224s, horizon-client-lib
# 447s of which 399s is its opt-level-3 test compile, daily-rows-launcher 113s, daily-rows 2326s).
# horizon-world and horizon-items joined when every library test started running with the data, not
# only the #[ignore]d ones. horizon-chunk-store joined because its 12 daily lib tests (crash/fault
# campaigns) alone took 791s of execution inside the daily-rows leg, over a third of that leg; as a
# shard they hash-split over its legs (LEGS) instead of running one after another. Rebalance by
# editing this tuple (and LEGS) only.
SHARDS = ("horizon-client", "horizon-client-lib", "horizon-client-render", "horizon-world", "horizon-items",
          "horizon-chunk-store")
# The leg that runs the daily rows (tools/ci/ignored-tests/daily-*.txt) that no package shard above runs: the moved
# tests of every other package, and of the shard packages' targets their shard does not build (tools/ci/ignored_tests.py
# daily_rows_groups). Coverage, not speed: without it those tests would run nowhere. Main's full matrix only.
DAILY_ROWS = "daily-rows"
# The leg that runs each workspace's daily rows. The launcher's get a leg of their own, on the same runner size: its
# workspace builds GPUI and the launcher from nothing (25 minutes on 8 cores, measured cold), which does not fit beside
# the other packages' groups in one 60-minute leg. Coverage, not spreading a slow job.
DAILY_ROWS_LEGS = {".": DAILY_ROWS, "launcher": "daily-rows-launcher"}
# A daily-rows leg split over several jobs (`daily-rows#1of2`, ...), by workspace folder: the
# longest leg is split first when its time outgrows one job (the partitioning itself is in
# tools/ci/ignored_tests.py). The root workspace's leg runs as two jobs; the launcher's in one.
DAILY_ROWS_COUNTS = {".": 2}
# What a package's tests need built that `cargo test` does not build itself, by package: the one command, run
# before its tests by the daily run (tools/ci/ignored_tests.py), so they
# cannot drift. horizon-mod-package's holder tests start the `holder_actor` example from beside their test executable
# (target/debug/examples, the test profile's folder).
PREPARE = {
    "horizon-mod-package": ["cargo", "build", "--locked", "--profile", "test", "-p", "horizon-mod-package",
                            "--features", "runtime-process", "--example", "holder_actor"],
}
# A package too big for one test process's memory, or whose tests one process runs too long, runs as several
# legs, `PACKAGE#NofM` (tools/ci/ignored_tests.py gives each test to exactly one leg). horizon-client's single
# process was killed (signal 9) on three main runs. horizon-chunk-store's legs split its crash/fault campaigns
# (5/4/3 of the 12 daily tests by the hash), which took 791s in one process on the measurement above.
LEGS = {"horizon-client": 2, "horizon-chunk-store": 3}

# Files at the repository root that every package's build reads.
ROOT_WIDE_FILES = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "rustfmt.toml", "clippy.toml"}
# The crates directory whose sources build more than one of the shard packages.
SHARED_SOURCES = {"horizon-client": ("horizon-client", "horizon-client-lib")}
# Workspaces of their own: nothing under them builds the shard packages.
SEPARATE_WORKSPACES = ("launcher/",)
# Every Cargo workspace whose tests the daily rows may name, by folder: the game's, and the launcher's own (its own
# Cargo.lock; the daily-rows leg runs a launcher row from launcher/).
WORKSPACES = (".", "launcher")


def expand(packages):
    """The matrix entries for these shard packages: a package with legs becomes one entry per leg."""
    return [
        f"{package}#{number}of{LEGS[package]}" if package in LEGS else package
        for package in packages
        for number in range(1, LEGS.get(package, 1) + 1)
    ]


@lru_cache(maxsize=1)
def workspace_members():
    """{package: (its folder, its workspace's folder)} for every member of WORKSPACES, relative to the root."""
    members = {}
    for workspace in WORKSPACES:
        table = tomllib.loads((ROOT / workspace / "Cargo.toml").read_text())
        for member in ([workspace] if "package" in table else []) + [
                Path(workspace, folder).as_posix() for folder in table["workspace"].get("members", ())]:
            name = tomllib.loads((ROOT / member / "Cargo.toml").read_text())["package"]["name"]
            members[name] = (member, workspace)
    return members


def daily_rows_leg(package):
    """The leg that runs `package`'s daily rows that no package shard runs (DAILY_ROWS_LEGS, by its workspace)."""
    return DAILY_ROWS_LEGS[workspace_members()[package][1]]


def daily_rows_leg_names(workspace="."):
    """Every daily-rows leg of `workspace`: `daily-rows#1of2`, ... when its leg is split
    /// (DAILY_ROWS_COUNTS), else the plain leg; empty for a workspace with no daily-rows leg."""
    leg = DAILY_ROWS_LEGS.get(workspace)
    if leg is None:
        return []
    count = DAILY_ROWS_COUNTS.get(workspace, 1)
    return [leg] if count == 1 else [f"{leg}#{number}of{count}" for number in range(1, count + 1)]


def daily_rows_legs():
    """Every daily-rows leg name -> (base leg, number, count): the split a leg name carries."""
    legs = {}
    for workspace in WORKSPACES:
        names = daily_rows_leg_names(workspace)
        for number, leg in enumerate(names, 1):
            legs[leg] = (DAILY_ROWS_LEGS[workspace], number, len(names))
    return legs


def workspace_targets():
    """Each member's test targets as the daily rows name them, in every workspace (WORKSPACES):
    {package: {"lib", "bin:NAME", "test:NAME"}}.

    Read from the manifests and Cargo's default layout (src/lib.rs, src/main.rs, src/bin/, tests/), not by building."""
    targets = {}
    for member, _ in workspace_members().values():
        folder = ROOT / member
        table = tomllib.loads((folder / "Cargo.toml").read_text())
        name = table["package"]["name"]
        found = set()
        if "lib" in table or (folder / "src/lib.rs").is_file():
            found.add("lib")
        found.update(f"bin:{entry['name']}" for entry in table.get("bin", []))
        found.update(f"test:{entry['name']}" for entry in table.get("test", []))
        if table["package"].get("autobins", True):
            if (folder / "src/main.rs").is_file():
                found.add(f"bin:{name}")
            found.update(f"bin:{path.stem}" for path in (folder / "src/bin").glob("*.rs"))
            found.update(f"bin:{path.parent.name}" for path in (folder / "src/bin").glob("*/main.rs"))
        if table["package"].get("autotests", True):
            found.update(f"test:{path.stem}" for path in (folder / "tests").glob("*.rs"))
            found.update(f"test:{path.parent.name}" for path in (folder / "tests").glob("*/main.rs"))
        targets[name] = found
    return targets


def workspace_dependencies():
    """Each workspace member's dependency names: dependencies, build-dependencies and dev-dependencies,
    at the top level and under `[target.'cfg(...)']` tables.

    A build-dependency changes what a shard's build script compiles, so its source selects that shard too.
    A renamed dependency (`alias = { package = "real" }`) records the crate it actually builds, not the
    alias it is imported under, whether written directly or inherited from `[workspace.dependencies]`."""
    root_manifest = ROOT / "Cargo.toml"
    inherited = (
        tomllib.loads(root_manifest.read_text()).get("workspace", {}).get("dependencies", {})
        if root_manifest.is_file() else {}
    )
    dependencies = {}
    for manifest in sorted((ROOT / "crates").glob("*/Cargo.toml")):
        table = tomllib.loads(manifest.read_text())
        names = set()
        for section_table in (table, *table.get("target", {}).values()):
            for section in ("dependencies", "build-dependencies", "dev-dependencies"):
                for alias, spec in section_table.get(section, {}).items():
                    spec = spec if isinstance(spec, dict) else {}
                    if spec.get("workspace"):
                        spec = inherited.get(alias) if isinstance(inherited.get(alias), dict) else {}
                    names.add(spec.get("package", alias))
        dependencies[table["package"]["name"]] = names
    return dependencies


def depends_on(start, target, dependencies):
    """Whether `target` is `start` itself or a transitive dependency of `start`."""
    seen, todo = {start}, [start]
    while todo:
        current = todo.pop()
        if current == target:
            return True
        for name in dependencies.get(current, ()):
            if name not in seen:
                seen.add(name)
                todo.append(name)
    return False


def select(paths, dependencies):
    """The shard packages whose tests a changed path set can affect."""
    if not rust_changes.needs_rust(paths):
        return []
    owners = set()
    # Embedded data follows the crates compiling it in, even when its own path is documentation.
    for path in rust_changes.with_embedders(paths):
        # The modding examples are a workspace member under docs/ (rust_changes.MODDING_EXAMPLES); no shard
        # crate owns them, so they fall through to every shard below, as any unowned path does.
        if not (path.startswith("docs/") and not path.startswith(rust_changes.MODDING_EXAMPLES)
                or path.endswith(".md")):
            if any(path.startswith(prefix) for prefix in SEPARATE_WORKSPACES):
                continue
            if ("/" not in path and path in ROOT_WIDE_FILES) or path.startswith(".cargo/"):
                return list(SHARDS)
            if path.startswith("crates/") and path.count("/") >= 2:
                crate = path.split("/")[1]
                owners.update(SHARED_SOURCES.get(crate, (crate,)))
            else:
                return list(SHARDS)  # no crate owns it: run everything, as the single job did
    return [
        package for package in SHARDS
        if any(depends_on(package, owner, dependencies) for owner in owners)
    ]


if __name__ == "__main__":
    arguments = sys.argv[1:]
    if arguments[:1] == ["--prepare"] and len(arguments) >= 2:
        command = PREPARE.get(arguments[1])
        if command:
            print("$ " + " ".join([*command, *arguments[2:]]), flush=True)
            sys.exit(subprocess.run([*command, *arguments[2:]], cwd=ROOT).returncode)
        sys.exit(0)
    every = arguments[:2] == ["--matrix", "--all"]
    selected = len(arguments) == 3 and arguments[0] == "--matrix"
    if every:
        shards = [*expand(SHARDS), *(leg for workspace in WORKSPACES for leg in daily_rows_leg_names(workspace))]
    elif selected:
        shards = expand(select(rust_changes.changed_paths(arguments[1], arguments[2]), workspace_dependencies()))
    else:
        sys.exit(__doc__)
    print("matrix=" + json.dumps({"shard": shards}))
