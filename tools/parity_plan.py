#!/usr/bin/env python3
"""Split a parity selection over several runners, and export the dependency lists a fresh runner's run traced, for
runners without parity state of their own to select what a change reaches.

  python3 tools/parity_plan.py --plan plan.json -- --changed origin/main   # the shards this selection needs
  python3 tools/parity_plan.py --shard 2/5 -- --all                        # the names in shard 2 of 5, one per line
  python3 tools/parity_plan.py --export-dependencies DIR                   # a fresh runner's dependency lists

The selection is parity.py's own: the arguments after `--` go to `parity.py --list`, so nothing is built or run.
What parity.py leaves out of it (named only, deep tier, skipped on this platform) is listed with its reason,
as not run.
Each harness joins the group of the probe it builds (game, client, world, other; from its record here or the shared
dependency list in PARITY_SHARED), and a shard holds one group, so a runner pays only that group's cold build.
Runners then run `parity.py <names>`. This file is never imported by parity.py or a harness: a change to it reruns
no harness.
"""
import argparse
import json
import math
import re
import shutil
import subprocess
import sys
from pathlib import Path

try:
    from . import parity
except ImportError:
    import parity

# Harnesses per shard for about 20 minutes on a cold 16-vCPU hosted runner with no GPU (measured 2026-11-19 on
# blacksmith-16vcpu-ubuntu-2404, 8 harnesses at a time): ~60 s of setup and data, then the group's cold build (world
# ~40 s; client ~530 s for client_probe's fast and dev profiles; game ~480 s for its two builds), then 3-10 s of
# runner time per harness, nearly all of it in the vanilla oracle. other: probes nothing recorded names.
GROUPS = ("game", "client", "world", "other")
SHARD_SIZES = {"game": 50, "client": 100, "world": 150, "other": 50}
GAME_PACKAGES = {"horizon-game", "horizon-client", "horizon-client-lib"}
# GitHub starts at most 256 jobs from one matrix.
MATRIX_LIMIT = 256
# The lines parity.py --list prints for what it leaves out (a test pins them to parity.py's own wording).
NAMED_ONLY_LINE = re.compile(r"not selected \(runs when named, and nightly\): ([^\s:]+): (.*)")
DEEP_LINE = re.compile(r"not selected \(deep tier: ([^)]*)\): ([^\s:]+)")
SKIPPED_LINE = re.compile(r"(skipped on .+?): ([^\s:]+): (.*)")


def selection(arguments):
    """(the harnesses `parity.py ARGUMENTS --list` would run, in its order; {name: reason} for those it left out).
    Exits as parity.py does on a bad argument."""
    result = subprocess.run([sys.executable, str(Path(parity.__file__)), *arguments, "--list"], cwd=parity.ROOT,
                            capture_output=True, text=True)
    sys.stderr.write(result.stderr)
    if result.returncode:
        sys.exit(result.returncode)
    found = parity.harnesses()
    names, left_out = [], {}
    for line in result.stdout.splitlines():
        if line in found:
            names.append(line)
        elif match := NAMED_ONLY_LINE.fullmatch(line):
            left_out[match[1]] = f"named only: {match[2]}"
        elif match := DEEP_LINE.fullmatch(line):
            left_out[match[2]] = f"deep tier: {match[1]}"
        elif match := SKIPPED_LINE.fullmatch(line):
            left_out[match[2]] = f"{match[1]}: {match[3]}"
    return names, left_out


def artifacts(name, records):
    """The probes a harness built: its record here, else the shared dependency list (as parity.py prebuilds them)."""
    record = records.get(name)
    if not record or "artifacts" not in record:
        template = parity.SHARED / "dependencies" / f"{name}.json"
        record = json.loads(template.read_text(encoding="utf-8")) if template.exists() else {}
    return parity.recorded_artifacts(record)


