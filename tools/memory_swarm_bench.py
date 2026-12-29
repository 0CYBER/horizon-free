#!/usr/bin/env python3
"""Interleaved base/branch memory bench on a Blacksmith testbox.

Builds one `--example` binary twice on the box -- base (merge-base with
origin/main, extracted with `git archive` into a scratch tree) and branch
(the synced worktree) -- into separate CARGO_TARGET_DIRs, checks the two
binaries' sha256 differ, then runs them interleaved ABBA/BAAB so every
adjacent pair can be compared in both orders. Runs execute detached
(nohup) on the box with per-run records (exit, wall, child peak RSS from
wait4/ru_maxrss); JSON is streamed back and compared locally. Hash-like
string fields in the bench output must be identical on both sides or the
run fails. See docs/memory-benchmark.md for the evidence bar this
implements.

    python3 tools/memory_swarm_bench.py --crate horizon-world \
        --example palette_bench --bench-args '--json --repeats 2' \
        --pairs 4 --out ~/work/memory-swarm/palette1

    # after a box death / interrupted wait: download what finished, compare
    python3 tools/memory_swarm_bench.py --copy-back-only --out ~/work/memory-swarm/palette1

    # compare an already-downloaded results folder, no box involved
    python3 tools/memory_swarm_bench.py --compare-only ~/work/memory-swarm/palette1/results

    # instruction counts (valgrind is installed on the box if missing)
    python3 tools/memory_swarm_bench.py --crate horizon-world --example palette_bench \
        --bench-args '--json --repeats 1' --callgrind --out ~/work/memory-swarm/palette-cg

State (box id, remote dir, parameters) is kept in <out>/state.json so an
interrupted wait/download can be resumed with --copy-back-only (no rebuild)
-- but only while the runner still accepts SSH. A Blacksmith session ends
at its idle timeout or the 120-minute job limit (docs/ci-runners.md); after
that the VM is reclaimed, its files are gone, and the run must restart.
Copy results back before the session ends. Nothing is built locally.
"""

import argparse
import json
import math
import os
import re
import shlex
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HASH_KEY = re.compile(r"hash|checksum|digest|sha[_-]?256", re.I)
# A field whose own name ends in the word: its number is an identity, not a cost. The last word only, as
# `hash_errors`, `hash_ms` and `to_hash.median` count or time something.
NUMBER_HASH_KEY = re.compile(r"(?:hash|checksum|digest|sha[_-]?256)$", re.I)
NOT_FINITE = re.compile(r"[+-]?(?:nan|inf(?:inity)?)", re.I)
TEXT_TIMEOUT = 900


def run(cmd, *, timeout=TEXT_TIMEOUT, check=True, capture=True, stdin=None):
    print("+", shlex.join([str(c) for c in cmd]), flush=True)
    proc = subprocess.run(
        [str(c) for c in cmd],
        capture_output=capture,
        text=True,
        timeout=timeout,
        input=stdin,
    )
    if check and proc.returncode != 0:
        tail = (proc.stderr or proc.stdout or "")[-3000:]
        raise SystemExit(f"command failed ({proc.returncode}): {cmd[0]} ...\n{tail}")
    return proc


# ---------------------------------------------------------------- compare

class Printed(float):
    """A JSON number with a fraction or an exponent, with its text: the float keeps about 16 digits of it."""

    def __new__(cls, text):
        number = super().__new__(cls, text)
        number.text = text
        return number


def _parse_key_values(text):
    kv = {}
    for key, value in re.findall(r"(\w[\w.-]*)=(-?\d+(?:\.\d+)?(?:e[+-]?\d+)?)", text):
        kv[key] = float(value)
    for key, value in re.findall(r"(\w[\w.-]*)=([^\s,;]*)", text):
        if key == "sample":
            # Use the complete token, not a parsed metric's numeric prefix.
            kv[key] = int(value) if re.fullmatch(r"-?[0-9]+", value) else value
        elif value and NUMBER_HASH_KEY.search(key):
            # As printed: a float would round a 64-bit checksum. NaN is no identity.
            kv[key] = "" if NOT_FINITE.fullmatch(value) else value
    return kv


def parse_stdout(text):
    """Metrics from bench stdout: whole JSON, JSON lines (a `BENCH {...}`
    prefix is allowed), or key=value floats."""
    rows = []
    stripped = text.strip()
    if not stripped:
        return rows
    try:
        value = json.loads(stripped, parse_float=Printed)
        # Explicit sample IDs make a top-level array a collection of rows,
        # not positional fields. Keep unnumbered rows for evidence checks.
        if isinstance(value, list) and any(isinstance(row, dict) and "sample" in row for row in value):
            return value
        return [value]
    except json.JSONDecodeError:
        pass
    for line in stripped.splitlines():
        line = line.strip()
        # Bench binaries print `BENCH {...}` lines (chunkgen_bench,
        # gen_light_bench, ...); the JSON object follows the prefix word.
        start = line.find("{")
        if start < 0:
            continue
        try:
            rows.append(json.loads(line[start:], parse_float=Printed))
        except json.JSONDecodeError:
            continue
    if rows:
        return rows
    kv = _parse_key_values(text)
    if "sample" in kv:
        # Keep numbered records separate when fields repeat across lines;
        # that also preserves records with an omitted sample ID. Fields
        # split over lines without repeats still describe one legacy row.
        records = [row for line in stripped.splitlines() if (row := _parse_key_values(line))]
        seen = set()
        for row in records:
            if seen.intersection(row):
                return records
            seen.update(row)
    return [kv] if kv else []


