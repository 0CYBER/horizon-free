#!/usr/bin/env python3
"""The self-check to run before asking for review: one command, one block to paste into the pull request.

    python3 tools/pr_ready.py                       # on this machine, against origin/main
    python3 tools/pr_ready.py --base upstream/main  # a fork: against the main repository's main
    python3 tools/pr_ready.py --host macmini        # builds and harnesses on a fleet machine (~/fleet/rbuild)
    python3 tools/pr_ready.py --harnesses           # also run the affected vanilla harnesses here
    python3 tools/pr_ready.py --quick               # never run the vanilla harnesses
    python3 tools/pr_ready.py --timings             # also report each cargo step's slowest compile units
    python3 tools/pr_ready.py --list-parts          # the parts this change needs, for side-by-side machines
    python3 tools/pr_ready.py --part clippy --results DIR   # one part's checks, its results kept in DIR
    python3 tools/pr_ready.py --merge DIR           # the block of a run made of parts

From the files the branch changes since its merge base with --base (committed or not) it decides what to run:
rustfmt, and clippy with warnings denied exactly as CI's verify job runs it (the whole workspace with the game's code
mods, plus the server build when horizon-client is affected); the tests of the touched crates, with the features
CI's workspace-wide run gives them; the launcher (its own workspace) the same way when CI's launcher job would run
(tools/ci/rust_changes.py --launcher); crates/horizon-theme/tokens.css against horizon-theme; Cargo.lock changing
only with a Cargo.toml; the Python tests (always, as in CI) and the public-tree check; and the vanilla harnesses the
changes can affect, picked as CI's parity job picks them (tools/parity.py --changed). As in CI (parity-scope in
.github/workflows/ci.yml), the harnesses run only when the branch changes a harness, an oracle, a probe or the
runner; otherwise they are listed and left to parity-main, which runs them on main. --harnesses runs them anyway.
Harnesses run where the vanilla data is (a prepared .local/ here, or the Mac mini); elsewhere they are listed for CI.
Tests select library, binary and integration targets explicitly, followed by doc tests, so unrelated example
executables are not built and linked again.

--part runs one part of the same checks, so machines side by side finish in the time of the slowest part
(.github/workflows/self-check.yml does this on a fork's free runners). Together the parts are the whole run: every
check belongs to exactly one, and --merge fails a check whose part left no result for this commit.

--timings additionally runs each cargo step with `--timings`: each report is kept as
`cargo-timing-<step>.html` under that step's own Cargo target directory (its cargo-timings folder, wherever
CARGO_TARGET_DIR or cargo config puts the target directory), and the block gains the step's slowest units.
It prints one Markdown block for the pull request's body (stdout) and exits non-zero when a check fails.
Progress, and the end of a failed check's output, go to stderr (--verbose: all of it).
"""

import argparse
import concurrent.futures
from contextlib import ExitStack, contextmanager, redirect_stdout
import datetime
import fnmatch
from functools import cache
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
import tomllib

if os.name == "nt":
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
FLEET_SHARED = Path.home() / "code" / "horizon-parity" / "shared-local" / "parity-shared"
if "PARITY_SHARED" not in os.environ and not (ROOT / ".local" / "minecraft").exists() and FLEET_SHARED.is_dir():
    # A fleet worktree without vanilla data still knows each harness's dependencies.
    os.environ["PARITY_SHARED"] = str(FLEET_SHARED)
from tools import lab, parity, process_tree, release_train  # noqa: E402
from tools.ci import cargo_timings, rust_changes  # noqa: E402
from tools.ci.prepare_key import prepare_key as prepare_key_for_root  # noqa: E402

RBUILD = Path.home() / "fleet" / "rbuild"
LINE_LIMIT = 3000
# What rbuild's login shell needs on each fleet machine before cargo (it adds sccache itself). The ThinkPad no
# longer builds (2026-10-26: it keeps the AI pool and a few services; Linux work goes to playhorizon's runner).
HOST_SETUP = {
    "macmini": "source ~/.cargo/env; export PATH=/opt/homebrew/bin:$PATH CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-10}",
    "local": "",
}
# Hosts that hold the vanilla data, and how a run there gets it: CI's own runner scripts on the parity runner's
# workspace (as its second runner does), so the vanilla data, preparations, recorded harness dependencies, passes and
# machine slots are CI's; the parity state and probe builds stay per checkout.
HARNESS_SETUP = {
    "macmini": """export RUNNER_WORKSPACE="$HOME/.actions-runners/horizon/_work/horizon" RUNNER_TEMP="$(mktemp -d)"
export GITHUB_PATH="$RUNNER_TEMP/path" GITHUB_ENV="$RUNNER_TEMP/env"
bash tools/ci/runner-env.sh || exit 1
while read -r entry; do PATH="$entry:$PATH"; done < "$GITHUB_PATH"; set -a; . "$GITHUB_ENV"; set +a
bash tools/ci/vanilla-data.sh || exit 1
state="$HOME/.cache/pr-ready/$(basename "$PWD")"
mkdir -p "$state/parity-runner" "$state/parity-target"
ln -sfn "$state/parity-runner" .local/parity-runner && ln -sfn "$state/parity-target" .local/parity-target""",
}
ROOT_RUST = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "rustfmt.toml", "clippy.toml"}
LAUNCHER_FEATURES = """export features=""
if [ "$(uname)" = Darwin ] && ! xcrun metal --version > /dev/null 2>&1; then features="--features gpui_platform/runtime_shaders"; fi
in_shell() { if [ "$(uname)" = Linux ] && ! pkg-config --exists xkbcommon 2>/dev/null && command -v nix-shell > /dev/null; then
  nix-shell shell.nix --run "$1"; else bash -c "$1"; fi; }"""
# The launcher's tests write where the launcher keeps its data: the native build log, the build lease and the native
# build cache it trims, versions. As every run (AGENTS.md), they get a scratch home, removed afterwards, never the
# player's own (#16877). A step that can't make one stops: the tests would use the player's data.
LAUNCHER_TEST_HOME = (("HORIZON_LAUNCHER_HOME", "launcher"), ("HORIZON_HOME", "game"),
                      ("HORIZON_LAUNCHER_LOCATION_FILE", "location.json"), ("XDG_DATA_HOME", "data"),
                      ("XDG_CONFIG_HOME", "config"), ("HORIZON_LAUNCHER_TRASH", "trash"),
                      ("HORIZON_LAUNCHER_CLIPBOARD", "clipboard"), ("HORIZON_LAUNCHER_DESKTOP", "desktop"))
LAUNCHER_TEST_SCRATCH = ("scratch=$(mktemp -d) && trap 'rm -rf \"$scratch\"' EXIT && export "
                         + " ".join(f'{name}="$scratch/{path}"' for name, path in LAUNCHER_TEST_HOME)
                         + " || { echo 'pr_ready: no scratch home for the launcher tests' >&2; exit 1; }")


def launcher_test_base():
    """Where run_windows makes the launcher tests' scratch home: the temp folder, unless its real path has a space or a
    letter outside ASCII. The launcher then builds in %ProgramData% instead (backend::build_dir), outside the home
    and never removed, so the home goes in %ProgramData% itself, as the launcher's own fallback does."""
    temp = os.path.realpath(tempfile.gettempdir())
    if temp.isascii() and " " not in temp:
        return temp
    public = os.environ.get("ProgramData", "")
    return public if os.path.isabs(public) and public.isascii() and " " not in public else r"C:\ProgramData"


# Build-script inputs outside the crates: catalog-only edits still need to build and test their consumers.
MOD_API_INPUTS = ("crates/horizon-mod-vocab/src/hooks/",)
# The generated dispatch surface: edits here change what the dispatch tests compile and run. The registry is its
# own crate with its own suite; a `--manifest-path` run keeps both out of the workspace selection above.
DISPATCH_TESTS = "crates/horizon-mod-api-gen/dispatch-tests/Cargo.toml"
DISPATCH_TEST_INPUTS = ("crates/horizon-mod-api-gen/", "crates/horizon-mod-api-macros/",
                        "crates/horizon-mod-api/",
                        "crates/horizon-mod-vocab/", *MOD_API_INPUTS)
MOD_REGISTRY = "crates/horizon-mod-registry/Cargo.toml"

def is_doc(path):
    return path.endswith(".md")


def workspace_rust(path):
    """Whether a change to path is built by the main Cargo workspace."""
    return not is_doc(path) and (path.startswith(("crates/", "xtask/", ".cargo/", *MOD_API_INPUTS))
                                 or path in ROOT_RUST)


def launcher_rust(path):
    """Whether a change to path is built into the launcher (its own workspace): CI's launcher job's own rule."""
    return rust_changes.needs_launcher([path])


def touched_crates(paths, packages):
    """Workspace packages to test for these paths ({name: directory}), or None for the whole workspace."""
    if any(path in ROOT_RUST or path.startswith(".cargo/") for path in paths):
        return None
    crates = set()
    for path in paths:
        if is_doc(path):
            continue
        if path.startswith(MOD_API_INPUTS):
            crates.update({"horizon-client", "horizon-client-render", "horizon-mod-api-gen"})
            continue
        if "horizon-client-lib" in packages and path.startswith("crates/horizon-client/"):
            relative = path.removeprefix("crates/horizon-client/")
            # The modules declared by src/lib.rs and the three examples in the game manifest
            # belong to horizon-client. The library builds the other modules and examples.
            gameplay = relative in {"Cargo.toml", "build.rs", "windows-segment-heap.manifest",
                                    "src/lib.rs", "src/main.rs", "examples/mob_tick_bench.rs",
                                    "examples/commands_bench.rs", "examples/structures_reach_bench.rs"} \
                or relative.startswith("tests/it/") \
                or any(relative == f"src/{module}.rs" or relative.startswith(f"src/{module}/")
                       for module in ("entry", "game", "orb_limits", "server_impulse"))
            crates.add("horizon-client" if gameplay else "horizon-client-lib")
            continue
        owners = [name for name, directory in packages.items() if path.startswith(directory.rstrip("/") + "/")]
        if owners:
            crates.add(max(owners, key=lambda name: len(packages[name])))
    return sorted(crates)


def area(path):
    """The part of the project a path belongs to; None for what goes with any change (docs, tests, harnesses)."""
    if is_doc(path) or path.startswith(("tests/", "mods/", "docs/")) or path == "research-lock.json" or \
            (path.startswith("tools/") and not path.startswith("tools/ci/")):
        return None
    if path.startswith(("launcher/", "crates/horizon-prepare/")):
        return "launcher"
    if path.startswith((".github/", "tools/ci/")):
        return "CI"
    if path.startswith("crates/horizon-theme/"):
        return None  # the design system feeds the game, the launcher and the website (its tokens.css) alike
    return "game"


