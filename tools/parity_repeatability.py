#!/usr/bin/env python3
"""Vanilla repeatability: measure vanilla against itself.

Run the same seeded scenario twice on vanilla and diff the two runs. Cases that differ are
non-repeatable vanilla behavior: they belong in the differences registry (tools/differences/) as
"quarantine" entries (tools/parity_differences.py scores them like the other excusing kinds)
instead of being chased as Horizon bugs.

    python3 tools/parity_repeatability.py check A B [--case ID] [--json]
    python3 tools/parity_repeatability.py vanilla --scenario chunk_promotion [--runs N] [--out DIR]

`check` compares two run artifacts and names the first difference: identical, or the first
differing tick/line and field path with both values. Artifacts may be per-tick dump JSONL (one
JSON object per line, aligned by their "tick", and "dimension" where present -- the shared state
dump format), any other JSON value (compared recursively, dict keys in sorted order), or plain
text (compared line by line).

`vanilla` runs a built-in scenario on the vanilla dedicated server --runs times (default 2),
each in a fresh world, writes run-N.json per run, and compares every run against the first.
chunk_promotion is the known non-repeatable case: in a fresh flat world (seed 12345), with the
world frozen, forceload a fresh chunk and summon an item entity in it (Age 0, no gravity), then
tick step one tick at a time reading Age back. Vanilla only starts ticking the entity once the
chunk's asynchronous promotion to FULL completes, which is wall-clock dependent; the first step
with Age > 0 has been measured landing 16..26 steps out across identical back-to-back runs when
stepping at server speed, and converging to the first steps when stepping slowly (the step count
is the promotion latency divided by the step pacing, so it is machine- and pacing-dependent; the
control variant --prepromoted, which waits for the promotion to settle while frozen before
summoning, first ticks at the same step every run).

Exit code: 0 when the runs are identical, 1 when they differ, 2 on error. A difference the
differences registry quarantines for the case is reported as quarantined (and an identical run
for a quarantined case is reported stale, like the registry scorer reports it); a difference with
no quarantine entry is reported as a new non-repeatable case to record.
"""
import argparse
import json
import os
import re
import shutil
import sys
import time
from decimal import Decimal, InvalidOperation
from pathlib import Path

try:
    from . import lab, parity_differences as differences
    from .test_rust_parity import verify_artifacts
except ImportError:
    import lab
    import parity_differences as differences
    from test_rust_parity import verify_artifacts

SCENARIOS = ("chunk_promotion",)


# --- artifact comparison -----------------------------------------------------

def _is_tick_dump(rows):
    return isinstance(rows, (list, tuple)) and bool(rows) and all(
        isinstance(row, dict) and "tick" in row for row in rows
    )


def _is_alignable_tick_dump(rows):
    # A JSON object or array used as a tick or dimension cannot be a grouping key.
    return _is_tick_dump(rows) and all(
        not isinstance(row.get(key), (dict, list)) for row in rows for key in ("tick", "dimension")
    )


def _diff_values(path, left, right):
    """The first difference between two JSON values as (path, run1, run2), or None. Dicts walk their
    keys sorted, lists their common indexes; a key/index present on one side only differs there."""
    if isinstance(left, dict) and isinstance(right, dict):
        for key in sorted(set(left) | set(right)):
            here = path + (str(key),)
            if key not in left:
                return here, None, right[key]
            if key not in right:
                return here, left[key], None
            found = _diff_values(here, left[key], right[key])
            if found is not None:
                return found
        return None
    if isinstance(left, list) and isinstance(right, list):
        for index, (a, b) in enumerate(zip(left, right)):
            found = _diff_values(path + (f"[{index}]",), a, b)
            if found is not None:
                return found
        if len(left) != len(right):
            return path + ("#len",), len(left), len(right)
        return None
    # JSON true/false are not numbers: Python's True == 1 must not make them identical.
    if isinstance(left, bool) != isinstance(right, bool):
        return path, left, right
    if left != right:
        return path, left, right
    return None


def _join(path):
    text = ""
    for part in path:
        text += part if part.startswith("[") else (f".{part}" if text else part)
    return text or "<root>"