# Scalar fields that identify which workload a JSON-line row belongs to
# (chunk_encoding_bench prints many `columns` rows, and chunk_load_bench
# prints `decode` rows distinguished by their wire shape).
# `sample` is deliberately absent: repeated metrics for one workload are
# median-aggregated; numbered checksum evidence is tracked separately.
IDENTITY_FIELDS = ("players", "side", "filled", "cold", "threads", "level",
                   "seed", "size", "shape", "radius", "chunks", "entities", "mode",
                   "dimension", "bots", "view_distance")
SKIP_FIELDS = ("phase", "name", "step", "sample")


def _identity_suffix(obj):
    parts = []
    for key in IDENTITY_FIELDS:
        value = obj.get(key)
        if isinstance(value, bool):
            parts.append(f"{key}={'true' if value else 'false'}")
        elif isinstance(value, (int, float, str)):
            parts.append(f"{key}={value}")
    return f"[{','.join(parts)}]" if parts else ""


def _workload_prefix(obj, prefix=""):
    label = next((obj[key] for key in ("phase", "name", "step", "benchmark")
                  if isinstance(obj.get(key), str)), None)
    if label:
        # Distinguish workloads sharing a phase (e.g. columns at different players/cold).
        labelled = f"{label}{_identity_suffix(obj)}"
        return f"{prefix}.{labelled}" if prefix else labelled
    return prefix


def flatten(obj, prefix="", out=None, hashes=None):
    if out is None:
        out, hashes = {}, {}
    if isinstance(obj, dict):
        base = _workload_prefix(obj, prefix)
        for key, value in obj.items():
            if key in SKIP_FIELDS:
                continue
            flatten(value, f"{base}.{key}" if base else key, out, hashes)
    elif isinstance(obj, list):
        # Sample arrays (timing repeats) are summarised by the bench itself
        # (e.g. *.median); raw lists would only add run-to-run noise keys.
        for i, value in enumerate(obj):
            if isinstance(value, (dict, list)):
                flatten(value, f"{prefix}.{i}", out, hashes)
    elif isinstance(obj, bool):
        pass
    elif isinstance(obj, (int, float)) and NUMBER_HASH_KEY.search(prefix):
        # As printed, since every digit counts; NaN is no identity, like a blank string.
        hashes[prefix] = getattr(obj, "text", str(obj)) if math.isfinite(obj) else ""
    elif isinstance(obj, (int, float)):
        if math.isfinite(obj):
            out[prefix] = float(obj)
    elif isinstance(obj, str) and HASH_KEY.search(prefix):
        hashes[prefix] = obj
    return out, hashes


def _aggregate_hashes(hash_samples):
    hashes = {}
    for key, values in hash_samples.items():
        # Joining repeated samples must not hide a missing identity.
        if not all(value.strip() for value in values):
            hashes[key] = ""
            continue
        distinct = sorted(set(values))
        hashes[key] = distinct[0] if len(distinct) == 1 else "|".join(distinct)
    return hashes


def load_runs(results: Path):
    runs = []
    for rec_path in sorted(results.glob("runs/*.json")):
        rec = json.loads(rec_path.read_text())
        stdout_path = rec_path.parent / (rec_path.stem + ".stdout")
        text = stdout_path.read_text(errors="replace") if stdout_path.exists() else ""
        # Metrics still aggregate to the median by workload, but numbered
        # rows retain their sample identity separately for checksum evidence.
        metric_samples, hash_samples = {}, {}
        sample_hashes, unnumbered_hash_rows = {}, []
        numbered_workloads, unnumbered_workloads = set(), set()
        invalid_samples = False
        records = parse_stdout(text)
        numbered = any(isinstance(row, dict) and "sample" in row for row in records)
        for row in records:
            if numbered and not isinstance(row, dict):
                # A non-record element in a numbered array is incomplete
                # evidence. As in an ordinary array, ignore scalar items.
                invalid_samples = True
                if not isinstance(row, list):
                    continue
            m, h = flatten(row)
            for key, value in m.items():
                metric_samples.setdefault(key, []).append(value)
            for key, value in h.items():
                hash_samples.setdefault(key, []).append(value)
            workload = _workload_prefix(row) if isinstance(row, dict) else None
            if isinstance(row, dict) and "sample" in row:
                numbered_workloads.add(workload)
                sample = row["sample"]
                if type(sample) is not int or sample < 0:
                    invalid_samples = True
                elif (workload, sample) in sample_hashes:
                    # A duplicate bars a win, but fields that EVERY duplicate
                    # agrees on still supply evidence of an actual mismatch.
                    previous = sample_hashes[workload, sample]
                    sample_hashes[workload, sample] = {
                        field: value for field, value in previous.items()
                        if value.strip() and h.get(field) == value
                    }
                    invalid_samples = True
                else:
                    sample_hashes[workload, sample] = h
            else:
                unnumbered_workloads.add(workload)
                unnumbered_hash_rows.append((workload, h))
        metrics = {key: statistics.median(values)
                   for key, values in metric_samples.items()}
        hashes = _aggregate_hashes(hash_samples)
        for field in ("maxrss_kib", "wall_s"):
            value = rec.get(field)
            if (type(value) not in (int, float)
                    or not 0 <= value <= sys.float_info.max):
                raise ValueError(f"{rec_path}: missing or invalid {field}")
            metrics[f"__{field}"] = float(value)
        runs.append({**rec, "metrics": metrics, "hashes": hashes,
                     "sample_hashes": sample_hashes, "invalid_samples": invalid_samples,
                     "numbered_workloads": numbered_workloads, "unnumbered_workloads": unnumbered_workloads,
                     "unnumbered_hash_rows": unnumbered_hash_rows})
    runs.sort(key=lambda r: r["seq"])
    return runs