def reviewed(path):
    """Whether a path's lines count towards a pull request's size: documentation, tests and translations
    don't."""
    return not is_doc(path) and not path.startswith("tests/") and not re.search(
        r"(^|/)tests?/|/test_\w+\.py$|(^|/)lang/[^/]+\.json$", path)


def scope_warnings(paths, lines):
    """lines: the changed lines of the reviewed paths (not documentation, tests or translations, moved lines or
    inline tests)."""
    warnings = []
    if lines > LINE_LIMIT:
        warnings.append(f"{lines} lines of code: over {LINE_LIMIT}, split it if it can ship in parts")
    areas = sorted({area(path) for path in paths} - {None})
    if len(areas) > 1:
        warnings.append("mixes " + ", ".join(areas))
    return warnings


def lock_problem(paths):
    """Cargo.lock should change only with a manifest: otherwise it is an accidental `cargo update`."""
    manifests = any(path.endswith("Cargo.toml") for path in paths)
    locks = sorted(path for path in paths if path.endswith("Cargo.lock"))
    return f"{', '.join(locks)} changed without a Cargo.toml" if locks and not manifests else None


def suggested_label(paths, exporter_paths=frozenset()):
    if any(release_train.player_facing(path, kind, exporter_paths) for path in paths for kind in ("game", "launcher")):
        return "player-facing: `feature` if players get something new, no label for a fix (`release-now` if urgent)"
    return "`skip-release`"


# CI's parity-scope (.github/workflows/ci.yml): a pull request runs its harnesses itself only when it changes a
# harness, an oracle, a probe or the runner. parity-main runs the others on main, a batch of merges at a time.
PARITY_SCOPE = re.compile(
    r"^(tools/test_[a-z0-9_]+_parity\.py|tools/(parity[a-z_]*|lab)\.py|tools/parity_hosts\.json|tools/differences/|mods/horizon/src/test/"
    r"|crates/[^/]+/examples/|crates/horizon-client/src/game/[a-z_]*(fixture|harness)\.rs"
    r"|\.github/workflows/parity[a-z-]*\.yml)")


def runs_parity(changed):
    """Whether CI's parity job would run for a pull request that changes these files."""
    return any(PARITY_SCOPE.match(path) for path in changed)


def harness_names(names):
    """Harness names without shard suffixes, in order."""
    return list(dict.fromkeys(parity.base_name(name) for name in names))


def affected_here(changed):
    """The harnesses the changed files can affect, from the dependencies recorded here, or None if nothing is."""
    found = parity.harnesses()
    records = parity.load_state()["harnesses"]
    known = any(records.get(name, {}).get("dependencies") is not None or
                (parity.SHARED / "dependencies" / f"{name}.json").exists() for name in found)
    if not known and not changed & parity.SHARED_INPUTS:
        return None
    affected = parity.affected_harnesses(found, records, changed)
    return harness_names(name for name in found if name in affected)


def short_list(names, limit=12):
    shown = ", ".join(names[:limit])
    return shown + (f" and {len(names) - limit} more" if len(names) > limit else "")


def duration(seconds):
    seconds = int(round(seconds))
    return f"{seconds // 60} min {seconds % 60} s" if seconds >= 60 else f"{seconds} s"


def git(*arguments):
    return subprocess.run(["git", *arguments], cwd=ROOT, capture_output=True, check=True).stdout.decode("utf-8")


def worktree_source(path):
    """Read the text Git would store for a file or symlink. Leave special files alone."""
    source = ROOT / path
    try:
        mode = source.lstat().st_mode
        if stat.S_ISLNK(mode):
            return os.readlink(source)
        if stat.S_ISREG(mode):
            return source.read_bytes().decode("utf-8")
    except (UnicodeDecodeError, OSError):
        pass
    return None


def diff_lines(text):
    """Git splits on LF only, including in a symlink's target name."""
    return text.removesuffix("\n").split("\n") if text else []


def line_counts(base, changed):
    """Lines added and removed in each changed path since base, untracked files included: {path: (added, removed)}."""
    counts = {}
    for row in filter(None, git("diff", "--numstat", "--no-renames", "-z", base).split("\0")):
        plus, minus, path = row.split("\t", 2)
        if plus != "-":
            counts[path] = (int(plus), int(minus))
    for path in git("ls-files", "--others", "--exclude-standard", "-z").split("\0"):
        if path in changed and (text := worktree_source(path)) is not None:
            counts[path] = (len(diff_lines(text)), 0)
    return counts


RAW_STRING = re.compile(r'b?r(#*)"')


def mask_rust(text):
    """text with comments and the insides of string and char literals blanked (newlines kept), so braces can be
    counted. Good enough for real code, not a parser: a macro that builds unbalanced braces out of tokens can
    still confuse it."""
    out = list(text)
    n, i = len(text), 0

    def blank(start, end):
        for k in range(start, min(end, n)):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = text[i]
        raw = RAW_STRING.match(text, i) if c in "rb" and not (i and (text[i - 1].isalnum() or text[i - 1] == "_")) \
            else None
        if text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end < 0 else end
            blank(i, end)
            i = end
        elif text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            i = j
        elif raw:
            end = text.find('"' + raw.group(1), raw.end())
            end = n if end < 0 else end + 1 + len(raw.group(1))
            blank(raw.end(), end)
            i = end
        elif c == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            blank(i + 1, j)
            i = j + 1
        elif c == "'":
            if text.startswith("'\\", i):
                end = text.find("'", i + 3)
                end = n if end < 0 else end + 1
                blank(i + 1, end - 1)
                i = end
            elif i + 2 < n and text[i + 2] == "'":
                blank(i + 1, i + 2)
                i += 3
            else:
                i += 1  # a lifetime
        else:
            i += 1
    return "".join(out)


TEST_MODULE = re.compile(r"#\s*\[\s*cfg\s*\(\s*(?:test|all\s*\(\s*test\b[^\]]*?)\)\s*\]"
                         r"(?:\s*#\s*\[[^\]]*\])*\s*(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+\w+\s*\{")


def test_module_ranges(text):
    """The (first, last) line numbers, counting from 1, of each inline `#[cfg(test)] mod name { ... }` in Rust
    source: from the attribute to the closing brace. `#[cfg(all(test, ...))]` counts too. `mod name;` is one line
    and is not a range."""
    masked = mask_rust(text)
    ranges = []
    for match in TEST_MODULE.finditer(masked):
        depth, j = 1, match.end()
        while j < len(masked) and depth:
            depth += {"{": 1, "}": -1}.get(masked[j], 0)
            j += 1
        if depth == 0:
            ranges.append((masked.count("\n", 0, match.start()) + 1, masked.count("\n", 0, j - 1) + 1))
    return ranges


def diff_segments(diff):
    """Parse `git diff -U0` text into runs of changed lines: [(path, "-" or "+", [(line number, text), ...])]. Line
    numbers are the old file's for "-" and the new file's for "+"."""
    segments, path, old_path, in_hunk, old, new, current = [], None, None, False, 0, 0, None
    for row in diff.split("\n"):
        if row.startswith("diff --git "):
            in_hunk, current = False, None
        elif not in_hunk and row.startswith("--- "):
            old_path = row[4:].split("\t")[0].removeprefix("a/")
        elif not in_hunk and row.startswith("+++ "):
            path = row[4:].split("\t")[0].removeprefix("b/")
            path = old_path if path == "/dev/null" else path
        elif row.startswith("@@"):
            header = re.match(r"@@ -(\d+)(?:,\d+)? \+(\d+)", row)
            in_hunk, old, new, current = True, int(header.group(1)), int(header.group(2)), None
        elif in_hunk and row[:1] in ("-", "+"):
            side = row[0]
            if current is None or current[1] != side:
                current = (path, side, [])
                segments.append(current)
            current[2].append((old if side == "-" else new, row[1:]))
            old, new = old + (side == "-"), new + (side == "+")
        elif not in_hunk or row[:1] != "\\":
            current = None
    return segments


def moved_lines(segments, window=3):
    """The (segment number, position) of every changed line that was moved: a run of lines removed in one place
    and added in another with the same text, whitespace ignored, like `git diff --color-moved`. A run counts when
    it holds at least `window` meaningful lines (three or more characters; braces and blanks move along inside a
    run but never make one). Each line is matched once. A start that matches more than 20 places is skipped."""
    sides = {"-": [], "+": []}  # (stripped text, segment number, position) in diff order
    for number, (_, side, lines) in enumerate(segments):
        for position, (_, text) in enumerate(lines):
            sides[side].append(("".join(text.split()), number, position))
    removed, added = sides["-"], sides["+"]
    seeds = {}
    for index in range(len(added) - window + 1):
        chunk = added[index:index + window]
        if chunk[0][1] == chunk[-1][1]:
            seeds.setdefault(tuple(item[0] for item in chunk), []).append(index)
    marked = {"-": [False] * len(removed), "+": [False] * len(added)}

    def run_length(i, j):
        k = 0
        while (i + k < len(removed) and j + k < len(added) and not marked["-"][i + k] and not marked["+"][j + k]
               and removed[i + k][0] == added[j + k][0] and removed[i + k][1] == removed[i][1]
               and added[j + k][1] == added[j][1]):
            k += 1
        return k

    i = 0
    while i <= len(removed) - window:
        candidates = seeds.get(tuple(item[0] for item in removed[i:i + window]), [])
        runs = [(run_length(i, j), j) for j in candidates] if len(candidates) <= 20 else []
        length, j = max(runs, default=(0, 0))
        if sum(len(item[0]) >= 3 for item in removed[i:i + length]) >= window:
            for k in range(length):
                marked["-"][i + k] = marked["+"][j + k] = True
            i += length
        else:
            i += 1
    return {(item[1], item[2]) for side in "-+" for item, flag in zip(sides[side], marked[side]) if flag}


def skipped_lines(diff, old_source, new_source):
    """(moved, inline tests): how many changed lines of the reviewed paths in a `git diff -U0` don't count towards
    the size. old_source and new_source give a path's text before and after, or None if it did not exist."""
    segments = [segment for segment in diff_segments(diff) if reviewed(segment[0])]

    @cache
    def ranges_for(path, side):
        # The ranges describe a whole file version, not a diff hunk. Keep only the ranges, for this diff.
        text = (old_source if side == "-" else new_source)(path)
        return test_module_ranges(text) if text and "test" in text else []

    inline = set()
    for number, (path, side, lines) in enumerate(segments):
        if not path.endswith(".rs"):
            continue
        ranges = ranges_for(path, side)
        inline |= {(number, position) for position, (line, _) in enumerate(lines)
                   if any(first <= line <= last for first, last in ranges)}
    # Inline test lines are out already, so they are not offered as moves.
    rest = [(path, side, [line for position, line in enumerate(lines) if (number, position) not in inline])
            for number, (path, side, lines) in enumerate(segments)]
    return len(moved_lines(rest)), len(inline)