def first_difference(left, right, *, plain_text=True):
    """(where, field, run1, run2) for the first difference between two artifacts, or None when they are
    identical. Tick dumps align by tick and tick order, naming the dimension in `where` where a row
    carries one; duplicate rows for one tick are compared row by row in file order rather than
    collapsed, so a superseded duplicate that differs is not hidden. Other JSON compares as one value
    (JSON booleans are never equal to numbers); plain text compares line by line."""
    if _is_alignable_tick_dump(left) and _is_alignable_tick_dump(right):
        def by_tick(rows):
            grouped = {}
            for row in rows:
                grouped.setdefault((row.get("dimension"), row["tick"]), []).append(row)
            return grouped
        a, b = by_tick(left), by_tick(right)

        def order(key):
            dimension, tick = key
            # Ticks sort numerically where they are ordered numbers. The decoder tolerates
            # the nonstandard NaN constant, but it is unordered (and comparing it to Decimal
            # can raise). Sort it with nonnumeric ticks without changing how it compares.
            if isinstance(tick, (int, float, Decimal)) and not isinstance(tick, bool) and tick == tick:
                return (0, tick, "", str(dimension))
            return (1, 0, str(tick), str(dimension))

        def present(rows):
            return rows[0] if len(rows) == 1 else rows

        for key in sorted(set(a) | set(b), key=order):
            dimension, tick = key
            where = f"tick {tick}" + (f" ({dimension})" if dimension is not None else "")
            if key not in a:
                return where, "<present>", None, present(b[key])
            if key not in b:
                return where, "<present>", present(a[key]), None
            for left_row, right_row in zip(a[key], b[key]):
                found = _diff_values((), left_row, right_row)
                if found is not None:
                    path, x, y = found
                    return where, _join(path), x, y
            if len(a[key]) != len(b[key]):
                return where, "#rows", len(a[key]), len(b[key])
        return None
    if plain_text and isinstance(left, str) and isinstance(right, str):
        a_lines, b_lines = left.splitlines(), right.splitlines()
        for number, (a, b) in enumerate(zip(a_lines, b_lines), 1):
            if a != b:
                return f"line {number}", "<line>", a, b
        if len(a_lines) != len(b_lines):
            longer = a_lines if len(a_lines) > len(b_lines) else b_lines
            number = min(len(a_lines), len(b_lines)) + 1
            return f"line {number}", "<line>", longer[number - 1] if len(a_lines) > len(b_lines) else None, \
                longer[number - 1] if len(b_lines) > len(a_lines) else None
        return None
    found = _diff_values((), left, right)
    if found is None:
        return None
    path, x, y = found
    return "<document>", _join(path), x, y


def _load_artifact(path):
    """(value, is_json, single_tick_row) without changing the shape of JSON documents."""
    text = Path(path).read_text(encoding="utf-8")
    stripped = text.strip()
    unsupported_number = False

    def parse_float(token):
        nonlocal unsupported_number
        try:
            # Compare decimals at every depth without binary float rounding or overflow.
            return Decimal(token)
        except InvalidOperation:
            # Let JSON syntax validation finish before rejecting an unsupported number:
            # a malformed log can start with the same token and still be plain text.
            unsupported_number = True
            return None

    def checked(value, single_tick_row=False):
        if unsupported_number:
            raise ValueError(f"{path}: JSON number outside supported decimal range")
        return value, True, single_tick_row

    # Python also accepts bare non-finite floats, which are outside JSON.
    if stripped not in ("NaN", "Infinity", "-Infinity"):
        try:
            value = json.loads(text, parse_float=parse_float)
        except json.JSONDecodeError:
            pass
        else:
            # Keep the original JSON object; opt into tick alignment only when
            # the other artifact is also a tick dump.
            single_tick_row = (Path(path).suffix.lower() == ".jsonl" and "\n" not in stripped
                               and _is_alignable_tick_dump([value]))
            return checked(value, single_tick_row)
    if stripped.startswith(("{", "[")):
        unsupported_number = False
        rows = []
        try:
            # JSONL records are physical lines; Unicode line/paragraph separators
            # (and NEL) are valid literal characters inside a JSON string.
            # read_text() already normalizes CRLF to LF.
            for line in text.split("\n"):
                if line.strip():
                    rows.append(json.loads(line, parse_float=parse_float))
        except json.JSONDecodeError:
            return text, False, False
        if _is_tick_dump(rows):
            return checked(rows)
    return text, False, False


def load_artifact(path):
    """(value, is_json) for a JSON document, a tick-dump JSONL file, or plain text."""
    value, is_json, _ = _load_artifact(path)
    return value, is_json


def compare_artifacts(left_path, right_path):
    """(identical, first_difference) for two artifact files."""
    left, left_json, left_single = _load_artifact(left_path)
    right, right_json, right_single = _load_artifact(right_path)
    if left_json != right_json:
        left_format = "JSON" if left_json else "plain text"
        right_format = "JSON" if right_json else "plain text"
        return False, ("<document>", "<format>", left_format, right_format)
    if left_single and (right_single or _is_alignable_tick_dump(right)):
        left = [left]
    if right_single and (left_single or _is_alignable_tick_dump(left)):
        right = [right]
    found = first_difference(left, right, plain_text=not left_json)
    return found is None, found