def _unnumbered_hashes(run, numbered_workloads):
    samples = {}
    for workload, hashes in run["unnumbered_hash_rows"]:
        if workload not in numbered_workloads:
            for key, value in hashes.items():
                samples.setdefault(key, []).append(value)
    return _aggregate_hashes(samples)


def _numbered_hash_evidence(runs, numbered_workloads):
    """Complete evidence and actual hash mismatches, independent of row order."""
    complete = not any(r["invalid_samples"] or r["unnumbered_workloads"] & numbered_workloads
                       for r in runs)
    fields = {}
    samples = set()
    for run in runs:
        for (workload, sample), hashes in run["sample_hashes"].items():
            samples.add((workload, sample))
            fields.setdefault(workload, set()).update(hashes or {})
    mismatches = []
    for workload, sample in sorted(samples):
        rows = [r["sample_hashes"].get((workload, sample)) for r in runs]
        if any(row is None for row in rows) or not fields[workload]:
            complete = False
        for field in sorted(fields[workload]):
            values = [row.get(field) if row is not None else None for row in rows]
            known = {value for value in values if value is not None and value.strip()}
            if len(known) > 1:
                mismatches.append((workload, sample, field, sorted(known)))
            if any(value is None or not value.strip() for value in values):
                complete = False
    return complete, mismatches


