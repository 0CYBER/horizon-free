#!/usr/bin/env python3
"""The differences registry: one file per deliberate difference (tools/differences/*.json), and the scorer that
applies it.

Each entry names one case (a harness/shard id pattern under "harness", or a normalised saved-data field pattern
under "field" for the fuzzers), its "kind", the verbatim reason it is excused, and the CONTRIBUTING clause that
settles it ("contributing": the quoted words, or null where CONTRIBUTING settles nothing -- those entries are
temporary excuses for open bugs and flakes, listed for the user, not allowed differences). An entry whose
citation is only the closest fit says so in "contributing_status", in the file itself, for the user to settle.
Kinds:

- "deliberate": an allowed exception under CONTRIBUTING's "When it doesn't have to be 1:1". A differing case it
  matches (with its named predicate, where it has one) does not count as a divergence.
- "quarantine": a case vanilla itself does not repeat, measured by tools/parity_repeatability.py (run the
  same seeded scenario twice on vanilla and diff the runs). It scores and reports like the other excusing
  kinds; the repeatability checker names the quarantine entry covering a difference, and a clean repeat
  of a quarantined case is reported stale here. Nothing excuses a parity run outcome through it yet.
- "known-failing" / "known-flaky": the former tools/parity_hosts.json lists, migrated one entry per harness.
  A known-failing case's failure doesn't fail the run; a known-flaky case that fails gets one retry.

The scorer (score_observations / score_results) matches observations to entries and flags an entry stale when
every case it matched in a run passed: an excused case that starts passing is reported stale, not silently ok,
so the entry can come off. `python3 tools/parity_differences.py [--results FILE]` lists every entry, its
matches in the run, and the stale ones. Results are a JSON map of case id to "pass"/"fail" (or a parity state
record), a {"harnesses": {...}} state file, or a {"failed": [...]} last-run file.
"""
import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = ROOT / "tools" / "differences"
KINDS = ("deliberate", "quarantine", "known-failing", "known-flaky")
FIELDS = {"id", "kind", "name", "harness", "field", "predicate", "reason", "contributing", "contributing_status"}


def set_alike(vanilla, horizon):
    """Absolute game times differ by the engines' clocks: only whether each is set (not 0 or -1) is compared.
    (parity_fuzz's ALLOWED test, moved here with the entries it judged.)"""
    unset = lambda v: v is None or str(v).rstrip('L') in ('0', '-1')  # noqa: E731
    return vanilla is not None and horizon is not None and unset(vanilla) == unset(horizon)


PREDICATES = {"set_alike": set_alike}


