#!/usr/bin/env python3
"""Run the vanilla differential harnesses (tools/test_*_parity.py) quickly.

    python3 tools/parity.py                 # harnesses whose inputs changed, or that never passed
    python3 tools/parity.py --all           # every harness, from scratch (the audit)
    python3 tools/parity.py --fresh ...     # don't reuse vanilla oracle results
    python3 tools/parity.py food light      # these harnesses (names without test_/_parity.py)
    python3 tools/parity.py --failed        # the ones that failed last time
    python3 tools/parity.py --changed origin/main   # those a branch's changes can affect (pull requests)
    python3 tools/parity.py --changed-files F       # the same, for paths listed in F (a copy without Git history)
    python3 tools/parity.py --list          # what would run, without running it
    python3 tools/parity.py --status        # last result of every harness
    python3 tools/parity.py --deep          # the deep tier only: slow, exhaustive harnesses

Harnesses in parity_hosts.json's "named_only" run only when named or with --all
(the nightly audit): no automatic selection picks them. A harness declaring
PARITY_TIER = "deep" is the same, except that --deep runs every deep harness:
the per-pull-request gate stays fast, and the deep tier runs nightly or on demand.

Each harness runs unmodified, in parallel, under a tracer that records what it
read: its Python modules, Java oracle sources, other repository files, and the
Rust sources of every probe it executed (from Cargo's dep-info). A harness
reruns only when one of those files, the pinned vanilla artifacts or the
toolchains change; otherwise its last pass stands.

Vanilla oracles are reused too: tools/parity_shim.py stands in for java and
javac and replays an oracle run whose inputs are unchanged, so a Rust-only
change costs only the Rust side. A harness that fails while reusing oracle
results is recorded as failed at once and rerun fresh as a diagnostic; if the
fresh rerun passes, the harness stops reusing oracle results next time, but
the failure still stands. --all and --fresh never reuse them. The summary says
what the shim did with each Java call: replayed, or run and why.

A harness with a "known-flaky" entry in the differences registry
(tools/differences/, each with its reason) that fails is recorded as failed
at once and runs once more from scratch as a diagnostic. Every diagnostic
rerun is printed as a RETRIED line in the summary and in the CI job's
summary, while the recorded result remains failed. Fix the cause, then take
the entry off: nothing else gets this retry. One that passes here without
its retry is reported as stale.

A harness or shard (datafix#2) with a "known-failing" registry entry
("#issue: what differs") runs and reports as usual, but its failure, of any
kind, doesn't fail the run: parity-main and the Nightly stop only for new
failures (docs/parity-workflow.md). One that passes here is reported stale.

Harness probes build into .local/parity-target with release optimisations but
without LTO and with 16 codegen units (`PROFILE` below), which builds in
seconds instead of minutes. Rust does not let those settings change results:
there is no fast-math, and overflow checks stay as in release. Probes built in
the dev profile are optimised too, keeping their overflow checks. The probes the
selected harnesses built last time are built before they start, so parallel
harnesses don't queue on Cargo's lock, with each harness's own package and
feature flags so that its Cargo run then finds them fresh. On Windows, two
harnesses that build one program with different flags don't run at once:
the second build would replace the program the first is running.
"""

import argparse
from collections import Counter
import hashlib
import json
import locale
import math
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import signal
import socket
import sqlite3
import stat
import subprocess
import sys
import tempfile
import threading
import time
import tomllib

try:
    from . import parity_differences
    from . import parity_reach
    from . import compile_lock
    from . import fast_bins
    from . import file_lock
    from . import process_tree
    from .parity_harness_settings import harness_settings
except ImportError:
    import parity_differences
    import parity_reach
    import compile_lock
    import fast_bins
    import file_lock
    import process_tree
    from parity_harness_settings import harness_settings