def compare(results: Path, higher_better=()):
    """Return (exit_code, any_win). Invalid/failed inputs return (2, False)
    -- the documented status -- rather than raising SystemExit(string),
    which would exit 1 and bypass callers' --require-win handling."""
    try:
        runs = load_runs(results)
    except ValueError as exc:
        print(exc, file=sys.stderr)
        return 2, False
    if not runs:
        print(f"no run records under {results}", file=sys.stderr)
        return 2, False
    for r in runs:
        if r["exit"] != 0:
            print(f"run seq={r['seq']} side={r['side']} exited {r['exit']}",
                  file=sys.stderr)
            return 2, False
    sides = {r["side"] for r in runs}
    if sides != {"base", "branch"}:
        print(f"expected base+branch runs, got sides={sorted(sides)}",
              file=sys.stderr)
        return 2, False

    numbered_workloads = set().union(*(r["numbered_workloads"] for r in runs))
    ordinary_hashes = [_unnumbered_hashes(r, numbered_workloads) for r in runs]
    hash_sigs = {tuple(sorted(h.items())) for h in ordinary_hashes if h}
    ordinary_complete = not hash_sigs or (len(hash_sigs) == 1 and all(
        h and all(h.values()) for h in ordinary_hashes))
    samples_complete, sample_mismatches = _numbered_hash_evidence(runs, numbered_workloads)
    hash_ok = len(hash_sigs) <= 1 and not sample_mismatches
    # A win needs identity evidence from EVERY run: matching, nonempty
    # hash maps on all runs. Hashless/incomplete runs stay comparable as
    # no-signal, but can never produce a WIN or satisfy --require-win.
    hash_complete = hash_ok and ordinary_complete and samples_complete and all(
        r["hashes"] and all(r["hashes"].values()) for r in runs)
    if len(hash_sigs) > 1:
        print("HASH MISMATCH: hash/checksum fields differ between runs:")
        for sig in sorted(hash_sigs, key=str):
            print("  ", dict(sig))
    for workload, sample, field, values in sample_mismatches:
        print(f"HASH MISMATCH: numbered sample {sample} of {workload or '<root>'}, {field}: {values}")

    # The box schedules pairs at sequence IDs 0/1, 2/3, and so on.
    # After a partial download, neighboring records can belong to different pairs.
    adj_pairs = []
    pair_first_sides = set()
    for first, second in zip(runs, runs[1:]):
        if (first["seq"] % 2 == 0
                and second["seq"] == first["seq"] + 1
                and first["side"] != second["side"]):
            pair_first_sides.add(first["side"])
            adj_pairs.append((first, second) if first["side"] == "base" else (second, first))
    both_orders = pair_first_sides == sides

    common = set.intersection(*[set(r["metrics"]) for r in runs]) if runs else set()
    priority = ("alloc", "byte", "rss", "heap", "retained", "live", "peak",
                "instr", "_ir_", "total", "count")

    def rank(key):
        return (0 if any(p in key.lower() for p in priority) else 1, key)

    rows = []
    for key in sorted(common, key=rank):
        invert = any(s in key for s in higher_better)
        base_vals = [r["metrics"][key] for r in runs if r["side"] == "base"]
        br_vals = [r["metrics"][key] for r in runs if r["side"] == "branch"]
        med_b, med_x = statistics.median(base_vals), statistics.median(br_vals)
        wins = 0
        for base_r, branch_r in adj_pairs:
            if (branch_r["metrics"][key] > base_r["metrics"][key]) if invert \
                    else (branch_r["metrics"][key] < base_r["metrics"][key]):
                wins += 1
        identical = len(set(base_vals)) == 1 and len(set(br_vals)) == 1
        delta = (med_x - med_b) / med_b * 100 if med_b else 0.0
        # Dispersion metrics (MAD / mad_over_median / stdev) describe noise,
        # not cost: they are printed but can never be a win.
        is_dispersion = bool(re.search(
            r"(\.mad($|_over_median)|(^|\.)(stddev|stdev|variance|mad)($|\.))",
            key, re.I))
        # Evidence bar, enforced here so offline/resumed compares agree
        # with the live path: >= 4 adjacent pairs covering both orders,
        # and a complete matching hash from every run.
        if wins == len(adj_pairs) and len(adj_pairs) >= 4 and both_orders and hash_complete \
                and med_b and not is_dispersion and \
                ((med_x < med_b) if not invert else (med_x > med_b)):
            verdict = "DETERMINISTIC_WIN" if identical and len(base_vals) > 1 \
                else "INTERLEAVED_WIN"
        else:
            verdict = "no-signal"
        rows.append((key, med_b, med_x, delta, wins, len(adj_pairs),
                     identical, verdict))

    hash_status = ("identical (every run)" if hash_complete else
                   "MISMATCH" if not hash_ok else
                   "incomplete/no hash fields (win barred)")
    print(f"\nruns: {len(runs)} ({sum(r['side']=='base' for r in runs)} base, "
          f"{sum(r['side']=='branch' for r in runs)} branch), "
          f"adjacent pairs: {len(adj_pairs)}, hash: {hash_status}")
    print(f"{'metric':<52} {'base (med)':>14} {'branch (med)':>14} {'delta %':>9} "
          f"{'pairs':>7} {'repeat-eq':>9}  verdict")
    for key, med_b, med_x, delta, wins, npairs, identical, verdict in rows[:60]:
        print(f"{key:<52} {med_b:>14.4g} {med_x:>14.4g} {delta:>9.2f} "
              f"{wins:>3}/{npairs:<3} {str(identical):>9}  {verdict}")
    if len(rows) > 60:
        print(f"... {len(rows) - 60} more metrics not shown")

    wins = [r for r in rows if r[7] != "no-signal"]
    if not hash_ok:
        print("\nVERDICT: FAIL (hash mismatch)")
        return 2, False
    if wins:
        print(f"\nVERDICT: WIN on {len(wins)} metric(s): "
              + ", ".join(r[0] for r in wins[:12]))
        return 0, True
    reasons = []
    if len(adj_pairs) < 4:
        reasons.append(f"only {len(adj_pairs)} adjacent pair(s), need >= 4")
    elif not both_orders:
        reasons.append("need adjacent pairs in both base-first and branch-first order")
    if not hash_complete:
        reasons.append("no complete matching hash from every run")
    if not samples_complete:
        reasons.append("incomplete numbered sample identity evidence")
    suffix = f" ({'; '.join(reasons)})" if reasons else ""
    print(f"\nVERDICT: no signal (no metric is a valid win){suffix}")
    return 0, False


def compare_callgrind(results: Path):
    vals = {}
    for side in ("base", "branch"):
        path = results / f"callgrind-{side}.txt"
        if not path.exists():
            print(f"callgrind-{side}.txt missing")
            continue
        text = path.read_text(errors="replace")
        ir = None
        # callgrind_annotate prints "38,211,214,372 (100.0%)  PROGRAM TOTALS"
        m = re.search(r"([\d,]+)\s+\(100(?:\.0)?%\)\s+PROGRAM(?:ME)? TOTALS", text)
        if m:
            ir = int(m.group(1).replace(",", ""))
        if ir is None:  # older/other annotate layout: "Ir  38,211,..." header form
            m = re.search(r"PROGRAM(?:ME)?\s+TOTALS.*?Ir\s+([\d,]+)", text, re.S)
            if m:
                ir = int(m.group(1).replace(",", ""))
        if ir is None:  # valgrind stderr summary fallback
            m = re.search(r"==\d+==\s*I\s+refs:\s*([\d,]+)", text)
            ir = int(m.group(1).replace(",", "")) if m else None
        if ir is None:  # callgrind-<side>.stderr sits next to the .txt
            err = path.with_name(path.name.replace(".txt", ".stderr"))
            if err.exists():
                m = re.search(r"I\s+refs:\s*([\d,]+)", err.read_text(errors="replace"))
                ir = int(m.group(1).replace(",", "")) if m else None
        vals[side] = ir
        print(f"{side}: Ir={ir}")
    if vals.get("base") and vals.get("branch"):
        d = (vals["branch"] - vals["base"]) / vals["base"] * 100
        print(f"Ir delta: {d:+.2f}% (single run per side; Ir is deterministic, "
              "re-run to confirm before claiming a win)")
        return 0
    # Missing Ir on either side is no comparison, not a success: callers
    # (memory_compare --callgrind-only) must not read exit 0 as evidence.
    print("callgrind Ir missing on one or both sides; no instruction-count "
          "comparison possible", file=sys.stderr)
    return 2