def validate(entries):
    """Raise ValueError on the first malformed entry: unknown fields or kinds, a missing/duplicate id, a bad
    pattern, an unknown predicate, or a kind without the pattern its consumers match on."""
    seen = set()
    seen_names = set()
    seen_fields = set()
    for entry in entries:
        where = entry.get("id", "<no id>")
        unknown = set(entry) - FIELDS
        if unknown:
            raise ValueError(f"{where}: unknown fields {sorted(unknown)}")
        for key in ("id", "kind", "reason"):
            if not isinstance(entry.get(key), str) or not entry[key]:
                raise ValueError(f"{where}: {key} is required")
        if entry["id"] in seen:
            raise ValueError(f"{where}: duplicate id")
        seen.add(entry["id"])
        if isinstance(entry.get("name"), str):
            name_key = (entry.get("kind"), entry["name"])
            if name_key in seen_names:
                raise ValueError(f"{where}: duplicate {entry.get('kind')} entry for name {entry['name']!r}")
            seen_names.add(name_key)
        # A second deliberate entry for the same field would be shadowed by field_entry's first match.
        if entry.get("kind") == "deliberate" and isinstance(entry.get("field"), str):
            if entry["field"] in seen_fields:
                raise ValueError(f"{where}: duplicate deliberate entry for field {entry['field']!r}")
            seen_fields.add(entry["field"])
        if entry["kind"] not in KINDS:
            raise ValueError(f"{where}: kind {entry['kind']!r} is not one of {', '.join(KINDS)}")
        if "contributing" not in entry:
            raise ValueError(f"{where}: contributing is required (the CONTRIBUTING clause, or null)")
        if entry["contributing"] is not None and (not isinstance(entry["contributing"], str)
                                                  or not entry["contributing"]):
            raise ValueError(f"{where}: contributing must be a non-empty string or null")
        for key in ("harness", "field", "predicate", "name", "contributing_status"):
            if key in entry and (not isinstance(entry[key], str) or not entry[key]):
                raise ValueError(f"{where}: {key} must be a non-empty string")
        for key in ("harness", "field"):
            if key in entry:
                try:
                    re.compile(entry[key])
                except re.error as error:
                    raise ValueError(f"{where}: bad {key} pattern {entry[key]!r}: {error}") from error
        if "predicate" in entry and entry["predicate"] not in PREDICATES:
            raise ValueError(f"{where}: unknown predicate {entry['predicate']!r}")
        if entry["kind"] in ("known-failing", "known-flaky", "quarantine") and "harness" not in entry:
            raise ValueError(f"{where}: a {entry['kind']} entry needs a harness pattern")
        if entry["kind"] in ("known-failing", "known-flaky") and "name" not in entry:
            raise ValueError(f"{where}: a {entry['kind']} entry needs the name its consumers key it by")
        if entry["kind"] == "deliberate" and "harness" not in entry and "field" not in entry:
            raise ValueError(f"{where}: a deliberate entry needs a harness or a field pattern")
        if "field" in entry and "predicate" not in entry:
            raise ValueError(f"{where}: a field pattern needs the predicate that judges its two values")
    return entries


def load(directory=None):
    """Every entry in the registry (tools/differences by default), validated, sorted by id. A file's name is
    its entry's id, so an entry can't hide behind a different file name."""
    folder = Path(directory) if directory is not None else REGISTRY
    entries = []
    for path in sorted(folder.glob("*.json")):
        entry = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(entry, dict) or entry.get("id") != path.stem:
            raise ValueError(f"{path.name}: its entry's id must be {path.stem!r}")
        entries.append(entry)
    return validate(entries)


def harness_reasons(kind, directory=None, entries=None):
    """{name: reason} for one harness kind ("known-failing", "known-flaky", "quarantine"): the shape
    tools/parity.py's consumers key runs by, now read from the registry instead of parity_hosts.json."""
    chosen = entries if entries is not None else load(directory)
    return {entry["name"]: entry["reason"] for entry in chosen
            if entry["kind"] == kind and "name" in entry}


def matches_harness(entry, case):
    """Whether a harness/shard case id matches the entry's harness pattern (a full match, so "datafix" with
    its pattern also covers "datafix#2" shard cases)."""
    return "harness" in entry and case is not None and re.fullmatch(entry["harness"], case) is not None


def normalise_field(path):
    return re.sub(r"\[\d+\]", "[]", path)


def field_entry(entries, path, vanilla, horizon):
    """The deliberate field entry excusing this difference -- its pattern full-matches the normalised path and
    its predicate accepts the two values -- or None, as parity_fuzz's ALLOWED judged it."""
    normalised = normalise_field(path)
    for entry in entries:
        if entry["kind"] != "deliberate" or "field" not in entry:
            continue
        if re.fullmatch(entry["field"], normalised) and PREDICATES[entry["predicate"]](vanilla, horizon):
            return entry
    return None


def equal_leaf_fields(left, right, path=""):
    """(path, value) for each leaf present and equal in both saved datas, the paths diff() in parity_fuzz
    names. Two dicts' common keys and two lists' common indexes, recursively."""
    common = []
    if isinstance(left, dict) and isinstance(right, dict):
        for key in sorted(set(left) & set(right)):
            common += equal_leaf_fields(left[key], right[key], f"{path}.{key}" if path else key)
    elif isinstance(left, list) and isinstance(right, list):
        for index, (a, b) in enumerate(zip(left, right)):
            common += equal_leaf_fields(a, b, f"{path}[{index}]")
    elif left == right:
        common.append((path, left))
    return common