ROOT = Path(__file__).resolve().parents[1]
LOCAL = ROOT / ".local"
STATE_DIR = LOCAL / "parity-runner"
STATE = STATE_DIR / "state.json"
TARGET = LOCAL / "parity-target"
PROFILE = {
    "CARGO_PROFILE_RELEASE_LTO": "false",
    "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16",
    "CARGO_PROFILE_RELEASE_INCREMENTAL": "true",
    # Probes built in the dev profile keep its overflow checks and debug
    # assertions, but run optimised.
    "CARGO_PROFILE_DEV_OPT_LEVEL": "3",
    # As the test profile (Cargo.toml): the debug information is part of what Cargo tells builds apart by, so with
    # dev's line tables the dev probes compiled every dependency the harnesses' `cargo test` builds had just compiled.
    "CARGO_PROFILE_DEV_DEBUG": "0",
}
SHIM = STATE_DIR / "shim"
# One line per Java call the shim handled in this run (tools/parity_shim.py's decide), summed up at its end.
DECISIONS = STATE_DIR / "shim-decisions.jsonl"
# Results shared by every worktree using the same vanilla data (.local/minecraft
# links to a shared directory in parallel worktrees): passes keyed by content,
# so a harness whose inputs match one that passed elsewhere doesn't run again.
SHARED = Path(os.environ.get("PARITY_SHARED") or (LOCAL / "minecraft").resolve().parent / "parity-shared")
MACHINE_JOBS = int(os.environ.get("PARITY_MACHINE_JOBS") or max(1, (os.cpu_count() or 4) // 2))
HOST = socket.gethostname().split(".")[0]
DEFAULT_MEMORY = 3 << 30  # assumed peak for a harness that never ran here
FAILURE_TAILS, FAILURE_TAIL_LINES = 10, 30  # the summary prints the end of the first failures' logs


ALIASES = {}  # names for a phase checked by another driver, e.g. text_display -> text_display_transform
SHARDS = {}  # "datafix#2" -> "2/8": the share of a sharded harness each entry runs (PARITY_SHARD)
MANUAL = {}  # "guest_close_event" -> how to run it: a proof script that needs arguments, which no run starts
TIERS = {}  # "deep_tick" -> "deep": a harness too slow for the per-pull-request gate (PARITY_TIER)


def harnesses():
    """Harness names and scripts. A harness declaring PARITY_SHARDS = N runs as N entries, NAME#1 to NAME#N.
    PARITY_ALIAS names the driver that runs this script's cases, including when requested by name.
    A script declaring PARITY_MANUAL = "<how to run it>" is a proof run by hand with arguments: left out (MANUAL).
    A harness declaring PARITY_TIER = "deep" is recorded in TIERS: it runs only when named, with --deep or with --all."""
    ALIASES.clear()
    found = {}
    for path in sorted((ROOT / "tools").glob("test_*_parity.py")):
        name = path.name[len("test_"):-len("_parity.py")]
        settings = harness_settings(path)
        if settings.get("PARITY_ALIAS"):
            ALIASES[name] = settings["PARITY_ALIAS"]
            continue
        if settings.get("PARITY_MANUAL"):
            MANUAL[name] = settings["PARITY_MANUAL"]
            continue
        if settings.get("PARITY_TIER"):
            TIERS[name] = settings["PARITY_TIER"]
        count = settings.get("PARITY_SHARDS", 1)
        if count > 1:
            for index in range(1, count + 1):
                found[f"{name}#{index}"] = path
                SHARDS[f"{name}#{index}"] = f"{index}/{count}"
        else:
            found[name] = path
    for alias, target in ALIASES.items():
        if target not in found:
            raise ValueError(f"{alias} names a missing parity harness: {target}")
    return found


def base_name(name):
    """The harness a shard belongs to: datafix#2 -> datafix."""
    return name.split("#")[0]


def checkpoint_generation(info):
    return (info.st_ino, info.st_mtime_ns, info.st_size) if info else None


class Checkpoint(dict):
    """Keep the last observed generation and its records out of the on-disk format."""

    def remember(self, info):
        self.generation = checkpoint_generation(info)
        # The runner replaces records and hash entries. Diagnostic retries edit top-level fields in place.
        self.original = {"harnesses": {k: v.copy() for k, v in self["harnesses"].items()},
                         "hashes": self["hashes"].copy()}

    def merge(self, latest):
        # Keep the dictionaries held by run() and Hasher, including pending local edits and alias removals.
        for field, before in self.original.items():
            current = self[field]
            for name in before.keys() | latest[field].keys():
                if latest[field].get(name) == before.get(name):
                    continue
                # A pass discovered in the shared cache by stale() is never a new local result.
                shared = field == "harnesses" and current.get(name, {}).get("shared")
                if not shared and current.get(name) != before.get(name):
                    continue
                if name in latest[field]:
                    current[name] = latest[field][name]
                else:
                    current.pop(name, None)


def load_state():
    try:
        with STATE.open(encoding="utf-8") as stream:
            data = stream.read()
            info = os.fstat(stream.fileno())
        # An open reader can block replacement on Windows.
        state = Checkpoint(json.loads(data))
        state.remember(info)
    except FileNotFoundError:
        state = Checkpoint(harnesses={}, hashes={})
        state.remember(None)
    return state


def checkpoint_json(value):
    return json.dumps(value, separators=(",", ":"), sort_keys=True).encode()


def checkpoint_record(record, previous):
    """Reuse the encoding only while every path and all other fields still match.

    A trace can hold thousands of path strings. Copy the list so in-place edits invalidate it too.
    Encode the small remainder afresh because even a diagnostic retry can change nested fields.
    """
    fields = record.copy()
    paths = fields.pop("dependencies", None)
    if not isinstance(paths, list):
        return None, None, checkpoint_json(record)
    metadata = checkpoint_json(fields)
    if previous and previous[0] == paths and previous[1] == metadata:
        return previous
    return paths.copy(), metadata, checkpoint_json(record)


def save_state(state, encoded=None):
    """Publish a complete checkpoint, merging concurrent saves only if our snapshot is stale."""
    STATE_DIR.mkdir(parents=True, exist_ok=True)
    # A simultaneous --list or --status can also save. Give each writer a private file
    # so another writer cannot publish it while we are still streaming records.
    stream = tempfile.NamedTemporaryFile(dir=STATE_DIR, prefix="state-", suffix=".tmp", delete=False)
    temporary = Path(stream.name)
    try:
        with stream:
            write_checkpoint(stream, state, encoded)
        with (STATE_DIR / "state.lock").open("a") as lock:
            file_lock.lock(lock)
            if isinstance(state, Checkpoint):
                info = STATE.stat() if STATE.exists() else None
                if state.generation != checkpoint_generation(info):
                    state.merge(load_state())
                    with temporary.open("wb") as stream:
                        write_checkpoint(stream, state, encoded)
            temporary.replace(STATE)
            if isinstance(state, Checkpoint):
                state.remember(STATE.stat())
    finally:
        temporary.unlink(missing_ok=True)


def write_checkpoint(stream, state, encoded):
    # Stream one object at a time instead of making another full copy of the state.
    def write_object(mapping, write_value):
        stream.write(b"{")
        for index, key in enumerate(sorted(mapping)):
            if index:
                stream.write(b",")
            stream.write(checkpoint_json(key) + b":")
            write_value(key, mapping[key])
        stream.write(b"}")
    def write_record(name, record):
        encoded[name] = checkpoint_record(record, encoded.get(name))
        stream.write(encoded[name][2])
    def write_field(key, value):
        if key == "harnesses" and encoded is not None:
            write_object(value, write_record)
        else:
            stream.write(checkpoint_json(value))
    write_object(state, write_field)


# A file changed this recently may be rewritten again within the filesystem's timestamp granularity,
# leaving every stamp field unchanged (git's "racily clean" case): its hash is not trusted from, or
# recorded in, the persisted cache until its ctime is older than this.
RACY_NS = 2_000_000_000


class Hasher:
    """Content hashes, reused while a file's identity stays the same: device, inode, size, mtime and
    ctime, as in parity_shim's runtime memo. A same-size rewrite that restores the mtime still moves
    the ctime, and a replacement or retargeted link moves the inode, so either misses; entries recorded
    with the old size-and-mtime stamp miss too. A digest is recorded only when the identity held while
    the file was read and its ctime is settled (see RACY_NS); within this process a just-hashed file is
    still answered from memory, so a fresh checkout is not rehashed for every harness."""

    def __init__(self, cache):
        self.cache = cache
        self.seen = {}

    @staticmethod
    def stamp(stat):
        return [stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns]

    @staticmethod
    def settled(stat):
        return time.time_ns() - stat.st_ctime_ns > RACY_NS

    def __call__(self, path):
        real, _, keep = str(path).partition(KEEP)
        try:
            stat = os.stat(real)
        except FileNotFoundError:
            return "missing"
        stamp = self.stamp(stat)
        seen = self.seen.get(str(path))
        if seen and seen[0] == stamp:
            return seen[1]
        cached = self.cache.get(str(path))
        if cached and cached[0] == stamp and self.settled(stat):
            self.seen[str(path)] = cached
            return cached[1]
        if keep:
            digest = hashlib.sha256(crate_root_without_modules(Path(real).read_text(encoding="utf-8"), set(keep.split(","))).encode()).hexdigest()
        else:
            with open(real, "rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
        try:
            after = os.stat(real)
        except FileNotFoundError:
            return digest
        if self.stamp(after) == stamp:
            self.seen[str(path)] = [stamp, digest]
            if self.settled(after):
                self.cache[str(path)] = [stamp, digest]
        return digest


# A narrowed crate root: "crates/c/src/lib.rs#keep:a,b" stands for lib.rs without its
# declarations of modules other than a and b (see narrow_rust_sources).
KEEP = "#keep:"
MODULE_DECLARATION = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;\s*$")


def crate_root_without_modules(text, keep):
    """A crate root's text without the `mod x;` lines (and their attributes and doc comments) for modules not in keep."""
    lines, pending = [], []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith(("#[", "///", "//!")) and not stripped.startswith("#!["):
            pending.append(line)
            continue
        declared = MODULE_DECLARATION.match(line)
        if declared and declared.group(1) not in keep:
            pending = []
            continue
        lines += pending + [line]
        pending = []
    return "\n".join(lines + pending)


def environment_key(hasher):
    """Everything outside the recorded dependencies that can change a result."""
    def version(command):
        try:
            result = subprocess.run(command, capture_output=True, text=True, cwd=ROOT)
            return (result.stdout + result.stderr).strip()
        except FileNotFoundError:
            return "missing"
    lock = json.loads((ROOT / "research-lock.json").read_text(encoding="utf-8"))
    version_dir = LOCAL / "minecraft" / lock["minecraft"]["version"]
    parts = [version(["rustc", "-V"]), version(["java", "-version"]), version(["javac", "-version"]),
             json.dumps(PROFILE, sort_keys=True), hasher(ROOT / "research-lock.json"), hasher(ROOT / "Cargo.lock"),
             hasher(version_dir / "prepared.json"), hasher(version_dir / "manifest.json")]
    return hashlib.sha256("\n".join(parts).encode()).hexdigest()


# Directories whose modules a harness finds by file name (tools/command_exec_corpus.py, discovered_groups): a
# harness that recorded one of their files depends on all of them, also on one added after its record was made.
GROUP_DIRECTORIES = ("tools/command_exec_groups/",)


def group_files(dependencies):
    """The .py files now in the GROUP_DIRECTORIES that dependencies name a file of, as paths from ROOT."""
    plain = {path.split(KEEP)[0].replace("\\", "/") for path in dependencies}
    return {file.relative_to(ROOT).as_posix()
            for directory in GROUP_DIRECTORIES if any(path.startswith(directory) for path in plain)
            for file in (ROOT / directory).glob("*.py")}


def key(record, hasher, environment):
    digest = hashlib.sha256(environment.encode())
    for path in sorted({*record["dependencies"], *group_files(record["dependencies"])}):
        digest.update(f"{path}\0{hasher(ROOT / path)}\n".encode())
    return digest.hexdigest()


def inside(path, root):
    try:
        Path(path).resolve().relative_to(root)
        return True
    except (ValueError, OSError):
        return False


def dep_info(binary):
    """Source files Cargo recorded for a built binary (its .d file, spaces escaped as "\\ ")."""
    info = Path(str(binary).removesuffix(".exe") + ".d")  # client_probe.exe's is client_probe.d
    if not info.exists():
        return []
    sources = []
    for line in info.read_text(encoding="utf-8").splitlines():
        _, separator, rest = line.partition(": ")
        if separator:
            sources += [part.replace("\\ ", " ") for part in re.split(r"(?<!\\) ", rest.strip()) if part]
    return sources


def artifact_path(kind, name, profile):
    directory = "debug" if profile == "dev" else profile
    return TARGET / directory / ("examples" if kind == "example" else "") / name


SELECTION_FLAGS = {"-p", "--package", "-F", "--features"}  # followed by a value
SELECTION_SWITCHES = {"--workspace", "--all", "--all-features", "--no-default-features"}


def artifacts_of(arguments):
    """The [kind, name, profile, selection, examples] targets a cargo build/run command line names.

    kind is example, bin, or examples/bins (every one, name ""). selection is the command's package and feature
    flags, and examples whether the command builds any example (which turns on dev-dependencies): together they
    decide how Cargo unifies features, so the probe prebuild must repeat them exactly. A `--workspace` build of
    the same example gives its dependencies other features, and the harness's own `-p` build then compiles
    everything again."""
    arguments = arguments[:arguments.index("--")] if "--" in arguments else arguments
    profile = "release" if "--release" in arguments else "dev"
    selection = []
    found = []
    index = 1
    while index < len(arguments):
        argument = arguments[index]
        flag, sep, value = argument.partition("=")
        if not sep and flag[:2] in ("-p", "-F") and len(flag) > 2:
            flag, value = flag[:2], flag[2:]
        if flag in SELECTION_FLAGS | {"--profile", "--example", "--bin"} and not value and index + 1 < len(arguments):
            value = arguments[index + 1]
            index += 1
        if flag == "--profile":
            profile = value
        elif flag in SELECTION_FLAGS:
            selection += ["-p" if flag == "--package" else "--features" if flag == "-F" else flag, value]
        elif flag in SELECTION_SWITCHES:
            selection.append("--workspace" if flag == "--all" else flag)
        elif flag in ("--example", "--bin"):
            found.append([flag[2:], value])
        elif flag in ("--examples", "--bins"):
            found.append([flag[2:], ""])
        index += 1
    examples = any(kind in ("example", "examples") for kind, _ in found)
    return [[kind, name, profile, selection, examples] for kind, name in found]


TEST_TARGETS = {"--lib", "--bins", "--tests", "--examples", "--benches", "--all-targets"}
TEST_TARGET_FLAGS = {"--bin", "--test", "--example", "--bench"}  # followed by a value
TEST_UNKEYED = {"--locked", "--no-run", "--no-fail-fast", "-q", "--quiet", "-v", "--verbose"}
TEST_UNKEYED_FLAGS = {"-j", "--jobs", "--message-format", "--color"}  # followed by a value


def test_selection(arguments):
    """The arguments a `cargo test` command line compiles with: its profile flag as written, its package and feature
    selection and its target filters, in that order. `cargo test --no-run` with them builds the very units that
    command builds (--no-run only skips running them), so the harness then finds every one fresh: Cargo keys a unit on
    its profile, features, target and mode, which these decide, and on the environment, which the prebuild shares with
    the harnesses (run_environment). What it leaves out keys nothing: --locked, -j, --message-format, test name
    filters and the test binary's own arguments after `--`. --offline (or --frozen) is kept as --offline: it keys no
    unit, but a harness that forbids the network must not have its prebuild fetch.

    None when the build can't be repeated exactly: an unknown flag, --doc (compiled when run), no -p or --workspace
    (the selection would depend on the harness's working folder) or another workspace's --manifest-path."""
    if len(arguments) < 2 or Path(arguments[0]).name.removesuffix(".exe") != "cargo" or arguments[1] != "test":
        return None
    arguments = arguments[2:arguments.index("--")] if "--" in arguments else arguments[2:]
    profile, selection, targets, offline = [], [], [], []
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        flag, sep, value = argument.partition("=") if argument.startswith("--") else (argument, "", "")
        if not sep and flag[:2] in ("-p", "-F", "-j") and len(flag) > 2:
            flag, value, sep = flag[:2], flag[2:], "="
        if not sep and flag in {*SELECTION_FLAGS, *TEST_TARGET_FLAGS, *TEST_UNKEYED_FLAGS, "--profile", "--manifest-path",
                                "--exclude"}:
            if index + 1 >= len(arguments):
                return None
            value = arguments[index + 1]
            index += 1
        if flag in ("--offline", "--frozen"):
            offline = ["--offline"]
        elif flag in ("--release", "-r"):
            profile = ["--release"]
        elif flag == "--profile":
            profile = ["--profile", value]
        elif flag in SELECTION_FLAGS | {"--exclude"}:
            selection += ["-p" if flag == "--package" else "--features" if flag == "-F" else flag, value]
        elif flag in SELECTION_SWITCHES:
            selection.append("--workspace" if flag == "--all" else flag)
        elif flag in TEST_TARGETS:
            targets.append(flag)
        elif flag in TEST_TARGET_FLAGS:
            targets += [flag, value]
        elif flag == "--manifest-path":
            if not Path(value).is_absolute() or Path(value).resolve() != (ROOT / "Cargo.toml").resolve():
                return None
        elif flag.startswith("-") and flag not in TEST_UNKEYED | TEST_UNKEYED_FLAGS:
            return None
        index += 1  # anything else is a test name filter
    if "-p" not in selection and "--workspace" not in selection:
        return None
    return [*offline, *profile, *selection, *targets]


def cargo_tests(commands):
    """The distinct test_selection of each `cargo test` a traced harness ran, for the prebuild."""
    found = []
    for arguments in commands:
        selection = test_selection(arguments)
        if selection is not None and selection not in found:
            found.append(selection)
    return found


RUST_PATH = re.compile(r"(?<![\w:])((?:crate|self|super)(?:::super)*|[a-z_][a-z0-9_]*)::((?:[A-Za-z_]\w*::)*[A-Za-z_]\w*)")
RUST_TYPE = re.compile(r"\b(?:struct|enum|trait|union|type)\s+([A-Za-z_]\w*)")
RUST_MACRO_USE = re.compile(r"\b([A-Za-z_]\w*)!\s*[(\[{]")
RUST_MACRO_DEFINITION = re.compile(r"macro_rules!\s+([A-Za-z_]\w*)")
RUST_GROUP = re.compile(r"(?<![\w:])((?:crate|self|super)(?:::super)*|[a-z_][a-z0-9_]*)((?:\s*::\s*[A-Za-z_]\w*)*)\s*::\s*\{")
RUST_ROOT_GROUP = re.compile(r"\buse\s+(?:::)?\{")
RUST_GLOB = re.compile(r"(?<![\w:])((?:crate|self|super)(?:::super)*|[a-z_][a-z0-9_]*)((?:\s*::\s*[A-Za-z_]\w*)*)\s*::\s*\*")
PATH_ATTRIBUTE = re.compile(r"#\s*\[\s*path\s*=")  # no trailing \s*: the blanked string is spaces
CFG_PATH_ATTRIBUTE = re.compile(r"#\s*\[\s*cfg_attr\s*\([^]]*\bpath\s*=")
MODULE_DECLARATION_ANYWHERE = re.compile(r"\bmod\s+(\w+)\s*(;|\{)")
MODULE_DECLARATION_AFTER_ATTRIBUTE = re.compile(r"(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(\w+)\s*(;|\{)")


def _split_use_tree(body):
    """The top-level entries of a grouped use tree's braces."""
    entries, depth, start = [], 0, 0
    for index, char in enumerate(body):
        depth += char == "{"
        depth -= char == "}"
        if char == "," and depth == 0:
            entries.append(body[start:index])
            start = index + 1
    entries.append(body[start:])
    return [entry.strip() for entry in entries if entry.strip()]


def _apply_use_segments(head, prefix, segments):
    """The (head, prefix) a use-tree entry's segments name, relative to (head, prefix)."""
    segments = [segment.removeprefix("r#") for segment in segments]
    if head is None and not prefix and segments and segments[0] in ("crate", "self", "super"):
        # A root group (`use {super::b::h}`) names its relative head in the entry itself.
        ups = 0
        while ups < len(segments) and segments[ups] == "super":
            ups += 1
        head = "::".join(["super"] * ups) if ups else segments[0]
        segments = segments[ups or 1:]
    if segments and segments[0] == "self":
        return head, prefix + segments[1:]
    while segments and segments[0] == "super":
        segments = segments[1:]
        if prefix:
            prefix = prefix[:-1]
        elif head in ("self", "super") or (head and head.startswith("super::")):
            head = "super" if head == "self" else f"{head}::super"
        else:  # crate::super or another crate's super: keep it, resolution will reject it
            prefix = ["super"]
    if head is None and not prefix and segments:
        return segments[0], segments[1:]
    return head, prefix + segments


def _expand_use_entry(head, prefix, entry, offset, found):
    entry = re.sub(r"\s*::\s*", "::", entry.strip())
    entry = re.sub(r"\s+as\s+(?:r#)?(?:\w+|_)$", "", entry)
    if not entry:
        return
    if entry.startswith("{") and entry.endswith("}"):
        for nested in _split_use_tree(entry[1:-1]):
            _expand_use_entry(head, prefix, nested, offset, found)
        return
    grouped = entry.find("::{")
    if grouped >= 0 and entry.endswith("}"):
        head, prefix = _apply_use_segments(head, prefix, entry[:grouped].split("::"))
        if prefix:
            found.append((head, prefix, offset))  # the module the group hangs off
        for nested in _split_use_tree(entry[grouped + 3:-1]):
            _expand_use_entry(head, prefix, nested, offset, found)
        return
    head, parts = _apply_use_segments(head, prefix, entry.split("::"))
    found.append((head, parts, offset))


def rust_paths(text):
    """(head, parts, offset) for each path in blanked Rust code, grouped use trees expanded.

    `use crate::{b::h, c::{d}}` gives crate::b::h and crate::c::d (and crate::c, the module
    the nested group hangs off); a glob keeps its `*` as the last part. Plain paths inside a
    group are not repeated: the expansion already names them."""
    found, spans = [], []
    starts = [(match.start(), match.group(1), [segment.strip() for segment in match.group(2).split("::")[1:]], match.end() - 1)
              for match in RUST_GROUP.finditer(text)]
    starts += [(match.start(), None, [], match.end() - 1) for match in RUST_ROOT_GROUP.finditer(text)]
    for start, head, prefix, brace in sorted(starts):
        if any(span_start <= start < span_end for span_start, span_end in spans):
            continue
        depth, end = 0, brace
        while end < len(text):
            depth += text[end] == "{"
            depth -= text[end] == "}"
            end += 1
            if depth == 0:
                break
        spans.append((start, end))
        if prefix:
            found.append((head, prefix, start))
        for entry in _split_use_tree(text[brace + 1:end - 1]):
            _expand_use_entry(head, prefix, entry, start, found)
    import bisect
    span_starts = [span_start for span_start, _ in spans]
    def in_group(offset):
        index = bisect.bisect_right(span_starts, offset) - 1
        return index >= 0 and offset < spans[index][1]
    for match in RUST_GLOB.finditer(text):
        if not in_group(match.start()):
            found.append((match.group(1), [segment.strip() for segment in match.group(2).split("::")[1:]] + ["*"], match.start()))
    for match in RUST_PATH.finditer(text):
        if not in_group(match.start()):
            found.append((match.group(1), match.group(2).split("::"), match.start()))
    return found


PATH_LITERAL = re.compile(
    r'\s*(?:r(?P<hashes>#*)"(?P<raw>.*?)"(?P=hashes)|"(?P<body>(?:\\.|[^"\\])*)")', re.DOTALL)


def _path_literal_value(literal):
    """The string a #[path] literal names, Rust escapes decoded, or None if it can't be read.

    Raw literals keep their backslashes; a plain literal's \\u{62} is the file `b`, so leaving
    escapes undecoded would let an outside declaration of a scoped file pass unnoticed."""
    if literal.group("raw") is not None:
        return literal.group("raw")
    body, out, index = literal.group("body"), [], 0
    escapes = {"n": "\n", "r": "\r", "t": "\t", "0": "\0", "\\": "\\", '"': '"', "'": "'"}
    while index < len(body):
        char = body[index]
        if char != "\\":
            out.append(char)
            index += 1
            continue
        index += 1
        if index >= len(body):
            return None
        escape = body[index]
        if escape in escapes:
            out.append(escapes[escape])
            index += 1
        elif escape == "x":
            digits = body[index + 1:index + 3]
            if len(digits) != 2 or not all(c in "0123456789abcdefABCDEF" for c in digits) \
                    or int(digits, 16) > 0x7F:  # \x in a string is ASCII only
                return None
            out.append(chr(int(digits, 16)))
            index += 3
        elif escape == "u":
            unicode_escape = re.match(r"\{([0-9a-fA-F_]{1,6})\}", body[index + 1:])
            if not unicode_escape:
                return None
            try:
                out.append(chr(int(unicode_escape.group(1).replace("_", ""), 16)))
            except (ValueError, OverflowError):
                return None
            index += 1 + unicode_escape.end()
        elif escape in "\r\n":  # a line continuation eats the newline and following whitespace
            index += 1
            while index < len(body) and body[index] in " \t\r\n":
                index += 1
        else:
            return None
    return "".join(out)


def module_declarations(path, raw, text, nesting):
    """The `mod x;` declarations in a file: ([(name, child, offset)], problem).

    child is the file a #[path = "..."] attribute names (relative to ROOT), or None for the
    conventional <mod>.rs / <mod>/mod.rs lookup. problem is why the declarations can't be
    trusted (a #[path] this can't resolve), or None. text is raw with literals blanked, so
    offsets match and the attribute's string is read back from raw."""
    if CFG_PATH_ATTRIBUTE.search(text):
        return [], "has a #[cfg_attr(... path = ...)] module path"
    declarations, problems = {}, []
    for attribute in PATH_ATTRIBUTE.finditer(text):
        literal = PATH_LITERAL.match(raw[attribute.end():])
        target = _path_literal_value(literal) if literal else None
        closing = text.find("]", attribute.end())
        if target is None or closing < 0:
            problems.append("has a #[path] attribute that can't be read")
            continue
        rest = text[closing + 1:]
        while True:  # further attributes between #[path] and the declaration
            stripped = rest.lstrip()
            if not stripped.startswith("#["):
                break
            depth, index = 0, 1
            while index < len(stripped):
                depth += stripped[index] == "["
                depth -= stripped[index] == "]"
                index += 1
                if depth == 0:
                    break
            rest = stripped[index:]
        declared = MODULE_DECLARATION_AFTER_ATTRIBUTE.match(rest.lstrip())
        if not declared:
            problems.append("has a #[path] attribute that isn't on a module declaration")
            continue
        if declared.group(2) == "{":
            problems.append(f"has #[path] on inline module {declared.group(1)}")
            continue
        offset = len(text) - len(rest.lstrip()) + re.search(r"\bmod\b", declared.group(0)).start()
        nested = nesting(offset)
        base = (ROOT / path).parent
        if nested and Path(path).stem not in ("mod", "lib", "main"):
            # Inside an inline module of a.rs, Rust resolves under a/; a direct #[path]
            # in a.rs (no inline nesting) stays relative to a.rs's own directory.
            base = base / Path(path).stem
        child = base.joinpath(*nested, target)
        try:
            child = child.resolve().relative_to(ROOT.resolve()).as_posix()
        except (ValueError, OSError):
            problems.append(f"declares module {declared.group(1)} outside the repository")
            continue
        declarations[offset] = (declared.group(1), child, offset)
    for declared in MODULE_DECLARATION_ANYWHERE.finditer(text):
        if declared.group(2) == ";" and declared.start() not in declarations:
            declarations[declared.start()] = (declared.group(1), None, declared.start())
    return [declarations[offset] for offset in sorted(declarations)], problems[0] if problems else None


RUST_LITERAL_START = re.compile(r"//|/\*|(?<![\w])b?r#*\"|\"|'")
RUST_CODE_CACHE = {}


def rust_code(text):
    """Rust source with comments, string and character literals blanked out (newlines kept)."""
    cached = RUST_CODE_CACHE.get(text)
    if cached is not None:
        return cached
    out, i, n = [], 0, len(text)
    def blank(chunk):
        return re.sub(r"[^\n]", " ", chunk)
    while i < n:
        match = RUST_LITERAL_START.search(text, i)
        if not match:
            out.append(text[i:])
            break
        out.append(text[i:match.start()])
        i, token = match.start(), match.group()
        if token == "//":
            end = text.find("\n", i)
            end = n if end < 0 else end
        elif token == "/*":
            depth, end = 1, i + 2
            while end < n and depth:
                nested = re.compile(r"/\*|\*/").search(text, end)
                if not nested:
                    end = n
                    break
                depth += 1 if nested.group() == "/*" else -1
                end = nested.end()
        elif token.endswith('"') and "r" in token:
            closing = '"' + "#" * token.count("#")
            end = text.find(closing, match.end())
            end = n if end < 0 else end + len(closing)
        elif token == '"':
            literal = re.compile(r'"(?:\\.|[^"\\])*"', re.DOTALL).match(text, i)
            end = literal.end() if literal else n
        else:  # ' starts a character literal or a lifetime
            literal = re.compile(r"'(?:\\(?:u\{[0-9a-fA-F]*\}|x..|.)|[^\\'\n])'").match(text, i)
            if not literal:
                out.append("'")
                i += 1
                continue
            end = literal.end()
        out.append(blank(text[i:end]))
        i = end
    result = "".join(out)
    RUST_CODE_CACHE[text] = result
    return result


def inline_modules(code):
    """For blanked Rust code: a function giving the inline modules (`mod x { }`) open at an offset."""
    import bisect
    marks, stack, depth = [0], [], 0
    states = [()]
    opening = {match.end() - 1: match.group(1) for match in re.finditer(r"\bmod\s+(\w+)\s*\{", code)}
    for brace in re.finditer(r"[{}]", code):
        index, c = brace.start(), brace.group()
        if c == "{":
            depth += 1
            if index in opening:
                stack.append((opening[index], depth))
                marks.append(index); states.append(tuple(name for name, _ in stack))
        elif c == "}":
            if stack and stack[-1][1] == depth:
                stack.pop()
                marks.append(index); states.append(tuple(name for name, _ in stack))
            depth -= 1
    return lambda offset: list(states[bisect.bisect_right(marks, offset) - 1])


def impl_targets(header, text, workspace):
    """Names an impl header (after `impl`) may implement for or with that could be the scope's own types.

    Only the trait and the self type count, by their last path segment; a path
    starting with an external crate (std::error::Error) can't name a scope type,
    nor can a bare name the file imports from an external crate or defines itself."""
    header = re.split(r"\bwhere\b", header)[0].strip().replace("->", "  ")
    parameters = set()
    if header.startswith("<"):  # generic parameters
        depth, start = 0, 1
        for index, c in enumerate(header):
            if depth == 1 and c in ",>":
                parameter = re.match(r"\s*(?:const\s+)?([A-Za-z_]\w*)", header[start:index])
                if parameter:
                    parameters.add(parameter.group(1))
                start = index + 1
            depth += c == "<"
            depth -= c == ">"
            if depth == 0:
                header = header[index + 1:]
                break
    names = set()
    for part in re.split(r"\bfor\b", header, maxsplit=1):
        path = re.sub(r"<.*", "", part.strip().lstrip("!&").replace("dyn ", "").strip(), flags=re.DOTALL).strip()
        segments = [segment for segment in path.split("::") if segment]
        if not segments:
            continue
        head, last = segments[0], segments[-1]
        if not re.fullmatch(r"[A-Za-z_]\w*", last):
            names.update(set(re.findall(r"[A-Za-z_]\w*", part)) - {"mut", "const"})  # a tuple, slice or pointer type
            continue
        if len(segments) > 1 and head not in ("crate", "self", "super") and head not in workspace:
            continue  # qualified by an external crate
        if len(segments) == 1:
            if re.search(rf"\b(?:struct|enum|trait|union)\s+{last}\b", text):
                continue  # defined in this file (an import of the same name would not compile)
            imported = re.search(rf"\buse\s+(\w+)[^;]*\b{last}\b[^;]*;", text)
            if imported and imported.group(1) not in ("crate", "self", "super", *workspace):
                continue  # imported from an external crate
        names.add(last)
    return names - parameters


def narrow_rust_sources(sources, scope):
    """Drop the workspace Rust sources a harness's declared PARITY_RUST_SCOPE proves it can't reach.

    The scope lists source prefixes (crates/horizon-core/src/nbt.rs,
    crates/horizon-world/src/datafix/). It applies only if it is closed: no
    file in it names a module, crate item or macro outside it (crate::,
    super::, other workspace crates), declares a module it doesn't cover, or
    includes source; and no file outside it implements anything for a type
    it defines. Crate roots stay as dependencies without their declarations
    of unreachable modules, so adding a module elsewhere doesn't count.
    Probe entry points (examples, bins) are always kept. Returns the kept
    sources and None, or all of them and the reason the scope isn't closed."""
    crates = {path.parent.name.replace("-", "_"): path.parent for path in (ROOT / "crates").glob("*/Cargo.toml")}
    def scoped(path):
        return any(path == prefix or (prefix.endswith("/") and path.startswith(prefix)) for prefix in scope)
    declaring_candidates = set()
    for prefix in scope:
        parts = prefix.rstrip("/").split("/")
        for count in range(3, len(parts) + 1):
            stem = "/".join(parts[:count])
            declaring_candidates.update((f"{stem}.rs", f"{stem}/mod.rs"))
    rust = [path for path in sources if path.startswith("crates/") and path.endswith(".rs")]
    entry = [path for path in rust if "/examples/" in path or "/src/bin/" in path or path.endswith("/src/main.rs")]
    inner = [path for path in rust if scoped(path)]
    outside = [path for path in rust if path not in inner and path not in entry
               and not path.endswith("/src/lib.rs")]

    def module_file(crate_dir, parts):
        """The file of the deepest module named by parts, and how many parts it covers."""
        for count in range(len(parts), 0, -1):
            for candidate in (crate_dir / "src" / Path(*parts[:count - 1]) / f"{parts[count - 1]}.rs",
                              crate_dir / "src" / Path(*parts[:count]) / "mod.rs"):
                if candidate.is_file():
                    return candidate.relative_to(ROOT).as_posix(), count
        return None, 0

    def module_path(path):
        parts = list(PurePosixPath(path).parts[3:-1] + (PurePosixPath(path).with_suffix("").name,))
        return parts[:-1] if parts[-1] in ("mod", "lib") else parts

    defined_types, used_macros, kept_modules = set(), set(), {}
    for path in inner + entry:
        raw = (ROOT / path).read_text(encoding="utf-8", errors="replace")
        text = rust_code(raw)
        own_crate = PurePosixPath(path).parts[1].replace("-", "_")
        nesting = inline_modules(text)
        if re.search(r"\binclude!\s*\(", text):
            return sources, f"{path} includes source"
        used_macros.update(RUST_MACRO_USE.findall(text))
        declarations, problem = module_declarations(path, raw, text, nesting)
        if problem:
            return sources, f"{path} {problem}"
        if path in inner:
            defined_types.update(RUST_TYPE.findall(text))
            kept_modules.setdefault(own_crate, set()).add(module_path(path)[0] if module_path(path) else "")
        for name, child, offset in declarations:
            if path in inner:
                if child is None:
                    parts = module_path(path) + nesting(offset) + [name]
                    child, covered = module_file(crates[own_crate], parts)
                    if covered != len(parts):  # only the declaring module's own file was found
                        child = None
                if child is None or not (ROOT / child).is_file():
                    return sources, f"{path} declares module {name}, whose file can't be found"
                if not scoped(child):
                    return sources, f"{path} declares module {name} outside the scope ({child})"
            elif child is not None and not scoped(child) and child not in entry:
                # An entry point's #[path] module is kept only if the scope covers it.
                return sources, f"{path} declares module {name} outside the scope ({child})"
        for head, parts, offset in rust_paths(text):
            rest = "::".join(parts)
            display = f"{head}::{rest}" if rest else head
            if head in crates:  # a workspace crate
                base, crate_name = [], head
            elif head and (head in ("crate", "self", "super") or head.startswith("super::")) and path in inner:
                own, crate_name = module_path(path) + nesting(offset), own_crate
                ups = head.count("super")
                if head != "crate" and ups <= len(nesting(offset)):
                    continue  # within this file
                base = [] if head == "crate" else own[:len(own) - ups]
            else:
                continue  # an external crate, a local name or a probe's own module
            full = base + parts
            glob = bool(full) and full[-1] == "*"
            if glob:
                full = full[:-1]
            if not full:
                return sources, f"{path} names {display}, the whole crate"
            target, covered = module_file(crates[crate_name], full)
            if target is None:
                # An item of the crate root: fine if defined there (the narrowed root keeps it), not if re-exported.
                root = crates[crate_name] / "src" / "lib.rs"
                defined_in_root = not glob and root.is_file() and re.search(
                    rf"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const|static|fn|struct|enum|type|trait|union)\s+{full[0]}\b",
                    root.read_text(encoding="utf-8"), re.MULTILINE)
                if not defined_in_root:
                    return sources, f"{path} names {display}, which the crate root doesn't define itself"
                continue
            if not scoped(target):
                return sources, f"{path} names {display} ({target})"
    for path in outside:
        raw = (ROOT / path).read_text(encoding="utf-8", errors="replace")
        text = rust_code(raw)
        defined = set(RUST_MACRO_DEFINITION.findall(text)) & used_macros
        if defined:
            return sources, f"the scope uses macro {sorted(defined)[0]}! defined in {path}"
        for header in re.findall(r"^\s*(?:unsafe\s+)?impl\b([^;{]*)", text, re.MULTILINE):
            touched = impl_targets(header, text, set(crates)) & defined_types
            if touched:
                return sources, f"{path} implements something for {sorted(touched)[0]}, defined in the scope"
        # A module the scope covers but an outside file declares: that file is dropped, so a
        # change to the declaration (its #[path], cfg or visibility) would go unnoticed. A plain
        # declaration's child sits under the declaring file's stem, so only an ancestor module
        # file of a scope prefix (or a #[path] declaration, which can point anywhere) can do it.
        if path not in declaring_candidates and not PATH_ATTRIBUTE.search(text) \
                and not CFG_PATH_ATTRIBUTE.search(text):
            continue
        nesting = inline_modules(text) if re.search(r"\bmod\s+\w+\s*\{", text) else lambda offset: []
        declarations, problem = module_declarations(path, raw, text, nesting)
        if problem and CFG_PATH_ATTRIBUTE.search(text):
            # module_declarations gives up on a cfg_attr path, but narrowing drops this file,
            # so reject only if one of its cfg_attr targets is in the scope (or unreadable):
            # a blanket rejection would disable narrowing whenever such a file exists outside.
            for attribute in re.finditer(r"#\s*\[\s*cfg_attr\s*\([^]]*?\bpath\s*=", text):
                literal = PATH_LITERAL.match(raw[attribute.end():])
                target = _path_literal_value(literal) if literal else None
                if target is None:
                    return sources, f"{path} {problem}"
                nested = nesting(attribute.start())
                base = (ROOT / path).parent
                if nested and Path(path).stem not in ("mod", "lib", "main"):
                    base = base / Path(path).stem
                try:
                    child = base.joinpath(*nested, target).resolve() \
                        .relative_to(ROOT.resolve()).as_posix()
                except (ValueError, OSError):
                    continue  # outside the repository, so not in the scope
                if scoped(child):
                    return sources, f"{path} declares a module in the scope by cfg_attr ({child})"
        for name, child, offset in declarations:
            if child is None:
                parts = module_path(path) + nesting(offset) + [name]
                crate_dir = PurePosixPath(path).parts[1]
                candidates = [f"crates/{crate_dir}/src/{'/'.join(parts)}.rs",
                              f"crates/{crate_dir}/src/{'/'.join(parts)}/mod.rs"]
                child = next((candidate for candidate in candidates if scoped(candidate)), None)
            if child is not None and scoped(child):
                return sources, f"{path} declares module {name} in the scope ({child})"
    for path in rust:
        if not path.endswith("/src/lib.rs"):
            continue
        raw = (ROOT / path).read_text(encoding="utf-8", errors="replace")
        text = rust_code(raw)
        declarations, problem = module_declarations(path, raw, text, inline_modules(text))
        if problem:  # the narrowed root drops such a declaration from its hash unseen
            return sources, f"{path} {problem}"
        crate_name = PurePosixPath(path).parts[1].replace("-", "_")
        kept = kept_modules.setdefault(crate_name, set())
        for name, child, _ in declarations:
            if child is None:
                continue
            if scoped(child):
                # Keep the declaration (and its #[path]) in the narrowed root: the module's
                # name need not match the scoped file's first path component.
                kept.add(name)
            elif name in kept:
                # The scope keeps a module of this name, but the root declares it from a
                # file outside the scope, which narrowing would drop.
                return sources, f"{path} declares module {name} by #[path] outside the scope ({child})"
    kept = [path for path in sources if path not in outside and not path.endswith("/src/lib.rs")]
    for path in sources:
        if path.endswith("/src/lib.rs"):
            modules = kept_modules.get(PurePosixPath(path).parts[1].replace("-", "_")) or {"-"}  # "-": no module of it is reachable
            kept.append(f"{path}{KEEP}{','.join(sorted(modules))}")
    return sorted(kept), None


PROBE_SOURCE = re.compile(r"/examples/probe/(?:(support)/)?(\w+)\.rs$")
# Each crate's probe example (crates/<crate>/examples/probe) and its target name. Until 2026-10-24 they were all
# `probe`, and Cargo copies every crate's examples into one <profile>/examples/: a harness could run the binary
# another harness had just copied there.
PROBE_TARGETS = {"horizon-client": "client_probe", "horizon-protocol": "protocol_probe", "horizon-world": "world_probe"}
OLD_PROBE_SOURCE = re.compile(r"crates/([\w-]+)/examples/probe[/.]")


def probes_run(commands):
    """The probes a harness ran through a crate's probe binary: `world_probe <name> ...`, or
    `cargo run --example world_probe -- <name> ...`."""
    names = set()
    for arguments in commands:
        program = Path(arguments[0]).name.removesuffix(".exe") if arguments else ""
        if program in PROBE_TARGETS.values() and len(arguments) > 1:
            names.add(arguments[1])
        elif program == "cargo" and "--" in arguments and len(arguments) > arguments.index("--") + 1 \
                and any(kind == "example" and name in PROBE_TARGETS.values() for kind, name, *_ in artifacts_of(arguments)):
            names.add(arguments[arguments.index("--") + 1])
    return names


def recorded_artifacts(record):
    """A harness record's artifacts, with the shared `probe` target of records from before 2026-10-24 renamed to
    its crate's own (PROBE_TARGETS): the crate the record's `-p` selection names, else the one whose probe sources
    the harness depended on. The prebuild would otherwise drop them as targets that no longer exist."""
    artifacts = []
    for artifact in record.get("artifacts", []):
        if artifact[:2] != ["example", "probe"]:
            artifacts.append(artifact)
            continue
        selection = artifact[3] if len(artifact) > 3 else []
        crates = [value for flag, value in zip(selection, selection[1:]) if flag == "-p" and value in PROBE_TARGETS] \
            or sorted({match.group(1) for path in record.get("dependencies", [])
                       if (match := OLD_PROBE_SOURCE.match(path)) and match.group(1) in PROBE_TARGETS})
        artifacts += [["example", PROBE_TARGETS[crate], *artifact[2:]] for crate in crates] or [artifact]
    return artifacts


def only_probes_run(paths, names):
    """A probe binary's dep-info lists every probe in it. Keep those the harness ran, the probes they include! or
    name (crate::<probe>) and the shared support modules they name (support::<module>), so that editing one probe
    reruns only its own harnesses. Files in a probe's own subdirectory and dispatch.rs, which runs them, are always
    kept; main.rs, which only lists them, is left out, so adding a probe reruns nothing."""
    if not names:
        return paths
    names, used = {*names, "dispatch"}, ""
    while True:
        ran = [path for path in paths if (match := PROBE_SOURCE.search(path)) and not match.group(1) and match.group(2) in names]
        used = "".join((ROOT / path).read_text(encoding="utf-8", errors="replace") for path in ran)
        included = {*re.findall(r'include!\("(\w+)\.rs"\)', used), *re.findall(r"\bcrate::(\w+)", used)} - names
        if not included:
            break
        names |= included
    return [path for path in paths if not (match := PROBE_SOURCE.search(path))
            or (f"support::{match.group(2)}" in used if match.group(1) else match.group(2) in names)]


def dependencies(trace, scope=None):
    """Repository files a traced harness depended on, relative to ROOT, and the probes it built.

    With a PARITY_RUST_SCOPE, Rust sources it can't reach are left out (see narrow_rust_sources)."""
    found = set(trace["modules"])
    found.update(trace["read"])
    artifacts = []
    for arguments in trace["commands"]:
        program = Path(arguments[0]).name if arguments else ""
        if program == "cargo" and ("build" in arguments or "run" in arguments):
            artifacts += artifacts_of(arguments)
        if arguments and inside(arguments[0], TARGET):
            found.update(dep_info(Path(arguments[0])))
        if program == "javac":
            found.update(java_sources(arguments))
        for argument in arguments[1:]:
            if isinstance(argument, str) and os.path.isfile(argument):
                found.add(argument)
    for kind, name, profile, *_ in artifacts:
        if name:
            found.update(dep_info(artifact_path(kind, name, profile)))
    root, local, target = ROOT.parts, LOCAL.parts, (ROOT / "target").parts
    kept = set()
    for path in found:
        path = Path(path) if os.path.isabs(path) else ROOT / path
        if "__pycache__" in path.parts:  # bytecode caches vary; their sources are dependencies already
            continue
        # A probe can name thousands of files. Compare whole components after resolving each path
        # to avoid walking its ancestors three times. Keep native drive and case rules on Windows.
        try:
            resolved = path.resolve()
            if os.name == "posix":
                parts = resolved.parts
                if parts[:len(root)] != root or parts[:len(local)] == local or parts[:len(target)] == target:
                    continue
                relative = "/".join(parts[len(root):])
            else:
                relative = resolved.relative_to(ROOT).as_posix()
                if resolved.is_relative_to(LOCAL) or resolved.is_relative_to(ROOT / "target"):
                    continue
        except (ValueError, OSError):
            continue
        if path.is_file():
            kept.add(relative)
    unique = []
    for artifact in artifacts:
        if artifact not in unique:
            unique.append(artifact)
    kept = only_probes_run(sorted(kept), probes_run(trace["commands"]))
    kept, note = narrow_rust_sources(kept, scope) if scope else (kept, None)
    if note:
        print(f"note: PARITY_RUST_SCOPE not applied: {note}", flush=True)
    return kept, unique


def java_sources(arguments):
    """Java files javac compiled: the named ones, plus those it pulled from -sourcepath into -d."""
    sources = [argument for argument in arguments if str(argument).endswith(".java")]
    if "-d" in arguments and "-sourcepath" in arguments:
        output = Path(arguments[arguments.index("-d") + 1])
        source_roots = arguments[arguments.index("-sourcepath") + 1].split(os.pathsep)
        for compiled in output.rglob("*.class") if output.is_dir() else []:
            relative = compiled.relative_to(output).with_suffix("")
            top = relative.with_name(relative.name.split("$")[0] + ".java")
            for root in source_roots:
                if (Path(root) / top).is_file():
                    sources.append(str(Path(root) / top))
    return sources


def run_environment(reuse_oracles=False):
    environment = dict(os.environ, CARGO_TARGET_DIR=str(TARGET), PYTHONDONTWRITEBYTECODE="1", HORIZON_NO_AUDIO="1", **PROFILE)
    environment.pop("CARGO_BUILD_JOBS", None)
    # tools/parity_shim.py stands in for java and javac and replays unchanged oracle runs. Not on Windows: a
    # program started without a shell is found there only as an .exe, and the shim's execv returns before the program.
    if reuse_oracles and os.name != "nt":
        SHIM.mkdir(parents=True, exist_ok=True)
        for name in ("java", "javac"):
            link = SHIM / name
            if not link.is_symlink():
                link.symlink_to(ROOT / "tools" / "parity_shim.py")
        environment.update(PARITY_SHIM_REAL_PATH=os.environ.get("PATH", ""), PARITY_SHIM_CACHE=str(STATE_DIR / "oracle-cache"),
                           PATH=f"{SHIM}{os.pathsep}{os.environ.get('PATH', '')}")
    return environment


def check_oracle_hashes(cache, repair=False, seconds=5):
    """The oracle shims' hash database (tools/parity_shim.py), checked once before any shim of this run starts.
    Shims never remove or make it again, since another may have it open; one that fails only hashes files itself. A
    database SQLite's quick_check finds damaged, or that is no database at all (a cache entry cut short), is removed
    with its -wal and -shm files only with `repair`, when this run owns the cache alone (PARITY_REPAIR_ORACLE_HASHES=1:
    parity-hosted.yml, a fresh runner with one parity run); the first shim then makes it again. Otherwise another
    parity run in this checkout may have it open (an idle connection doesn't stop quick_check), so it is only named,
    and the shims hash files themselves. quick_check reads every page: about 30 ms for 60 MiB (2026-11-20). One that
    runs past `seconds` or meets a lock leaves the database as it is."""
    path = cache / "hashes.sqlite"
    if not path.exists():
        return
    deadline = time.monotonic() + seconds
    try:
        db = sqlite3.connect(path, timeout=1)
        try:
            db.set_progress_handler(lambda: time.monotonic() > deadline, 10000)
            damaged = db.execute("pragma quick_check").fetchone()[0] != "ok"
        finally:
            db.close()
    except sqlite3.OperationalError as error:
        if any(word in str(error) for word in ("interrupted", "locked", "busy")):
            print("The oracle shims' hash database was not checked in time: left as it is.", flush=True)
            return
        damaged = True
    except sqlite3.DatabaseError:
        damaged = True
    if damaged and repair:
        for name in (path.name, f"{path.name}-wal", f"{path.name}-shm"):
            path.with_name(name).unlink(missing_ok=True)
        print("The oracle shims' hash database was damaged: removed, the first shim makes it again.", flush=True)
    elif damaged:
        print(f"The oracle shims' hash database {path} is damaged: left as it is (another parity run may have it "
              "open), and the shims hash files themselves. Remove it with its -wal and -shm files while no parity run "
              "is running.", flush=True)


def default_build_jobs():
    """Cargo jobs for the probe build: PARITY_BUILD_JOBS, else every thread, within $FLEET_LOAD_JOBS when set."""
    if os.environ.get("PARITY_BUILD_JOBS"):
        return int(os.environ["PARITY_BUILD_JOBS"])
    jobs = os.cpu_count() or 8
    if os.environ.get("FLEET_LOAD_JOBS", "").isdigit():
        jobs = min(jobs, max(1, int(os.environ["FLEET_LOAD_JOBS"])))
    return jobs


def target_packages():
    """{(kind, name): package} for the workspace's examples and binaries."""
    result = subprocess.run(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT, capture_output=True,
                            text=True)
    if result.returncode:
        return {}
    return {(kind, target["name"]): package["name"] for package in json.loads(result.stdout)["packages"]
            for target in package["targets"] for kind in target["kind"] if kind in ("example", "bin")}


def prebuild_commands(artifacts, packages=None, tests=()):
    """The Cargo runs that build the recorded probes exactly as their harnesses do: one per profile, package and
    feature selection, and whether examples are among the command's targets (see artifacts_of).

    tests: recorded test_selection lists, each built by one `cargo test --no-run` of its own, before the builds. A test
    selection of binaries builds them with its dev-dependencies' features and copies them to the profile folder,
    where the builds after it put the harnesses' own back."""
    builds = [["cargo", "test", "--locked", "--no-run", *selection]
              for selection in sorted({tuple(fast_test_selection(selection)) for selection in tests})]
    groups = {}
    for kind, name, profile, selection, examples in selected_builds(artifacts, packages):
        targets = groups.setdefault((profile, tuple(selection), examples), [])
        target = [f"--{kind}", name] if name else [f"--{kind}"]
        if target not in targets:
            targets.append(target)
    return builds + [["cargo", "build", "--locked", "--profile", profile, *selection,
                      *(part for target in targets for part in target)]
                     for (profile, selection, _), targets in sorted(groups.items())]


def executables(artifacts, packages):
    """{(kind, name, profile): (selection, examples)}: the programs recorded Cargo runs build, and how (see
    LocalExecutor.clashes). A run naming every bin or example (--bins) builds those of the packages it selects."""
    built = {}
    for kind, name, profile, selection, examples in selected_builds(artifacts, packages):
        kind = kind.removesuffix("s")
        selected = {value for flag, value in zip(selection, selection[1:]) if flag == "-p"}
        for target in [name] if name else [target for (other, target), package in (packages or {}).items()
                                           if other == kind and (package in selected or "--workspace" in selection)]:
            built[(kind, target, profile)] = (tuple(selection), examples)
    return built


def selected_builds(artifacts, packages=None):
    """Recorded artifacts as [kind, name, profile, selection, examples], each with the selection that builds it now.

    packages: target_packages(). Records of targets that no longer exist (a probe renamed or deleted since a harness
    ran it) are left out, since one unknown target fails its whole Cargo run. A [kind, name, profile] record from
    before selections were kept is taken as built with `-p` and its own crate, as nearly every harness does; the
    harness's next run records the real one."""
    for artifact in artifacts:
        if packages and artifact[1] and tuple(artifact[:2]) not in packages:
            continue
        if len(artifact) == 3 and (packages or {}).get(tuple(artifact[:2])):
            kind, name, profile = artifact
            artifact = [kind, name, profile, ["-p", packages[(kind, name)]], kind == "example"]
        if len(artifact) < 5:
            continue
        kind, name, profile, selection, examples = artifact
        if profile == "release":
            # Every harness builds in the fast profile now (#19600): a release record is
            # from before, and is built as the harness builds it now, so the harness doesn't compile it in its own time.
            # Removable once every runner's harnesses have run since the move to fast (one full parity-main per
            # runner), and no open branch predates it.
            profile = "fast"
        owner = (packages or {}).get((kind, name))
        selected = [value for flag, value in zip(selection, selection[1:]) if flag == "-p"]
        if not name and kind in ("bins", "examples") and "horizon-client" in selected \
                and "horizon-client-lib" in (packages or {}).values():
            # Broad records predate the client package split too.
            owner = "horizon-client-lib"
        if owner and selected and owner not in selected:
            # A recorded target may have moved packages; retain its feature flags and old selections.
            selection = [*selection, "-p", owner]
            selected.append(owner)
        if profile == "fast" and not examples and kind in ("bin", "bins") and selected \
                and selection == [part for package in selected for part in ("-p", package)] \
                and set(selected) <= set(fast_bins.PACKAGES):
            # Records from before tools/fast_bins.py (one selection for every fast program) are built as the harness
            # builds them now, so their old selection isn't compiled as well. A --bins build is its packages'
            # programs, named, since the shared selection's --bins would build every package's.
            # Removable once every runner's harnesses have run since tools/fast_bins.py and recorded the shared
            # selection (one full parity-main per runner), and no open branch predates it.
            shared = [part for package in fast_bins.PACKAGES for part in ("-p", package)]
            names = [name] if name else [target for (other, target), package in (packages or {}).items()
                                         if other == "bin" and package in selected]
            if names:
                for target in names:
                    yield "bin", target, profile, shared, False
                continue
        yield kind, name, profile, selection, examples


def fast_test_selection(selection):
    """A recorded test_selection with the release profile (--release, -r) in the fast one, as selected_builds maps
    release records. Removable with that mapping."""
    result, index = [], 0
    while index < len(selection):
        if selection[index] in ("--release", "-r"):
            result += ["--profile", "fast"]
        elif selection[index] == "--profile" and selection[index + 1:index + 2] == ["release"]:
            result += ["--profile", "fast"]
            index += 1
        else:
            result.append(selection[index])
        index += 1
    return result


# parity-main's probe prebuild ends the run past this, after its turn on the Mac (tools/compile_lock.py): a prebuild
# that builds everything takes over 2 hours even alone, and this leaves 240 of the job's 480 min.
PREBUILD_LIMIT = {"main": 240 * 60}


# What nearly every harness builds, as recorded artifacts and test selections: on 2026-12-23 all but 8 of the 244
# recorded on parity-main's runner. Prebuilt in a long run for its harnesses with no record (recorded_builds).
COMMON_ARTIFACTS = [
    ["example", "world_probe", "fast", ["-p", "horizon-world"], True],
    ["example", "client_probe", "dev", ["-p", "horizon-client-lib"], True],
    ["example", "client_probe", "fast", ["-p", "horizon-client-lib"], True],
    *(["bin", program, "fast", [part for package in fast_bins.PACKAGES for part in ("-p", package)], False]
      for program in ("horizon-client", "horizon-ctl")),
]
COMMON_TESTS = [["-p", "horizon-client", "--lib"], ["-p", "horizon-client-lib", "--lib"]]
COMMON_FROM = 20  # harnesses in the run: a shorter one doesn't pay for builds it may not need


def recorded_builds(selected, records):
    """What to prebuild for the selected harnesses: (artifacts, {harness: its artifacts}, test selections).

    Those are the probes they built last time, here or (for those that never ran here) in another worktree. A harness
    with no record builds its own: building every probe for it would be ~275 binaries. In a long run the common
    builds are added for such harnesses. Otherwise they compile the client and the game inside their own time limits
    while the others wait at Cargo's lock: 27 harnesses of nine hosted full runs timed out that way (2026-12-22 and
    23), all in shards whose saved state had been evicted or was another shard's."""
    artifacts, built_by, tests, unrecorded = [], {}, [], []
    for name in selected:
        record = records.get(name) or {}
        # Else it never ran here, was killed before its trace was written, or failed before its first build.
        traced = bool(record.get("dependencies")) and "artifacts" in record and bool(
            record["artifacts"] or record.get("tests") or record.get("status", "pass") == "pass")
        if not traced or "tests" not in record:
            # A record from before `tests` was recorded takes another worktree's test selections meanwhile.
            template = SHARED / "dependencies" / f"{name}.json"
            shared = json.loads(template.read_text(encoding="utf-8")) if template.exists() else {}
            record = {**shared, **record} if traced else shared
        if not record.get("dependencies"):  # no list in the shared folder either
            unrecorded.append(name)
        built_by[name] = recorded_artifacts(record)
        artifacts += [artifact for artifact in built_by[name] if artifact not in artifacts]
        tests += [selection for selection in record.get("tests", []) if selection not in tests]
    if unrecorded and len(built_by) >= COMMON_FROM:
        print(f"No recorded builds for {len(unrecorded)} of {len(built_by)} harnesses: the common ones are prebuilt "
              "for them.", flush=True)
        artifacts += [artifact for artifact in COMMON_ARTIFACTS if artifact not in artifacts]
        tests += [selection for selection in COMMON_TESTS if selection not in tests]
    return artifacts, built_by, tests


def prebuild_lanes(commands):
    """The prebuild's Cargo runs as [(number, command)] lists that may run side by side, one per profile folder. Cargo
    locks each profile folder of a target folder by itself, so runs in different ones never wait for each other. Runs
    in the same one keep their order (prebuild_commands relies on it)."""
    lanes = {}
    for number, command in enumerate(commands, 1):
        profile = command[command.index("--profile") + 1] if "--profile" in command[:-1] else "dev"
        lanes.setdefault("debug" if profile in ("dev", "test") else profile, []).append((number, command))
    return list(lanes.values())


def prebuild(artifacts, jobs, tests=()):
    """Build the recorded probes and test selections (prebuild_commands) before the harnesses start, so they don't
    serialise on Cargo's lock or compile within their own time limits. The profile folders' runs go side by side
    (prebuild_lanes) and share `jobs`. Once only one profile remains, its next build can use all the jobs.

    On the self-hosted Mac the Cargo runs go one after another and wait for a turn on the machine (tools/compile_lock.py), as the job's
    HORIZON_COMPILE_LOCK_ROLE says: `main` for parity-main, else `pr`. A `pr` job gives the turn back between its runs
    while a priority job waits."""
    environment = run_environment()
    packages = target_packages()
    commands = prebuild_commands(artifacts, packages, tests)
    lanes = [list(enumerate(commands, 1))] if compile_lock.active(os.environ, sys.platform) \
        else prebuild_lanes(commands) or [[]]
    remaining = len(lanes)
    environment["CARGO_BUILD_JOBS"] = str(max(1, math.ceil(jobs / remaining)))
    role = os.environ.get("HORIZON_COMPILE_LOCK_ROLE") or "pr"
    timings = PrebuildTimings(environment) if os.environ.get(PREBUILD_TIMINGS) == "1" else None
    expired, stopping = threading.Event(), threading.Event()

    def pause(seconds):
        """The turn's sleep, which the lanes wait with too: a stopped prebuild waits for no turn."""
        if stopping.wait(seconds):
            sys.exit(1)

    try:
        with compile_lock.Turn(role, sleep=pause) as turn:
            limit = PREBUILD_LIMIT.get(role)
            deadline = time.monotonic() + limit if limit else None
            # One lane's bookkeeping at a time; `running` holds the lanes' Cargo runs, for the main thread to stop.
            lock, running, errors, failures = threading.RLock(), set(), {}, []
            load, stats = machine_load(), sccache_stats(environment)

            def build(command):
                """One Cargo run within the limit: its exit code and its timed stderr lines."""
                # Stderr is read line by line, timed, so the summary can tell lock waits from compiling; stdout,
                # which Cargo leaves empty here, was discarded before too. Undecodable bytes are replaced: decoding
                # as the lines arrive must never interrupt the build. The encoding is text mode's default, named so
                # tests can pin it.
                # Cargo leads a process group of its own, so the limit or a cancelled job ends rustc and build
                # scripts with it, and none of them keeps the stderr pipe (and this loop) open.
                with lock:
                    if stopping.is_set():
                        raise SystemExit(1)
                    env = dict(environment, CARGO_BUILD_JOBS=str(max(1, jobs))) if remaining == 1 else environment
                    process = subprocess.Popen(command, cwd=ROOT, env=env, stdout=subprocess.DEVNULL,
                                               stderr=subprocess.PIPE, text=True,
                                               encoding=locale.getpreferredencoding(False), errors="replace",
                                               start_new_session=os.name != "nt")
                    running.add(process)
                with process:
                    # The line loop blocks while Cargo is quiet, so a timer ends a run past the limit.
                    def stop(process=process):
                        expired.set()
                        compile_lock.stop_group(process)
                    watchdog = threading.Timer(max(0, deadline - time.monotonic()), stop) if deadline else None
                    if watchdog:
                        watchdog.daemon = True
                        watchdog.start()
                    try:
                        lines = [(time.monotonic(), line) for line in process.stderr]
                        if watchdog:
                            # Stderr can close before Cargo exits, so the deadline stays armed until Cargo has
                            # exited (not reaped yet: its group's id stays its own). Then a watchdog already stopping
                            # the group (a child that closed stderr outlives Cargo) finishes before Cargo is reaped
                            # and the turn released.
                            compile_lock.wait_exited(process)
                            watchdog.cancel()
                            watchdog.join()
                        process.wait()
                        with lock:
                            running.discard(process)
                    except BaseException:
                        # A cancelled job's next signal must not cut this short: it only shortens the grace.
                        with compile_lock.Hurry():
                            if watchdog:
                                watchdog.cancel()
                                watchdog.join()
                            compile_lock.stop_group(process)  # its whole group, as subprocess.run kills the process
                        raise
                return process.returncode, lines

            if timings:
                timings.stats = stats

            def run_lane(lane):
                """A lane's Cargo runs in their order. A failed one doesn't stop the next; the limit stops them all."""
                for index, (number, command) in enumerate(lane):
                    if index:
                        # A pull request's job lets a waiting parity-main or Mac build go first, outside the call's
                        # time.
                        turn.yield_if_ahead()
                    started, dated = time.monotonic(), time.time()
                    # --timings is added here only: the run's line and the harnesses' records keep the command as
                    # selected.
                    returncode, lines = build(timings.command(command) if timings else command)
                    output, retried = lines, False
                    if returncode and timings and timings.on and not (expired.is_set() or stopping.is_set()) \
                            and not (deadline and time.monotonic() >= deadline):
                        retried = True
                        # Cargo fails a run whose timing report it could not write even when everything compiled: any
                        # failure is run once more without the report, and that attempt is the call's result (a real
                        # build error fails again, quickly).
                        print(f"  cargo {number}/{len(commands)}: failed with --timings; run again without it, no "
                              "timing report for it", flush=True)
                        returncode, output = build(command)
                        lines = lines + output
                    ended = time.monotonic()
                    with lock:
                        if returncode:
                            errors[number] = "".join(line for _, line in output)
                        summary = report(lambda: f"cargo {number}/{len(commands)}: "
                                                 f"{describe_cargo_build(command, lines, started, ended)}")
                        if expired.is_set():
                            if not stopping.is_set():
                                stopping.set()  # the other lanes were stopped too: one line says so
                                print(f"::error::The probe prebuild passed its {limit // 60:.0f} min limit at cargo "
                                      f"{number}/{len(commands)} and was stopped there.", flush=True)
                            sys.exit(1)
                        if timings:
                            # A rerun's call keeps no report: one the failed attempt wrote isn't the call's.
                            timings.after_call(number, len(commands), summary, lines, dated, keep=not retried)

            def run_beside(lane, delay):
                nonlocal remaining
                try:
                    # Cargo names its timing report after the millisecond it starts in.
                    if not stopping.wait(delay):
                        run_lane(lane)
                except BaseException as failure:  # raised again in the main thread
                    failures.append(failure)
                finally:
                    # A lane between two commands (or about to retry) still needs its share.
                    with lock:
                        remaining -= 1

            # Python runs signal handlers in the main thread only, and neither a signal that another thread receives
            # nor one that comes just before a wait ends that wait. So the main thread runs no lane, whose reads and
            # waits have no limit; it waits in short steps, and a signal's exception then stops every run.
            threads = [threading.Thread(target=run_beside, args=(lane, min(1, number)), daemon=True)
                       for number, lane in enumerate(lanes)]
            try:
                for thread in threads:
                    thread.start()
                while any(thread.is_alive() for thread in threads):
                    if failures:
                        raise failures[0]
                    time.sleep(0.05)
            except BaseException:
                with compile_lock.Hurry():
                    with lock:
                        stopping.set()
                        others = list(running)
                    for process in others:
                        compile_lock.stop_group(process)
                    for thread in threads:
                        while thread.is_alive():
                            thread.join(0.2)
                raise
            if failures:
                raise failures[0]
            report(lambda: describe_machine(os.cpu_count(), load, machine_load()))
            report(lambda: describe_sccache(stats, sccache_stats(environment)))
        if timings:
            # Here, not in finally: a cancelled, limit-stopped or raising prebuild doesn't wait on du, and a signal
            # during du still reaches finish().
            timings.measure_target()
    finally:
        # After the turn is released (and the limit's error line): only file work on the collection folder.
        if timings:
            timings.finish()
    # A run that failed without a word has an entry too.
    return not errors, "".join(text for _, text in sorted(errors.items()))


def report(line):
    """Print a prebuild measurement and return it; one that fails is left out (None) rather than failing the run."""
    try:
        text = line()
        print(f"  {text}", flush=True)
        return text
    except Exception:
        return None


CARGO_LOCK_WAIT = re.compile(r"^\s*Blocking waiting for file lock on (.+?)\s*$")
ANSI_ESCAPE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")


def describe_cargo_build(command, lines, started, ended):
    """One prebuild Cargo run as a log line: what it built, its wall time, how many crates Cargo compiled (it names
    only those; fresh ones need -v), and about how long it sat behind another build's file lock.

    lines: [(monotonic time, stderr line)], colours included when CARGO_TERM_COLOR=always. A wait runs from Cargo's
    `Blocking waiting for file lock on <what>` to its next line, or to the end of the run, so it can include silent
    work after the lock was taken."""
    lines = [(at, ANSI_ESCAPE.sub("", line)) for at, line in lines]
    test = command[1:2] == ["test"]  # Cargo's own profile (test) unless one is named
    profile, selection, targets = None if test else "dev", [], 0
    arguments = iter(command[2:])
    for argument in arguments:
        if argument == "--profile":
            profile = next(arguments, profile)
        elif argument in ("--example", "--bin"):
            next(arguments, None)
            targets += 1
        elif argument not in ("--locked", "--no-run"):  # --bins and --examples stay as written: how many they build
            selection.append(argument)  # isn't known here
    compiled = sum(1 for _, line in lines if line.lstrip().startswith("Compiling "))
    waits, waiting = {}, None
    for at, line in lines:
        if waiting:
            waits[waiting[1]] = waits.get(waiting[1], 0) + at - waiting[0]
            waiting = None
        lock = CARGO_LOCK_WAIT.match(line)
        if lock:
            waiting = (at, lock.group(1))
    if waiting:
        waits[waiting[1]] = waits.get(waiting[1], 0) + ended - waiting[0]
    built = " ".join([*(["test"] if test else []), *([profile] if profile else []), *selection,
                      *([f"{targets} target{'s' * (targets != 1)}"] if targets else [])])
    text = f"{built}: {ended - started:.0f}s, {compiled} crate{'s' * (compiled != 1)} compiled"
    for lock, seconds in waits.items():
        text += f", about {seconds:.0f}s waiting for the {lock} lock (to cargo's next line)"
    return text


def machine_load():
    """The 1, 5 and 15 minute load averages, or None where the system has none (Windows)."""
    try:
        return os.getloadavg()
    except (AttributeError, OSError):
        return None


def describe_machine(cpus, before, after):
    loads = ", ".join(f"{when} {' '.join(f'{value:.1f}' for value in load)}"
                      for when, load in (("start", before), ("end", after)) if load)
    return f"machine: {cpus or '?'} CPUs" + (f", load (1/5/15 min) at {loads}" if loads else "")


SCCACHE_COUNTS = re.compile(r"^Cache (hits|misses)\s+(\d+)\s*$", re.MULTILINE)


def sccache_stats(environment):
    """sccache's {"hits": n, "misses": n} when the build goes through it (RUSTC_WRAPPER names sccache or
    tools/ci/compiler-cache.sh, which calls it), else None; None too when the counts can't be read in 10 s.

    The output goes to a file, not a pipe: a server the command starts could inherit a pipe and hold it open."""
    wrapper = os.path.basename(environment.get("RUSTC_WRAPPER", ""))
    if os.path.splitext(wrapper)[0].lower() != "sccache" and wrapper != "compiler-cache.sh":
        return None
    try:
        program = shutil.which("sccache", path=environment.get("PATH")) if wrapper == "compiler-cache.sh" \
            else environment["RUSTC_WRAPPER"]
        with tempfile.TemporaryFile() as output:
            # run kills and reaps the probe on its timeout and on an interrupt, which still ends parity.py.
            result = subprocess.run([program, "--show-stats"], stdin=subprocess.DEVNULL, stdout=output,
                                    stderr=subprocess.DEVNULL, timeout=10)
            output.seek(0)
            text = output.read().decode("utf-8", errors="replace")
        counts = dict((name, int(value)) for name, value in SCCACHE_COUNTS.findall(text))
        return counts if not result.returncode and len(counts) == 2 else None
    except Exception:
        return None


def printable(text, stream=None):
    """text with what the stream's encoding can't hold (a cp1252 console and cargo's replaced bytes) replaced."""
    encoding = getattr(stream or sys.stdout, "encoding", None) or "utf-8"
    try:
        return text.encode(encoding, errors="replace").decode(encoding)
    except LookupError:
        return text


def describe_sccache(before, after):
    if not before or not after or any(after[count] < before[count] for count in before):  # restarted server
        return "compiler cache: not in use, or its counts could not be read"
    # The server is the machine's, so other builds running meanwhile count too.
    return (f"compiler cache (whole sccache server): {after['hits'] - before['hits']} hits, "
            f"{after['misses'] - before['misses']} misses")


# parity-main.yml sets this to 1, nothing else does: its prebuild then keeps Cargo's timing report of each run
# (--timings) and the run's compiler-cache counts, which the job uploads, to tell which crates take its minutes.
PREBUILD_TIMINGS = "HORIZON_PARITY_PREBUILD_TIMINGS"
PREBUILD_TIMINGS_CAP = 20 << 20
# What Cargo says once it has written a run's own report, only ever a file name of its own form.
TIMING_REPORT = re.compile(r"Timing report saved to .*?(cargo-timing-[\w-]+\.html)\s*$")


def remove_collection(path):
    """Removes a collection folder holding only files (or a file or link in its place), never following a link."""
    if not stat.S_ISDIR(os.lstat(path).st_mode):
        os.unlink(path)
        return
    with os.scandir(path) as entries:
        for entry in entries:
            if entry.is_dir(follow_symlinks=False):
                raise ValueError(f"{entry.path} is a folder")
            os.unlink(entry.path)
    os.rmdir(path)


PREBUILD_TIMINGS_NAMES = re.compile(r"cargo-\d{2,}\.html|prebuild-calls\.txt")


TARGET_SIZES_TIMEOUT = 30
PROFILE_FOLDERS = {"debug", "fast", "release"}


def target_sizes(target, timeout=TARGET_SIZES_TIMEOUT):
    """KiB per top-level folder of the build folder (debug, fast, release, ...), from one `du -sk`, which counts each
    file once and follows no link. runner-gc.sh's MAX_TARGET_GB is set from these (#19465)."""
    # cargo-timings holds only these reports (kB): left out, so a folder with no build yet reports nothing.
    folders = sorted(entry.path for entry in os.scandir(target)
                     if entry.is_dir(follow_symlinks=False) and entry.name != "cargo-timings")
    if not folders:
        return {}
    done = subprocess.run(["du", "-sk", "--", *folders], capture_output=True, text=True, timeout=timeout, check=True,
                          creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    sizes = {}
    for line in done.stdout.splitlines():
        kib, _, path = line.partition("	")
        # Only cargo's profile names go into the public report; any other folder counts as "other".
        name = Path(path).name if Path(path).name in PROFILE_FOLDERS else "other"
        sizes[name] = sizes.get(name, 0) + int(kib)
    return sizes


def describe_target_sizes(sizes):
    if not sizes:
        raise ValueError("no build folder yet")  # report() leaves the line out
    gib = lambda kib: f"{kib / (1 << 20):.1f} GB"
    parts = ", ".join(f"{name} {gib(kib)}" for name, kib in sorted(sizes.items(), key=lambda item: -item[1]))
    return f"build folder after the prebuild: {gib(sum(sizes.values()))} ({parts})"


def describe_free_disk(target):
    """The free space left beside the build folder: runner-gc.sh's MAX_TARGET_GB can only grow into it (#19465)."""
    usage = shutil.disk_usage(target)
    return f"disk after the prebuild: {usage.free / (1 << 30):.1f} GB free of {usage.total / (1 << 30):.1f} GB"


class PrebuildTimings:
    """The prebuild's timing reports: cargo-NN.html for run NN and prebuild-calls.txt, nothing else, at most
    PREBUILD_TIMINGS_CAP in all. They are collected in a working folder and renamed to
    STATE_DIR/prebuild-timings-<PARITY_RUN_ID>, the folder parity-main.yml uploads, only once finish() has checked
    them. Cargo's report holds unit names, features, the profile, host, rustc version and timings, not the command
    line, paths or environment (cargo 1.100).

    Collecting never fails or stops the prebuild: what fails prints one line and is left out. During the compile turn
    it only copies bounded files and reads sccache (within its timeout); finish() does the rest after."""

    def __init__(self, environment):
        run = os.environ.get("PARITY_RUN_ID")
        self.published = STATE_DIR / (f"prebuild-timings-{run}" if run else "prebuild-timings")
        self.folder = self.published.with_name(f"{self.published.name}-working")
        # Cargo writes them to <target>/cargo-timings, the probe profiles' shared target folder; it outlives runs.
        self.reports = Path(environment["CARGO_TARGET_DIR"]) / "cargo-timings"
        self.environment, self.stats, self.on, self.calls = environment, None, False, []
        for folder in STATE_DIR.glob("prebuild-timings*"):
            if folder not in (self.published, self.folder):
                try:
                    remove_collection(folder)  # an earlier run's: disk only, the upload names this run's
                except Exception:
                    pass
        try:
            if os.path.lexists(self.published):
                remove_collection(self.published)  # an earlier try of this attempt: never uploaded as this one's
        except Exception as error:
            self.fail("an earlier collection could not be removed, no timings published", error)
            return
        try:
            if os.path.lexists(self.folder):
                remove_collection(self.folder)
            self.folder.mkdir(parents=True)
            self.on = True
        except Exception as error:
            self.fail("no working folder, no timings published", error)
            self.discard()
            return
        self.clear_reports()

    def fail(self, what, error):
        print(f"  prebuild timings: {what} ({type(error).__name__}: {error}); the prebuild goes on", flush=True)

    def command(self, command):
        return [*command, "--timings"] if self.on else command

    def clear_reports(self):
        """Removes the reports earlier runs left: disk only, a call's report is the one its Cargo named."""
        try:
            if stat.S_ISDIR(os.lstat(self.reports).st_mode):  # never into a link
                with os.scandir(self.reports) as entries:
                    for entry in entries:
                        if entry.name.startswith("cargo-timing") and entry.name.endswith(".html") \
                                and entry.is_file(follow_symlinks=False):
                            os.unlink(entry.path)
        except FileNotFoundError:
            pass
        except Exception as error:
            self.fail("could not clear the old reports", error)

    def keep_report(self, number, lines, started):
        """Copies the report this run's stderr `lines` name, a regular file of at most PREBUILD_TIMINGS_CAP written
        since `started`, as cargo-NN.html. Cargo's cargo-timing.html is whichever run ended last, so not used."""
        named = [match.group(1) for _, line in lines if (match := TIMING_REPORT.search(ANSI_ESCAPE.sub("", line)))]
        if not named:
            raise ValueError("cargo named none")
        if not stat.S_ISDIR(os.lstat(self.reports).st_mode):
            raise ValueError(f"{self.reports} is not a folder")
        source = self.reports / named[-1]
        found = os.lstat(source)
        if not stat.S_ISREG(found.st_mode):
            raise ValueError("not a regular file")
        # Nonblocking: a FIFO swapped in opens at once, and the regular-file check below refuses it.
        descriptor = os.open(source, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
                             | getattr(os, "O_BINARY", 0))
        with os.fdopen(descriptor, "rb") as file:
            # What is read is the file the checks are on: the open one.
            info = os.fstat(file.fileno())
            if not stat.S_ISREG(info.st_mode) or (info.st_dev, info.st_ino) != (found.st_dev, found.st_ino):
                raise ValueError("replaced while it was opened")
            # Whole seconds: file systems with coarse times.
            if info.st_mtime < int(started):
                raise ValueError("not written by this run")
            if info.st_size > PREBUILD_TIMINGS_CAP:
                raise ValueError(f"over {PREBUILD_TIMINGS_CAP >> 20} MB")
            data = file.read(PREBUILD_TIMINGS_CAP + 1)
        if len(data) > PREBUILD_TIMINGS_CAP:
            raise ValueError(f"over {PREBUILD_TIMINGS_CAP >> 20} MB")
        # Under a name finish() refuses until it is whole.
        part = self.folder / f"cargo-{number:02d}.html.part"
        try:
            with open(part, "xb") as copy:
                copy.write(data)
            os.replace(part, self.folder / f"cargo-{number:02d}.html")
        except BaseException:
            part.unlink(missing_ok=True)
            raise

    def after_call(self, number, total, line, lines, started, keep=True):
        """Keeps run `number`'s report (with `keep`) and prints its compiler-cache line; both lines go to
        prebuild-calls.txt."""
        if not self.on:
            return
        if line:
            self.calls.append(line)
        try:
            if keep:
                self.keep_report(number, lines, started)
        except Exception as error:
            self.fail(f"no report kept for cargo {number}/{total}", error)
        # An unreadable server is not read again: each read can take its 10 s limit.
        before, self.stats = self.stats, self.stats and sccache_stats(self.environment)
        cache = report(lambda: f"cargo {number}/{total} compiler cache, change in the machine's whole sccache server "
                               f"since the last reading: {describe_call_sccache(before, self.stats)}")
        if cache:
            self.calls.append(cache)

    def size(self):
        with os.scandir(self.folder) as entries:
            return sum(os.lstat(entry.path).st_size for entry in entries)

    def hold_to_cap(self):
        """Writes prebuild-calls.txt and leaves out the largest reports until the folder holds at most the cap."""
        reports = {path: os.lstat(path).st_size for path in self.folder.glob("cargo-*.html")}
        dropped = []
        while True:
            note = [f"timing reports left out to stay under {PREBUILD_TIMINGS_CAP >> 20} MB: cargo "
                    f"{', '.join(sorted(dropped))}"] if dropped else []
            text = "".join(f"{line}\n" for line in self.calls + note).encode("utf-8")
            if not reports or len(text) + sum(reports.values()) <= PREBUILD_TIMINGS_CAP:
                break
            largest = max(reports, key=reports.get)
            largest.unlink()
            del reports[largest]
            dropped.append(largest.stem.removeprefix("cargo-"))
        (self.folder / "prebuild-calls.txt").write_bytes(text)

    def measure_target(self):
        """The build folder's size line and the disk's free space, after the turn and only when the prebuild ended
        normally: a cancelled job does not wait on du. A slow or failed du leaves its line out (TARGET_SIZES_TIMEOUT)."""
        if self.on:
            target = Path(self.environment["CARGO_TARGET_DIR"])
            for line in (report(lambda: describe_target_sizes(target_sizes(target))),
                         report(lambda: describe_free_disk(target))):
                if line:
                    self.calls.append(line)

    def finish(self):
        """Holds the working folder to PREBUILD_TIMINGS_CAP, checks it holds only regular files of the two kinds,
        then publishes it; anything failing publishes nothing."""
        if not self.on:
            return
        try:
            self.hold_to_cap()
            with os.scandir(self.folder) as entries:
                for entry in entries:
                    if not entry.is_file(follow_symlinks=False) or not PREBUILD_TIMINGS_NAMES.fullmatch(entry.name):
                        raise ValueError(f"{entry.name} does not belong in it")
            if self.size() > PREBUILD_TIMINGS_CAP:
                raise ValueError(f"over {PREBUILD_TIMINGS_CAP >> 20} MB")
            os.rename(self.folder, self.published)
            # The upload step's signal: it uploads its own fixed path only when this run published it. A fixed value:
            # cargo and the harnesses inherit GITHUB_OUTPUT, so the step trusts nothing else in the output.
            if os.environ.get("GITHUB_OUTPUT"):
                with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                    output.write("prebuild_timings=ready\n")
        except Exception as error:
            self.fail("could not finish, no timings published", error)
            self.discard()

    def discard(self):
        self.on = False
        try:
            remove_collection(self.folder)
        except Exception:
            pass


def describe_call_sccache(before, after):
    if not before or not after or any(after[count] < before[count] for count in before):  # restarted server
        return "not in use"
    return f"{after['hits'] - before['hits']} hits, {after['misses'] - before['misses']} misses"


LARGE_OUTPUT = 64 << 20
# Vanilla outputs above this are deleted after a pass too: rerunning those few oracles (12 harnesses on the Mac
# mini's runner) costs less than the 26 GB they held in every checkout; smaller ones stay for oracle reuse.
KEPT_ORACLE_OUTPUT = 256 << 20
OWN_DIRECTORIES = {"parity-target", "parity-runner", "rea", "logs", "gate"}


def outputs_listing(name, fresh=False):
    path = STATE_DIR / "oracle-outputs" / f"{name}.txt"
    path.parent.mkdir(parents=True, exist_ok=True)
    if fresh:
        path.write_text("")
    return path


def clear_large_outputs(name, trace):
    """After a pass, delete the large files a harness regenerates on every run.

    Harness outputs reach gigabytes and used to stay in every worktree. Vanilla
    oracle outputs under KEPT_ORACLE_OUTPUT are kept, since reusing an oracle
    run needs them in place; everything else large under the harness's .local
    directories (`<name>...` or `rust-<name>-parity`) is rebuilt on its next run."""
    if base_name(name) == "datafix":
        # Sources, downloads, runtimes and other shards' live worlds all share one
        # root. The harness removes its own disposable copies under the source
        # locks. By now even those paths may belong to a new run.
        return
    local = LOCAL.resolve()
    keep = {os.path.realpath(line) for line in outputs_listing(name).read_text(encoding="utf-8").splitlines() if line}
    own = name.split("#")[0].replace("_", "-")
    directories = set()
    for command in trace["commands"]:
        for argument in command[1:]:
            path = Path(os.path.realpath(argument if os.path.isabs(argument) else ROOT / argument))
            try:
                top = path.relative_to(local).parts[0]
            except (ValueError, IndexError):
                continue
            # Only the harness's own directory: another harness running beside it may be writing
            # large files in a directory this one merely read (decorated_region compiles its oracle
            # into chunk-generation-parity while chunk_generation writes its dumps there).
            if top not in OWN_DIRECTORIES and (top.startswith(own) or top == f"rust-{own}-parity"):
                directories.add(local / top)
    for directory in directories:
        for file in (directory.rglob("*") if directory.is_dir() else []):
            try:
                size = file.stat().st_size if file.is_file() and not file.is_symlink() else 0
                if size >= LARGE_OUTPUT and (str(file) not in keep or size > KEPT_ORACLE_OUTPUT):
                    file.unlink()
            except OSError:
                pass


def publish(name, record):
    """Share a pass, so any worktree with the same inputs can reuse it."""
    if record["status"] != "pass" or "key" not in record:
        return
    for path, data in ((SHARED / "passes" / name / f"{record['key']}.json", record),
                       (SHARED / "dependencies" / f"{name}.json",
                        {k: record[k] for k in ("dependencies", "artifacts", "tests") if k in record})):
        path.parent.mkdir(parents=True, exist_ok=True)
        temporary = path.with_name(f"{path.name}.{os.getpid()}.tmp")
        temporary.write_text(json.dumps(data))
        temporary.replace(path)


def machine_slot():
    """One of MACHINE_JOBS lock files shared by every runner on this machine, or None if all are taken."""
    slots = SHARED / "slots"
    slots.mkdir(parents=True, exist_ok=True)
    for index in range(MACHINE_JOBS):
        handle = open(slots / f"{index}.lock", "w")
        if file_lock.lock(handle, wait=False):
            return handle
        handle.close()
    return None


def memory_available():
    """Bytes the system can give harnesses now: MemAvailable on Linux, free and reclaimable pages on macOS."""
    meminfo = Path("/proc/meminfo")
    if meminfo.exists():
        for line in meminfo.read_text(encoding="utf-8").splitlines():
            if line.startswith("MemAvailable:"):
                return int(line.split()[1]) * 1024
    try:
        text = subprocess.run(["vm_stat"], capture_output=True, text=True).stdout
        page = int(re.search(r"page size of (\d+) bytes", text).group(1))
        pages = sum(int(re.search(rf"^{label}:\s+(\d+)", text, re.MULTILINE).group(1))
                    for label in ("Pages free", "Pages inactive", "Pages speculative", "Pages purgeable"))
        return pages * page
    except (OSError, AttributeError, ValueError):
        return 16 << 30


REMOTE_LOCAL_JOBS = 3  # harnesses at once here while other machines take the rest
REMOTE_LOCAL_PEAK = 800 << 20  # heavier harnesses are left to them
MEMORY_RESERVE = 2 << 30  # what admission leaves free here, for the person at the screen


def default_local_jobs(remote=False):
    """Harnesses at once on this machine: PARITY_LOCAL_JOBS, else a third of its threads (3 when other machines
    help), within the fleet's budget ($FLEET_LOAD_JOBS)."""
    if os.environ.get("PARITY_LOCAL_JOBS"):
        return int(os.environ["PARITY_LOCAL_JOBS"])
    jobs = REMOTE_LOCAL_JOBS if remote else max(1, (os.cpu_count() or 4) // 3)
    if os.environ.get("FLEET_LOAD_JOBS", "").isdigit():
        jobs = min(jobs, max(1, int(os.environ["FLEET_LOAD_JOBS"])))
    return jobs


def outcome(name, script, passed, elapsed, trace_path, hasher=None):
    """The record of a finished harness, from its trace. With a hasher, also the content hash of each dependency."""
    record = {"status": "pass" if passed else "fail", "seconds": round(elapsed, 1),
              "finished": time.strftime("%Y-%m-%dT%H:%M:%S"), "host": HOST}
    try:
        trace = json.loads(Path(trace_path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        trace = None  # killed before writing it, or the disk was full: the pass can't be keyed
    if trace:
        record["dependencies"], record["artifacts"] = dependencies(trace, harness_settings(script).get("PARITY_RUST_SCOPE"))
        record["tests"] = cargo_tests(trace["commands"])
        if "peak_bytes" in trace:
            record["peak_bytes"] = trace["peak_bytes"]
        if passed:
            clear_large_outputs(name, trace)
        if hasher is not None:
            record["hashes"] = {path: hasher(ROOT / path)
                                for path in {*record["dependencies"], *group_files(record["dependencies"])}}
    else:
        record["dependencies"], record["artifacts"], record["tests"] = [], [], []
    return record


class LocalExecutor:
    """Runs harnesses on this machine, within its job count, memory budget and the machine-wide slots."""

    def __init__(self, jobs, memory_budget, timeout, max_peak=None):
        self.name, self.jobs, self.memory_budget, self.timeout = HOST, jobs, memory_budget, timeout
        self.max_peak = max_peak  # set while other machines can take heavier harnesses
        self.running = {}
        self.solo = set()  # harnesses that run alone here (solo_harnesses)
        self.builds = {}  # Windows: {harness: executables(...)}, see clashes
        self.dead = False  # this machine never drops out, unlike a remote host
        self.available, self.measured = 0, 0.0
        self.decisions = None  # where the shim notes its decisions: the coordinating runner's, not a worker's
        # Salts the call ids in those notes, so they say which calls are the same within a run and nothing else.
        self.run_salt = os.urandom(16).hex()
        (STATE_DIR / "logs").mkdir(parents=True, exist_ok=True)
        (STATE_DIR / "traces").mkdir(parents=True, exist_ok=True)

    def free(self):
        if any(harness_of(label) in self.solo for label in self.running):
            return 0
        return self.jobs - len(self.running)

    def accepts(self, name):
        # A solo harness waits until nothing else runs here; the others fill the slots meanwhile, so solo ones
        # run last, alone.
        return (name not in self.solo or not self.running) and not self.clashes(name)

    def clashes(self, name):
        """Whether the harness builds a program a running harness built too, with another package or feature
        selection. Cargo on Windows names a program in deps/ without the hash that keeps such builds apart elsewhere,
        so the second build relinks the very file the first harness runs, and Windows refuses ("Access is denied").
        Builds with the same selection find it fresh and leave it alone."""
        mine = self.builds.get(name, {})
        return any(mine.get(program, how) != how for label in self.running
                   for program, how in self.builds.get(harness_of(label), {}).items())

    def fits(self, expected, only_here=True):
        """Admission by recorded peak, within the budget and leaving MEMORY_RESERVE of what is free now.
        only_here: no other machine can take this harness."""
        if self.max_peak is not None and expected > self.max_peak and not only_here:
            return False
        if time.monotonic() - self.measured > 1:
            self.available, self.measured = memory_available(), time.monotonic()
        if not self.running and (self.max_peak is None or only_here):
            return True  # alone, it must run anyway
        return sum(item["expected"] for item in self.running.values()) + expected <= self.memory_budget \
            and self.available - expected >= MEMORY_RESERVE

    def start(self, name, script, reuse, expected, shard=None):
        self.measured = 0.0  # measure again before the next start
        slot = machine_slot()
        if slot is None:
            return False  # other runners on this machine hold every slot
        trace = STATE_DIR / "traces" / f"{name}.json"
        trace.unlink(missing_ok=True)
        log = (STATE_DIR / "logs" / f"{name}.log").open("w")
        environment = run_environment(reuse)
        # A game the harness starts logs into HORIZON_HOME, which is a real player's folder when it is unset
        # (lab.game_env keeps this one).
        game_home = STATE_DIR / "game-home" / name
        shutil.rmtree(game_home, ignore_errors=True)
        game_home.mkdir(parents=True)
        environment.setdefault("HORIZON_HOME", str(game_home))
        environment["PARITY_SHIM_OUTPUTS"] = str(outputs_listing(name, fresh=True))
        if self.decisions:
            environment.update(PARITY_SHIM_DECISIONS=str(self.decisions), PARITY_SHIM_HARNESS=name,
                               PARITY_SHIM_RUN=self.run_salt)
        environment.pop("PARITY_SHARD", None)
        if shard:
            environment["PARITY_SHARD"] = shard
        # stdin from /dev/null: tools/parity_shim.py never reuses an oracle run that reads a pipe, and CI runners
        # (and --worker's ssh) give the runner one, which kept oracle reuse off on CI. Whatever the harness starts
        # ends with it (tools/process_tree.py).
        process = process_tree.popen([sys.executable, str(Path(__file__)), "--trace", str(trace), str(script)],
                                     cwd=ROOT, env=environment, stdin=subprocess.DEVNULL, stdout=log,
                                     stderr=subprocess.STDOUT)
        self.running[name] = {"process": process, "started": time.monotonic(), "log": log, "expected": expected,
                              "slot": slot, "script": script}
        return True

    def poll(self):
        """(name, script, passed, seconds, trace path) of each harness that finished or timed out."""
        finished = []
        for name, item in list(self.running.items()):
            process, elapsed = item["process"], time.monotonic() - item["started"]
            if not process_tree.ended(process) and elapsed < self.timeout:
                continue
            if process.returncode is None:
                process_tree.kill(process)
                process.wait()
                process_tree.ended(process)
                print(f"--- {name}: timed out after {self.timeout}s", file=item["log"])
            item["log"].close()
            item["slot"].close()
            del self.running[name]
            finished.append((name, item["script"], process.returncode == 0, elapsed, STATE_DIR / "traces" / f"{name}.json"))
        return finished

    def stop(self):
        for item in self.running.values():
            process_tree.kill(item["process"])


def host_config():
    """tools/parity_hosts.json: the machines harnesses can run on, and the harnesses that must stay local."""
    path = ROOT / "tools" / "parity_hosts.json"
    return json.loads(path.read_text(encoding="utf-8")) if path.exists() else {"default": [], "hosts": {}, "local_only": {}}


class RemoteExecutor:
    """Runs harnesses on another machine through `parity.py --worker` over ssh.

    The worktree (minus .git, .local, target and ignored files) is mirrored to
    <root>/remote/<this host><this path> there; its .local links to the vanilla
    data in <root>/shared-local. The worker builds the probes and runs each
    harness it is sent under the same tracer; results come back with the
    content hash of every dependency, so the pass is keyed on exactly what ran."""

    def __init__(self, name, config, artifacts, local_only, timeout, tests=()):
        import threading
        self.name, self.config, self.local_only, self.timeout = name, config, set(local_only), timeout
        self.jobs, self.memory_budget, self.ready, self.dead = 0, 0, False, False
        self.running, self.events, self.backoff = {}, [], 0.0
        self.lock = threading.Lock()
        self.process = None
        self.mirror = f"{config['root']}/remote/{HOST}{str(ROOT).replace('/', '-')}"
        threading.Thread(target=self._connect, args=(artifacts, tests), daemon=True).start()

    def _log(self, text):
        print(f"[{self.name}] {text}", flush=True)

    def _connect(self, artifacts, tests=()):
        import shlex
        ssh = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=30", self.config["ssh"]]
        started = time.monotonic()
        shared = f"{self.config['root']}/shared-local"
        try:
            mkdir = subprocess.run([*ssh, f"mkdir -p {shlex.quote(self.mirror)}"], capture_output=True, text=True)
        except OSError as error:
            self._log(f"unreachable, running everything here: {error}")
            self.dead = True
            return
        if mkdir.returncode:
            self._log(f"unreachable, running everything here: {mkdir.stderr.strip()[-300:]}")
            self.dead = True
            return
        try:
            sync = subprocess.run(
                ["rsync", "-a", "--delete", "--filter=:- .gitignore", "--exclude=/.git", "--exclude=/.local", "--exclude=/target",
                 "--exclude=__pycache__", "-e", " ".join(ssh[:-1]), f"--rsync-path={self.config.get('rsync', 'rsync')}",
                 f"{ROOT}/", f"{self.config['ssh']}:{self.mirror}/"], capture_output=True, text=True)
        except OSError as error:
            self._log(f"sync failed, running everything here: {error}")
            self.dead = True
            return
        if sync.returncode:
            self._log(f"sync failed, running everything here: {sync.stderr.strip()[-300:]}")
            self.dead = True
            return
        environment = " ".join(f"{key}={shlex.quote(str(value))}" for key, value in self.config.get("environment", {}).items())
        command = (f"{self.config.get('setup', 'true')} && cd {shlex.quote(self.mirror)} && "
                   f"exec nice -n {int(self.config.get('nice', 0))} env PARITY_MACHINE_JOBS={self.config.get('jobs', 8)} "
                   f"{environment} {self.config.get('python', 'python3')} tools/parity.py --worker {shlex.quote(shared)}")
        try:
            self.process = subprocess.Popen([*ssh, f"{self.config.get('shell', 'sh -c')} {shlex.quote(command)}"],
                                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
        except OSError as error:
            self._log(f"worker failed to start, running everything here: {error}")
            self.dead = True
            return
        self._send({"prebuild": artifacts, "tests": list(tests), "timeout": self.timeout})
        self._log(f"synced in {time.monotonic() - started:.0f}s, building probes...")
        for line in self.process.stdout:
            try:
                message = json.loads(line)
            except ValueError:
                continue
            with self.lock:
                if "hello" in message:
                    hello = message["hello"]
                    self.jobs = min(self.config.get("jobs", hello["jobs"]), hello["jobs"])
                    self.memory_budget = hello["memory"]
                    self.ready = True
                    if not hello["built"]:
                        self._log("probe build failed; harnesses will report their own build errors:\n"
                                  + printable(hello["errors"][-2000:]))
                    self._log(f"ready after {time.monotonic() - started:.0f}s: {self.jobs} harnesses at once, "
                              f"{self.memory_budget / (1 << 30):.0f} GB")
                else:
                    self.events.append(message)
        with self.lock:
            self.dead = True

    def _send(self, message):
        try:
            self.process.stdin.write(json.dumps(message) + "\n")
            self.process.stdin.flush()
        except (OSError, ValueError, AttributeError):
            self.dead = True

    def free(self):
        if not self.ready or self.dead or time.monotonic() < self.backoff:
            return 0
        return self.jobs - len(self.running)

    def accepts(self, name):
        return base_name(name) not in self.local_only and base_name(name) not in self.config.get("exclude", {})

    def fits(self, expected, only_here=False):
        return not self.running or sum(self.running.values()) + expected <= self.memory_budget

    def start(self, name, script, reuse, expected, shard=None):
        self.running[name] = expected
        self._send({"run": name, "script": str(Path(script).relative_to(ROOT)), "reuse": reuse, "expected": expected,
                    "shard": shard})
        return True

    def poll(self):
        """Finished harnesses, as (name, record or None): None means it must run elsewhere."""
        with self.lock:
            events, self.events = self.events, []
            dead = self.dead
        finished = []
        for message in events:
            name = message.get("done") or message.get("rejected")
            if name not in self.running:
                continue
            del self.running[name]
            if "rejected" in message:
                self.backoff = time.monotonic() + 5  # other runners hold the remote machine's slots
                finished.append((name, None))
            else:
                (STATE_DIR / "logs").mkdir(parents=True, exist_ok=True)
                (STATE_DIR / "logs" / f"{name}.log").write_text(message.get("log", ""))
                finished.append((name, message["record"]))
        if dead and self.running:
            self._log("connection lost; its harnesses run elsewhere")
            finished += [(name, None) for name in self.running]
            self.running = {}
        return finished

    def stop(self):
        if self.process and self.process.poll() is None:
            try:
                self.process.stdin.close()
            except OSError:
                pass
            try:
                self.process.wait(timeout=30)
            except subprocess.TimeoutExpired:
                self.process.kill()


def key_from(record, hashes, environment):
    """key() over the content hashes a remote machine recorded for each dependency."""
    return key(record, lambda path: hashes.get(str(Path(path).relative_to(ROOT)), "missing"), environment)


def harness_of(label):
    """The harness a queue entry runs: food~2 is the second round of food."""
    return label.split("~")[0]


def keep_first_log(label):
    """Move a harness's log aside before its retry writes a new one; returns where it went."""
    log = STATE_DIR / "logs" / f"{label}.log"
    kept = log.with_name(f"{label}.first-run.log")
    try:
        log.replace(kept)
    except OSError:
        return log  # a remote host's run: its log stays on that machine
    return kept


def run(selected, state, hasher, environment_digest, executors, reuse_oracles, rounds=None, known_flaky=None):
    """Run the selected harnesses on the executors. rounds: how many times each must run (default once); its runs
    must agree, and a harness that both passes and fails is reported as flaky and recorded as failing.
    known_flaky ({name: reason}, the differences registry's known-flaky entries): such a harness that fails its
    single round is recorded as failed at once and runs once more, from scratch, as a diagnostic; its record keeps
    `retried` and `retry_status` (the first run's log is kept beside its own)."""
    records = state["harnesses"]
    rounds = rounds or {}
    known_flaky = known_flaky or {}
    second_chance = set()  # known flaky harnesses that already failed once in this run
    # Longest first, so the slow harnesses don't start last; a harness's later rounds after its first.
    queue = sorted((name if index == 1 else f"{name}~{index}" for name in selected for index in range(1, rounds.get(name, 1) + 1)),
                   key=lambda label: (-records.get(harness_of(label), {}).get("seconds", 1e9), label))
    results, retried, busy, done = {}, set(), {}, {}
    encoded = {}
    retry_status, cleared_reuse = {}, set()
    home = {}  # where a harness's first round ran: its later rounds run there too, reusing its oracle results
    started_all = time.monotonic()
    local = executors[-1]
    while queue or busy:
        # Remote machines first: they take the longest harnesses and leave this one lighter.
        for executor in executors:
            while queue and executor.free() > 0:
                # Rounds of one harness share its output directories: never two at once on one machine.
                here = {harness_of(label) for label, (other, _) in busy.items() if other is executor}
                pick = next((label for label in queue if harness_of(label) not in here and executor.accepts(harness_of(label))
                             and (label == harness_of(label) or home.get(harness_of(label), executor) in (executor, None)
                                  or home[harness_of(label)].dead)
                             and executor.fits(records.get(harness_of(label), {}).get("peak_bytes", DEFAULT_MEMORY),
                                               not any(other.accepts(harness_of(label)) and not other.dead
                                                       for other in executors[:-1]))), None)
                if pick is None:
                    break
                name = harness_of(pick)
                # A retry runs the oracle again too: it may be the side that failed (mob_ai's heap).
                reuse = reuse_oracles and records.get(name, {}).get("oracle_reuse", True) and pick not in retried \
                    and name not in second_chance
                if not executor.start(pick, selected[name], reuse, records.get(name, {}).get("peak_bytes", DEFAULT_MEMORY),
                                      SHARDS.get(name)):
                    break
                queue.remove(pick)
                busy[pick] = (executor, reuse)
                home.setdefault(name, executor)
        if executors[:-1] and all(executor.dead for executor in executors[:-1]) and local.max_peak is not None:
            # Every other machine is gone: this one runs everything.
            local.max_peak, local.jobs = None, max(local.jobs, default_local_jobs())
        time.sleep(0.2)
        finished = []
        for executor in executors:
            if isinstance(executor, LocalExecutor):
                for label, script, passed, elapsed, trace in executor.poll():
                    finished.append((label, outcome(label, script, passed, elapsed, trace)))
            else:
                finished += executor.poll()
        for label, record in finished:
            executor, reused = busy.pop(label)
            name = harness_of(label)
            if record is None:
                queue.insert(0, label)
                continue
            passed = record["status"] == "pass"
            where = "" if executor is local else f" on {executor.name}"
            if label in retried:
                # Diagnostic fresh rerun after an oracle-reuse failure: never replaces the failure with a pass.
                print(f"fresh rerun {label}: {'passed' if passed else 'failed'} {record['seconds']:.0f}s{where}",
                      flush=True)
                retry_status[name] = "pass" if passed else "fail"
                if passed:
                    cleared_reuse.add(name)
                if name in results:
                    results[name]["retried"] = "reused oracle results"
                    results[name]["retry_status"] = retry_status[name]
                    if passed:
                        results[name]["oracle_reuse"] = False
                    save_state(state, encoded)
                continue
            if name in second_chance:
                # Diagnostic second run for a known flaky harness: never replaces the failure with a pass.
                print(f"flaky rerun {label}: {'passed' if passed else 'failed'} {record['seconds']:.0f}s{where}",
                      flush=True)
                retry_status[name] = "pass" if passed else "fail"
                results[name]["retried"] = "known flaky"
                results[name]["retry_status"] = retry_status[name]
                save_state(state, encoded)
                continue
            prev_status = records.get(name, {}).get("status")
            flaky_retry = rounds.get(name, 1) == 1 and base_name(name) in known_flaky
            record["oracle_reuse"] = records.get(name, {}).get("oracle_reuse", True) and name not in cleared_reuse
            hashes = record.pop("hashes", None)
            if record["dependencies"]:
                record["key"] = key_from(record, hashes, environment_digest) if hashes is not None else \
                    key(record, hasher, environment_digest)
            tail = "" if passed else f"  ({STATE_DIR / 'logs' / (label + '.log')})"
            print(f"{'PASS' if passed else 'FAIL'} {label} {record['seconds']:.0f}s{where}{tail}", flush=True)
            done.setdefault(name, []).append(record)
            if not passed and reused and label == name and prev_status != "fail" and not flaky_retry:
                # A new failure might come from a reused oracle result: run it again from scratch as a diagnostic so a
                # fresh pass clears oracle reuse for next time, while the failure itself stands. Later rounds reuse
                # what the first just validated, so their failures count (a flaky harness). A known flaky harness
                # gets its own diagnostic rerun below instead, which keeps reusing oracle results afterwards.
                retried.add(label)
                queue.insert(0, label)
                if os.environ.get("PARITY_KEEP_FIRST_LOGS") == "1":
                    # A hosted runner (parity-hosted.yml) keeps nothing else: the first run's log is the only
                    # evidence of why it failed.
                    keep_first_log(label)
                print(f"retry {label} without reused oracle results (diagnostic only; failure stands)", flush=True)
            if len(done[name]) < rounds.get(name, 1):
                continue
            runs = done.pop(name)
            record = dict(runs[0], status="pass" if all(run["status"] == "pass" for run in runs) else "fail",
                          rounds=len(runs))
            record["oracle_reuse"] = records.get(name, {}).get("oracle_reuse", True) and name not in cleared_reuse
            if runs[0]["status"] != "pass" and flaky_retry:
                second_chance.add(name)
                first_log = keep_first_log(label)
                print(f"RETRIED {name}: failed, and it is a known flaky harness ({known_flaky[base_name(name)]}): "
                      f"running it once more as a diagnostic (failure stands; first run's log: {first_log})", flush=True)
                queue.insert(0, label)
                record["retried"] = "known flaky"
            elif any(harness_of(rl) == name for rl in retried):
                record["retried"] = "reused oracle results"
            if name in retry_status:
                record["retry_status"] = retry_status[name]
            if len({run["status"] for run in runs}) > 1:
                record["flaky"] = [run["status"] for run in runs]
                print(f"FLAKY {name}: {', '.join(record['flaky'])} in {len(runs)} runs", flush=True)
            records[name] = record
            # A completed run supersedes any standalone failure from before the alias existed.
            for alias, target in ALIASES.items():
                if target == name:
                    records.pop(alias, None)
            results[name] = record
            save_state(state, encoded)
            publish(name, record)
    return results, time.monotonic() - started_all


def exit_on_termination():
    """SIGTERM and SIGHUP (a cancelled CI job, a dropped ssh) end this process through its finally blocks, which stop
    the running harnesses. Each runs in its own session, so without that they, and the vanilla servers they started,
    outlive it (orphans of days were found on the Mac mini's runners, 2026-10-26). Windows has no SIGHUP; there each
    harness's job ends with this process however it ends (tools/process_tree.py)."""
    for name in ("SIGTERM", "SIGHUP"):
        if hasattr(signal, name):
            signal.signal(getattr(signal, name), lambda received, _frame: sys.exit(128 + received))


def worker_main(shared_local):
    """`parity.py --worker SHARED_LOCAL`: run harnesses sent as JSON lines on stdin, answer on stdout."""
    import queue as queues
    import threading
    global SHARED
    LOCAL.mkdir(exist_ok=True)
    shared_local = Path.home() / Path(shared_local).expanduser()  # relative paths are from the home directory
    for entry in sorted(shared_local.iterdir()) if shared_local.is_dir() else []:
        if entry.is_dir() and entry.name not in {"parity-shared", "datafix"} and not (LOCAL / entry.name).exists():
            (LOCAL / entry.name).symlink_to(entry)
    if not os.environ.get("PARITY_SHARED"):
        SHARED = (LOCAL / "minecraft").resolve().parent / "parity-shared"
    inbox = queues.Queue()

    def read():
        for line in sys.stdin:
            inbox.put(json.loads(line))
        inbox.put(None)

    threading.Thread(target=read, daemon=True).start()
    channel = sys.stdout
    sys.stdout = sys.stderr  # nothing else may write to the protocol channel

    def send(message):
        channel.write(json.dumps(message) + "\n")
        channel.flush()

    first = inbox.get()
    if first is None:
        return 0
    state = load_state()
    hasher = Hasher(state["hashes"])
    process_tree.start_build_server()  # before any build here: the probe build's would start it otherwise
    tests = first.get("tests", [])
    built, errors = prebuild(first["prebuild"], default_build_jobs(), tests) if first["prebuild"] or tests \
        else (True, "")
    executor = LocalExecutor(MACHINE_JOBS, int(memory_available() * 0.75), first["timeout"])
    send({"hello": {"jobs": MACHINE_JOBS, "memory": executor.memory_budget, "built": built, "errors": errors[-4000:]}})
    try:
        return serve(executor, inbox, queues.Empty, send, state, hasher)
    finally:
        executor.stop()


def serve(executor, inbox, empty, send, state, hasher):
    """The worker's loop: start what the coordinating runner sends, report what finished, until its stdin ends."""
    while True:
        try:
            message = inbox.get(timeout=0.2)
        except empty:
            message = False
        if message is None:
            save_state(state)
            return 0
        if message:
            # Other runners may share this machine: take a slot only while memory allows.
            reserve = message["expected"] + (4 << 30)
            if (executor.running and memory_available() < reserve) or \
                    not executor.start(message["run"], ROOT / message["script"], message["reuse"], message["expected"],
                                       message.get("shard")):
                send({"rejected": message["run"]})
        for name, script, passed, elapsed, trace in executor.poll():
            record = outcome(name, script, passed, elapsed, trace, hasher)
            log = (STATE_DIR / "logs" / f"{name}.log").read_bytes()[-(8 << 20):].decode(errors="replace")
            send({"done": name, "record": record, "log": log})
            save_state(state)


def stale(name, state, hasher, environment):
    record = state["harnesses"].get(name)
    if record and record.get("status") == "pass" and "key" in record and key(record, hasher, environment) == record["key"]:
        return False
    # Passed elsewhere with the same inputs? Try this worktree's and the shared dependency lists.
    candidates = [record] if record and record.get("dependencies") else []
    template = SHARED / "dependencies" / f"{name}.json"
    if template.exists():
        candidates.append(json.loads(template.read_text(encoding="utf-8")))
    for candidate in candidates:
        shared = SHARED / "passes" / name / f"{key(candidate, hasher, environment)}.json"
        if shared.exists():
            state["harnesses"][name] = dict(json.loads(shared.read_text(encoding="utf-8")), shared=True)
            return False
    return True


def command_line_arguments(line):
    """A Windows command line split as programs split it (CommandLineToArgvW): list2cmdline's inverse."""
    import ctypes
    from ctypes import wintypes
    shell32 = ctypes.WinDLL("shell32")
    shell32.CommandLineToArgvW.restype = ctypes.POINTER(wintypes.LPWSTR)
    shell32.CommandLineToArgvW.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_int)]
    count = ctypes.c_int()
    argv = shell32.CommandLineToArgvW(line, ctypes.byref(count))
    if not argv:
        return [line]
    try:
        return [argv[index] for index in range(count.value)]
    finally:
        ctypes.windll.kernel32.LocalFree(argv)


def trace_main(output, script, arguments):
    """Run one harness and record what it read and executed."""
    import atexit
    import runpy
    try:
        import resource
    except ImportError:  # Windows: no peak to report, the scheduler assumes DEFAULT_MEMORY
        resource = None
    read, commands = set(), []

    def audit(event, details):
        if event == "open":
            path, mode = details[0], details[1]
            if isinstance(path, (str, bytes, os.PathLike)) and (mode is None or "r" in str(mode) and "+" not in str(mode)):
                read.add(os.fsdecode(path))
        elif event == "subprocess.Popen":
            arguments_ = details[1]
            if os.name == "nt" and isinstance(arguments_, str):
                # Windows audits the command line Popen built from the list (list2cmdline), not the list.
                arguments_ = command_line_arguments(arguments_)
            arguments_ = [arguments_] if isinstance(arguments_, (str, bytes, os.PathLike)) else list(arguments_ or [])
            commands.append([os.fsdecode(a) if isinstance(a, (bytes, os.PathLike)) else str(a) for a in arguments_])

    def write():
        modules = [getattr(module, "__file__", None) for module in list(sys.modules.values())]
        trace = {
            "modules": sorted({m for m in modules if m and inside(m, ROOT)}),
            "read": sorted(path for path in read if os.path.isabs(path) or not path.startswith("<")),
            "commands": commands,
        }
        if resource:
            peak = max(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss, resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
            peak //= 1024 if sys.platform == "darwin" else 1  # bytes on macOS, KiB elsewhere
            trace["peak_bytes"] = peak * 1024
        Path(output).write_text(json.dumps(trace))

    atexit.register(write)
    sys.addaudithook(audit)
    sys.argv = [script, *arguments]
    sys.path.insert(0, str(Path(script).parent))
    runpy.run_path(script, run_name="__main__")


# Files every harness's result depends on (part of environment_key): a change to one affects them all.
SHARED_INPUTS = {"research-lock.json", "Cargo.lock"}
# Manifest sections that say what a crate is and where its targets are, not what it builds with.
MANIFEST_SECTION_KEPT = re.compile(r"\[\[?(?:package|lib|bin|example|test|bench|lints|badges)\b[^\]]*\]\]?$")
WORKSPACE_CRATE = r"(horizon[\w-]*|cargo-horizon-mod|xtask)"
# A workspace crate named as a dependency (by path, or from the workspace's own table) without choosing its features,
# or listed as a member.
WORKSPACE_LINE = re.compile(WORKSPACE_CRATE + r'\s*=\s*(?:\{(?![^}]*\bfeatures\b)[^}]*\b(?:path|workspace)\s*=[^}]*\}|true)'
                            r'|' + WORKSPACE_CRATE + r'\.workspace\s*=\s*true|"crates/[^"]+",?')
# A workspace crate named as a dependency with some of its features turned on.
WORKSPACE_FEATURES = re.compile(WORKSPACE_CRATE + r'\s*=\s*\{(?=[^}]*\b(?:path|workspace)\s*=)(?![^}]*default-features)'
                                r'[^}]*\bfeatures\s*=\s*\[([^\]]*)\][^}]*\}')


def git_show(base, path):
    """path's content at commit base, or None where it didn't exist."""
    result = subprocess.run(["git", "show", f"{base}:{path}"], cwd=ROOT, capture_output=True, text=True)
    return result.stdout if result.returncode == 0 else None


# A TOML line up to its comment: a "#" inside a basic ("...", with escapes) or literal ('...') string is kept.
MANIFEST_COMMENT = re.compile(r'''^((?:[^#"']|"(?:[^"\\]|\\.)*"|'[^']*')*).*$''')


def manifest_lines(text):
    """A Cargo.toml's lines that decide what is built: (section, line) pairs, without its package's identity and
    targets, comments, or workspace crates (whose code counts through its own sources)."""
    lines, section = set(), ""
    name = re.search(r'^\[package\][^\[]*?^name\s*=\s*"([^"]+)"', text or "", re.M | re.S)
    for raw in (text or "").splitlines():
        line = re.sub(r"\s+", " ", MANIFEST_COMMENT.sub(r"\1", raw) if "#" in raw else raw).strip()
        if not line:
            continue
        if line.startswith("["):
            # A crate's features are its own: the same line in two crates means two things.
            section = f"[features] of {name.group(1) if name else '?'}" if line == "[features]" else line
            continue
        if MANIFEST_SECTION_KEPT.match(section) or WORKSPACE_LINE.fullmatch(line) or \
                section == "[workspace]" and (line.startswith("members =") or line.startswith('"') or line == "]"):
            continue
        lines.add((section, line))
    return lines


def manifest_targets(text):
    """Explicit Cargo target settings keyed by kind and name, with one library per manifest."""
    manifest = tomllib.loads(text)
    targets = {("lib", None): manifest["lib"]} if "lib" in manifest else {}
    for kind in ("bin", "example", "test", "bench"):
        for target in manifest.get(kind, []):
            targets[kind, target["name"]] = target
    return targets


def lock_packages(text):
    """Cargo.lock's packages from a registry or git (with their versions and checksums); workspace crates' entries
    only list what their manifests say."""
    return {block.strip() for block in (text or "").split("[[package]]") if "\nsource = " in block}


def workspace_only_manifests(changed, base):
    """The changed Cargo.lock and Cargo.toml files whose changes only add, remove or move workspace crates (a crate
    split): no external package, version, feature, existing target, or build setting changed across them. Their
    crates' code counts through its own sources, so these files don't make every harness linking the crates rerun."""
    manifests = sorted(path for path in changed if path == "Cargo.lock" or path.endswith("Cargo.toml"))
    if not manifests or base is None:
        return set()
    if "Cargo.lock" in manifests and \
            lock_packages(git_show(base, "Cargo.lock")) != lock_packages((ROOT / "Cargo.lock").read_text(encoding="utf-8")):
        return set()
    before, after = set(), set()
    added_targets, removed_targets = [], []
    new_crate_targets, deleted_crate_targets = [], []
    for path in manifests:
        if path == "Cargo.lock":
            continue
        old = git_show(base, path)
        manifest = ROOT / path
        new = manifest.read_text(encoding="utf-8") if manifest.exists() else None
        try:
            old_targets, new_targets = manifest_targets(old or ""), manifest_targets(new or "")
        except (tomllib.TOMLDecodeError, KeyError, TypeError):
            return set()  # cannot establish that the target definitions are unchanged
        if old is None:
            new_crate_targets.extend(new_targets.items())
        elif new is None:
            deleted_crate_targets.extend(old_targets.items())
        else:
            if any(old_targets[key] != new_targets[key] for key in old_targets.keys() & new_targets.keys()):
                return set()
            added_targets.extend((key, new_targets[key]) for key in new_targets.keys() - old_targets.keys())
            removed_targets.extend((key, old_targets[key]) for key in old_targets.keys() - new_targets.keys())
        before.update(manifest_lines(old))
        after.update(manifest_lines(new))
    # A split can move an unchanged target into a new crate or out of a deleted one.
    # Match each definition once so unrelated additions or removals still select affected harnesses.
    for changes, split_targets in ((removed_targets, new_crate_targets), (added_targets, deleted_crate_targets)):
        for target in changes:
            if target not in split_targets:
                return set()
            split_targets.remove(target)
    # Workspace crates' features that a changed line defines or turns on: they change what compiles of that crate's
    # sources, which is fine only where every source naming them changed too (a split: the crate's files are new).
    gated = set()
    for section, line in before ^ after:
        wanted = WORKSPACE_FEATURES.fullmatch(line)
        if wanted:
            gated |= {(wanted.group(1), feature) for feature in re.findall(r'"([^"]+)"', wanted.group(2))}
        elif section.startswith("[features] of ") and re.fullmatch(r'[\w-]+ = \[(?: ?"[\w-]+",?)*\s*\]', line):
            gated.add((section[len("[features] of "):], line.split(" ", 1)[0]))
        else:
            return set()  # an external package, a feature reaching one ("dep:", "crate/feature"), a build setting
    return set(manifests) if all(feature_sources_changed(crate, feature, changed) for crate, feature in gated) else set()


def feature_sources_changed(crate, feature, changed):
    """Whether every Rust source of workspace crate `crate` that names `feature`, or a feature it turns on, is in
    changed (False where the crate isn't found)."""
    listed = subprocess.run(["git", "ls-files", "*Cargo.toml"], cwd=ROOT, capture_output=True, text=True)
    manifests = [ROOT / path for path in listed.stdout.split()] if listed.returncode == 0 else list(ROOT.rglob("Cargo.toml"))
    for manifest in manifests:
        text = manifest.read_text(encoding="utf-8") if manifest.exists() else ""
        if re.search(r'^\[package\][^\[]*?^name\s*=\s*"' + re.escape(crate) + '"', text, re.M | re.S):
            break
    else:
        return False
    if any(not root.is_relative_to(manifest.parent.resolve()) for root in parity_reach.crate_roots(manifest.parent)):
        # A directory-only scan cannot prove that shared external sources changed too.
        return False
    table = re.search(r"^\[features\]\n(.*?)(?=^\[|\Z)", text, re.M | re.S)
    implies = {name: re.findall(r'"([^"]+)"', value) for name, value in
               re.findall(r'^([\w-]+)\s*=\s*\[([^\]]*)\]', table.group(1) if table else "", re.M)}
    names, todo = set(), [feature]
    while todo:
        name = todo.pop()
        if name not in names:
            names.add(name)
            todo += [implied for implied in implies.get(name, []) if "/" not in implied and ":" not in implied]
    named = re.compile(r'feature\s*=\s*"(?:' + "|".join(map(re.escape, sorted(names))) + r')"')
    return all(path.relative_to(ROOT).as_posix() in changed for path in manifest.parent.rglob("*.rs")
               if named.search(path.read_text(encoding="utf-8", errors="replace")))


def changed_files(ref):
    """Changed files since the merge base (committed or not), including both sides of renames; None without a base."""
    def git(*arguments):
        result = subprocess.run(["git", *arguments], cwd=ROOT, capture_output=True)
        return result.stdout.decode("utf-8") if result.returncode == 0 else None
    base = git("merge-base", "HEAD", ref)
    if not base:
        return None
    return set(filter(None, (git("diff", "--name-only", "--no-renames", "-z", base.strip()) or "").split("\0"))) | \
        set(filter(None, (git("ls-files", "--others", "--exclude-standard", "-z") or "").split("\0")))


def canonical_dependency_path(path: str) -> str:
    """Normalize legacy Windows paths without changing their narrowed-root annotation."""
    prefix, separator, suffix = path.partition(KEEP)
    return prefix.replace("\\", "/") + separator + suffix


def changed_aliases(found, changed):
    """An imported phase counts as a harness edit even before the first dependency trace."""
    return {target for alias, target in ALIASES.items()
            if target in found and f"tools/test_{alias}_parity.py" in changed}


def changed_harnesses(found, records, ref):
    """Harnesses new or changed since the merge base of HEAD and ref: their script, or a dependency of theirs that is
    an oracle (Java under mods/horizon/src/test) or a probe (a crate's example or binary), changed or was added."""
    changed = changed_files(ref)
    if changed is None:
        print(f"note: no merge base with {ref}; the flake check repeats nothing", flush=True)
        return set()
    found_changed = changed_aliases(found, changed)
    for name, script in found.items():
        dependencies = map(canonical_dependency_path, records.get(name, {}).get("dependencies", []))
        specific = [path.split(KEEP)[0] for path in dependencies
                    if path.startswith("mods/horizon/src/test/") or "/examples/" in path or "/src/bin/" in path]
        if Path(script).relative_to(ROOT).as_posix() in changed or any(path in changed for path in specific):
            found_changed.add(name)
    return found_changed


def affected_harnesses(found, records, changed, reach=True, base=None):
    """Harnesses the changed files can affect: their script or a recorded dependency (here, or in the shared
    dependency lists) changed, a file every harness depends on changed, or nothing is recorded about them yet.
    With reach, a harness's workspace Rust sources count only if its probes can reach them (tools/parity_reach.py);
    a harness whose probes can't be placed keeps them all. A changed file counts unless, compared with base (a
    commit), only declarations of modules the harness doesn't reach changed (tools/parity_reach.py)."""
    if changed & SHARED_INPUTS:
        return set(found)
    graph, stop = None, frozenset()
    # Parses are keyed by parser version and content, so every worktree sharing the vanilla data shares them.
    cache_path = (SHARED if SHARED.is_dir() else STATE_DIR) / "reach-cache.json"
    if reach and any(path.startswith("crates/") for path in changed):
        try:
            cache = json.loads(cache_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            cache = {}
        graph = parity_reach.SourceGraph(ROOT, rust_code, cache)
        # A changed file that differs in more than its `mod` declarations counts as soon as a harness reaches it,
        # so the search for that harness can stop there.
        stop = frozenset(path for path in changed if parity_reach.is_workspace_rust(path)
                         and parity_reach.declarations_changed(ROOT, path, (), base, True))
    budget, started, over = float(os.environ.get("PARITY_REACH_BUDGET") or 180), time.monotonic(), False
    affected = changed_aliases(found, changed)
    for name, script in found.items():
        record = records.get(name) or {}
        dependencies = record.get("dependencies")
        template = SHARED / "dependencies" / f"{name}.json"
        if dependencies is None and template.exists():
            record = json.loads(template.read_text(encoding="utf-8"))
            dependencies = record.get("dependencies")
        if dependencies is None or Path(script).relative_to(ROOT).as_posix() in changed:
            affected.add(name)
            continue
        dependencies = [canonical_dependency_path(path) for path in dependencies]
        plain = {path.split(KEEP)[0] for path in dependencies}
        hit = (plain & changed) | parity_reach.unrecorded(ROOT, plain, changed)
        # A group file added since the record was made isn't in it: the directory's other files stand for it.
        hit |= {path for path in changed for directory in GROUP_DIRECTORIES
                if path.startswith(directory) and any(known.startswith(directory) for known in plain)}
        if not hit:
            continue
        if graph is None or any(not path.startswith("crates/") for path in hit):
            affected.add(name)  # no narrowing, or a file narrowing always keeps (tools/, Java oracles)
            continue
        if not over and time.monotonic() - started > budget:
            over = True
            print(f"note: choosing harnesses took over {budget:.0f} s (PARITY_REACH_BUDGET): the rest count every "
                  "source their probes link", flush=True)
        if over:
            affected.add(name)
            continue
        narrowed = parity_reach.narrow(dependencies, recorded_artifacts(dict(record, dependencies=dependencies)),
                                      graph, changed, stop)
        if any(path.split(KEEP)[0] in changed and (children is None or parity_reach.declarations_changed(
                ROOT, path.split(KEEP)[0], children, base, whole)) for path, (whole, children) in narrowed.items()):
            affected.add(name)
    if graph is not None:
        saved = graph.saved_cache()
        if len(cache) + len(saved) < 4 * max(len(saved), 1):
            saved = {**cache, **saved}  # other worktrees' versions of the files too, within bounds
        cache_path.parent.mkdir(parents=True, exist_ok=True)
        temporary = cache_path.with_suffix(f".{os.getpid()}.tmp")
        temporary.write_text(json.dumps(saved), encoding="utf-8")
        temporary.replace(cache_path)
    return affected


def platform_skips(config, host=None):
    """Harnesses tools/parity_hosts.json marks as giving different results on this platform, and those this host's
    entry excludes (playhorizon's CI runner runs its own pull request jobs here, not only workers sent to it):
    {name: reason}."""
    skips = {} if sys.platform == "linux" else dict(config.get("linux_only", {}))
    skips.update(config.get("hosts", {}).get(HOST if host is None else host, {}).get("exclude", {}))
    return skips


def known_flaky(config=None):
    """Harnesses with a known-flaky entry in the differences registry (tools/differences/) -- failing now and then
    for a cause not fixed yet: one that fails stays failed and runs once more as a diagnostic, reported as RETRIED.
    {name: reason}. A config still carrying the old "known_flaky" list (a caller's own, in tests) wins."""
    if config is not None and "known_flaky" in config:
        return dict(config["known_flaky"])
    return parity_differences.harness_reasons("known-flaky")


def known_failing(config=None):
    """Harnesses with a known-failing entry in the differences registry (tools/differences/) -- failing on main
    until their issue is fixed ({name: "#issue: why"}): they still run and report, but their failure doesn't fail
    the run, so main's parity-main and the Nightly it gates stay held only by new failures. Without this, one
    regression on main kept every later parity-main red, each run rechecked every merge since the last green one,
    and no Nightly shipped for days (2026-11-15 to 11-17). A config still carrying the old "known_failing" list
    (a caller's own, in tests) wins."""
    if config is not None and "known_failing" in config:
        return dict(config["known_failing"])
    return parity_differences.harness_reasons("known-failing")


def known_entry(name, known):
    """The known_failing entry covering a harness or shard: the shard's own (datafix#2), else its harness's (datafix,
    every shard), else None."""
    return name if name in known else base_name(name) if base_name(name) in known else None


def split_known_failing(results, known):
    """(failures that fail the run, known failing harnesses that failed again, known failing entries all of whose
    harnesses or shards that ran here passed)."""
    failed = sorted(name for name, record in results.items() if record["status"] != "pass")
    blocking = [name for name in failed if known_entry(name, known) is None]
    again = [name for name in failed if known_entry(name, known) is not None]
    passed = sorted({known_entry(name, known) for name, record in results.items()
                     if record["status"] == "pass" and known_entry(name, known) is not None}
                    - {known_entry(name, known) for name in again})
    return blocking, again, passed


def report_known_failing(again, passed, known):
    """Say which known failing harnesses failed again, and which passed here, here and in the CI job's summary."""
    lines = [f"KNOWN FAILING {name}: failed again, not counted ({known[known_entry(name, known)]})" for name in again]
    # A run of some shards only can pass an entry whose other shards still fail: parity-main's full run decides.
    lines += [f"KNOWN FAILING {name} passed here: stale once parity-main passes it too, take its entry off "
              f"the differences registry in tools/differences/ ({known[name]})" for name in passed]
    for line in lines:
        print(line, flush=True)
    if lines and os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            summary.write("### Known failing harnesses (the differences registry)\n" +
                          "".join(f"- {line}\n" for line in lines))


def report_flaky_passed(results, flaky):
    """Say which known-flaky harnesses passed here without needing their retry: stale candidates, here and in
    the CI job's summary. A flaky harness passes without a retry now and then, so one pass here is not proof:
    the line says to take the entry off only if it keeps passing (the scorer's stale rule for the kind)."""
    passed = sorted({base_name(name) for name, record in results.items()
                     if record["status"] == "pass" and not record.get("retried")
                     and base_name(name) in flaky}
                    - {base_name(name) for name, record in results.items()
                       if (record["status"] != "pass" or record.get("retried"))
                       and base_name(name) in flaky})
    lines = [f"KNOWN FLAKY {name} passed here without a retry: stale if it keeps passing, take its entry off "
             f"the differences registry in tools/differences/ ({flaky[name]})" for name in passed]
    for line in lines:
        print(line, flush=True)
    if lines and os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            summary.write("### Known flaky harnesses that passed here (the differences registry)\n" +
                          "".join(f"- {line}\n" for line in lines))
    return passed


def solo_harnesses(config):
    """Harnesses tools/parity_hosts.json's "solo" lists ({name: reason}: those driving game windows, whose frames
    are drawn on the CPU on Linux runners) run alone on a machine with SOLO_CPUS CPUs or fewer for this process
    (playhorizon's runner has 4): beside other harnesses there they lose ticks between control requests. The set,
    or an empty one on a bigger machine. PARITY_SOLO=1 or 0 forces it on or off."""
    forced = os.environ.get("PARITY_SOLO")
    cpus = len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else os.cpu_count() or 1
    if forced == "0" or forced != "1" and cpus > SOLO_CPUS:
        return set()
    return set(config.get("solo", {}))


SOLO_CPUS = 4


def named_only(config):
    """Harnesses tools/parity_hosts.json keeps out of every automatic selection (--changed, --failed, the default,
    --flake-check): they run only when named or with --all, the nightly audit. {name: reason}"""
    return dict(config.get("named_only", {}))


def keep_deep(chosen, explicit, deep):
    """Split a selection into what runs now and the deep-tier harnesses left out, as (kept, left).

    A harness declaring PARITY_TIER = "deep" is too slow for the per-pull-request gate, so the default,
    --changed, --failed and --flake-check selections leave it out: it runs when named (explicit), with
    --deep (every deep harness) or with --all (the nightly audit)."""
    if explicit or deep:
        return chosen, []
    kept, left = [], []
    for name in chosen:
        (left if TIERS.get(base_name(name)) == "deep" else kept).append(name)
    return kept, left


def report_retries(results, flaky):
    """Say loudly which failed harnesses ran a diagnostic rerun (a known flaky one, or one that failed with reused
    oracle results), here and in the CI job's summary: the failure still stands."""
    def why(name, record):
        if record["retried"] == "known flaky":
            return (f"known flaky: {flaky.get(base_name(name), '?')}; first run's log: "
                    f"{STATE_DIR / 'logs' / (name + '.first-run.log')}")
        return "its first run reused oracle results; it no longer reuses them" \
            if record.get("retry_status") == "pass" else "its first run reused oracle results"
    lines = [f"RETRIED {name}: failed, then {'passed' if record.get('retry_status') == 'pass' else 'failed again'} on "
             f"its diagnostic rerun (counts as failed; {why(name, record)})"
             for name, record in sorted(results.items()) if record.get("retried")]
    for line in lines:
        print(line, flush=True)
    if lines and os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            summary.write("### Failed harnesses that ran a diagnostic rerun\n" + "".join(f"- {line}\n" for line in lines))


def fresh_decisions():
    """An empty DECISIONS for this run's notes, or None (with a warning) if it can't be made: a summary is never worth
    failing a run for, and a summary of an earlier run's notes would mislead."""
    try:
        DECISIONS.write_text("")
        return DECISIONS
    except OSError as error:
        # The repository-relative name only: CI logs are public, and the checkout's path says nothing useful.
        name = DECISIONS.relative_to(ROOT) if DECISIONS.is_relative_to(ROOT) else DECISIONS.name
        print(f"warning: no oracle reuse summary this run ({name} can't be written: {type(error).__name__})",
              flush=True)
        return None


def report_decisions(path):
    """Sum up what tools/parity_shim.py did with this run's Java calls, here and in the CI job's summary: calls per
    reason, Java seconds run and replayed, and the harnesses that ran the most Java seconds they might have replayed.
    Only reasons, counts, seconds and harness names: nothing from the calls themselves. Harnesses run on other machines,
    and fresh retries (no shim), are not counted. The notes are diagnostics: a line the shim could not write whole is
    skipped and counted, and nothing here fails the run."""
    if path is None:
        return
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return
    decisions, unreadable = [], 0
    for line in text.splitlines():
        try:
            decision = json.loads(line)
            if not isinstance(decision, dict) or not isinstance(decision.get("reason"), str):
                raise ValueError
            seconds = decision.get("seconds")
            decision["seconds"] = float(seconds) if isinstance(seconds, (int, float)) else None
            decisions.append(decision)
        except ValueError:
            unreadable += line.strip() != ""
    if not decisions and not unreadable:
        return
    reasons = Counter(decision["reason"] for decision in decisions)
    replayed = sum(decision["seconds"] or 0 for decision in decisions if decision["reason"] == "hit")
    ran = sum(decision["seconds"] or 0 for decision in decisions if decision["reason"] != "hit")
    untimed = sum(decision["seconds"] is None for decision in decisions)
    missed = Counter()
    for decision in decisions:
        if decision["reason"] != "hit" and decision["seconds"]:
            missed[str(decision.get("harness"))] += decision["seconds"]
    counts = ", ".join(f"{reason} {count}" for reason, count in reasons.most_common())
    lines = [f"Java calls: {len(decisions)} ({counts})",
             f"Java ran {ran:.0f} s, replayed {replayed:.0f} s; {untimed} calls untimed (passed straight to Java)"]
    if missed:
        lines.append("Most Java seconds not replayed: " +
                     ", ".join(f"{harness} {seconds:.0f} s" for harness, seconds in missed.most_common(10)))
    if unreadable:
        lines.append(f"{unreadable} unreadable lines skipped")
    print("\nOracle reuse (tools/parity_shim.py):")
    for line in lines:
        print(f"  {line}", flush=True)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        try:
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
                summary.write("### Oracle reuse (tools/parity_shim.py)\n\n| Reason | Calls |\n|---|---:|\n" +
                              "".join(f"| {reason} | {count} |\n" for reason, count in reasons.most_common()) + "\n" +
                              "".join(f"- {line}\n" for line in lines[1:]))
        except OSError:
            pass


def finished_run(failed):
    """Record that this run completed, for tools/gate.py: a crashed runner never writes it."""
    STATE_DIR.mkdir(parents=True, exist_ok=True)
    (STATE_DIR / "last-run.json").write_text(json.dumps({"run": os.environ.get("PARITY_RUN_ID"), "failed": failed}))


def main():
    if len(sys.argv) > 1 and sys.argv[1] == "--trace":
        return trace_main(sys.argv[2], sys.argv[3], sys.argv[4:])
    exit_on_termination()
    if len(sys.argv) > 1 and sys.argv[1] == "--worker":
        return worker_main(sys.argv[2])
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("names", nargs="*", help="harness names, e.g. food or block_update")
    parser.add_argument("--all", action="store_true", help="run every harness from scratch, ignoring earlier passes")
    parser.add_argument("--deep", action="store_true", help="run every deep-tier harness (PARITY_TIER = \"deep\" in the script), "
                        "the slow exhaustive tests the per-pull-request gate leaves out")
    parser.add_argument("--exclude", action="append", default=[], help="exclude a harness and its shards")
    parser.add_argument("--fresh", action="store_true", help="run the vanilla oracles even if their inputs are unchanged")
    parser.add_argument("--failed", action="store_true", help="rerun the harnesses that failed last time")
    parser.add_argument("--list", action="store_true", help="print what would run, then stop")
    parser.add_argument("--status", action="store_true", help="print each harness's last result")
    parser.add_argument("-j", "--jobs", type=int,
                        help="harnesses at once on this machine (default: PARITY_LOCAL_JOBS, else 3 with other hosts or a "
                             "third of its threads, within $FLEET_LOAD_JOBS); runners here share PARITY_MACHINE_JOBS slots")
    parser.add_argument("--hosts", default=os.environ.get("PARITY_HOSTS"),
                        help="comma-separated machines from tools/parity_hosts.json to run harnesses on as well "
                             "(default: PARITY_HOSTS, else the file's default; '' for this machine only)")
    parser.add_argument("--timeout", type=int, default=3600, help="seconds per harness")
    parser.add_argument("--repeat", type=int, default=1, help="run each selected harness this many times; its runs "
                        "must agree (oracle results are reused after the first unless --fresh)")
    parser.add_argument("--flake-check", metavar="REF", help="harnesses new or changed since the merge base with REF "
                        "must pass --flake-rounds times in a row (tools/gate.py)")
    parser.add_argument("--flake-rounds", type=int, default=3, help="runs required by --flake-check (default 3)")
    parser.add_argument("--changed", metavar="REF", help="only harnesses the changes since the merge base with REF can "
                        "affect (and that have not passed with their current inputs): the pull-request check")
    parser.add_argument("--by-crate", action="store_true", help="with --changed: count every Rust source a probe "
                        "links, not only those it can reach (tools/parity_reach.py)")
    parser.add_argument("--changed-files", metavar="FILE", help="like --changed, for the changed paths listed in FILE, "
                        "one per line: for a copy without Git history (tools/pr_ready.py on another machine)")
    args = parser.parse_args()

    found = harnesses()
    state = load_state()
    hasher = Hasher(state["hashes"])
    environment = environment_key(hasher)
    records = state["harnesses"]
    args.names = list(dict.fromkeys(ALIASES.get(name, name) for name in args.names))
    args.exclude = {ALIASES.get(name, name) for name in args.exclude}
    # A sharded harness's name stands for all its shards.
    args.names = [entry for name in args.names for entry in ([name] if name in found else
                  [shard for shard in found if base_name(shard) == name] or [name])]
    by_hand = [name for name in args.names if name in MANUAL]
    if by_hand:
        parser.error("; ".join(f"{name} is run by hand, not by parity.py: {MANUAL[name]}" for name in by_hand))
    unknown = [name for name in args.names if name not in found]
    if unknown:
        parser.error("unknown harnesses: " + ", ".join(unknown))
    if args.status:
        for name in found:
            record = records.get(name)
            status = "never run" if not record else record["status"] + (" (stale)" if stale(name, state, hasher, environment) and record["status"] == "pass" else "")
            seconds = f"{record['seconds']:>7.0f}s" if record else ""
            print(f"{name:<40} {status:<15} {seconds}")
        save_state(state)
        return 0
    if args.names:
        chosen = args.names
    elif args.deep:
        chosen = [name for name in found if TIERS.get(base_name(name)) == "deep"]
        if not chosen:
            print("No deep-tier harnesses.", flush=True)
            finished_run([])
            return 0
    elif args.all:
        chosen = list(found)
    elif args.failed:
        failed = {ALIASES.get(name, name) for name, record in records.items() if record.get("status") == "fail"}
        chosen = [name for name in found if name in failed]
    elif args.changed or args.changed_files:
        if args.changed_files:
            try:
                text = Path(args.changed_files).read_text(encoding="utf-8-sig")
            except (OSError, UnicodeDecodeError) as error:
                parser.error(f"cannot read changed-files path {args.changed_files}: {error}")
            changed = {path.replace(os.sep, "/") for path in text.split("\n") if path}
            since = ""
        else:
            changed, since = changed_files(args.changed), f" since the merge base with {args.changed}"
        if changed is None:
            parser.error(f"no merge base with {args.changed}")
        base = None
        if args.changed:
            merge_base = subprocess.run(["git", "merge-base", "HEAD", args.changed], cwd=ROOT, capture_output=True, text=True)
            base = merge_base.stdout.strip() or None
        moved = workspace_only_manifests(changed, base) if not args.by_crate else set()
        if moved:
            print(f"{', '.join(sorted(moved))}: only workspace crates added, removed or moved; their sources count "
                  "instead", flush=True)
        affected = affected_harnesses(found, records, changed - moved, reach=not args.by_crate, base=base)
        chosen = [name for name in found if name in affected and stale(name, state, hasher, environment)]
        print(f"{len(changed)} files changed{since}: {len(affected)} harnesses "
              f"depend on them, {len(chosen)} without a pass for their current inputs.", flush=True)
    else:
        chosen = [name for name in found if stale(name, state, hasher, environment)]
    chosen = [name for name in chosen if base_name(name) not in args.exclude]
    chosen, deep_left = keep_deep(chosen, explicit=bool(args.names or args.all), deep=args.deep)
    for name in deep_left:
        print(f"not selected (deep tier: runs with --deep, when named, and nightly): {name}", flush=True)
    skips = platform_skips(host_config())
    for name in [name for name in chosen if base_name(name) in skips and not args.names]:
        print(f"skipped on {HOST} ({sys.platform}): {name}: {skips[base_name(name)]}", flush=True)
        chosen.remove(name)
    manual = {} if args.names or args.all else named_only(host_config())
    for name in [name for name in chosen if base_name(name) in manual]:
        print(f"not selected (runs when named, and nightly): {name}: {manual[base_name(name)]}", flush=True)
        chosen.remove(name)
    rounds = {name: args.repeat for name in chosen} if args.repeat > 1 else {}
    if args.flake_check:
        changed = {name for name in changed_harnesses(found, records, args.flake_check)
                   if base_name(name) not in manual and base_name(name) not in args.exclude
                   and TIERS.get(base_name(name)) != "deep"}
        for name in sorted(changed):
            # A pass counts for a changed harness only if it held over enough runs.
            if name not in chosen and records.get(name, {}).get("rounds", 1) < args.flake_rounds:
                chosen.append(name)
            if name in chosen:
                rounds[name] = max(rounds.get(name, 1), args.flake_rounds)
        if rounds:
            print(f"Flake check: {', '.join(sorted(rounds))} must pass {args.flake_rounds} times.", flush=True)
    selected = {name: found[name] for name in chosen}
    if args.list or not selected:
        for name in selected:
            print(name)
        print(f"{len(selected)} of {len(found)} harnesses would run" if args.list else "Nothing to run: every harness passed with its current inputs.")
        save_state(state)
        if not args.list:
            finished_run([])
        return 0

    artifacts, built_by, tests = recorded_builds(selected, records)
    config = host_config()
    hosts = [host for host in (config.get("default", []) if args.hosts is None else args.hosts.split(","))
             if host and host != HOST]
    unknown = [host for host in hosts if host not in config["hosts"]]
    if unknown:
        parser.error("unknown hosts (see tools/parity_hosts.json): " + ", ".join(unknown))
    jobs = default_local_jobs(remote=bool(hosts)) if args.jobs is None else max(0, args.jobs)
    def elsewhere(name):
        return base_name(name) not in config.get("local_only", {}) and \
            any(base_name(name) not in config["hosts"][host].get("exclude", {}) for host in hosts)
    if jobs == 0 and not all(elsewhere(name) for name in selected):
        jobs = 1  # harnesses that can only run here still need a slot
    remotes = [RemoteExecutor(host, config["hosts"][host], artifacts, config.get("local_only", {}), args.timeout, tests)
               for host in hosts]
    local = None
    try:
        if jobs:
            process_tree.start_build_server()  # before any build here: the probe build's would start it otherwise
            print("Building probes...", flush=True)
            started = time.monotonic()
            built, errors = prebuild(artifacts, default_build_jobs(), tests)
            if not built:
                print(printable(errors[-4000:]))
                print("Probe build failed; harnesses will report their own build errors.", flush=True)
            print(f"Probes built in {time.monotonic() - started:.0f}s.", flush=True)
        where = "".join(f", plus {host}" for host in hosts)
        print(f"Running {len(selected)} harnesses, {jobs} at a time here{where}...", flush=True)
        reuse_oracles = not (args.fresh or args.all)
        if reuse_oracles and os.name != "nt":
            check_oracle_hashes(STATE_DIR / "oracle-cache", os.environ.get("PARITY_REPAIR_ORACLE_HASHES") == "1")
        local = LocalExecutor(jobs, int(memory_available() * 0.75), args.timeout,
                              REMOTE_LOCAL_PEAK if remotes and args.jobs is None else None)
        local.solo = solo_harnesses(config)
        local.decisions = fresh_decisions()
        if os.name == "nt":
            packages = target_packages()
            local.builds = {name: executables(built, packages) for name, built in built_by.items()}
        if local.solo & {harness_of(name) for name in selected}:
            print(f"Alone on this machine ({SOLO_CPUS} CPUs or fewer), after the others: "
                  f"{', '.join(sorted(local.solo & {harness_of(name) for name in selected}))}", flush=True)
        results, elapsed = run(selected, state, hasher, environment_key(hasher), [*remotes, local], reuse_oracles,
                               rounds, known_flaky(config))
    finally:
        for executor in [*remotes, *([local] if local else [])]:
            executor.stop()
    save_state(state)
    failed = sorted(name for name, record in results.items() if record["status"] != "pass")
    finished_run(failed)
    print(f"\n{len(results) - len(failed)} passed, {len(failed)} failed in {elapsed / 60:.1f} min.")
    report_retries(results, known_flaky(config))
    report_flaky_passed(results, known_flaky(config))
    report_decisions(local.decisions if local else None)
    known = known_failing(config)
    blocking, again, passed = split_known_failing(results, known)
    report_known_failing(again, passed, known)
    # The new failures' logs first: they are what fails the run.
    for index, name in enumerate(blocking + again):
        first_log = STATE_DIR / 'logs' / (name + '.first-run.log')
        log = first_log if results[name].get("retried") and first_log.exists() else STATE_DIR / 'logs' / (name + '.log')
        print(f"  {name}: {log}")
        # The end of a harness's output says why it failed, and CI shows only this output.
        if index < FAILURE_TAILS:
            try:
                lines = log.read_text(encoding='utf-8', errors='replace').splitlines()[-FAILURE_TAIL_LINES:]
            except OSError:
                lines = []
            for line in lines:
                print(f"    {line[:300]}")
    return 1 if blocking else 0


if __name__ == "__main__":
    sys.exit(main())