# ------------------------------------------------------------------ remote

RUN_ONE = r'''
import argparse, json, os, subprocess, sys, time
ap = argparse.ArgumentParser()
ap.add_argument("--side", required=True)
ap.add_argument("--seq", type=int, required=True)
ap.add_argument("--bin", required=True)
ap.add_argument("--stdout", required=True)
ap.add_argument("--out", required=True)
ap.add_argument("bench", nargs=argparse.REMAINDER)
a = ap.parse_args()
bench = a.bench[1:] if a.bench[:1] == ["--"] else a.bench
start = time.monotonic()
with open(a.stdout, "wb") as f:
    p = subprocess.Popen([a.bin, *bench], stdout=f, stderr=subprocess.STDOUT)
    _, status, ru = os.wait4(p.pid, 0)
rec = {"side": a.side, "seq": a.seq, "exit": os.waitstatus_to_exitcode(status),
       "wall_s": round(time.monotonic() - start, 6), "maxrss_kib": ru.ru_maxrss}
json.dump(rec, open(a.out, "w"))
print(json.dumps(rec))
sys.exit(0 if rec["exit"] == 0 else 1)
'''


def remote_script(cfg):
    bench_args = " ".join(shlex.quote(a) for a in cfg["bench_args"])
    env_lines = "\n".join(f"export {k}={shlex.quote(v)}" for k, v in cfg["env"].items())
    cg = cfg["callgrind"]
    callgrind_block = ""
    if cg:
        callgrind_block = f"""
# --- callgrind / massif (small input: pass small --bench-args) ---
if command -v valgrind >/dev/null 2>&1; then echo valgrind-present >> "$OUT/valgrind-check.txt";
elif sudo -n apt-get update -qq >>"$OUT/valgrind-check.txt" 2>&1 \\
  && sudo -n apt-get install -y -qq valgrind >>"$OUT/valgrind-check.txt" 2>&1; then
  echo valgrind-installed >> "$OUT/valgrind-check.txt";
else echo valgrind-UNAVAILABLE >> "$OUT/valgrind-check.txt"; fi
if grep -q "valgrind-installed" "$OUT/valgrind-check.txt" || grep -q "valgrind-present" "$OUT/valgrind-check.txt"; then
  for side in base branch; do
    valgrind --tool=callgrind --callgrind-out-file="$OUT/callgrind-$side.out" \\
      "$OUT/bin-$side/{cfg['example']}" "${{BENCH_ARGS[@]}}" >"$OUT/callgrind-$side.stdout" 2>"$OUT/callgrind-$side.stderr" || true
    {{ echo "== $side =="; callgrind_annotate --auto=no "$OUT/callgrind-$side.out" 2>&1 | head -n 60; }} > "$OUT/callgrind-$side.txt" || true
  done
  if [ "{'1' if cfg['massif'] else '0'}" = 1 ]; then
    for side in base branch; do
      valgrind --tool=massif --massif-out-file="$OUT/massif-$side.out" \\
        "$OUT/bin-$side/{cfg['example']}" "${{BENCH_ARGS[@]}}" >"$OUT/massif-$side.stdout" 2>"$OUT/massif-$side.stderr" || true
      ms_print "$OUT/massif-$side.out" > "$OUT/massif-$side.txt" 2>&1 || true
    done
  fi
fi
"""
    return f"""#!/bin/bash
set -u
ulimit -s unlimited 2>/dev/null || true
REPO={shlex.quote(cfg['repo'])}
BASE_SHA={shlex.quote(cfg['base_sha'])}
OUT={shlex.quote(cfg['remote_dir'])}
CRATE={shlex.quote(cfg['crate'])}
EXAMPLE={shlex.quote(cfg['example'])}
PAIRS={int(cfg['pairs'])}
ALLOW_SAME={1 if cfg['allow_same'] else 0}
BENCH_ARGS=({bench_args})
{env_lines}
mkdir -p "$OUT/runs" "$OUT/bin-base" "$OUT/bin-branch"
log() {{ echo "[$(date +%H:%M:%S)] $*"; }}
fail() {{ echo "FAILED: $*" | tee "$OUT/FAILED"; exit 1; }}
log "repo=$REPO base=$BASE_SHA crate=$CRATE example=$EXAMPLE pairs=$PAIRS"

# Base source: archive the merge-base commit out of the synced repo.
if ! git -C "$REPO" cat-file -e "${{BASE_SHA}}^{{commit}}" 2>/dev/null; then
  log "base commit not in synced repo; fetching"
  git -C "$REPO" fetch -q origin main || fail "base commit $BASE_SHA not present and fetch failed"
fi
SRC_BASE="$HOME/memory-src-base"
mkdir -p "$SRC_BASE"
git -C "$REPO" archive "$BASE_SHA" | tar -x -C "$SRC_BASE" || fail "git archive of base failed"

build() {{  # $1=side $2=srcdir $3=targetdir
  log "building $1 (target $3)"
  ( cd "$2" && CARGO_TARGET_DIR="$3" cargo build --release --locked -p "$CRATE" --example "$EXAMPLE" ) \\
    > "$OUT/build-$1.log" 2>&1 || {{ tail -n 40 "$OUT/build-$1.log"; fail "build $1 failed (see build-$1.log)"; }}
  cp "$3/release/examples/$EXAMPLE" "$OUT/bin-$1/$EXAMPLE" || {{ ls "$3/release/examples/" 2>&1 | head; fail "copy $1 binary failed"; }}
}}
build base "$SRC_BASE" "$HOME/memory-target-base"
build branch "$REPO" "$HOME/memory-target-branch"
sha256sum "$OUT/bin-base/$EXAMPLE" "$OUT/bin-branch/$EXAMPLE" > "$OUT/sha256.txt" || true
cat "$OUT/sha256.txt"
if cmp -s "$OUT/bin-base/$EXAMPLE" "$OUT/bin-branch/$EXAMPLE"; then
  if [ "$ALLOW_SAME" = 1 ]; then log "WARNING: binaries identical (--allow-same-binary)";
  else fail "base and branch binaries are IDENTICAL (sha256 equal): no compiled branch difference to measure. Re-run with --allow-same-binary only to smoke-test the plumbing."; fi
fi

cat > "$OUT/run_one.py" <<'PYEOF'
{RUN_ONE}
PYEOF

# Interleaved sequence: ABBA / BAAB blocks = adjacent pairs in both orders.
SEQ=(); block=0
while [ "${{#SEQ[@]}}" -lt $((PAIRS * 2)) ]; do
  if [ $((block % 2)) -eq 0 ]; then SEQ+=(base branch branch base); else SEQ+=(branch base base branch); fi
  block=$((block + 1))
done
SEQ=("${{SEQ[@]:0:$((PAIRS * 2))}}")
log "sequence: ${{SEQ[*]}}"
seqno=0
for side in "${{SEQ[@]}}"; do
  log "run $seqno $side"
  python3 "$OUT/run_one.py" --side "$side" --seq "$seqno" \\
    --bin "$OUT/bin-$side/$EXAMPLE" \\
    --stdout "$OUT/runs/$(printf %02d $seqno)-$side.stdout" \\
    --out "$OUT/runs/$(printf %02d $seqno)-$side.json" -- "${{BENCH_ARGS[@]}}" \\
    || fail "bench run seq=$seqno side=$side failed"
  seqno=$((seqno + 1))
done
{callgrind_block}
log "done"
touch "$OUT/DONE"
"""


