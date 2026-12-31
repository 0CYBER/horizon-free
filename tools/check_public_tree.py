#!/usr/bin/env python3
"""Reject local game artifacts even when somebody uses git add -f."""

import argparse
import collections
import hashlib
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tempfile
import time

PRIVATE_ROOTS = {".local", "decompiled", "minecraft", "assets", "run", "logs"}
# Only these exact directories hold Horizon artwork, translations or original
# datapack overrides. A private directory nested inside one is still private.
PUBLIC_DIRECTORIES = {
    ".claude/skills/port-mod-to-horizon/assets",
    "crates/horizon-client/assets",
    "docs/modding/examples/blood-moon/assets",
    "launcher/assets",
    "tools/fixtures/biome_datapacks/horizon_biome_test/data/minecraft",
    "tools/fixtures/datapacks/horizon_worldgen_test/data/minecraft",
    "tools/fixtures/tall_datapacks/horizon_tall_test/data/minecraft",
    "tools/fixtures/worldgen_preset_packs/drowned_ridges/data/minecraft",
    "tools/fixtures/worldgen_preset_packs/hollow_depths/data/minecraft",
}
# Full history and pre-push also see these retired files. Only their old
# occurrences on main are exempt. A new copy at the same path must fail.
HISTORICAL_MAIN = "ec103f73863e7c82b0de8d8499a990bf75b0d7a1"
HISTORICAL_FILES = {
    "tools/logs/latest.log",
    "mods/horizon-lab/src/main/resources/assets/horizonlab/lang/en_us.json",
    "mods/horizon/src/main/resources/assets/horizonlab/lang/en_us.json",
    "tools/fixtures/recipes_hmod/assets/recipe_pilot/items/pressed_fragment.json",
    "tools/fixtures/recipes_hmod/assets/recipe_pilot/lang/en_us.json",
    *("crates/horizon-mod-sdk/examples/ruby-content/" + file for file in (
        "assets/ruby/blockstates/ruby_block.json", "assets/ruby/items/ruby.json",
        "assets/ruby/items/ruby_block.json", "assets/ruby/lang/en_us.json",
        "assets/ruby/models/block/ruby_block.json", "assets/ruby/models/item/ruby.json",
        "assets/ruby/textures/block/ruby_block.png", "assets/ruby/textures/item/ruby.png",
        "data/minecraft/tags/block/mineable/pickaxe.json", "data/minecraft/tags/block/needs_iron_tool.json",
    )),
    *(f"crates/horizon-client/{world}/data/minecraft/{file}"
      for world in ("published-world", "stats-excluded", "stats-missing", "stats-stale")
      for file in ("game_rules.dat", "weather.dat", "world_clocks.dat", "world_gen_settings.dat",
                   "game_rules.dat_old", "weather.dat_old", "world_clocks.dat_old")
      if world != "published-world" or not file.endswith("_old")),
}
PRIVATE_EXTENSIONS = {".jar", ".class", ".jfr", ".hprof", ".java"}
ORIGINAL_JDK_TOOLS = {
    # Original observer of public Paper API events, with no server implementation code.
    "tools/fixtures/paper-trace-plugin/PaperTrace.java",
    "tools/JfrSummary.java",
    # Original generator of the Java character tables: calls only the public Character API and prints ranges; no JDK implementation source.
    "tools/JavaCharacterTables.java",
    "tests/java/JfrFixture.java",
    # HISTORY-ONLY: this original comparison driver is no longer in the current tree.
    # Keep its old path allowed so --history/--pre-push accept its legitimate historical addition.
    "tools/refactors/api-pr3/JsonNbtOracle.java",
}
# The prepared folder's files in one file (crates/horizon-core/src/prepared_files.rs): Mojang's data.
PRIVATE_NAMES = {"horizon-data.bin"}
# Vanilla's 1.13 data fixer tables, copied from its code until 2026-11; horizon-prepare now exports them from the
# player's jar (datafix-tables.json). Their old paths stay in history, so only the current tree is checked.
RETIRED_TABLES = {"crates/horizon-world/src/datafix/flat_tables.rs",
                  "crates/horizon-world/src/datafix/block_state_data.txt"}