def probe_group(built):
    """game when it builds the game's executables, else client or world for that crate's probe, else other."""
    def packages(artifact):
        chosen = artifact[3] if len(artifact) > 3 else []
        return {value for flag, value in zip(chosen, chosen[1:]) if flag == "-p"}
    # A binary built with no -p may be any workspace crate's: counted as the game.
    if any(artifact[0] in ("bin", "bins") and (packages(artifact) & GAME_PACKAGES or not packages(artifact))
           for artifact in built):
        return "game"
    names = {artifact[1] for artifact in built}
    every = set().union(*map(packages, built)) if built else set()
    if "client_probe" in names or every & {"horizon-client", "horizon-client-lib"}:
        return "client"
    if "world_probe" in names or "horizon-world" in every:
        return "world"
    return "other"


def harness_seconds(name, records):
    """The seconds a harness last ran in: its record here (by label or base name), else the shared
    dependency list's, else None when untimed. Mirrors artifacts()'s lookup."""
    for key in dict.fromkeys((name, parity.base_name(name))):
        seconds = (records.get(key) or {}).get("seconds")
        if isinstance(seconds, (int, float)):
            return float(seconds)
    for key in dict.fromkeys((name, parity.base_name(name))):
        template = parity.SHARED / "dependencies" / f"{key}.json"
        if template.exists():
            seconds = json.loads(template.read_text(encoding="utf-8")).get("seconds")
            if isinstance(seconds, (int, float)):
                return float(seconds)
    return None


def balanced_group(members, shards_count, cap, estimate):
    """members dealt over shards_count shards by estimated seconds: longest first onto the lightest
    shard (never over cap while a shard has room), then improving moves/swaps off the fullest shard
    until none lowers the heaviest load. Deterministic (fixed search order, name tie-breaks); each
    shard's names come back in selection order."""
    if shards_count == 1:
        return [list(members)]
    shards = [[] for _ in range(shards_count)]
    loads = [0.0] * shards_count
    for name in sorted(members, key=lambda name: (-estimate[name], name)):
        candidates = [index for index in range(shards_count) if len(shards[index]) < cap] or list(range(shards_count))
        chosen = min(candidates, key=lambda index: (loads[index], len(shards[index]), index))
        shards[chosen].append(name)
        loads[chosen] += estimate[name]

    def objective(values):
        return tuple(sorted(values, reverse=True))

    for _ in range(1000):
        loads = [sum(estimate[name] for name in shard) for shard in shards]
        best_objective = objective(loads)
        best = None
        for source in range(shards_count):
            for name in sorted(shards[source]):
                for target in range(shards_count):
                    if target == source or len(shards[target]) >= cap:
                        continue
                    moved = list(loads)
                    moved[source] -= estimate[name]
                    moved[target] += estimate[name]
                    if objective(moved) < best_objective:
                        best, best_objective = ("move", source, name, target, None), objective(moved)
        for source in range(shards_count):
            for name in sorted(shards[source]):
                for target in range(source + 1, shards_count):
                    for other in sorted(shards[target]):
                        swapped = list(loads)
                        swapped[source] += estimate[other] - estimate[name]
                        swapped[target] += estimate[name] - estimate[other]
                        if objective(swapped) < best_objective:
                            best, best_objective = ("swap", source, name, target, other), objective(swapped)
        if best is None:
            break
        kind, source, name, target, other = best
        shards[source].remove(name)
        shards[target].append(name)
        if other is not None:
            shards[target].remove(other)
            shards[source].append(other)
    return [[name for name in members if name in set(shard)] for shard in shards]


def shards_needed(names, groups):
    return sum(math.ceil(sum(groups[name] == group for name in names) / SHARD_SIZES[group]) for group in GROUPS)