def quarantine_verdict(case, identical, registry=None):
    """The registry's word on a repeatability outcome for `case`: "quarantined by <id>" when a
    quarantine entry matches a differing run, "stale: <id>" when a quarantined case repeated
    cleanly, or None when no quarantine entry covers the case."""
    if case is None:
        return None
    entries = registry if registry is not None else differences.load()
    rows = differences.score_observations(
        [{"case": case, "passed": identical}],
        [e for e in entries if e["kind"] == "quarantine"])
    row = next((r for r in rows if r["matched"]), None)
    if row is None:
        return None
    if identical:
        return f"stale: quarantine entry {row['id']} matched, but the runs repeated cleanly"
    return f"quarantined by {row['id']}: {row['reason']}"


def describe(found):
    where, field, left, right = found
    return f"first difference at {where}, {field}: run1={left!r} run2={right!r}"


# --- the vanilla scenario ----------------------------------------------------

def _vanilla_command(args):
    """The vanilla dedicated-server command: an explicit --server-jar (with its libraries)
    when given, else the verified prepared jars (the test_dedicated_server_parity pattern)."""
    if not args.server_jar:
        try:
            _lock, jars, libraries = verify_artifacts()
            cp = os.pathsep.join(map(str, [jars["server"], *libraries]))
            return ["java", "-Xmx2g", "-cp", cp, "net.minecraft.server.Main", "nogui"]
        except Exception as error:
            raise SystemExit(f"prepared vanilla jars unavailable ({error}); prepare them "
                             f"(tools/lab.py prepare) or pass --server-jar") from error
    classpath = [str(Path(args.server_jar).resolve())]
    if args.server_libraries:
        classpath += [str(p.resolve()) for p in sorted(Path(args.server_libraries).rglob("*.jar"))]
    return ["java", "-Xmx2g", "-cp", os.pathsep.join(classpath), "net.minecraft.server.Main", "nogui"]


def run_chunk_promotion(command, out, label, seed=12345, prepromoted=False, max_steps=200):
    """One vanilla run of the chunk-promotion scenario; writes and returns its record."""
    try:
        from .test_dedicated_server_parity import Server, free_port
        from .test_server_world_gen_parity import escape
    except ImportError:
        from test_dedicated_server_parity import Server, free_port
        from test_server_world_gen_parity import escape

    x0, z0, y = 512, 512, 70
    directory = Path(out) / label
    if directory.exists():
        shutil.rmtree(directory)
    directory.mkdir(parents=True)
    props = {"server-ip": "127.0.0.1", "server-port": str(free_port()), "online-mode": "false",
             "white-list": "false", "level-type": "minecraft:flat", "generate-structures": "false",
             "level-seed": str(seed), "view-distance": "2", "simulation-distance": "2",
             "spawn-protection": "0", "pause-when-empty-seconds": "-1", "max-tick-time": "-1",
             "function-permission-level": "4"}
    (directory / "server.properties").write_text(
        "".join(f"{k}={escape(v)}\n" for k, v in props.items()), encoding="iso-8859-1")
    (directory / "eula.txt").write_text("eula=true\n")

    server = Server(command, directory, label)
    serial = 0

    def reply(text, timeout=180):
        nonlocal serial
        serial += 1
        marker = f"repeatability_end_{serial}"
        begin = len(server.lines)
        server.console(text)
        server.console(f"say {marker}")
        server.wait_for(re.escape(f"[Server] {marker}") + "$", timeout=timeout)
        return server.lines[begin:]

    ages = []
    first = None
    try:
        server.wait_for(r"Done \(")
        reply("tick freeze")
        reply(f"forceload add {x0} {z0}")
        if prepromoted:
            # Control: wait until the chunk is loaded and the asynchronous FULL promotion has
            # settled (wall clock, while frozen), so the entity ticks on the next step.
            deadline = time.monotonic() + 300
            while not any("Test passed" in line for line in reply(f"execute if loaded {x0} {y} {z0} run say Test passed")):
                assert time.monotonic() < deadline, f"{label}: the fresh chunk did not load"
                time.sleep(0.2)
            time.sleep(5)
        # Summon as soon as the fresh chunk accepts the entity (no sleeps beyond one reply
        # round-trip per attempt): the race being measured is between this summon and the
        # chunk's asynchronous promotion completing on background executors.
        deadline = time.monotonic() + 300
        while True:
            done = any("Summoned" in line for line in reply(
                f"summon minecraft:item {x0 + 8}.5 {y}.5 {z0 + 8}.5 "
                + '{Item:{id:"minecraft:stone",count:1},Age:0,NoGravity:1b}'))
            if done:
                break
            assert time.monotonic() < deadline, f"{label}: the fresh chunk never accepted the summon"
        # Step one tick, read Age back, and wait for that read's own reply before the next step
        # (polling at 1 ms: the step count at which Age first moves measures the promotion's
        # wall-clock latency in steps, so the steps must not hand it idle seconds, but pipelining
        # the pairs would run every read before any tick ran). A read can also find no entity at
        # all while its section is still pending load: that step's Age is null until it appears.
        for step in range(1, max_steps + 1):
            begin = len(server.lines)
            server.console("tick step 1")
            server.console("data get entity @e[type=minecraft:item,limit=1] Age")
            deadline = time.monotonic() + 120
            age = "pending"
            while age == "pending":
                assert time.monotonic() < deadline, f"{label}: no Age reply at step {step}"
                for line in server.lines[begin:]:
                    found = re.search(r"entity data: (-?\d+)s?$", line)
                    if found:
                        age = int(found.group(1))
                        break
                    if "No entity was found" in line:
                        age = None
                        break
                if age == "pending":
                    time.sleep(0.001)
            ages.append(age)
            if age:
                first = step
                break
    finally:
        server.stop()
    record = {"scenario": "chunk_promotion", "seed": seed, "prepromoted": prepromoted,
              "ages_by_step": ages, "first_age_step": first}
    lab.write_json(directory.parent / f"{label}.json", record)
    return record