# A file with this many entries like those tables' holds a copy of them, whatever its name or format:
# ItemStackTheFlatteningFix's `id.damage` keys, and BlockStateData's `id<TAB>name<TAB>` rows (raw or JSON-escaped).
TABLE_FINGERPRINTS = [r"minecraft:[a-z_]+\.[0-9]+", "[0-9]+(\t|\\\\t)minecraft:[a-z_]+(\t|\\\\t)"]
TABLE_ENTRIES = 50
FINGERPRINT_RES = [re.compile(pattern) for pattern in TABLE_FINGERPRINTS]


def prohibited(path):
    parsed = PurePosixPath(path)
    for depth, part in enumerate(parsed.parts, 1):
        if part.casefold() in PRIVATE_ROOTS:
            directory = "/".join(parsed.parts[:depth])
            if directory not in PUBLIC_DIRECTORIES:
                return True
    # Original JDK-only tools are an exact allowlist; recovered game Java stays private.
    if path in ORIGINAL_JDK_TOOLS:
        return False
    # Original Horizon mod sources may also be tracked.
    if parsed.suffix == ".java" and path.startswith(("mods/horizon/src/", "mods/horizon-lab/src/")):
        return not ("/dev/horizonlab/" in path)
    return parsed.suffix.casefold() in PRIVATE_EXTENSIONS or parsed.name.casefold() in PRIVATE_NAMES


def copied_tables():
    """Tracked files (in the index) that hold vanilla's retired data fixer tables."""
    found = {path for path in paths_in_repository() if path in RETIRED_TABLES}
    for pattern in TABLE_FINGERPRINTS:
        # Every match, not matching lines: a minified JSON file is one line. --text, not -I:
        # a table hidden behind a NUL byte is still a table, whatever its format.
        result = subprocess.run(["git", "grep", "--cached", "--text", "-z", "-o", "-E", "-e", pattern],
                                capture_output=True, text=True)
        if result.returncode not in (0, 1):
            raise RuntimeError(f"git grep failed: {result.stderr.strip()}")
        counts = collections.Counter(line.split("\0", 1)[0] for line in result.stdout.splitlines())
        found.update(path for path, count in counts.items() if count >= TABLE_ENTRIES)
    return found


def git_output(*args):
    """Run a read-only git command, failing closed when the object database cannot be read."""
    result = subprocess.run(["git", "--no-replace-objects", *args], capture_output=True)
    if result.returncode != 0:
        raise RuntimeError(f"git {args[0]} failed: {result.stderr.decode('utf-8', 'replace').strip()}")
    return result.stdout


def tree_blobs(tree):
    """Blob ids in a tree, NUL-delimited so odd paths cannot split a record."""
    out = git_output("ls-tree", "-r", "-z", tree)
    found = set()
    for entry in out.decode("utf-8", "surrogateescape").split("\0"):
        if "\t" not in entry:
            continue
        metadata, _path = entry.split("\t", 1)
        parts = metadata.split()
        if len(parts) >= 3 and parts[1] == "blob":
            found.add(parts[2])
    return found


def baseline_blobs(revisions, range_spec):
    """Blobs the publisher already had before the range: never call these newly introduced."""
    if range_spec:
        base = range_spec.split("..", 1)[0]
        trees = [git_output("rev-parse", "--verify", f"{base}^{{tree}}").decode().strip()]
    else:
        roots = git_output("rev-list", "--max-parents=0", *revisions).decode().split()
        trees = [git_output("rev-parse", "--verify", f"{root}^{{tree}}").decode().strip() for root in roots]
    baseline = set()
    for tree in trees:
        baseline.update(tree_blobs(tree))
    return baseline