# -------------------------------------------------------------------- box

def ssh_base(box_id):
    conn_path = Path.home() / ".blacksmith/testboxes" / box_id / "connection.json"
    if not conn_path.exists():
        raise SystemExit(f"no connection.json for {box_id}; run one "
                         "`blacksmith testbox run` first (the full mode does this)")
    conn = json.loads(conn_path.read_text())
    tdir = conn_path.parent
    return [
        "ssh", "-i", str(tdir / "id_ed25519"), "-p", str(conn["ssh_port"]),
        "-o", f"UserKnownHostsFile={tdir}/known_hosts",
        "-o", "StrictHostKeyChecking=accept-new", "-o", "BatchMode=yes",
        "-o", "ConnectTimeout=20", f"runner@{conn['ip']}",
    ], conn


def box_ssh(box_id, remote_cmd, timeout=TEXT_TIMEOUT):
    ssh, _ = ssh_base(box_id)
    return run([*ssh, remote_cmd], timeout=timeout, check=False)


def extract_results(archive: Path, out: Path):
    """Extract `archive` into <out>/results, replacing any previous run.

    Extraction goes to a fresh staging dir and results/ is swapped in only
    after tar succeeds, so (a) a failed extraction never returns a partial
    directory as success and (b) records from an earlier, longer execution
    (00..11) cannot leak into a later, shorter one (00..07). The archive
    at <out>/results.tar is kept for recovery either way.
    """
    results = out / "results"
    staging = out / f".results-staging-{os.getpid()}"
    if staging.exists():
        shutil.rmtree(staging)
    staging.mkdir(parents=True)
    proc = subprocess.run(["tar", "-xf", str(archive), "-C", str(staging)],
                          capture_output=True, text=True)
    if proc.returncode != 0:
        print(f"archive extraction failed ({proc.returncode}); archive kept "
              f"at {archive}\n{(proc.stderr or proc.stdout)[-2000:]}", file=sys.stderr)
        raise SystemExit(2)
    old = out / f".results-old-{os.getpid()}"
    if old.exists():
        shutil.rmtree(old)
    had_old = results.exists()
    if had_old:
        results.rename(old)
    try:
        staging.rename(results)
    except OSError:
        if had_old and not results.exists():
            old.rename(results)  # restore the previous results untouched
        raise
    if had_old:
        shutil.rmtree(old, ignore_errors=True)
    return results