def stale_field_ids(entries, left, right):
    """Ids of deliberate field entries whose field is present and equal in both datas: the difference they
    excuse no longer occurs there, so the entry is stale (parity_fuzz collects these per read)."""
    stale = set()
    for path, value in equal_leaf_fields(left, right):
        entry = field_entry(entries, path, value, value)
        if entry is not None:
            stale.add(entry["id"])
    return stale


def _passed(observation):
    outcome = observation.get("passed")
    if outcome is None:
        outcome = observation.get("status")
    return outcome == "pass" or outcome is True


def score_observations(observations, entries):
    """One report row per entry: the observations it matches, split by outcome. An observation is
    {"case": id, "passed"/"status": ..., "field": path, "vanilla"/"horizon": values}. A row is stale when it
    matched something and everything matched passed on its first attempt (a pass that needed a retry -- an
    observation carrying "retried" -- still passes, but does not make its entry stale); excused counts the
    failures it covers (for a field entry, only where its predicate accepts the two values). Rows keep the
    entry's id, kind, reason and pattern."""
    sourced = validate(list(entries))
    rows = []
    for entry in sourced:
        matched = [o for o in observations
                   if matches_harness(entry, o.get("case"))
                   or ("field" in entry and o.get("field") is not None
                       and re.fullmatch(entry["field"], normalise_field(o["field"])))]
        passed = [o for o in matched if _passed(o)]
        failed = [o for o in matched if not _passed(o)]
        if "field" in entry:
            failed = [o for o in failed
                      if PREDICATES[entry["predicate"]](o.get("vanilla"), o.get("horizon"))]
        rows.append({**{key: entry[key] for key in ("id", "kind", "reason")},
                     "pattern": entry.get("harness") or entry.get("field"),
                     "matched": [o.get("case") or o.get("field") for o in matched],
                     "passed": len(passed), "failed": len(failed),
                     "stale": bool(matched) and len(passed) == len(matched)
                     and not any(o.get("retried") for o in matched)})
    return rows


def score_results(results, entries=None):
    """Score a run's results ({case: "pass"/"fail"} or a parity record) against the registry."""
    observations = [{"case": name, "status": record.get("status"), "retried": record.get("retried")}
                    if isinstance(record, dict)
                    else {"case": name, "passed": record} for name, record in results.items()]
    return score_observations(observations, entries if entries is not None else load())


def report_lines(rows):
    """Every entry with its matches in the run, and a STALE line for each whose matched cases all passed."""
    lines = []
    for row in rows:
        lines.append(f"ENTRY {row['id']} ({row['kind']}): {row['passed']} passed, {row['failed']} excused; "
                     f"matched {', '.join(row['matched']) or 'nothing'}")
        if row["stale"]:
            lines.append(f"STALE {row['id']}: every matched case passed here; take its entry off the "
                         f"differences registry (tools/differences/{row['id']}.json)")
    return lines


def results_from(data):
    """A run's {case: outcome} from a results map, a {"harnesses": {...}} state, or a {"failed": [...]} file
    (only the failed cases are known there)."""
    if isinstance(data.get("harnesses"), dict):
        return data["harnesses"]
    if isinstance(data.get("failed"), list):
        return {name: "fail" for name in data["failed"] if isinstance(name, str)}
    return {name: outcome for name, outcome in data.items() if isinstance(name, str)}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--results", type=Path, help="a run's results JSON (see the module docstring)")
    parser.add_argument("--registry", type=Path, default=REGISTRY, help="the registry folder")
    args = parser.parse_args(argv)
    try:
        entries = load(args.registry)
    except (OSError, ValueError) as error:
        sys.exit(f"differences registry: {error}")
    if args.results:
        rows = score_results(results_from(json.loads(args.results.read_text(encoding="utf-8"))), entries)
    else:
        rows = score_observations([], entries)
    for line in report_lines(rows):
        print(line)
    return 0


if __name__ == "__main__":
    sys.exit(main())