def plan(names, groups, count, seconds=None):
    """count shards of names: [(group, [names])], each group's shards together, in GROUPS order.

    Every group with harnesses gets a shard of its own while there are enough; the rest go one at a time to the group
    whose shards are fullest for their size. A group's harnesses are dealt in turn, so the entries of a sharded
    harness (world_spawn#1...) spread over its shards; with timings (seconds by harness, None untimed) a timed
    group's shards are balanced by estimated seconds instead (untimed at the group's mean), the count-based
    dealing above kept exactly for groups with nothing timed. With fewer shards than groups, whole groups share shards,
    the largest first into the emptiest."""
    if count < 1:
        raise ValueError("a plan needs at least one shard")
    members = {group: [name for name in names if groups[name] == group] for group in GROUPS}
    present = [group for group in GROUPS if members[group]]
    if not present:
        return [("", [])] * count
    if count < len(present):
        shards = [([], []) for _ in range(count)]
        for group in sorted(present, key=lambda group: (-len(members[group]), GROUPS.index(group))):
            labels, harnesses = min(shards, key=lambda shard: len(shard[1]))
            labels.append(group)
            harnesses += members[group]
        return [("+".join(labels), [name for name in names if name in set(harnesses)]) for labels, harnesses in shards]
    counts = {group: 1 for group in present}
    for _ in range(count - len(present)):
        fullest = max(present, key=lambda group: (len(members[group]) / (counts[group] * SHARD_SIZES[group]),
                                                  -GROUPS.index(group)))
        counts[fullest] += 1
    planned = []
    for group in present:
        group_members = members[group]
        timed = {name: seconds.get(name) for name in group_members} if seconds else {}
        known = {name: value for name, value in timed.items() if value is not None}
        if not known:
            # Nothing timed in this group: today's count-based dealing, exactly.
            planned += [(group, group_members[index::counts[group]]) for index in range(counts[group])]
            continue
        # Untimed harnesses are estimated at this group's mean, so a shard's load is still balanced.
        mean = sum(known.values()) / len(known)
        estimate = {name: timed.get(name) if timed.get(name) is not None else mean for name in group_members}
        planned += [(group, shard) for shard in
                    balanced_group(group_members, counts[group], SHARD_SIZES[group], estimate)]
    return planned


def hosted_left_out(names, config, known_failing=False):
    """{name: reason} for the selected harnesses hosted runners don't run: those the "hosted" entry of
    tools/parity_hosts.json excludes (data their runners lack), left out as playhorizon's excludes are there, the
    local-only and named-only ones, and the differences registry's known-failing ones unless known_failing (main's
    full runs take them, so a pass says which can come off the registry)."""
    reasons = {**{name: f"named only: {why}" for name, why in parity.named_only(config).items()},
               **({} if known_failing else
                  {name: f"known failing: {why}" for name, why in parity.known_failing(config).items()}),
               **{name: f"local only: {why}" for name, why in config.get("local_only", {}).items()},
               **parity.platform_skips(config, "hosted")}
    return {name: reasons.get(name) or reasons[parity.base_name(name)] for name in names
            if name in reasons or parity.base_name(name) in reasons}


class IncompleteExport(Exception):
    pass


def export_dependencies(records, found, directory):
    """Write NAME.json ({"dependencies", "artifacts", "tests"}, as parity.py's shared lists) for each harness passed
    here.

    Only meaningful on a runner that started without parity state and ran parity.py once: every record is then that
    run's, traced at this commit. Complete or nothing: it raises IncompleteExport, writing nothing, when a record was
    taken from the shared folder (state this run did not trace), a pass has no dependency or probe list (its trace
    was lost), or DIR is not empty. A failed harness gets no list (its trace may stop early): a runner without its
    list counts it as reached by every change. If a write fails, DIR is removed. Returns how many lists."""
    problems = [f"{name}: its pass was taken from the shared folder, not traced by this run"
                for name in sorted(found) if (records.get(name) or {}).get("shared")]
    passed = [name for name in sorted(found) if (records.get(name) or {}).get("status") == "pass"
              and not records[name].get("shared")]
    problems += [f"{name}: passed without a dependency or probe list" for name in passed
                 if not records[name].get("dependencies") or "artifacts" not in records[name]]
    if directory.exists() and any(directory.iterdir()):
        problems.append(f"{directory} is not empty")
    if problems:
        raise IncompleteExport("; ".join(problems))
    directory.mkdir(parents=True, exist_ok=True)
    try:
        for name in passed:
            data = {"dependencies": records[name]["dependencies"], "artifacts": records[name]["artifacts"],
                    **({"tests": records[name]["tests"]} if "tests" in records[name] else {})}
            (directory / f"{name}.json").write_text(json.dumps(data), encoding="utf-8")
    except OSError as error:
        shutil.rmtree(directory, ignore_errors=True)
        raise IncompleteExport(f"writing the lists failed ({error}); {directory} removed") from error
    return len(passed)