def candidate_blobs(revisions, baseline):
    """(path, blob id) of added/modified blobs in the published revisions, excluding grandfathered ones.

    --raw -z gives NUL-delimited records, --no-renames makes a rename an add plus a delete so both
    paths are seen, and -m includes merge-resolution-only changes. Only the changed blobs are read,
    never a full tree per commit.
    """
    # -c lists a merge's file only when it differs from every parent: what the merge itself adds, a
    # conflict resolution included. A file taken unchanged from a parent is that parent's own commit's
    # addition, scanned there when the parent is in scope and already public when it is not. Diffing a
    # merge against each parent instead lists all of main for a branch that merged it (185,000 blobs,
    # each its own fetch in CI's blob-less clone, past the job's 30 minutes).
    # Full object ids: baseline blobs come from ls-tree (40 hex in SHA-1, 64 in SHA-256 repos), so a
    # truncated candidate id would never compare equal and a grandfathered blob would look new.
    out = git_output("log", "--format=", "--raw", "-z", "-c", "--no-renames", "--no-abbrev",
                     *revisions, "--")
    fields = out.decode("utf-8", "surrogateescape").split("\0")
    candidates = set()
    for index in range(0, len(fields) - 1, 2):
        metadata, path = fields[index].lstrip("\n"), fields[index + 1]
        # `:mode mode blob blob status` for a commit, one more colon, mode and blob per extra parent
        # for a merge: the result's mode and blob are the last of each.
        parents = len(metadata) - len(metadata.lstrip(":"))
        if not parents or not path:
            continue
        parts = metadata[parents:].split()
        if len(parts) < 2 * parents + 3:
            continue
        mode, blob = parts[parents], parts[2 * parents + 1]
        if mode in ("000000", "160000"):  # Deleted, or a gitlink: it names a commit, not a file blob.
            continue
        # Retired paths are the documented legacy exception: allowed in history, denied in the tree.
        if path in RETIRED_TABLES or blob in baseline:
            continue
        candidates.add((path, blob))
    return sorted(candidates)


PREFETCH_CHUNK = 2000
PREFETCH_ATTEMPTS = 4


def promisor_remotes():
    """Names of the remotes this clone fetched missing objects from (a blob-less clone's origin); none otherwise."""
    result = subprocess.run(["git", "config", "--get-regexp", r"^remote\..*\.promisor$"], capture_output=True)
    names = []
    for line in result.stdout.decode("utf-8", "replace").splitlines():
        key, _, value = line.partition(" ")
        if value.strip() == "true":
            names.append(key[len("remote."):-len(".promisor")])
    return names


def missing_objects(shas):
    """The ids among `shas` the object database lacks, without fetching any of them."""
    env = {**os.environ, "GIT_NO_LAZY_FETCH": "1"}
    result = subprocess.run(["git", "--no-replace-objects", "cat-file", "--batch-check"],
                            input=("\n".join(shas) + "\n").encode("ascii"), capture_output=True, env=env)
    if result.returncode != 0 and b"lazy fetching disabled" in result.stderr:
        # Some git versions (2.43 does) stop at the first promised object instead of printing it as missing:
        # ask about each one alone.
        return [sha for sha in shas
                if subprocess.run(["git", "--no-replace-objects", "cat-file", "-e", sha],
                                  capture_output=True, env=env).returncode != 0]
    if result.returncode != 0:
        raise RuntimeError(f"git cat-file --batch-check failed: {result.stderr.decode('utf-8', 'replace').strip()}")
    return [line.split()[0] for line in result.stdout.decode("utf-8", "replace").splitlines()
            if line.endswith(" missing")]