def skipped_in_branch(base, changed):
    """skipped_lines for the branch: the diff since base, plus untracked files as all-added."""
    def old_source(path):
        try:
            return git("show", f"{base}:{path}")
        except subprocess.CalledProcessError:
            return None

    diff = git("-c", "core.quotePath=false", "diff", "-U0", "--no-renames", "--no-color", "--no-ext-diff", base)
    for path in git("ls-files", "--others", "--exclude-standard", "-z").split("\0"):
        text = worktree_source(path) if path in changed else None
        if text:
            lines = diff_lines(text)
            diff += f"\ndiff --git a/{path} b/{path}\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{len(lines)} @@\n"
            diff += "\n".join("+" + line for line in lines)
    return skipped_lines(diff, old_source, worktree_source)


def packages():
    """Workspace directories, libraries and path dependencies, including optional/build/dev dependencies."""
    try:
        output = subprocess.run(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT,
                                capture_output=True, encoding="utf-8", check=True).stdout
    except (OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"pr_ready: cargo metadata failed: {getattr(error, 'stderr', error)}")
    metadata = json.loads(output)
    members = set(metadata["workspace_members"])
    workspace = [package for package in metadata["packages"] if package["id"] in members]
    directories = {package["name"]: Path(package["manifest_path"]).parent.relative_to(ROOT).as_posix()
                   for package in workspace}
    libraries = {package["name"] for package in workspace
                 if any("lib" in target["kind"] for target in package["targets"])}
    names_by_path = {Path(package["manifest_path"]).parent.resolve(): package["name"] for package in workspace}
    dependencies = {package["name"]: {names_by_path[path] for dependency in package["dependencies"]
                                     if dependency.get("path") and
                                     (path := Path(dependency["path"]).resolve()) in names_by_path}
                    for package in workspace}
    return directories, libraries, dependencies


def dependent_crates(crates, dependencies):
    """Include every workspace consumer, even through renamed or feature-gated dependencies."""
    if crates is None:
        return None
    selected = set(crates)
    while True:
        consumers = {name for name, used in dependencies.items() if selected.intersection(used)}
        if consumers <= selected:
            return sorted(selected)
        selected.update(consumers)


def prepare_key():
    return prepare_key_for_root(ROOT)


class Step:
    def __init__(self, name, command=None, where="host", skip=None, summary=None):
        self.name, self.command, self.where, self.skip, self.summary = name, command, where, skip, summary
        self.status, self.detail, self.seconds, self.output = ("skip", skip, None, "") if skip else (None, "", None, "")
        # --timings (main): set by mark_timings on cargo steps; timings_lines is the summarised report.
        self.timings, self.timings_slug, self.timings_dir, self.timings_lines = False, "", "target/cargo-timings", []
        self.machine = None  # --merge: machine_facts() of the machine that ran it; None: this one


def tests_passed(output):
    results = re.findall(r"test result: \w+\. (\d+) passed; (\d+) failed", output)
    passed, failed = (sum(int(result[i]) for result in results) for i in (0, 1))
    return f"{passed} passed" + (f", {failed} failed" if failed else "") if results else ""


UNITTEST_DETAIL_ORDER = ("failures", "errors", "skipped", "expected failures", "unexpected successes")
PYTHON_TEST_MAX_WORKERS = 8
PYTHON_TEST_COMPLETED = re.compile(r"^@@pr_ready:python-tests-complete@@$", re.M)
PYTHON_TEST_WORKER = """
import unittest
class CompletedRunner(unittest.TextTestRunner):
    def run(self, test):
        result = super().run(test)
        print("\\n@@pr_ready:python-tests-complete@@", flush=True)
        return result
unittest.main(module=None, testRunner=CompletedRunner)
"""


def _parse_unittest_counts(output):
    ran_matches = re.findall(r"^Ran (\d+) tests?", output, re.M)
    ran = sum(int(count) for count in ran_matches) if ran_matches else None
    failed = False
    counts = {}
    for status, details in re.findall(r"^(OK|FAILED)(?: \((.*)\))?$", output, re.M):
        if status == "FAILED":
            failed = True
        if details:
            for item in details.split(","):
                name, sep, value = item.strip().partition("=")
                if sep and value.isdigit():
                    counts[name] = counts.get(name, 0) + int(value)
    return ran, failed, counts


def _format_unittest_outcome(failed, counts):
    ordered = [key for key in UNITTEST_DETAIL_ORDER if counts.get(key)]
    ordered.extend(key for key in counts if key not in UNITTEST_DETAIL_ORDER and counts[key])
    status = "FAILED" if failed else "OK"
    if not ordered:
        return status
    return f"{status} ({', '.join(f'{key}={counts[key]}' for key in ordered)})"


def unittest_passed(output):
    combined = re.search(r"^Ran \d+ tests? across \d+ files?.*$", output, re.M)
    target = output[combined.start():] if combined else output
    ran, failed, counts = _parse_unittest_counts(target)
    failed_files_match = re.search(r"^Failed files: (.+)$", target, re.M)
    failed_files = failed_files_match.group(1).strip() if failed_files_match else ""
    outcome = _format_unittest_outcome(failed, counts)
    if failed or counts:
        summary = f"{ran if ran is not None else '?'} run, {outcome}"
    elif ran is not None:
        summary = f"{ran} passed"
    else:
        summary = ""
    if failed_files:
        summary = f"{summary}; failed: {failed_files}" if summary else f"failed: {failed_files}"
    return summary


def parity_summary(output):
    """tools/parity.py's own account: how many harnesses the change affects, ran and passed, and which failed."""
    affected = re.search(r"(\d+) harnesses depend on them", output)
    if affected and affected.group(1) == "0":
        return "no harness affected"
    text = f"{affected.group(1)} affected, " if affected else ""
    if "Nothing to run" in output:
        return text + "all passed already with these inputs"
    match = re.search(r"(\d+) passed, (\d+) failed in", output)
    failed = re.findall(r"^  (\S+): \S+\.log$", output, re.M)
    skipped = re.findall(r"^skipped on \w+: ([^:]+):", output, re.M)
    text += f"{match.group(1)} passed" if match else ""
    if failed:
        text += f", failed: {', '.join(harness_names(failed))}"
    if skipped:
        text += f"; skipped on this platform: {', '.join(harness_names(skipped))}"
    return text


# CI's lint (.github/workflows/ci.yml verify): collect warnings across the whole graph before rejecting them.
CI_CLIPPY = "python3 tools/ci/check_warnings.py cargo clippy --keep-going --workspace --all-targets --locked"
CI_CLIPPY_SERVER = "python3 tools/ci/check_warnings.py cargo clippy --keep-going -p horizon-client -p horizon-game -p horizon-mod-host --all-targets --locked --no-default-features"


# --timings: each cargo step runs with --timings, its report is kept as cargo-timing-<slug>.html beside Cargo's
# own cargo-timing.html, and the printed block gains the slowest units (tools/ci/cargo_timings.py). Opt-in, like
# --datafix: always-on would write a report per cargo invocation into every run's block.
TIMINGS_TOP = 10
CARGO_TIMINGS_RE = re.compile(r"\b(cargo (?:test|build|clippy))\b")


def timings_slug(name):
    return re.sub(r"[^A-Za-z0-9]+", "-", name).strip("-").lower() or "step"


def is_cargo_step(step):
    """The steps that invoke cargo test/build/clippy (never cargo fmt, the Python steps or Parity)."""
    name = step.name
    return (name in ("holder actor", "tokens.css up to date", "doc tests", "content root tests", "launcher tests",
                     "dispatch tests tests", "mod registry tests tests")
            or name.startswith("tests:") or name.endswith("clippy")
            or name in SPLIT_TESTS)


def timings_report_dir(step):
    """Where cargo writes this step's report, relative to the root (CARGO_TARGET_DIR still wins in the shell)."""
    if step.name.startswith("launcher "):
        return "launcher/target/cargo-timings"
    if step.name.startswith("mod registry"):
        return "crates/horizon-mod-registry/target/cargo-timings"  # its own workspace
    return "target/cargo-timings"


def mark_timings(steps):
    """--timings on every cargo step's command, and the step marked to collect its report afterwards."""
    for step in steps:
        if step.command and is_cargo_step(step) and CARGO_TIMINGS_RE.search(step.command):
            step.command = CARGO_TIMINGS_RE.sub(r"\1 --timings", step.command)
            step.timings = True
            step.timings_slug = timings_slug(step.name)
            step.timings_dir = timings_report_dir(step)
    return steps


def timings_base(step):
    """The target directory the shell fragment falls back to when cargo metadata cannot be asked."""
    return step.timings_dir.removesuffix("/cargo-timings")


def timings_workspace(step):
    """The workspace directory whose cargo writes this step's report ("" for the root workspace)."""
    base = timings_base(step)
    return "" if base == "target" else base.removesuffix("/target")


def timings_target_dir(step, environment=None):
    """Where cargo writes this step's reports: its own target_directory (CARGO_TARGET_DIR and cargo config
    honoured, as on a box whose config points elsewhere), else the conventional <workspace>/target."""
    env = os.environ if environment is None else environment
    workspace = ROOT / timings_workspace(step) if timings_workspace(step) else ROOT
    try:
        output = subprocess.run(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=workspace,
                                capture_output=True, encoding="utf-8", env=env, timeout=60).stdout
        target = json.loads(output)["target_directory"]
        if target:
            return Path(target)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError):
        pass
    target = Path(env.get("CARGO_TARGET_DIR") or timings_base(step))
    return target if target.is_absolute() else ROOT / target


def collect_timings(step, environment=None):
    """Summarise a finished step's report for the block (the Windows runner, where no shell fragment ran):
    copies cargo-timing.html to the step's preserved name and returns the summary lines, [] if there is none."""
    directory = timings_target_dir(step, environment) / "cargo-timings"
    report = directory / "cargo-timing.html"
    try:
        text = report.read_text(encoding="utf-8")
        preserved = directory / f"cargo-timing-{step.timings_slug}.html"
        shutil.copyfile(report, preserved)
        return cargo_timings.summary(cargo_timings.units(text), TIMINGS_TOP)
    except (OSError, ValueError):
        return []


# CI installs the current stable each run (rustup toolchain install stable), and Rust ships one every six weeks
# since 1.85.0 on 2025-02-20: so CI's version follows from the date, without the network.
RUST_TRAIN = (85, datetime.date(2025, 2, 20))