def download_results(box_id, remote_dir, out: Path):
    ssh, _ = ssh_base(box_id)
    # Stream a tar of the results dir (build logs excluded) over ssh.
    tar_cmd = (f"tar -cf - --exclude='build-*.log' -C '{remote_dir}' . 2>/dev/null")
    proc = subprocess.Popen([*ssh, tar_cmd], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    data, err = proc.communicate(timeout=TEXT_TIMEOUT)
    if proc.returncode != 0 or not data:
        raise SystemExit(f"download failed: {err.decode(errors='replace')[-1000:]}")
    (out / "results.tar").write_bytes(data)
    results = extract_results(out / "results.tar", out)
    print(f"downloaded -> {results}")
    return results


def stop_box(box_id, keep):
    if keep:
        print(f"box kept: {box_id}  (stop with: blacksmith testbox stop --id {box_id})")
        return
    run(["blacksmith", "testbox", "stop", "--id", box_id], check=False,
        timeout=180)


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--crate", help="crate owning the example, e.g. horizon-world")
    ap.add_argument("--example", help="example name, e.g. palette_bench")
    ap.add_argument("--bench-args", default="", help="args for the bench binary")
    ap.add_argument("--pairs", type=int, default=4,
                    help="adjacent interleaved pairs (evidence needs >= 4)")
    ap.add_argument("--out", type=Path,
                    help="local output dir (state.json + results/ live here); "
                         "not required with --compare-only")
    ap.add_argument("--box-id", help="reuse an already-warmed testbox instead of warming one")
    ap.add_argument("--base", default="origin/main",
                    help="ref to merge-base against (default origin/main)")
    ap.add_argument("--env", action="append", default=[],
                    help="KEY=VAL exported on the box for build+run (repeatable)")
    ap.add_argument("--allow-same-binary", action="store_true",
                    help="smoke-test plumbing even if binaries are identical")
    ap.add_argument("--keep-box", action="store_true", help="do not stop the box at the end")
    ap.add_argument("--callgrind", action="store_true",
                    help="also run callgrind (and parse Ir) per side on the box")
    ap.add_argument("--massif", action="store_true", help="with --callgrind, also run massif")
    ap.add_argument("--wait-timeout", type=int, default=3600)
    ap.add_argument("--require-win", action="store_true",
                    help="exit 2 unless some metric wins every adjacent pair")
    ap.add_argument("--higher-better", action="append", default=[],
                    help="metric-key substring that is higher-is-better (repeatable)")
    ap.add_argument("--copy-back-only", action="store_true",
                    help="download results from the box in <out>/state.json and compare")
    ap.add_argument("--compare-only", type=Path,
                    help="compare an already-downloaded results dir; no box")
    ap.add_argument("--dry-run", action="store_true",
                    help="print the remote script that would run and exit")
    args = ap.parse_args()

    if args.compare_only:
        code, any_win = compare(args.compare_only, args.higher_better)
        if (args.compare_only / "callgrind-base.txt").exists():
            compare_callgrind(args.compare_only)
        return 2 if (args.require_win and not any_win and code == 0) else code

    if not args.out:
        raise SystemExit("--out is required (except with --compare-only)")
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=True)
    state_path = out / "state.json"
    state = json.loads(state_path.read_text()) if state_path.exists() else {}

    env = {}
    for item in args.env:
        k, _, v = item.partition("=")
        env[k] = v

    if args.copy_back_only:
        box_id = args.box_id or state.get("box_id")
        remote_dir = state.get("remote_dir")
        if not box_id or not remote_dir:
            raise SystemExit("no state.json box/remote in --out; pass --box-id and run first")
        # Never stop a box whose detached run is still going: that would
        # kill the remaining pairs and compare only a prefix. Wait for a
        # terminal marker instead (or leave the box running, exit 3).
        # `test -f` exits 0/1; anything else (ssh exits 255 when it cannot
        # connect) means the box itself is unreachable -- e.g. its session
        # was reclaimed -- which is not "still running": the run is gone
        # and must restart. Say so (with ssh's stderr) instead of exit 3.
        markers = []
        for marker in ("DONE", "FAILED"):
            proc = box_ssh(box_id, f"test -f '{remote_dir}/{marker}'")
            if proc.returncode not in (0, 1):
                detail = (proc.stderr or proc.stdout or "").strip()[-500:]
                print(f"cannot check remote run at {remote_dir} on box "
                      f"{box_id}: ssh failed ({proc.returncode})"
                      f"{': ' + detail if detail else ''}. The box may have "
                      "been reclaimed; restart the run instead of resuming "
                      "it.", file=sys.stderr)
                return 2
            markers.append(proc.returncode == 0)
        done, failed = markers
        if not done and not failed:
            print(f"remote run at {remote_dir} has not finished (no DONE/FAILED "
                  f"marker); box {box_id} left running untouched. Re-run "
                  f"--copy-back-only --out {out} once it completes "
                  f"(before the session ends).", file=sys.stderr)
            return 3
        results = download_results(box_id, remote_dir, out)
        stop_box(box_id, args.keep_box)
        if failed:
            print((results / "FAILED").read_text() if (results / "FAILED").exists()
                  else "remote run failed; see run.log in results", file=sys.stderr)
            return 2
        code, any_win = compare(results, args.higher_better)
        if (results / "callgrind-base.txt").exists():
            compare_callgrind(results)
        return 2 if (args.require_win and not any_win and code == 0) else code

    if not args.crate or not args.example:
        raise SystemExit("--crate and --example are required (or use --copy-back-only/--compare-only)")
    if args.pairs < 4:
        print("WARNING: --pairs < 4 does not meet the evidence bar", file=sys.stderr)

    base_sha = run(["git", "-C", str(ROOT), "merge-base", "HEAD", args.base],
                   capture=True).stdout.strip()
    if not base_sha:
        raise SystemExit(f"could not compute merge-base HEAD {args.base}")
    run_id = time.strftime("run-%Y%m%d%H%M%S")
    remote_dir = f"/home/runner/memory-swarm/{run_id}"

    cfg = {
        "crate": args.crate, "example": args.example,
        "bench_args": shlex.split(args.bench_args),
        "pairs": args.pairs, "base_sha": base_sha, "env": env,
        "allow_same": args.allow_same_binary, "callgrind": args.callgrind,
        "massif": args.massif, "remote_dir": remote_dir,
        "repo": "/home/runner/_work/horizon/horizon",
    }
    script = remote_script(cfg)
    (out / "remote_run.sh").write_text(script)
    if args.dry_run:
        print(script)
        return 0

    # Warm up (or adopt) a box, then one sync/boot call so the worktree is
    # synced and connection.json exists.
    if args.box_id:
        box_id = args.box_id
    else:
        proc = run(["blacksmith", "testbox", "warmup", "testbox.yml",
                    "--ref", "testbox/agents", "--idle-timeout", "15"],
                   timeout=300, check=False)
        m = re.search(r"tbx_[a-z0-9]+", (proc.stdout or "") + (proc.stderr or ""))
        if not m:
            raise SystemExit("warmup did not return a testbox id:\n"
                             + ((proc.stdout or "") + (proc.stderr or ""))[-1500:])
        box_id = m.group(0)
    print(f"testbox: {box_id}")
    state = {**state, "box_id": box_id, "remote_dir": remote_dir,
             "base_sha": base_sha, "crate": args.crate, "example": args.example,
             "bench_args": args.bench_args, "pairs": args.pairs,
             "callgrind": args.callgrind}
    state_path.write_text(json.dumps(state, indent=2))
    run(["blacksmith", "testbox", "run", "--id", box_id, "true"], timeout=600)

    _, conn = ssh_base(box_id)
    cfg["repo"] = conn.get("working_directory", cfg["repo"])
    if cfg["repo"] != "/home/runner/_work/horizon/horizon":
        script = remote_script(cfg)
        (out / "remote_run.sh").write_text(script)

    # Upload script and launch detached; the run survives local interrupts.
    ssh, _ = ssh_base(box_id)
    proc = subprocess.run([*ssh, f"mkdir -p '{remote_dir}' && cat > '{remote_dir}/run.sh'"],
                          input=script, text=True, capture_output=True, timeout=180)
    if proc.returncode != 0:
        raise SystemExit(f"script upload failed: {proc.stderr[-1000:]}")
    box_ssh(box_id, f"chmod +x '{remote_dir}/run.sh'; "
                    f"nohup bash '{remote_dir}/run.sh' > '{remote_dir}/run.log' 2>&1 & "
                    f"echo started $!; pwd > '{remote_dir}/launch-pwd.txt'")
    print(f"remote run detached at {remote_dir}; waiting (state in {state_path})...")

    wait_cmd = (f"while [ ! -f '{remote_dir}/DONE' ] && [ ! -f '{remote_dir}/FAILED' ]; "
                f"do sleep 15; done; echo ---; tail -n 15 '{remote_dir}/run.log'")
    # subprocess.run raises TimeoutExpired (it does not return rc!=0), and
    # Ctrl-C raises KeyboardInterrupt: catch both, keep the detached run,
    # and return the documented recovery status (3).
    try:
        proc = box_ssh(box_id, wait_cmd, timeout=args.wait_timeout)
    except (subprocess.TimeoutExpired, KeyboardInterrupt):
        print("wait interrupted/timed out; re-run with --copy-back-only "
              f"--out {out} to resume (box {box_id} left running)", file=sys.stderr)
        return 3
    if proc.returncode != 0:
        print("wait interrupted/timed out; re-run with --copy-back-only "
              f"--out {out} to resume (box {box_id} left running)", file=sys.stderr)
        return 3
    failed = box_ssh(box_id, f"test ! -f '{remote_dir}/FAILED'").returncode != 0
    results = download_results(box_id, remote_dir, out)
    if failed:
        print((results / "FAILED").read_text() if (results / "FAILED").exists()
              else "remote run failed; see run.log in results", file=sys.stderr)
        stop_box(box_id, args.keep_box)
        return 2
    stop_box(box_id, args.keep_box)
    code, any_win = compare(results, args.higher_better)
    if (results / "callgrind-base.txt").exists():
        compare_callgrind(results)
    return 2 if (args.require_win and not any_win and code == 0) else code


if __name__ == "__main__":
    sys.exit(main())