def prefetch_blobs(shas):
    """Fetch the blobs a blob-less clone lacks in a few large requests, before the scan reads them.

    The scan's `git cat-file --batch` otherwise fetches each missing blob on its own (about 2 s each): 2,577 of them took
    6 minutes in CI, and one network timeout in that run killed cat-file and the whole check (2026-12-18, #22313). Here a
    failed request is retried, and what still cannot be fetched is an error, never skipped: a blob that is not read is not
    scanned.
    """
    if not shas:  # Nothing new to read: an empty id list would otherwise be read as one blank, "missing" object.
        return
    missing = missing_objects(shas)
    if not missing:
        return
    remotes = promisor_remotes()
    if not remotes:
        return  # Not a partial clone: the scan reports the missing blob itself.
    # What git's own lazy fetch runs: no negotiation (we want these ids whatever we have), and nothing else touched.
    command = ["git", "-c", "fetch.negotiationAlgorithm=noop", "fetch", remotes[0], "--no-tags", "--no-write-fetch-head",
               "--recurse-submodules=no", "--filter=blob:none", "--stdin"]
    for start in range(0, len(missing), PREFETCH_CHUNK):
        chunk = missing[start:start + PREFETCH_CHUNK]
        for attempt in range(1, PREFETCH_ATTEMPTS + 1):
            result = subprocess.run(command, input=("\n".join(chunk) + "\n").encode("ascii"), capture_output=True)
            if result.returncode == 0:
                break
            if attempt == PREFETCH_ATTEMPTS:
                detail = result.stderr.decode("utf-8", "replace").strip()
                raise RuntimeError(f"git fetch of {len(chunk)} blobs failed {attempt} times: {detail}")
            time.sleep(5 * attempt)


def table_blobs(shas):
    """Blob ids among `shas` that hold a retired data fixer table.

    One streaming batch process: read a blob, count its fingerprint matches, discard it. Nothing
    scales with the size of a whole tree, and no content is retained after it has been counted.
    """
    if not shas:
        return set()
    # File-backed stdin lets git run at full speed: no per-blob write/flush round trip. File-backed
    # stderr cannot fill up and block the child while we read stdout, so shutdown cannot deadlock.
    with tempfile.TemporaryDirectory() as directory:
        ids = Path(directory) / "ids"
        ids.write_text("\n".join(shas) + "\n")
        with ids.open("rb") as stream, tempfile.TemporaryFile() as errors:
            process = subprocess.Popen(["git", "--no-replace-objects", "cat-file", "--batch"],
                                       stdin=stream, stdout=subprocess.PIPE, stderr=errors)
            found = set()
            try:
                for sha in shas:
                    header = process.stdout.readline().decode("utf-8", "replace")
                    if not header:
                        raise RuntimeError(f"git cat-file: no response for {sha}")
                    if header.endswith(" missing\n"):
                        raise RuntimeError(f"git cat-file: missing blob {sha}")
                    parts = header.split()
                    if len(parts) != 3 or parts[1] != "blob":
                        raise RuntimeError(f"git cat-file: unexpected header {header!r}")
                    size = int(parts[2])
                    content = process.stdout.read(size)
                    if process.stdout.read(1) != b"\n":  # record terminator
                        raise RuntimeError(f"git cat-file: unterminated record for {sha}")
                    if len(content) != size:
                        raise RuntimeError(f"git cat-file: short read for {sha}")
                    # No binary skip: a table behind a NUL byte is still a table.
                    # Both fingerprints require this literal; the C-level search skips most blobs
                    # before any decoding or regex work, without changing which blobs can match.
                    if b"minecraft:" not in content:
                        continue
                    text = content.decode("utf-8", "replace")
                    # Every match contains this literal; the C-level count skips most files before
                    # the (much costlier) regex scan. Early exit keeps a table's worth decisive.
                    if text.count("minecraft:") < TABLE_ENTRIES:
                        continue
                    # copied_tables() requires TABLE_ENTRIES matches for a single fingerprint (OR),
                    # not a total split across both, so 25 + 25 is not a copied table.
                    for regex in FINGERPRINT_RES:
                        count = 0
                        for _ in regex.finditer(text):
                            count += 1
                            if count >= TABLE_ENTRIES:
                                found.add(sha)
                                break
                        if sha in found:
                            break
            finally:
                # Closing our own read end makes cat-file exit on its next write; never signal any
                # process we do not own. File-backed stderr needs no draining.
                process.stdout.close()
                process.wait()
            if process.returncode != 0:
                errors.seek(0)
                detail = errors.read().decode("utf-8", "replace").strip()
                raise RuntimeError(f"git cat-file exited {process.returncode}: {detail}")
            return found