def ci_rust(today):
    """The minor version of the stable Rust CI runs on this date."""
    minor, released = RUST_TRAIN
    return minor + (today - released).days // 42


def rust_version():
    """The rustc the checks here run with, as (major, minor, patch), or None."""
    try:
        output = subprocess.run(["rustc", "--version"], cwd=ROOT, capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError):
        return None
    match = re.match(r"rustc (\d+)\.(\d+)\.(\d+)", output)
    return tuple(int(part) for part in match.groups()) if match else None


def old_rust(version, today):
    """A warning when this Rust is older than CI's: an older clippy flags lints CI's no longer does."""
    if version is None or version[:1] != (1,) or version[1] >= ci_rust(today):
        return None
    return (f"{'.'.join(map(str, version))} is older than CI's stable (1.{ci_rust(today)}): clippy may flag lints "
            "CI doesn't, update with `rustup update`")


def mark_old_rust(steps, warning):
    """A ⚠️ Rust row above the first clippy that runs, and failed clippy rows point at it. Never fails the run."""
    clippy = [step for step in steps if step.name.endswith("clippy") and step.skip is None]
    if not warning or not clippy:
        return
    for step in clippy:
        if step.status == "fail":
            step.detail += "; likely the old Rust above"
    rust = Step("Rust", where="git")
    rust.status, rust.detail = "warn", warning
    steps.insert(steps.index(clippy[0]), rust)


def mod_features(crates):
    """The features CI's workspace-wide test run gives these crates. Cargo unifies features over the packages it
    builds, so a crate tested alone needs the ones the workspace would have turned on for it: horizon-mod-package' index."""
    return " --features horizon-mod-package/index" if crates is not None and "horizon-mod-package" in crates else ""


# What horizon-client's full content-root tests load (mod_content_tests.rs). They take minutes on prepared data, so
# they are #[ignore]d and run here only when one of these changes.
CONTENT_ROOT = ("crates/horizon-client/src/mod_content", "crates/horizon-client-render/src/assets.rs", "crates/horizon-items/",
                "crates/horizon-mod-package/", "crates/horizon-assets/")
# As ci.yml's verify-test: horizon-client's daily tests, which no step here runs, are type-checked but not built
# (crates/horizon-test-macros). The parity harnesses run some of them, so that step builds them.
SKIP_DAILY = "HORIZON_SKIP_DAILY_TESTS"
CONTENT_ROOT_TESTS = "cargo test --locked -p horizon-client-lib --lib mod_content::tests:: -- --ignored"

# holder::tests spawns target/<profile>/examples/holder_actor beside its test binary.
# --tests does not build that executable; use the same explicit prerequisite as CI.
HOLDER_ACTOR = "cargo build --locked -p horizon-mod-package --features runtime-process --example holder_actor"


# --part: the checks of each part. A cold 4-core, 16 GB runner finishes each in under 10 minutes; the client's unit
# tests are alone because compiling them takes nearly all of its memory. split_steps makes the names here that
# plan() doesn't.
PARTS = {
    "rules": ("Cargo.lock", "Public tree", "Repository hygiene", "Layers", "Health", "Addresses", "Export lists",
              "Test stand-ins", "Scoped review records", "rustfmt", "launcher rustfmt"),
    "python": ("Python tests",),
    "clippy": ("clippy",),
    "server-clippy": ("server clippy",),
    "client-tests": ("client unit tests",),
    # The content root tests run from the client library's unit test binary, so they come after it.
    "client-lib-tests": ("client library tests", "content root tests", "tokens.css up to date"),
    # The holder actor first: horizon-mod-package's tests start it.
    "mod-tests": ("holder actor", "mod tests"),
    "other-tests": ("other tests",),
    # Both need the client's library and little else.
    "doc-tests": ("doc tests", "client integration tests"),
    "mod-tools": ("dispatch tests clippy", "dispatch tests tests", "mod registry tests clippy",
                  "mod registry tests tests"),
    "launcher-clippy": ("launcher clippy",),
    "launcher-tests": ("launcher tests",),
    "parity": ("Parity",),
}
# What split_steps makes of the one `tests` step.
SPLIT_TESTS = ("client unit tests", "client library tests", "client integration tests", "mod tests", "other tests")
CLIENT_LIBRARIES = ("horizon-client-lib", "horizon-client-render")
# Cargo turns features on for the packages selected, so a part alone would build and test its crates with fewer than
# `--workspace` does. This resolver mode (unstable, so with the bootstrap switch) gives every selection the workspace's.
WORKSPACE_FEATURES = ("RUSTC_BOOTSTRAP=1 CARGO_UNSTABLE_FEATURE_UNIFICATION=true "
                      "CARGO_RESOLVER_FEATURE_UNIFICATION=workspace ")


def split_steps(steps, crates, members):
    """plan()'s steps with clippy and the tests cut where parts divide them; together they check the same."""
    def tests(name, selection):
        command = f"{WORKSPACE_FEATURES}cargo test --locked {selection}" if selection else None
        return Step(name, command, skip=None if selection else "no crate touched", summary=tests_passed)

    def packages_of(names):
        return " ".join(f"-p {shlex.quote(name)}" for name in names)

    left = sorted(members) if crates is None else list(crates)

    def take(wanted):
        """The crates still left that `wanted` accepts; what no part takes stays for the other tests."""
        taken = [name for name in left if wanted(name)]
        left[:] = [name for name in left if name not in taken]
        return taken

    client = take(lambda name: name == "horizon-client")
    libraries = take(lambda name: name in CLIENT_LIBRARIES)
    mods = take(lambda name: name.startswith(("horizon-mod-", "cargo-horizon-mod")))
    split = []
    for step in steps:
        if step.name == "clippy":
            server = step.skip or (None if CI_CLIPPY_SERVER in step.command else "game untouched")
            split += [Step("clippy", CI_CLIPPY, skip=step.skip),
                      Step("server clippy", CI_CLIPPY_SERVER, skip=server)]
        elif step.name == "tests" or step.name.startswith("tests:"):
            split += [tests("client unit tests", "-p horizon-client --lib --bins" if client else ""),
                      tests("client library tests", libraries and f"{packages_of(libraries)} --tests"),
                      tests("client integration tests", "-p horizon-client --test '*'" if client else ""),
                      tests("mod tests", mods and f"{packages_of(mods)} --tests"),
                      tests("other tests", left and f"{packages_of(left)} --tests")]
        else:
            if step.name in ("holder actor", "content root tests", "tokens.css up to date", "doc tests"):
                step.command = WORKSPACE_FEATURES + step.command  # reuse what the part's other steps built
            split.append(step)
    return split


def part_of(step):
    return next(part for part, names in PARTS.items() if step.name in names)


def check_of(step):
    """What a step checks, to tell whether a saved result answers it; --timings doesn't change that."""
    return [step.command and step.command.replace(" --timings", ""), step.skip]


def save_results(directory, part, base, revision, changed_during_run, seconds, steps):
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / f"{part}.json"
    # Written aside and renamed: --merge never meets half a file.
    path.with_suffix(".tmp").write_text(json.dumps({
        "part": part, "commit": revision[0], "base": base, "clean": not revision[1],
        "changed_during_run": changed_during_run, "seconds": seconds,
        "machine": machine_facts(),
        "steps": {step.name: {"check": check_of(step), "status": step.status, "detail": step.detail,
                              "seconds": step.seconds, "timings": step.timings_lines,
                              "datafix": getattr(step, "datafix_selected", False)} for step in steps}}), encoding="utf-8")
    path.with_suffix(".tmp").replace(path)


# What save_results writes for a check; a skipped one has no seconds.
RESULT_FIELDS = {"check": (list,), "status": (str,), "detail": (str,), "seconds": (int, float, type(None)),
                 "timings": (list,), "datafix": (bool,)}


def typed(value, kinds):
    if type(value) not in kinds:
        raise TypeError(f"{value!r} is not what a part writes")
    return value


def merge_results(directory, base, revision, steps):
    """Fill the steps from the parts' result files; returns the slowest part's seconds. A check that should have run
    fails unless a part ran that very check on this clean commit, against this base: a part that crashed, never started
    or checked something else must not read as passed. A file counts only as its own part's: named <part>.json, in
    the results directory or that part's self-check-<part> artifact directory, claiming no other part's checks, and
    the only file for its part — anything else could let one part's run overwrite another's verdict."""
    results, changed, duplicates, seen, seconds = {}, set(), set(), {}, {}
    for path in sorted(directory.rglob("*.json")):
        try:
            found = json.loads(path.read_text(encoding="utf-8"))
            if (found["commit"], found["base"], found["clean"]) != (revision[0], base, True) or revision[1]:
                continue
            part = typed(found["part"], (str,))
            if part not in PARTS or path.name != f"{part}.json" or \
                    path.parent not in (directory, directory / f"self-check-{part}"):
                raise ValueError(f"{part!r} results belong in {part}.json or self-check-{part}/{part}.json")
            if part in seen:  # two verdicts for one part's checks: neither counts, whichever sorted first
                duplicates.add(part)
                seconds.pop(part, None)
                for name in PARTS[part]:
                    results.pop(name, None)
                raise ValueError(f"duplicate {part} results in {seen[part]} and {path}; neither counts")
            seen[part] = path
            if found["changed_during_run"]:
                changed.add(part)
                continue
            # Checked whole before anything counts: a damaged file adds nothing.
            machine = {name: typed(found["machine"][name], (bool,)) for name in ("gpu_tests_skipped", "prepared_data")}
            part_results = {name: {"machine": machine, **{key: typed(result[key], kind) for key, kind in RESULT_FIELDS.items()}}
                            for name, result in found["steps"].items()}
            for line in (line for result in part_results.values() for line in result["timings"]):
                typed(line, (str,))
            if foreign := sorted(part_results.keys() - PARTS[part]):
                raise ValueError(f"the {part} part does not run {', '.join(foreign)}")
            seconds[part] = typed(found["seconds"], (int, float))
            results.update(part_results)
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
            print(f"pr_ready: {path} is no part's result: {error!r}", file=sys.stderr)
    for step in steps:
        found, part = results.get(step.name), part_of(step)
        if part in duplicates and step.status in {None, "list", "pass"}:
            # Before the planned-status guard below: a listed or already-passing Parity plan is only a
            # placeholder for the part's verdict, so duplicate verdicts fail it; a skipped step stays skipped.
            step.status = "fail"
            step.machine = {"gpu_tests_skipped": False, "prepared_data": True}  # ran nowhere: the failure says it all
            step.detail = f"duplicate results from the {part} part; neither counts"
            continue
        if found and found["status"] not in {"pass", "fail"}:
            found = None  # no verdict: the part didn't run it
        # Parity is only listed where the vanilla data is missing, but a part may have had it. A part that left
        # datafix out doesn't answer a merge that asks for it. A failure always shows, also where the records here
        # select no harness and the plan already says "pass".
        ran_elsewhere = found and (
            step.status in {"list", "pass"} and found["status"] == "fail"
            or step.status == "list" and (found["datafix"] or not getattr(step, "datafix_selected", False)))
        if step.status is not None and not ran_elsewhere:
            continue
        if ran_elsewhere or (found and found["check"] == check_of(step)):
            step.status, step.detail, step.seconds = found["status"], found["detail"], found["seconds"]
            step.timings_lines, step.machine = found["timings"], found["machine"]
            if step.name == "Parity":  # that machine chose the harnesses: its host rules and records can differ from these
                step.detail = "; ".join(filter(None, (step.detail, "as selected on the machine that ran it")))
        else:
            step.status = "fail"
            step.machine = {"gpu_tests_skipped": False, "prepared_data": True}  # ran nowhere: the failure says it all
            step.detail = (f"the checkout changed while the {part} part ran" if part in changed else
                           f"no result from the {part} part for this commit, base and selection")
    return max(seconds.values(), default=0)