# --- CLI ---------------------------------------------------------------------

def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    p_check = sub.add_parser("check", help="compare two run artifacts")
    p_check.add_argument("left", type=Path)
    p_check.add_argument("right", type=Path)
    p_check.add_argument("--case", default=None,
                         help="registry case id for the quarantine lookup (no default: without an "
                              "explicit case, no quarantine or stale verdict is ever reported)")
    p_check.add_argument("--json", action="store_true", help="print the verdict as JSON")

    p_run = sub.add_parser("vanilla", help="run a scenario twice (or --runs times) on vanilla and compare")
    p_run.add_argument("--scenario", choices=SCENARIOS, default="chunk_promotion")
    p_run.add_argument("--runs", type=int, default=2,
                       help="runs to compare (must be at least 2: fewer takes no measurement)")
    p_run.add_argument("--out", type=Path, default=lab.LOCAL / "repeatability")
    p_run.add_argument("--seed", type=int, default=12345)
    p_run.add_argument("--prepromoted", action="store_true",
                       help="chunk_promotion control: wait for promotion to settle before summoning")
    p_run.add_argument("--server-jar", type=Path,
                       help="unprepared vanilla server jar (see --server-libraries); takes precedence "
                            "over the prepared jars")
    p_run.add_argument("--server-libraries", type=Path, help="folder of jars the server jar needs")
    p_run.add_argument("--json", action="store_true", help="print the verdicts as JSON")

    args = parser.parse_args(argv)
    if args.command == "vanilla" and args.runs < 2:
        parser.error("--runs must be at least 2 (a repeatability check needs at least two runs)")
    try:
        if args.command == "check":
            identical, found = compare_artifacts(args.left, args.right)
            verdict = quarantine_verdict(args.case, identical)
            result = {"identical": identical, "case": args.case,
                      "first_difference": (describe(found) if found else None),
                      "quarantine": verdict}
            if args.json:
                print(json.dumps(result, indent=1))
            elif identical:
                print(f"identical: {args.left} and {args.right} repeat exactly")
                if verdict:
                    print(verdict)
            else:
                print(f"differ: {describe(found)}")
                print(verdict or "not quarantined: a new non-repeatable vanilla case to record "
                                  "in tools/differences/ as a quarantine entry")
            return 0 if identical else 1

        command = _vanilla_command(args)
        out = args.out.resolve()
        out.mkdir(parents=True, exist_ok=True)
        records = [run_chunk_promotion(command, out, f"run-{i + 1}", seed=args.seed,
                                       prepromoted=args.prepromoted)
                   for i in range(args.runs)]
        path = lambda i: out / f"run-{i + 1}.json"  # noqa: E731
        verdicts = []
        for i in range(1, len(records)):
            identical, found = compare_artifacts(path(0), path(i))
            verdicts.append({"run1": 1, "run2": i + 1, "identical": identical,
                             "first_difference": describe(found) if found else None,
                             "quarantine": quarantine_verdict("chunk_promotion", identical)})
        if args.json:
            print(json.dumps({"runs": records, "comparisons": verdicts}, indent=1))
        else:
            for record, verdict in zip(records, [None] + verdicts):
                print(json.dumps(record))
            for verdict in verdicts:
                if verdict["identical"]:
                    print(f"run1 vs run{verdict['run2']}: identical")
                else:
                    print(f"run1 vs run{verdict['run2']}: differ -- {verdict['first_difference']}")
                if verdict["quarantine"]:
                    print("  " + verdict["quarantine"])
                elif not verdict["identical"]:
                    print("  not quarantined: a new non-repeatable vanilla case to record "
                          "in tools/differences/ as a quarantine entry")
        return 0 if all(v["identical"] for v in verdicts) else 1
    except (OSError, ValueError, TypeError, AssertionError, SystemExit) as error:
        print(f"repeatability: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