CLEAN_BLOBS = "public-tree-clean-blobs"  # in the repository's git directory, shared by its worktrees
OBJECT_ID = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")


def table_rule_key():
    """The table rule as this process loaded it: table_blobs' code and the fingerprints it applies. A blob's verdict
    depends on its bytes and these alone, and a blob id fixes its bytes."""
    code = table_blobs.__code__
    # Not marshal: its output varies with reference counts. The bytecode is the interpreter's: sys.version keys it.
    rule = repr((code.co_code, code.co_consts, code.co_names, code.co_varnames,
                 [(regex.pattern, regex.flags) for regex in FINGERPRINT_RES], TABLE_ENTRIES, sys.version))
    return hashlib.sha256(rule.encode()).hexdigest()


def clean_blobs_path():
    return Path(os.fsdecode(git_output("rev-parse", "--git-common-dir").removesuffix(b"\n"))) / CLEAN_BLOBS


def known_clean_blobs(key):
    """Blob ids an earlier push found to hold no table under this same rule; none on any failure."""
    try:
        lines = clean_blobs_path().read_text(encoding="ascii").splitlines()
    except (OSError, RuntimeError, UnicodeDecodeError):
        return set()
    if not lines or lines[0] != key:
        return set()
    return {line for line in lines[1:] if OBJECT_ID.fullmatch(line)}


def remember_clean_blobs(key, blobs):
    """Best effort: a failure only costs the next push its time. Its own file per writer, renamed into place."""
    try:
        path = clean_blobs_path()
        with tempfile.NamedTemporaryFile("w", encoding="ascii", dir=path.parent, prefix=CLEAN_BLOBS + ".",
                                         delete=False) as temporary:
            temporary.write("".join(f"{line}\n" for line in [key, *sorted(blobs)]))
        try:
            os.replace(temporary.name, path)
        except OSError:
            os.unlink(temporary.name)
            raise
    except (OSError, RuntimeError):
        pass


def table_blobs_in_revisions(revisions, range_spec, remember=False):
    """Paths whose newly introduced blobs hold retired data fixer tables, even if later deleted.

    remember (pre-push only): skip the blobs an earlier push found clean, and record the ones found clean now. Reading
    every blob main ever added took 28+ minutes on 2026-11-26; which commits are scanned is unchanged. Never in CI: a
    runner keeps .git between jobs, and a pull request's job could leave a record there."""
    baseline = baseline_blobs(revisions, range_spec)
    candidates = candidate_blobs(revisions, baseline)
    blobs = {blob for _, blob in candidates}
    key = table_rule_key() if remember else None
    known = known_clean_blobs(key) if remember else set()
    unknown = blobs - known
    prefetch_blobs(sorted(unknown))
    guilty = table_blobs(sorted(unknown))
    if remember and unknown - guilty:
        remember_clean_blobs(key, known | (unknown - guilty))
    return {path for path, blob in candidates if blob in guilty}


_HISTORY_CHUNK_SIZE = 64 * 1024


def paths_in_repository(history=False, revisions=None):
    """Distinct non-empty tracked paths: the index, or every path in the selected history.

    History streams through a pipe in bounded chunks: a long history repeats a few thousand
    paths millions of times, and materialising it whole cost ~1.9 GiB. Only the partial path
    after the last NUL carries across a chunk boundary; each completed path joins the result
    set directly, so no caller needs a second copy.
    """
    if not history:
        result = subprocess.check_output(["git", "ls-files", "-z"])
        return {path for path in result.decode("utf-8").split("\0") if path}
    # An empty push (including deletions only) must not fall back to HEAD or --all.
    if revisions is not None and not revisions:
        return set()
    roots = ["--all"] if revisions is None else revisions
    # Include diffs against merge parents so merge-resolution-only artifacts are caught.
    # --no-renames: a rename is listed as a deletion and an addition, so both paths still show, and git skips its
    # rename search on every large merge diff (53 s -> 8 s on main's whole history).
    # Git pushes the stored objects, not the history presented by local replace refs.
    found = set()
    # File-backed stderr cannot fill up and block git while stdout is drained (see table_blobs).
    with tempfile.TemporaryFile() as errors:
        process = subprocess.Popen(["git", "--no-replace-objects", "log", "--format=", "--name-only",
                                    "-z", "-m", "--no-renames", *roots, "--"],
                                   stdout=subprocess.PIPE, stderr=errors)
        try:
            pending = b""
            while chunk := process.stdout.read(_HISTORY_CHUNK_SIZE):
                fields = (pending + chunk).split(b"\0")
                pending = fields.pop()
                for field in fields:
                    path = field.decode("utf-8").lstrip("\n")
                    if path:
                        found.add(path)
            if pending:
                path = pending.decode("utf-8").lstrip("\n")
                if path:
                    found.add(path)
        finally:
            process.stdout.close()
            process.wait()
        if process.returncode != 0:
            errors.seek(0)
            detail = errors.read().decode("utf-8", "replace").strip()
            raise RuntimeError(f"git log failed: {detail}")
    return found