def plan(args, base, changed, crates_of, libraries, dependencies, review_base=None):
    """The checks for these changed files, in the order they run."""
    rust = any(workspace_rust(path) for path in changed)
    launcher = any(launcher_rust(path) for path in changed)
    crates = touched_crates(changed, crates_of) if rust else []
    # An unrecognised Rust path must not silently skip validation.
    if rust and crates == []:
        crates = None
    selection = "--workspace" if crates is None else " ".join(f"-p {shlex.quote(c)}" for c in crates)
    # CI's own clippy commands: a crate checked alone gets other features than in CI's workspace-wide run, and an
    # unused import behind a feature passed here and failed in CI (#1895). Warm, the workspace run costs about what
    # the touched crates and their dependents did (14-32 s against 14-17 s on the Mac mini, 2026-10-26).
    clippy_crates = dependent_crates(crates, dependencies)
    clippy = CI_CLIPPY
    if clippy_crates is None or "horizon-client" in clippy_crates:
        clippy = f'status=0\n{CI_CLIPPY} || status=$?\n{CI_CLIPPY_SERVER} || status=$?\nexit "$status"'
    test_skip = None if crates is None or crates else "no crate touched"
    doc_crates = sorted(libraries if crates is None else libraries.intersection(crates))
    doc_selection = "--workspace" if crates is None else " ".join(f"-p {shlex.quote(c)}" for c in doc_crates)
    no_rust = "no Rust change"
    python_tests = Step("Python tests", "python3 -m unittest discover -s tests", where="here", summary=unittest_passed)
    python_tests.serial = getattr(args, "serial_python_tests", False)
    steps = [
        Step("Cargo.lock", where="git"),
        Step("Public tree", "python3 tools/check_public_tree.py", where="here"),
        Step("Repository hygiene", "python3 tools/ci/check_repository_hygiene.py", where="here"),
        # docs/layers.md: a crate depends only on its own layer or a lower one, and the exceptions only shrink.
        Step("Layers", f"python3 tools/check_layers.py --base {shlex.quote(base)}", where="here"),
        Step("Health", f"python3 tools/check_health.py --base {shlex.quote(base)}", where="here"),
        Step("Addresses", f"python3 tools/check_addresses.py --base {shlex.quote(base)}", where="here"),
        # tools/hotspots/README.md: export brace lists stay at 12 names or under; longer ones only shrink.
        Step("Export lists", "python3 tools/hotspots/check_lists.py", where="here"),
        # tools/hotspots/check_stand_ins.py: test stand-ins keep up with the hooks and traits they mirror.
        Step("Test stand-ins", "python3 tools/hotspots/check_stand_ins.py", where="here"),
        Step("Scoped review records", "python3 tools/check_security_review.py --base "
             + shlex.quote(review_base or base) + " --against HEAD --worktree", where="here"),
        # Always, as in CI: some read the crates or the workflows.
        python_tests,
        # Cargo fmt, then the files no `mod` line reaches, checked by path.
        Step("rustfmt", "python3 tools/ci/format_scan.py", skip=None if rust else no_rust),
        Step("clippy", clippy, skip=None if rust else no_rust),
        Step("holder actor", HOLDER_ACTOR,
             skip=None if crates is None or "horizon-mod-package" in crates else "holder tests untouched"),
        Step("tests" + (": workspace" if crates is None else f": {', '.join(crates)}" if crates else ""),
             f"cargo test --locked {selection}{mod_features(crates)} --tests",
             skip=test_skip, summary=tests_passed),
        Step("doc tests", f"cargo test --locked {doc_selection} --doc",
             skip=test_skip or (None if doc_crates else "no library touched"), summary=tests_passed),
        Step("content root tests", CONTENT_ROOT_TESTS, summary=tests_passed,
             skip=None if crates is None or any(p.startswith(CONTENT_ROOT) for p in changed)
             else "content root untouched"),
        Step("tokens.css up to date", "cargo test --locked -p horizon-theme --lib tokens_css_is_up_to_date",
             skip=None if any(p.startswith(("crates/horizon-theme/", "xtask/")) for p in changed)
             else "theme untouched"),
    ]
    dispatch_skip = None if any(path.startswith(DISPATCH_TEST_INPUTS) for path in changed) \
        else "dispatch surface untouched"
    registry_skip = None if any(path.startswith("crates/horizon-mod-registry/") for path in changed) \
        else "mod registry untouched"
    for name, manifest, skip in (("dispatch tests", DISPATCH_TESTS, dispatch_skip),
                                 ("mod registry tests", MOD_REGISTRY, registry_skip)):
        steps.extend([
            Step(f"{name} clippy",
                 f"CARGO_BUILD_JOBS=${{CARGO_BUILD_JOBS:-4}} python3 tools/ci/check_warnings.py cargo clippy --keep-going --manifest-path {manifest}"
                 " --all-targets --locked", skip=skip),
            Step(f"{name} tests",
                 f"CARGO_BUILD_JOBS=${{CARGO_BUILD_JOBS:-4}} cargo test --manifest-path {manifest}"
                 " --locked -- --test-threads=4", skip=skip, summary=tests_passed),
        ])
    launcher_skip = None if launcher else "launcher untouched"
    for name, command in [("launcher rustfmt", "cargo fmt --check"),
                          ("launcher clippy", "python3 ../tools/ci/check_warnings.py cargo clippy --keep-going --all-targets --locked $features"),
                          ("launcher tests", "cargo test --locked --lib --bins --tests $features")]:
        home = f"\n{LAUNCHER_TEST_SCRATCH}" if name == "launcher tests" else ""
        steps.append(Step(name, f"cd launcher && {LAUNCHER_FEATURES}{home}\nin_shell {shlex.quote(command)}",
                          skip=launcher_skip, summary=tests_passed if name == "launcher tests" else None))
    harness = Step("Parity", summary=parity_summary)
    affected = affected_here(changed)
    local_data = (ROOT / ".local" / "minecraft").exists() and (ROOT / ".local" / "horizon-client").exists()
    in_scope = args.harnesses or runs_parity(changed)
    if not args.quick and not in_scope:
        # What CI does with this pull request: nothing here, parity-main on main.
        harness.status = "list"
        why = "no harness, oracle, probe or runner change; --harnesses runs them here"
        if affected is None:
            harness.detail = f"not run ({why}): parity-main checks this on main"
        elif not affected:
            harness.detail = "no harness affected"
        else:
            harness.detail = f"{len(affected)} affected, left to parity-main on main ({why}): {short_list(affected)}"
    elif args.quick or (args.host == "local" and not local_data) or (args.host != "local" and args.host not in HARNESS_SETUP):
        harness.status = "list"
        why = "--quick" if args.quick else "no vanilla data here"
        if affected is None:
            harness.detail = f"not run ({why}): CI's parity job picks the affected harnesses"
        elif not affected:
            harness.detail = "no harness affected"
        else:
            harness.detail = f"{len(affected)} affected, to run in CI ({why}): {short_list(affected)}"
    elif affected == []:
        harness.status, harness.detail = "pass", "no harness affected"
    elif args.host == "local":
        harness.where, harness.command = "here", f"PARITY_HOSTS= python3 tools/parity.py --changed {shlex.quote(base)} --timeout 1500"
    else:
        listing = "\n".join(sorted(changed))
        harness.command = f"""export HORIZON_PREPARE_KEY={prepare_key()}
{HARNESS_SETUP[args.host]}
cat > "$RUNNER_TEMP/changed" <<'PR_READY_CHANGED'
{listing}
PR_READY_CHANGED
PARITY_HOSTS= python3 tools/parity.py --changed-files "$RUNNER_TEMP/changed" --timeout 1500"""
    datafix = getattr(args, 'datafix', False)
    harness.datafix_selected = datafix
    if not datafix:
        print('datafix parity not run: opt in with --datafix and a private HORIZON_DATAFIX_ROOT (default checkout .local/datafix).', file=sys.stderr)
        if harness.command:
            harness.command += ' --exclude datafix'
    steps.append(harness)
    if any(getattr(args, name, None) for name in ("part", "list_parts", "merge")):
        steps = split_steps(steps, crates, crates_of)
    if getattr(args, "timings", False):
        mark_timings(steps)
    return steps


CLIPPY_CACHE_HINT = (
    "pr_ready: the first clippy run builds the whole workspace once (cold, can take 20+ min); later runs are warm. "
    "Set RUSTC_WRAPPER=sccache with CARGO_INCREMENTAL=0 to reuse dependency builds across branches and checkouts."
)


def discover_python_test_files(tests_dir=None):
    """Enumerate the test files `unittest discover -s tests` would run, in sorted order."""
    root = (ROOT / "tests") if tests_dir is None else Path(tests_dir)
    if not root.is_dir():
        return []
    files = []

    def walk(directory):
        try:
            entries = sorted(directory.iterdir(), key=lambda path: path.name)
        except OSError:
            return
        for entry in entries:
            if entry.is_file() and fnmatch.fnmatch(entry.name, "test*.py"):
                files.append(entry)
            elif entry.is_dir() and entry.name != "__pycache__" and entry.name.isidentifier():
                if (entry / "__init__.py").is_file():
                    walk(entry)

    walk(root)
    return files


def _is_parallel_python_tests(step):
    return step.name == "Python tests" and not getattr(step, "serial", False)


def _python_test_label(path, tests_root):
    try:
        return path.relative_to(ROOT).as_posix()
    except ValueError:
        parent = tests_root.parent
        return path.relative_to(parent).as_posix() if parent != tests_root else path.name