def shard_spec(text):
    match = re.fullmatch(r"(\d+)/(\d+)", text)
    if not match or not 1 <= int(match[1]) <= int(match[2]):
        raise argparse.ArgumentTypeError(f"--shard takes I/N with 1 <= I <= N, not {text!r}")
    return int(match[1]), int(match[2])


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    ours, rest = (argv[:argv.index("--")], argv[argv.index("--") + 1:]) if "--" in argv else (argv, [])
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--plan", metavar="FILE", help="write the shards the selection needs as JSON, and list them")
    action.add_argument("--shard", type=shard_spec, metavar="I/N", help="print the names in shard I of N")
    action.add_argument("--export-dependencies", metavar="DIR", type=Path,
                        help="write the dependency lists of the harnesses passed here into DIR (empty or new; no "
                             "selection). Only meaningful on a runner that started without parity state and ran "
                             "parity.py once; exits 1, writing nothing, when the export would be incomplete")
    parser.add_argument("--hosted", action="store_true",
                        help="leave out what hosted runners don't run (hosted_left_out), and list it")
    parser.add_argument("--known-failing", action="store_true",
                        help="with --hosted: keep the differences registry's known-failing harnesses in")
    args = parser.parse_args(ours)
    records = parity.load_state()["harnesses"]
    if args.export_dependencies:
        try:
            count = export_dependencies(records, parity.harnesses(), args.export_dependencies)
        except IncompleteExport as error:
            print(f"no dependency lists exported: {error}", file=sys.stderr)
            return 1
        print(f"{count} dependency lists written to {args.export_dependencies}")
        return 0
    names, left_out = selection(rest)
    if args.hosted:
        left_out.update(hosted_left_out(names, parity.host_config(), args.known_failing))
    for name, reason in left_out.items():
        print(f"not run here: {name}: {reason}", file=sys.stderr if args.shard else sys.stdout)
    names = [name for name in names if name not in left_out]
    groups = {name: probe_group(artifacts(name, records)) for name in names}
    seconds = {name: harness_seconds(name, records) for name in names}
    if args.shard:
        index, count = args.shard
        for name in plan(names, groups, count, seconds)[index - 1][1]:
            print(name)
        return 0
    count = shards_needed(names, groups)
    if count > MATRIX_LIMIT:
        print(f"{len(names)} harnesses need {count} shards, more than the {MATRIX_LIMIT} jobs GitHub starts from one "
              "matrix: name fewer harnesses", file=sys.stderr)
        return 1
    shards = plan(names, groups, count, seconds) if names else []
    Path(args.plan).write_text(json.dumps({"shards": [{"group": group, "harnesses": harnesses}
                                                      for group, harnesses in shards], "left_out": left_out},
                                          indent=1) + "\n", encoding="utf-8")
    for index, (group, harnesses) in enumerate(shards, 1):
        print(f"shard {index}/{len(shards)} {group}: {len(harnesses)}: {' '.join(harnesses)}")
    print(f"{len(names)} harnesses in {len(shards)} shards: "
          + ", ".join(f"{sum(groups[name] == group for name in names)} {group}" for group in GROUPS))
    return 0


if __name__ == "__main__":
    sys.exit(main())