def pushed_revisions(stream):
    """Read Git's pre-push ref updates and retain the non-deleted local object IDs."""
    revisions = []
    for line in stream:
        _local_ref, local_oid, _remote_ref, _remote_oid = line.split()
        if local_oid.strip("0"):
            revisions.append(local_oid)
    return revisions


def retired_paths(paths, revisions):
    retired = paths & HISTORICAL_FILES
    if not retired:
        return set()
    # A shallow checkout can lack the baseline. Do not fetch it or grant an
    # exception without it. A merge can just drop its stale parent's copy.
    # Exclude deletions, but keep the full history to see an earlier addition
    # even if it is removed again before the tip.
    if subprocess.run(["git", "--no-replace-objects", "cat-file", "-e", HISTORICAL_MAIN],
                      env={**os.environ, "GIT_NO_LAZY_FETCH": "1"}, capture_output=True).returncode:
        return set()
    later = git_output("log", "--format=", "--name-only", "-z", "-m", "--no-renames", "--full-history",
                       "--diff-filter=d", *revisions, "^" + HISTORICAL_MAIN, "--", *sorted(retired))
    return retired.difference(name.lstrip("\n") for name in later.decode("utf-8").split("\0"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--history", action="store_true", help="Inspect paths in the history reachable from HEAD")
    mode.add_argument("--pre-push", action="store_true", help="Inspect history reachable from Git's ref updates on stdin")
    # CI's pull requests: only the commits a merge would add, not every ref's whole history.
    mode.add_argument("--range", metavar="BASE..HEAD", help="Inspect the commits of a revision range")
    args = parser.parse_args()
    # CI checks out every branch, so `--all` would fail main on any other branch's file: scan HEAD's ancestry.
    revisions = (pushed_revisions(sys.stdin) if args.pre_push else [args.range] if args.range
                 else ["HEAD"] if args.history else None)
    history = args.history or args.pre_push or bool(args.range)
    # Millions of entries in a long history repeat a few thousand paths: judge each path once.
    paths = paths_in_repository(history, revisions)
    if history:
        paths.difference_update(retired_paths(paths, revisions))
    rejected = sorted(path for path in paths if path and prohibited(path))
    tables = set()
    if history:
        # History/range/push modes judge only the selected committed objects. The index can hold
        # staged work that is not published, so inspecting it here would reject a deletion-only or
        # empty push for unrelated staged content. No revisions means no table scan at all.
        if revisions:
            tables.update(table_blobs_in_revisions(revisions, args.range, remember=args.pre_push))
    else:
        tables.update(copied_tables())
    if tables:
        print("Vanilla's data fixer tables come from the player's jar (horizon-prepare), not from Git:",
              file=sys.stderr)
        for path in tables:
            print(f"  {path}", file=sys.stderr)
        return 1
    if rejected:
        print("Private game/profiling artifacts must stay outside Git:", file=sys.stderr)
        for path in rejected:
            print(f"  {path}", file=sys.stderr)
        return 1
    print("Public tree check passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