class CheckProcesses:
    """Cancel local check commands without signalling a process from its non-reaping thread."""

    def __init__(self):
        self.stopping = threading.Event()

    def reap(self, process, interrupted):
        while True:
            stopping = self.stopping.is_set() or interrupted.is_set()
            if stopping:
                process_tree.kill(process)
            try:
                process_tree.wait(process, timeout=None if stopping else 0.1)
                break
            except subprocess.TimeoutExpired:
                continue
        process_tree.ended(process)

    @contextmanager
    def output(self, command, cwd, env):
        if self.stopping.is_set():
            yield None
            return

        ready = threading.Event()
        interrupted = threading.Event()
        process = None

        def reap_when_ready():
            ready.wait()
            if process is not None:
                self.reap(process, interrupted)

        # Start the reaper before the command so interrupted thread startup cannot leave a live process unowned.
        reaper = threading.Thread(target=reap_when_ready, daemon=True)
        with ExitStack() as cleanup:
            try:
                reaper.start()
                if not self.stopping.is_set():
                    process = cleanup.enter_context(process_tree.popen(
                        command, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                        text=True, errors="replace",
                    ))
                    ready.set()
                yield process
            except BaseException:
                interrupted.set()
                raise
            finally:
                ready.set()
                if process is not None:
                    try:
                        reaper.join()
                    except BaseException:
                        interrupted.set()
                        reaper.join()
                        raise


def completed_python_output(output):
    """Strip the actual runner's completion record; missing completion is never a successful test run."""
    complete = len(PYTHON_TEST_COMPLETED.findall(output)) == 1
    output = PYTHON_TEST_COMPLETED.sub("", output)
    if not complete:
        output += "\nparallel unittest worker exited without a completed test run\n"
    return output, complete


def run_python_tests(step, verbose, environment=None, tests_dir=None, max_workers=None, processes=None):
    """Run each discovered Python test file in its own subprocess across a bounded worker pool."""
    processes = processes or CheckProcesses()
    if processes.stopping.is_set():
        return
    env = (os.environ if environment is None else environment).copy()
    if os.name == "nt":
        env["PYTHONUTF8"] = "1"
    tests_root = (ROOT / "tests") if tests_dir is None else Path(tests_dir)
    files = discover_python_test_files(tests_root)
    print(f"  {step.name}...", file=sys.stderr, flush=True)
    started = time.monotonic()

    if not files:
        command = [sys.executable, "-c", PYTHON_TEST_WORKER, "discover", "-s", str(tests_root)]
        try:
            with processes.output(command, cwd=ROOT, env=env) as process:
                if process is None:
                    return
                step.output, complete = completed_python_output(process.stdout.read())
            if verbose and step.output:
                for line in step.output.splitlines(keepends=True):
                    print("    " + line, end="", file=sys.stderr)
            step.status = "pass" if process.returncode == 0 and complete else "fail"
        except OSError as error:
            step.status, step.detail = "fail", str(error)
        step.seconds = int(time.monotonic() - started)
        finish(step, verbose)
        return

    workers = max(1, min(len(files), max_workers or min(os.cpu_count() or 4, PYTHON_TEST_MAX_WORKERS)))
    print_lock = threading.Lock()

    def run_one(path):
        label = _python_test_label(path, tests_root)
        command = [sys.executable, "-c", PYTHON_TEST_WORKER, "discover", "-s", str(path.parent), "-t", str(tests_root),
                   "-p", path.name]
        try:
            with processes.output(command, cwd=ROOT, env=env) as process:
                if process is None:
                    return
                output, complete = completed_python_output(process.stdout.read())
            returncode = process.returncode
        except OSError as error:
            returncode, output, complete = 1, f"{error}\n", False
        if verbose:
            with print_lock:
                print(f"    === {label} ===", file=sys.stderr)
                for line in output.splitlines(keepends=True):
                    print("    " + line, end="", file=sys.stderr)
                if output and not output.endswith("\n"):
                    print(file=sys.stderr)
                sys.stderr.flush()
        return label, returncode, output, complete

    results = []
    pool = concurrent.futures.ThreadPoolExecutor(max_workers=workers)
    try:
        futures = [pool.submit(run_one, path) for path in files]
        for future in concurrent.futures.as_completed(futures):
            if processes.stopping.is_set():
                return
            results.append(future.result())
    except BaseException:
        processes.stopping.set()
        raise
    finally:
        # Stop the active trees before waiting for any worker, and drop work still in the queue.
        pool.shutdown(cancel_futures=True)

    results.sort(key=lambda item: item[0])
    total_ran = 0
    total_counts = {}
    any_failed = False
    failed_files = []
    sections = []

    for label, returncode, output, complete in results:
        ran, failed, counts = _parse_unittest_counts(output) if complete else (None, True, {})
        # Python 3.12+ exits 5 ("NO TESTS RAN") when an individual file has 0 tests; only fail if the whole suite does.
        empty_file = returncode == 5 and ran == 0 and not failed and "NO TESTS RAN" in output
        worker_failed = failed or (returncode != 0 and not empty_file)
        if ran is not None:
            total_ran += ran
        for key, value in counts.items():
            total_counts[key] = total_counts.get(key, 0) + value
        if worker_failed:
            any_failed = True
            failed_files.append(label)
            if not counts.get("failures") and not counts.get("errors"):
                total_counts["errors"] = total_counts.get("errors", 0) + 1
            body = output if output.endswith("\n") else output + "\n"
            sections.append(f"=== FAIL: {label} ===\n{body}")

    if total_ran == 0 and not any_failed and not total_counts.get("skipped"):
        any_failed = True

    elapsed = time.monotonic() - started
    noun = "test" if total_ran == 1 else "tests"
    file_noun = "file" if len(files) == 1 else "files"
    summary_lines = [f"Ran {total_ran} {noun} across {len(files)} {file_noun} in {elapsed:.1f}s\n",
                     f"\n{_format_unittest_outcome(any_failed, total_counts)}\n"]
    if failed_files:
        summary_lines.append(f"Failed files: {', '.join(failed_files)}\n")
    summary_text = "".join(summary_lines)
    if verbose:
        for line in summary_text.splitlines(keepends=True):
            print("    " + line, end="", file=sys.stderr)
        sys.stderr.flush()

    step.output = "".join(sections) + ("\n" if sections else "") + summary_text
    step.status = "fail" if any_failed else "pass"
    step.seconds = int(elapsed)
    finish(step, verbose)


def run_script(steps, host, verbose, processes=None):
    """Runs the steps in one shell on host (here for "local"), each between markers, reading results as they come."""
    processes = processes or CheckProcesses()
    if not steps or processes.stopping.is_set():
        return
    # Explicit local opt-in can select datafix even with unknown dependencies.
    # Preserve the validated absolute path across the subprocess cwd change.
    environment = os.environ.copy()
    if host == 'local' and any(step.name == 'Parity' and getattr(step, 'datafix_selected', False) for step in steps):
        from tools.datafix_paths import VARIABLE, writable_root
        environment[VARIABLE] = str(writable_root())
    if host == "local" and os.name == "nt":
        run_windows(steps, verbose, environment, processes)
        return
    if host == "local" and any(_is_parallel_python_tests(step) for step in steps):
        batch = []
        for step in steps:
            if _is_parallel_python_tests(step):
                if batch:
                    run_script(batch, host, verbose, processes)
                    batch = []
                run_python_tests(step, verbose, environment, processes=processes)
                if processes.stopping.is_set():
                    return
            else:
                batch.append(step)
        if batch:
            run_script(batch, host, verbose, processes)
        return
    parts = [HOST_SETUP.get(host, ""), "set +e", f"export {SKIP_DAILY}=1"]
    first_clippy = True
    for index, step in enumerate(steps):
        if step.name.endswith("clippy") and first_clippy:
            first_clippy = False
            parts.append('case "${RUSTC_WRAPPER:-}" in sccache|*/sccache|sccache.exe|*/sccache.exe) ;; '
                         f'*) printf \'%s\\n\' {shlex.quote("@@pr_ready:hint:" + CLIPPY_CACHE_HINT)} ;; esac')
        clear = summary = ""
        command = step.command
        if step.name == "Parity":
            command = f"export {SKIP_DAILY}=0\n{command}"
        if getattr(step, "timings", False):
            # Clear Cargo's report first so only this step's own report is summarised (tools/parity.py does the
            # same), then keep a per-step copy and report its slowest units back between the step's markers.
            # The target directory is cargo's own (cargo metadata), honouring CARGO_TARGET_DIR and config.
            workspace = timings_workspace(step)
            metadata = "cargo metadata --no-deps --format-version 1"
            if workspace:
                metadata = f"(cd {shlex.quote(workspace)} && {metadata})"
            preserved = f"$timings_dir/cargo-timing-{step.timings_slug}.html"
            # Slugs contain only single hyphens, so numbered reports have a distinct boundary.
            numbered = f'"$timings_dir"/cargo-timing-{step.timings_slug}--*.html'
            clear = (f"timings_target=$({metadata} 2>/dev/null | python3 -c \"import json,sys; "
                     f"print(json.load(sys.stdin).get('target_directory', ''))\" 2>/dev/null); "
                     f"timings_dir=\"${{timings_target:-${{CARGO_TARGET_DIR:-{timings_base(step)}}}}}/cargo-timings\"; "
                     f'rm -f "$timings_dir/cargo-timing.html" "{preserved}" {numbered}\n')
            # A step may invoke cargo more than once on separate lines (the client clippy step runs CI's two
            # clippy commands in sequence): cargo replaces cargo-timing.html each time, so preserve each report
            # but the last between invocations, and the summary below combines every preserved report's units.
            if command:
                lines = command.split("\n")
                cargo_lines = [at for at, line in enumerate(lines)
                               if "--timings" in line and CARGO_TIMINGS_RE.search(line)]
                if len(cargo_lines) > 1:
                    rebuilt, kept = [], 0
                    for at, line in enumerate(lines):
                        rebuilt.append(line)
                        if at in cargo_lines[:-1]:
                            kept += 1
                            rebuilt.append(f'[ -f "$timings_dir/cargo-timing.html" ] && '
                                           f'cp "$timings_dir/cargo-timing.html" '
                                           f'"$timings_dir/cargo-timing-{step.timings_slug}--{kept}.html" '
                                           f'2>/dev/null || true; rm -f "$timings_dir/cargo-timing.html"')
                    command = "\n".join(rebuilt)
            summary = (f'if [ -f "$timings_dir/cargo-timing.html" ]; then '
                       f'cp "$timings_dir/cargo-timing.html" "{preserved}" 2>/dev/null || true; fi; '
                       f'( shopt -s nullglob; reports=({numbered}); '
                       f'[ ! -f "{preserved}" ] || reports+=("{preserved}"); '
                       f'if ((${{#reports[@]}})); then '
                       f'python3 tools/ci/cargo_timings.py "${{reports[@]}}" '
                       f'--top {TIMINGS_TOP} | sed "s|^|@@pr_ready:timings:{index}:|" || true; fi )\n:\n')
        parts.append(f"{clear}echo '@@pr_ready:begin:{index}'; started=$(date +%s)\n( {command}\n) 2>&1 < /dev/null\n"
                     f"status=$?;\n{summary}echo; echo \"@@pr_ready:end:{index}:$status:$(( $(date +%s) - started ))\"")
    script = "\n".join(parts)
    if host == "local":
        command = ["bash", "-c", script]
    else:
        command = [str(RBUILD), host, "--", "bash", "-c", script]
    current = None
    with processes.output(command, cwd=ROOT, env=environment) as process:
        if process is None:
            return
        for line in process.stdout:
            marker = re.match(r"@@pr_ready:(begin|end):(\d+)(?::(\d+):(\d+))?$", line.strip())
            if marker and marker.group(1) == "begin":
                current = steps[int(marker.group(2))]
                print(f"  {current.name}...", file=sys.stderr, flush=True)
            elif marker:
                step = steps[int(marker.group(2))]
                step.status = "pass" if marker.group(3) == "0" else "fail"
                step.seconds = int(marker.group(4))
                finish(step, verbose)
                current = None
            elif line.startswith("@@pr_ready:timings:"):
                _, _, rest = line.partition("@@pr_ready:timings:")
                number, _, text = rest.partition(":")
                try:
                    steps[int(number)].timings_lines.append(text.rstrip("\n"))
                except (ValueError, IndexError):
                    pass
            elif line.startswith("@@pr_ready:hint:"):
                print(line.removeprefix("@@pr_ready:hint:"), end="", file=sys.stderr, flush=True)
            elif current is not None:
                current.output += line
                if verbose:
                    print("    " + line, end="", file=sys.stderr)
            elif verbose or host != "local":
                print("    " + line, end="", file=sys.stderr)
    for step in steps:
        if step.status is None:
            step.status, step.detail = "fail", ("did not finish" if step.output else f"not run: {host} unreachable?")
            finish(step, verbose)


def run_windows(steps, verbose, environment=None, processes=None):
    """Run local checks directly on Windows without requiring a Unix shell. Each runs in its own job
    (tools/process_tree.py): what a check starts, a harness's game say, ends with it, or with this process."""
    processes = processes or CheckProcesses()
    first_clippy = True
    for step in steps:
        if processes.stopping.is_set():
            return
        command = shlex.split(step.command)
        cwd = ROOT
        env = (os.environ if environment is None else environment).copy()
        env["PYTHONUTF8"] = "1"
        if step.name == "Parity":
            env[SKIP_DAILY] = "0"
        else:
            env[SKIP_DAILY] = "1"
        if command and command[0].startswith("CARGO_BUILD_JOBS="):  # the shell form, with no shell to read it
            command.pop(0)
            env.setdefault("CARGO_BUILD_JOBS", "4")
        scratch = None
        if step.name == "Python tests" and _is_parallel_python_tests(step):
            run_python_tests(step, verbose, env, processes=processes)
            continue
        if step.name == "Public tree":
            command = [sys.executable, "tools/check_public_tree.py"]
        elif step.name == "Layers":
            command = [sys.executable, "tools/check_layers.py", *command[2:]]
        elif step.name == "Health":
            command = [sys.executable, "tools/check_health.py", *command[2:]]
        elif step.name == "Addresses":
            command = [sys.executable, "tools/check_addresses.py", *command[2:]]
        elif step.name == "Export lists":
            command = [sys.executable, "tools/hotspots/check_lists.py"]
        elif step.name == "Test stand-ins":
            command = [sys.executable, "tools/hotspots/check_stand_ins.py"]
        elif step.name == "Scoped review records":
            command = [sys.executable, *command[1:]]
        elif step.name == "Python tests":
            command = [sys.executable, "-m", "unittest", "discover", "-s", "tests"]
        elif step.name == "rustfmt":
            command = [sys.executable, "tools/ci/format_scan.py"]
        elif step.name == "clippy":
            command = [sys.executable, *shlex.split(CI_CLIPPY)[1:]]  # server clippy runs in CI (Linux)
        elif step.name.startswith("tests"):
            command = shlex.split(step.command)
            # Match lab.game_env for the large game fixtures on Rust test threads.
            env.setdefault("RUST_MIN_STACK", "16777216")
        elif step.name == "tokens.css up to date":
            command = shlex.split(step.command)
        elif step.name == "launcher rustfmt":
            command = ["cargo", "fmt", "--check"]
            cwd = ROOT / "launcher"
        elif step.name == "launcher clippy":
            command = [sys.executable, "../tools/ci/check_warnings.py", "cargo", "clippy", "--keep-going",
                       "--all-targets", "--locked"]
            cwd = ROOT / "launcher"
        elif step.name == "launcher tests":
            command = ["cargo", "test", "--locked", "--lib", "--bins", "--tests"]
            cwd = ROOT / "launcher"
            scratch = tempfile.mkdtemp(prefix="horizon-launcher-tests-", dir=launcher_test_base())
            env.update({name: os.path.join(scratch, path) for name, path in LAUNCHER_TEST_HOME})
        elif step.name == "Parity":
            command = shlex.split(step.command)
            if command and command[0] == "PARITY_HOSTS=":
                command.pop(0)
            if command and command[0] == "python3":
                command[0] = sys.executable
            env["PARITY_HOSTS"] = ""
        elif command and command[0] == "python3":
            command[0] = sys.executable

        if getattr(step, "timings", False):
            # The commands rebuilt above (clippy, the launcher's) never saw plan()'s --timings.
            if "--timings" not in command:
                for at in range(len(command) - 1):
                    if command[at] == "cargo" and command[at + 1] in ("test", "build", "clippy"):
                        command.insert(at + 2, "--timings")
                        break
            try:
                (timings_target_dir(step, env) / "cargo-timings" / "cargo-timing.html").unlink(missing_ok=True)
            except OSError:
                pass
        if step.name.endswith("clippy") and first_clippy:
            first_clippy = False
            if Path(env.get("RUSTC_WRAPPER", "")).name not in ("sccache", "sccache.exe"):
                print(CLIPPY_CACHE_HINT, file=sys.stderr, flush=True)
        print(f"  {step.name}...", file=sys.stderr, flush=True)
        started = time.monotonic()
        try:
            with processes.output(command, cwd=cwd, env=env) as process:
                if process is None:
                    return
                for line in process.stdout:
                    step.output += line
                    if verbose:
                        print("    " + line, end="", file=sys.stderr)
            status = process.returncode
            step.status = "pass" if status == 0 else "fail"
            if getattr(step, "timings", False):
                step.timings_lines = collect_timings(step, env)
        except OSError as error:
            step.status, step.detail = "fail", str(error)
        finally:
            if scratch:
                shutil.rmtree(scratch, ignore_errors=True)
        step.seconds = int(time.monotonic() - started)
        finish(step, verbose)


def builds_apart(launcher):
    """Whether the launcher's checks can run beside the workspace's: on a machine with the cores and memory for two
    builds (a testbox has 16 and 64 GB), and where Cargo builds it in another folder, whose lock the other doesn't hold."""
    if not launcher or (os.cpu_count() or 1) < 16:
        return False
    folders = []
    for name in (launcher[0].name, "clippy"):
        probe = Step(name)
        probe.timings_dir = timings_report_dir(probe)
        folders.append(timings_target_dir(probe))
    return folders[0] != folders[1]


def run_checks(steps, host, verbose):
    """Runs the checks: the Python ones here beside the cargo ones on host, then the harnesses.

    The Python tests and the public-tree check only read files, and they took about two minutes of a warm run that
    waited for them before cargo started (114 of 213 s, 2026-11-03). Side by side, the run takes about as long as the
    longer of the two. The launcher is its own workspace: where builds_apart, it runs beside the rest too (on a testbox
    it took 2 min 11 s of a 6 min 52 s run, 2026-12-29). The harnesses build with cargo, so they still come after. With
    --verbose, every check's
    output is shown, and the checks run one after another so that it doesn't interleave.
    """
    here = [step for step in steps if step.where == "here" and step.status is None]
    beside = [step for step in here if step.name != "Parity"]
    after = [step for step in here if step.name == "Parity"]
    on_host = [step for step in steps if step.where == "host" and step.status is None]
    if verbose:
        run_script(beside + after, "local", verbose)
        run_script(on_host, host, verbose)
        return
    processes = CheckProcesses()
    startup_finished = threading.Event()
    launcher = [step for step in on_host if step.name.startswith("launcher ")] if host == "local" else []
    if not builds_apart(launcher):
        launcher = []

    def run_beside(group):
        startup_finished.wait()
        run_script(group, "local", verbose, processes)

    workers = [threading.Thread(target=run_beside, args=(group,)) for group in (beside, launcher) if group]
    try:
        for worker in workers:
            worker.start()
        startup_finished.set()
        run_script([step for step in on_host if step not in launcher], host, verbose)
        for worker in workers:
            worker.join()
    except BaseException:
        # An interrupt before start() returns releases the worker only after cancelling its checks.
        processes.stopping.set()
        startup_finished.set()
        for worker in workers:
            if worker.is_alive():
                worker.join()
        raise
    run_script(after, "local", verbose)


def finish(step, verbose):
    if step.status == "pass" and step.summary:
        step.detail = step.summary(step.output)
    elif step.status == "fail":
        step.detail = (step.summary(step.output) if step.summary else "") or step.detail or "failed"
        if not verbose and step.output:
            lines = step.output.splitlines(keepends=True)
            tail = 40
            if step.name == "Python tests" and len(lines) > tail:
                # unittest puts the case name before the traceback. Keep clipped
                # headers, but don't repeat ones already visible in the tail.
                headers = [line for i, line in enumerate(lines[:-tail])
                           if i and lines[i - 1].startswith("===")
                           and line.startswith(("FAIL: ", "ERROR: ", "UNEXPECTED SUCCESS: "))]
                limit = 8
                sys.stderr.writelines(headers[:limit])
                if len(headers) > limit:
                    print(f"... {len(headers) - limit} more test cases (use --verbose)", file=sys.stderr)
            print("".join(lines[-tail:]), end="", file=sys.stderr)
    took = f" ({duration(step.seconds)})" if step.seconds is not None else ""
    print(f"  {step.name}: {step.status}{took}", file=sys.stderr, flush=True)


MARK = {"pass": "✅", "fail": "❌", "skip": "➖", "list": "➖", "warn": "⚠️"}


def revision_state():
    """Snapshot before selection and after checks; ignored build output is excluded."""
    untracked = git("ls-files", "--others", "--exclude-standard", "-z").split("\0")[:-1]
    metadata = []
    for path in untracked:
        # Never open untracked content: symlinks can dangle or name directories,
        # and FIFOs/devices must not be read. Dirty starts are uncertified anyway.
        try:
            info = (ROOT / path).lstat()
            link = os.readlink(ROOT / path) if stat.S_ISLNK(info.st_mode) else None
            metadata.append((path, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns, link))
        except OSError:
            metadata.append((path, "unavailable"))
    return (git("rev-parse", "HEAD").strip(),
            git("status", "--porcelain=v1", "--untracked-files=all"),
            git("diff", "HEAD", "--binary") + repr(metadata))


def gpu_backend():
    """WGPU_BACKEND as Cargo's test binaries see it: the environment's, else the Cargo home's `[env]`
    (how testbox.yml sets it, out of this script's own environment)."""
    if "WGPU_BACKEND" in os.environ:
        return os.environ["WGPU_BACKEND"]
    home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    try:
        value = tomllib.loads((home / "config.toml").read_text(encoding="utf-8"))["env"]["WGPU_BACKEND"]
    except (OSError, KeyError, ValueError):
        return None
    return value.get("value") if isinstance(value, dict) else value


def machine_facts():
    """What this machine's tests leave out though Cargo counts them: the block says so, also for a part run elsewhere."""
    resource_override = os.environ.get("HORIZON_TEST_RESOURCES")
    resources = lab.RESOURCES.relative_to(lab.ROOT)
    resource_roots = [Path(resource_override)] if resource_override is not None else [
        ROOT / resources, ROOT.parent.parent / resources]
    return {"gpu_tests_skipped": sys.platform != "win32" and gpu_backend() == "dx12",
            "prepared_data": any((root / "gameplay-facts.json").is_file() for root in resource_roots)}


def block(args, base, merge_base, changed, counts, steps, label, elapsed, revision, changed_during_run=False,
          skipped=(0, 0)):
    where = "parts side by side" if getattr(args, "merge", None) else \
        socket.gethostname().split(".")[0] if args.host == "local" else args.host
    head, status, _ = revision
    dirty = bool(status)
    flags = "".join(f" --{flag}" for flag in ("quick", "harnesses", "timings") if getattr(args, flag, False)) + \
        (f" --part {args.part}" if getattr(args, "part", None) else " --merge" if getattr(args, "merge", None) else "") + \
        (" --serial-python-tests" if getattr(args, "serial_python_tests", False) else "") + \
        ("" if args.host == "local" else f" --host {args.host}") + ("" if base == "origin/main" else f" --base {base}")
    added, removed = (sum(count[i] for count in counts.values()) for i in (0, 1))
    moved, inline = skipped
    counted = sum(sum(count) for path, count in counts.items() if reviewed(path)) - moved - inline
    warnings = scope_warnings(changed, counted)
    not_counted = " and ".join(f"{number:,} {what}" for number, what in ((moved, "moved lines"), (inline, "inline-test lines"))
                               if number)
    lines = [f"**pr_ready** (`tools/pr_ready.py{flags}`, commit `{head}`{' dirty' if dirty else ''}, "
             f"{'changed during run; checks do not certify the ending worktree, ' if changed_during_run else ''}"
             f"host `{where}`, against {base} at {merge_base[:9]}, "
             f"{duration(elapsed)})", "", "| Check | Result |", "| --- | --- |",
             f"| Scope | {'⚠️' if warnings else '✅'} {len(changed)} files, +{added} −{removed}"
             + (f" (not counted: {not_counted})" if not_counted else "")
             + "".join(f"; {warning}" for warning in warnings) + " |"]
    for step in steps:
        took = f" ({duration(step.seconds)})" if step.seconds else ""
        detail = f" {step.detail}" if step.detail else ""
        lines.append(f"| {step.name} | {MARK[step.status]}{detail}{took} |")
    # A GPU test without an adapter returns early, and Cargo counts it as passed.
    here = machine_facts()
    if args.host == "local" and any(
            (step.name.startswith("tests") or step.name in SPLIT_TESTS) and step.status != "skip"
            and (step.machine or here)["gpu_tests_skipped"] for step in steps):
        lines.append("| GPU tests | skipped, though counted as passed above: WGPU_BACKEND=dx12 has no adapter here |")
    content = next((step for step in steps if step.name == "content root tests"), None)
    if content and content.status == "skip":
        data_tests = "data-backed tests not run: content root untouched"
    elif args.host == "local" and not ((content and content.machine) or here)["prepared_data"]:
        data_tests = "data-backed tests not run: no prepared data here"
    elif content and content.status in {"pass", "fail"}:
        data_tests = f"data-backed tests: horizon-client-lib mod_content::tests:: (--ignored): {content.detail or content.status}"
    else:
        data_tests = "data-backed tests not run: content root untouched"
    lines.append(f"| Data-backed cargo tests | {data_tests} |")
    lines.append(f"| Label | {label} |")
    if getattr(args, "timings", False):
        # After the table, so the table's rows keep their exact shape with or without --timings.
        lines.append("")
        lines.append(f"Cargo timings (top {TIMINGS_TOP} slowest units per cargo step; HTML reports kept as "
                     "`cargo-timing-<step>.html` under each step's Cargo target directory):")
        for step in steps:
            if not getattr(step, "timings", False):
                continue
            body = step.timings_lines or [f"not run ({step.skip})" if step.skip else "no timings report"]
            lines.append(f"<details><summary>{step.name}</summary>")
            lines.append("")
            lines.append("```text")
            lines.extend(body)
            lines.append("```")
            lines.append("</details>")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default="origin/main", help="what the pull request merges into (default origin/main)")
    parser.add_argument("--host", default="local", choices=sorted(HOST_SETUP),
                        help="where builds, tests and harnesses run: local, or a fleet machine through ~/fleet/rbuild")
    parser.add_argument("--quick", action="store_true", help="list the affected harnesses instead of running them")
    parser.add_argument("--harnesses", action="store_true",
                        help="run the affected harnesses even when the branch changes no harness, oracle, probe or runner")
    parser.add_argument("--verbose", action="store_true", help="show every check's output")
    parser.add_argument("--serial-python-tests", action="store_true",
                        help="run the Python tests in one unittest discover process instead of parallel workers")
    parser.add_argument('--datafix', action='store_true', help='opt in to datafix parity downloads in a private HORIZON_DATAFIX_ROOT')
    parser.add_argument("--timings", action="store_true",
                        help="run cargo steps with --timings and add each step's slowest units to the printed block")
    parts = parser.add_mutually_exclusive_group()
    parts.add_argument("--list-parts", action="store_true", help="print the parts with checks to run, as JSON, and stop")
    parts.add_argument("--part", choices=PARTS, help="run only this part's checks")
    parts.add_argument("--merge", type=Path, metavar="DIR", help="run nothing: print the block from the parts' results in DIR")
    parser.add_argument("--results", type=Path, metavar="DIR",
                        help="with --part: keep its results in DIR for --merge; DIR belongs outside the checkout, which must stay clean")
    args = parser.parse_args()
    if args.part and (os.name == "nt" or args.host != "local"):
        parser.error("--part runs on this machine, with a Unix shell")
    if args.results and not args.part:
        parser.error("--results goes with --part")
    if args.host != "local" and not RBUILD.exists():
        parser.error(f"--host {args.host} needs {RBUILD}; without the fleet, run it here (no --host)")
    if args.results:
        (args.results / f"{args.part}.json").unlink(missing_ok=True)  # an interrupted retry must not leave the old verdict
    started = time.monotonic()
    revision = revision_state()
    # A part's checks, its changed files and the merge name the commit: a base branch that moves meanwhile changes nothing.
    try:
        base_commit = git("rev-parse", "--verify", "--quiet", f"{args.base}^{{commit}}").strip()
    except subprocess.CalledProcessError:
        parser.error(f"no commit {args.base} (git fetch?)")
    changed = parity.changed_files(base_commit)
    if changed is None:
        parser.error(f"no merge base with {args.base} (git fetch?)")
    if args.results and revision[1]:
        parser.error("--results needs a clean checkout: its results stand for a commit")
    merge_base = git("merge-base", "HEAD", base_commit).strip()
    counts = line_counts(merge_base, changed)
    skipped = skipped_in_branch(merge_base, changed)
    crates_of, libraries, dependencies = packages() if any(workspace_rust(p) for p in changed) else ({}, set(), {})
    base = base_commit if args.part or args.merge else args.base
    # The parity runner's notes go to stderr: --list-parts prints JSON, and a merge the block to paste.
    with redirect_stdout(sys.stderr if args.list_parts or args.merge else sys.stdout):
        steps = plan(args, base, changed, crates_of, libraries, dependencies, review_base=merge_base)
    if args.list_parts:
        due = {part_of(step) for step in steps if step.status is None}
        print(json.dumps([part for part in PARTS if part in due]))
        return 0
    if args.part:
        steps = [step for step in steps if part_of(step) == args.part]
    print(f"pr_ready: {len(changed)} files changed since {args.base}; "
          + ("merging the parts' results" if args.merge else f"checks on {args.host}"), file=sys.stderr, flush=True)

    if args.merge:
        slowest = merge_results(args.merge, base_commit, revision, steps)
        print(block(args, args.base, merge_base, sorted(changed), counts, steps,
                    suggested_label(changed, release_train.exporters()), slowest, revision,
                    revision_state() != revision, skipped))
        return 1 if any(step.status == "fail" for step in steps) else 0
    problem = lock_problem(changed)
    for lock in (step for step in steps if step.name == "Cargo.lock"):  # not in every part
        lock.status, lock.detail = ("fail", problem) if problem else ("pass", "unchanged" if not any(
            p.endswith("Cargo.lock") for p in changed) else "changes with a Cargo.toml")
    run_checks(steps, args.host, args.verbose)
    warning = old_rust(rust_version(), datetime.date.today()) if args.host == "local" else None
    if warning and any(step.name.endswith("clippy") and step.skip is None for step in steps):
        print(f"pr_ready: Rust {warning}", file=sys.stderr)

    changed_during_run = revision_state() != revision
    if args.results:
        save_results(args.results, args.part, base_commit, revision, changed_during_run, time.monotonic() - started, steps)
    mark_old_rust(steps, warning)  # after the save: a merge shows only the plan's rows, so not the one this points at
    label = suggested_label(changed, release_train.exporters())
    print(block(args, args.base, merge_base, sorted(changed), counts, steps, label,
                time.monotonic() - started, revision, changed_during_run, skipped))
    return 1 if any(step.status == "fail" for step in steps) else 0


if __name__ == "__main__":
    sys.exit(main())
