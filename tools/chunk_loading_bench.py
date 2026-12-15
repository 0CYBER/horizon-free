#!/usr/bin/env python3
"""Shared testbox bench/compare helper for chunk-loading perf work (Phase 0 infra).

Stdlib only. Never runs cargo locally: builds and runs happen on a Blacksmith
testbox (see docs/chunk-loading-bench.md and docs/benchmark.md). Local modes
(--compare-only, --self-test) are pure Python over JSON files.

    # Full wall-clock comparison: build base (merge-base with origin/main) and
    # branch in SEPARATE cargo target dirs on the box, copy binaries out,
    # sha256 both (identical = error), then run interleaved ABBA/BABA pairs
    # (default 4 pairs) as a detached nohup job; poll with short calls,
    # copy results back immediately.
    python3 tools/chunk_loading_bench.py \
        --example-cmd "cargo run --release -p horizon-world --example palette_bench -- --json --repeats 7" \
        --pairs 4 --out benchmarks/chunk-loading/20261215T040000Z

    # chunk_load_bench writes its JSON to a file (--json {out}) and takes the
    # prepared resources dir as its first argument:
    python3 tools/chunk_loading_bench.py \
        --example-cmd "cargo run --release -p horizon-client-lib --example chunk_load_bench -- {resources} --json {out}" \
        --resources --pairs 2 --out benchmarks/chunk-loading/20261215T040000Z

    # Instruction-count comparison on a --small input (callgrind or cachegrind).
    python3 tools/chunk_loading_bench.py --example-cmd "..." --callgrind --small

    # Local only: compare two JSON files, two directories of per-run JSONs,
    # or one sequence JSON {"runs":[...]} produced by a wall run.
    python3 tools/chunk_loading_bench.py --compare-only base.json branch.json
    python3 tools/chunk_loading_bench.py --compare-only benchmarks/chunk-loading/20261215T040000Z --out benchmarks/chunk-loading/20261215T040000Z/verdict

    # Local only: synthetic self-test (no cargo, no box, scratch inside --out).
    python3 tools/chunk_loading_bench.py --self-test

Exit codes: 0 = PROVEN win (or self-test pass), 1 = NO-WIN / INCONCLUSIVE,
2 = error / mismatch (hash mismatch, identical binaries, parse/box failure).

Bench JSON shapes understood (normalised to phases of samples):
  * canonical: {"phases": {"<name>": <number>|{"median":..,"samples":..,"mad":..}}}
  * palette_bench: {"baselines":[{"palette_size":P,"set":STATS,"compact":STATS,"to_nbt":STATS}]}
  * stats anywhere: {"samples":[...],"median":..,"mad":..} at any path
  * region_write_bench: {"ns_per_chunk":..,"sha256":..,"chunks":512}
  * compression_bench --session: {"ns_per_packet":STATS?...,"incoming_sha256":..}
    and compression mode {"runs":[{"level":6,"bytes":..,"seconds":STATS}]}
  * nbt_write_bench: {"nbt_mix":{"ns_per_op":..}}
  * chunk_load_bench --json: flat {"cpu_ms":..,"p50_us":..,"checksum":".."}
  * run wrappers from this helper's wall mode:
    {"label":"base"|"branch","seq":N,"stdout_json":{...raw bench...},...}
Units are preserved per phase name; phases are only compared when the same
phase name appears on both sides.
"""

import argparse
import base64
import hashlib
import json
import re
import shlex
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

try:
    from . import lab
except ImportError:
    import lab

ROOT = Path(__file__).resolve().parent.parent
REMOTE_RESULTS = "~/chunkbench-results"
HASH_KEY = re.compile(r"(sha256|checksum|digest|hash)", re.I)
TIME_KEY = re.compile(r"(ns_per|_ns$|_us$|_ms$|seconds$|^median$)", re.I)


def median(values):
    return float(statistics.median(values)) if values else 0.0


def mad(values, med=None):
    if not values:
        return 0.0
    m = median(values) if med is None else med
    return float(statistics.median(abs(v - m) for v in values))


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


# --------------------------------------------------------------------------
# Normalisation: raw bench JSON -> {"phases": {name: Phase}, "hashes": {},
#                                   "instructions": int|None, "binary_sha256": str|None}
# Phase = {"median": float, "samples": [float], "mad": float}
# --------------------------------------------------------------------------

def _phase_from_stats(stats):
    samples = [float(x) for x in stats.get("samples") or []]
    med = float(stats["median"]) if stats.get("median") is not None else median(samples)
    m = float(stats["mad"]) if stats.get("mad") is not None else mad(samples, med)
    if not samples:
        samples = [med]
    return {"median": med, "samples": samples, "mad": m}


def _collect(obj, path, phases, hashes):
    if isinstance(obj, dict):
        # stats dict
        if "median" in obj and ("samples" in obj or "mad" in obj):
            phases[path or "median"] = _phase_from_stats(obj)
            return
        for k, v in obj.items():
            p = f"{path}.{k}" if path else str(k)
            if isinstance(v, str) and HASH_KEY.search(str(k)):
                hashes[p] = v
            elif isinstance(v, (dict, list)):
                _collect(v, p, phases, hashes)
            elif isinstance(v, (int, float)) and not isinstance(v, bool):
                if TIME_KEY.search(str(k)) and str(k) not in (
                    "palette_size", "chunks", "sections"):
                    phases[p] = {"median": float(v), "samples": [float(v)], "mad": 0.0}
    elif isinstance(obj, list):
        for i, item in enumerate(obj):
            _collect(item, f"{path}[{i}]", phases, hashes)


def _special_phases(doc):
    """Targeted shapes whose generic walk would misname phases (palette rows)."""
    phases = {}
    if isinstance(doc, dict) and isinstance(doc.get("baselines"), list):
        for row in doc["baselines"]:
            if not isinstance(row, dict):
                continue
            p = row.get("palette_size")
            for op in ("set", "compact", "to_nbt"):
                if isinstance(row.get(op), dict) and "median" in row[op]:
                    phases[f"palette.{op}.P={p}"] = _phase_from_stats(row[op])
    if isinstance(doc, dict) and isinstance(doc.get("runs"), list):
        for row in doc["runs"]:
            if isinstance(row, dict) and isinstance(row.get("seconds"), dict):
                lvl = row.get("level", "?")
                phases[f"compression.seconds.level={lvl}"] = _phase_from_stats(row["seconds"])
    return phases


def normalise(doc):
    """Return normalised dict for one bench output document.

    Raises ValueError on a malformed phases/hashes shape (e.g. a list where
    an object belongs) so CLI callers can exit 2 instead of crashing.
    """
    out = {"phases": {}, "hashes": {}, "instructions": None, "binary_sha256": None,
           "seq": doc.get("seq") if isinstance(doc, dict) else None,
           "rc": doc.get("rc") if isinstance(doc, dict) else None}
    if isinstance(doc, list):  # sequence of wrappers handled by caller normally
        _collect({"runs": doc}, "", out["phases"], out["hashes"])
        return out
    if not isinstance(doc, dict):
        return out
    # run wrapper from wall mode
    inner = doc.get("stdout_json", doc)
    if isinstance(inner, str):
        try:
            inner = json.loads(inner)
        except ValueError:
            inner = doc
    src = inner if isinstance(inner, dict) else doc
    out["binary_sha256"] = doc.get("binary_sha256") or src.get("binary_sha256")
    if src.get("phases") is not None and not isinstance(src.get("phases"), dict):
        raise ValueError(f"phases must be an object, got {type(src.get('phases')).__name__}")
    if src.get("hashes") is not None and not isinstance(src.get("hashes"), dict):
        raise ValueError(f"hashes must be an object, got {type(src.get('hashes')).__name__}")
    # canonical phases
    for name, val in (src.get("phases") or {}).items():
        if isinstance(val, (int, float)):
            out["phases"][name] = {"median": float(val), "samples": [float(val)], "mad": 0.0}
        elif isinstance(val, dict):
            if "median" in val or "samples" in val:
                out["phases"][name] = _phase_from_stats(val)
            elif "ns_per_chunk" in val:
                v = float(val["ns_per_chunk"])
                out["phases"][name] = {"median": v, "samples": [v], "mad": 0.0}
    out["phases"].update(_special_phases(src))
    _collect(src, "", out["phases"], out["hashes"])
    # canonical/self hashes + instruction count
    for srcd in (doc, src):
        for k, v in (srcd.get("hashes") or {}).items():
            out["hashes"].setdefault(k, v)
        if isinstance(srcd.get("instructions"), (int, float)):
            out["instructions"] = float(srcd["instructions"])
        for k in ("total_instructions", "ir", "total_ir"):
            if isinstance(srcd.get(k), (int, float)):
                out["instructions"] = float(srcd[k])
    # wall_ns of a wrapper is a whole-process time, not a bench phase: drop it.
    out["phases"].pop("wall_ns", None)
    return out


def load_doc(path):
    path = Path(path)
    if path.is_dir():
        files = sorted(path.glob("*.json"))
        # sequence file wins if present
        for cand in ("sequence.json", "compare.json", "runs.json"):
            if (path / cand).exists():
                return load_doc(path / cand)
        runs = []
        for f in files:
            if f.name in ("verdict.json", "machine.json"):
                continue
            try:
                runs.append((f, json.loads(f.read_text())))
            except (ValueError, OSError):
                continue
        return {"runs": runs}
    return json.loads(path.read_text())


def split_runs(doc):
    """Return (base_norm_list, branch_norm_list, sequence_norm_list) or (None,None,None)."""
    if isinstance(doc, dict) and isinstance(doc.get("runs"), list) and doc["runs"] and \
            isinstance(doc["runs"][0], tuple):
        pairs = doc["runs"]
    elif isinstance(doc, dict) and isinstance(doc.get("runs"), list) and doc["runs"] and \
            isinstance(doc["runs"][0], dict) and "label" in doc["runs"][0]:
        seq = [(None, normalise(r)) for r in doc["runs"]]
        seq = [(r.get("label"), normalise(r)) for r in doc["runs"]]
        base = [n for lab, n in seq if lab == "base"]
        branch = [n for lab, n in seq if lab == "branch"]
        return base, branch, seq
    else:
        return None, None, None
    seq = []
    for f, raw in pairs:
        lab = raw.get("label") if isinstance(raw, dict) else None
        if lab is None:
            lab = "branch" if "branch" in f.name else "base" if "base" in f.name else None
        seq.append((lab, normalise(raw)))
    base = [n for lab, n in seq if lab == "base"]
    branch = [n for lab, n in seq if lab == "branch"]
    return base, branch, seq


# --------------------------------------------------------------------------
# Compare verdict (shared evidence bar)
# --------------------------------------------------------------------------

def _aggregate(norms):
    """Median-of-medians across runs, per phase; spread = max within-run MAD."""
    by = {}
    for n in norms:
        for name, ph in n["phases"].items():
            by.setdefault(name, []).append(ph)
    agg = {}
    for name, phs in by.items():
        meds = [p["median"] for p in phs]
        agg[name] = {
            "median": median(meds),
            "samples": [s for p in phs for s in p["samples"]],
            "mad": max(p["mad"] for p in phs) if phs else 0.0,
            "runs": len(phs),
        }
    return agg


def _all_hashes(norms):
    """First observed value per key (never overwritten by later runs)."""
    h = {}
    for n in norms:
        for k, v in n["hashes"].items():
            h.setdefault(k, v)
    return h


def _hash_conflicts(norms):
    """Within-side digest inconsistencies: same key, differing values across runs."""
    seen, conflicts = {}, []
    for n in norms:
        for k, v in n["hashes"].items():
            if k in seen and str(seen[k]) != str(v):
                conflicts.append({"key": k, "first": seen[k], "later": v})
            else:
                seen.setdefault(k, v)
    return conflicts


def compare(base_norm, branch_norm, base_seq=None, branch_seq=None, sequence=None,
            hash_conflicts=None):
    """Return (exit_code, report). base_norm/branch_norm are normalised dicts
    (aggregated already if runs passed). sequence = [(label, norm)] in run order.
    hash_conflicts = within-side digest inconsistencies from _hash_conflicts."""
    report = {"phases": {}, "hash_mismatches": [], "errors": []}
    # identical-binary guard
    bsha = base_norm.get("binary_sha256")
    nsha = branch_norm.get("binary_sha256")
    if sequence:
        shas = {n.get("binary_sha256") for _, n in sequence if n.get("binary_sha256")}
        if len(shas) == 1 and bsha and nsha and bsha == nsha:
            report["errors"].append(f"identical binaries: sha256 {bsha} on both sides")
    elif bsha and nsha and bsha == nsha:
        report["errors"].append(f"identical binaries: sha256 {bsha} on both sides")
    # hash equality (only keys present on both sides can mismatch)
    bh, nh = base_norm["hashes"], branch_norm["hashes"]
    for k in sorted(set(bh) & set(nh)):
        if str(bh[k]) != str(nh[k]):
            report["hash_mismatches"].append({"key": k, "base": bh[k], "branch": nh[k]})
    if report["hash_mismatches"]:
        report["errors"].append("hash mismatch: " + ", ".join(
            f"{m['key']} base={m['base']} branch={m['branch']}"
            for m in report["hash_mismatches"]))
    if hash_conflicts:
        report["hash_conflicts"] = hash_conflicts
        for c in hash_conflicts:
            report["errors"].append(
                f"inconsistent digest within runs: {c['key']} first={c['first']} later={c['later']}")
    if report["errors"]:
        report["verdict"] = "ERROR"
        return 2, report

    names = sorted(set(base_norm["phases"]) & set(branch_norm["phases"]))
    for name in names:
        b, n = base_norm["phases"][name], branch_norm["phases"][name]
        delta = 100.0 * (n["median"] - b["median"]) / b["median"] if b["median"] else 0.0
        report["phases"][name] = {
            "base_median": b["median"], "branch_median": n["median"],
            "delta_pct": delta, "base_mad": b.get("mad", 0.0),
            "branch_mad": n.get("mad", 0.0),
            "base_runs": b.get("runs", 1), "branch_runs": n.get("runs", 1),
            "pair_wins": None, "pair_total": None, "proven": False,
        }
    # Interleaved pairs: adjacent runs (0,1),(2,3),... matched by sequence
    # number. Every scheduled pair counts in the denominator: a pair only
    # wins when both runs succeeded (rc absent/0), carry opposite labels,
    # and both report the phase. A missing/failed run therefore cannot be
    # skipped into a 1/1 PROVEN.
    all_pairs_win = bool(sequence) and len(names) > 0
    pairs_seen = 0
    if sequence:
        entries = []
        for pos, (lab, norm) in enumerate(sequence):
            if not norm:
                continue
            seq_no = norm.get("seq") if isinstance(norm.get("seq"), int) else pos
            entries.append((seq_no, pos, lab, norm))
        entries.sort(key=lambda e: (e[0], e[1]))
        scheduled = (len(entries) + 1) // 2
        pairs_seen = scheduled
        for name in names:
            wins = 0
            for p in range(scheduled):
                pair = entries[2 * p:2 * p + 2]
                if len(pair) < 2:
                    break
                (_, _, lab1, n1), (_, _, lab2, n2) = pair
                if lab1 == lab2 or lab1 not in ("base", "branch") or lab2 not in ("base", "branch"):
                    continue
                if n1.get("rc") not in (None, 0) or n2.get("rc") not in (None, 0):
                    continue
                p1, p2 = n1["phases"].get(name), n2["phases"].get(name)
                if not p1 or not p2:
                    continue
                base_ph, br_ph = (p1, p2) if lab1 == "base" else (p2, p1)
                spread = base_ph.get("mad", 0.0) + br_ph.get("mad", 0.0)
                if br_ph["median"] < base_ph["median"] - spread:
                    wins += 1
            report["phases"][name]["pair_wins"] = wins
            report["phases"][name]["pair_total"] = scheduled
            report["phases"][name]["proven"] = scheduled > 0 and wins == scheduled
    for name in names:
        if report["phases"][name]["pair_total"]:
            if not report["phases"][name]["proven"]:
                all_pairs_win = False
    report["pairs"] = pairs_seen
    # instruction count (global, if present on both)
    bi, ni = base_norm.get("instructions"), branch_norm.get("instructions")
    instr_drop = bi is not None and ni is not None and ni < bi
    report["instructions"] = {"base": bi, "branch": ni, "drop": bool(instr_drop)}
    if instr_drop:
        report["verdict"] = "PROVEN"
        report["reason"] = "instruction count drops"
        return 0, report
    if all_pairs_win and pairs_seen > 0 and names and \
            all(report["phases"][n]["proven"] for n in names):
        report["verdict"] = "PROVEN"
        report["reason"] = f"branch wins every adjacent interleaved pair ({pairs_seen} pairs) beyond spread, all phases"
        return 0, report
    report["verdict"] = "NO-WIN"
    report["reason"] = ("no instruction-count drop and not every interleaved pair "
                        "won beyond spread" if sequence else
                        "no instruction count and no interleaved pair sequence "
                        "(single aggregate JSONs cannot prove a wall win)")
    return 1, report


def compare_paths(base_path, branch_path):
    base_doc, branch_doc = load_doc(base_path), load_doc(branch_path)
    # directory / sequence handling for either side
    def prepare(doc, fallback_label):
        br, bn, seq = split_runs(doc)
        if seq is not None:
            agg_src = bn if fallback_label == "branch" else br
            agg = _aggregate(agg_src)
            hashes = _all_hashes(agg_src)
            instr = None
            for n in agg_src:
                if n.get("instructions") is not None:
                    instr = n["instructions"]
            bsha = agg_src[0].get("binary_sha256") if agg_src else None
            return {"phases": agg, "hashes": hashes, "instructions": instr,
                    "binary_sha256": bsha}, _hash_conflicts(agg_src)
        n = normalise(doc)
        return n, []
    # If either side is a single recorded sequence with both labels, treat
    # the pair as one sequence comparison (base_path may equal branch_path /
    # be the out dir). A wall-recorded sequence carries evidence="wall":
    # instruction counts inside it do not prove a wall run on replay.
    for doc in (base_doc, branch_doc):
        br, bn, seq = split_runs(doc)
        if seq and br and bn:
            wall = isinstance(doc, dict) and doc.get("evidence") == "wall"
            def _instr(norms):
                if wall:
                    return None
                return next((n["instructions"] for n in reversed(norms)
                             if n.get("instructions") is not None), None)
            base_norm = {"phases": _aggregate(br), "hashes": _all_hashes(br),
                         "instructions": _instr(br),
                         "binary_sha256": br[0].get("binary_sha256") if br else None}
            branch_norm = {"phases": _aggregate(bn), "hashes": _all_hashes(bn),
                           "instructions": _instr(bn),
                           "binary_sha256": bn[0].get("binary_sha256") if bn else None}
            return compare(base_norm, branch_norm, sequence=seq,
                           hash_conflicts=_hash_conflicts(br) + _hash_conflicts(bn))
    # Separate base/branch inputs are aggregates only: concatenating them
    # would fabricate an interleaving that was never recorded.
    base_norm, base_conf = prepare(base_doc, "base")
    branch_norm, branch_conf = prepare(branch_doc, "branch")
    return compare(base_norm, branch_norm, sequence=None,
                   hash_conflicts=base_conf + branch_conf)


def print_report(report):
    print(f"verdict: {report['verdict']} ({report.get('reason', '')})")
    if report.get("errors"):
        for e in report["errors"]:
            print(f"error: {e}")
    ins = report.get("instructions") or {}
    if ins.get("base") is not None and ins.get("branch") is not None:
        print(f"instructions: base={ins['base']:.0f} branch={ins['branch']:.0f} drop={ins['drop']}")
    print(f"{'phase':<48} {'base':>14} {'branch':>14} {'delta%':>9}  pairs")
    for name, p in sorted(report["phases"].items()):
        pairs = f"{p['pair_wins']}/{p['pair_total']}" if p["pair_total"] is not None else "-"
        print(f"{name:<48} {p['base_median']:>14.3f} {p['branch_median']:>14.3f} "
              f"{p['delta_pct']:>+9.2f}  {pairs}")


# --------------------------------------------------------------------------
# Valgrind parsers (stdlib only)
# --------------------------------------------------------------------------

def parse_callgrind_summary(text):
    """Total Ir from callgrind output file text (`summary: N`) or annotate text."""
    vals = [int(m.replace(",", "")) for m in re.findall(r"^summary:\s*([0-9,]+)", text, re.M)]
    if vals:
        return vals[-1]
    m = re.search(r"PROGRAM TOTALS.*?([0-9][0-9,]*)\s*$", text, re.S | re.M)
    if m:
        return int(m.group(1).replace(",", ""))
    m = re.search(r"\bIr\b[^0-9]*([0-9][0-9,]*)", text)
    return int(m.group(1).replace(",", "")) if m else None


def parse_cachegrind_totals(text):
    """Instruction references only (`I refs`) from cachegrind text.

    Data refs and misses are diagnostics, not instructions: a drop there
    with unchanged I refs must not prove an instruction-count win.
    """
    m = re.search(r"I\s+refs:?\s*([0-9][0-9,]*)", text)
    return int(m.group(1).replace(",", "")) if m else None


# --------------------------------------------------------------------------
# Testbox orchestration
# --------------------------------------------------------------------------

def run_local(cmd, timeout=None, **kw):
    print("+", " ".join(cmd), flush=True)
    return subprocess.run(cmd, text=True, capture_output=True, timeout=timeout, **kw)


def box_run(box_id, remote_cmd, timeout=None):
    return run_local(["blacksmith", "testbox", "run", "--id", box_id, remote_cmd],
                     timeout=timeout)


def warm_box(testbox_yml):
    res = run_local(["blacksmith", "testbox", "warmup", testbox_yml,
                     "--ref", "testbox/agents", "--idle-timeout", "15"])
    print(res.stdout)
    if res.returncode != 0:
        print(res.stderr, file=sys.stderr)
        raise SystemExit(f"error: testbox warmup failed (rc={res.returncode})")
    m = re.search(r"tbx_[A-Za-z0-9]+", res.stdout + res.stderr)
    if not m:
        raise SystemExit("error: could not parse tbx id from warmup output")
    return m.group(0)


def stop_box(box_id):
    """True only when the stop command actually succeeded."""
    return run_local(["blacksmith", "testbox", "stop", "--id", box_id]).returncode == 0


def parse_example_cmd(cmd):
    toks = shlex.split(cmd)
    # drop leading `cargo run`
    if toks[:2] == ["cargo", "run"]:
        toks = toks[2:]
    bench_after_dd = []
    if "--" in toks:
        i = toks.index("--")
        bench_after_dd = toks[i + 1:]
        toks = toks[:i]
    pkg = example = None
    extra = []
    i = 0
    while i < len(toks):
        t = toks[i]
        if t in ("-p", "--package") and i + 1 < len(toks):
            pkg = toks[i + 1]; i += 2; continue
        if t == "--example" and i + 1 < len(toks):
            example = toks[i + 1]; i += 2; continue
        if t.startswith("--example="):
            example = t.split("=", 1)[1]; i += 1; continue
        if t.startswith("-p") and len(t) > 2:
            pkg = t[2:]; i += 1; continue
        extra.append(t); i += 1
    if not pkg or not example:
        raise SystemExit("error: --example-cmd must name -p <package> and --example <name>")
    # keep only build-relevant flags (--release/--locked/--profile/--features...)
    build_extra = [t for t in extra if t in ("--release", "--locked") or
                   t.startswith(("--profile", "--features", "--no-default-features"))]
    for flag in ("--profile", "--features"):
        for j, t in enumerate(extra):
            if t == flag and j + 1 < len(extra):
                build_extra += [t, extra[j + 1]]
    return pkg, example, build_extra, bench_after_dd


def remote_worker_script(cfg):
    """Bash run detached on the box. Writes ~/chunkbench-results/<id>/... + DONE."""
    build = " ".join(shlex.quote(a) for a in cfg["build_extra"])
    bench_args = cfg["bench_args"]  # template with {scratch}/{resources}/{out}
    mode = cfg["mode"]
    # Separate CARGO_TARGET_DIRs for base and branch; binaries copied out to
    # $R/bin/{base,branch} immediately after each build, then sha256summed.
    bench_q = " ".join(shlex.quote(a) for a in bench_args)
    script = f"""set -u
RID={shlex.quote(cfg['run_id'])}
R=$HOME/chunkbench-results/$RID
mkdir -p $R/bin $R/runs $R/logs
{{ uname -a; nproc; lscpu | head -25; free -h; git rev-parse HEAD; }} > $R/machine.txt 2>&1
BASE=$(git merge-base HEAD origin/main 2>/dev/null || git merge-base HEAD main 2>/dev/null || git rev-parse HEAD)
echo $BASE > $R/base_commit.txt
git worktree remove --force $HOME/base-$RID >/dev/null 2>&1 || true
git worktree add -f --detach $HOME/base-$RID $BASE >>$R/logs/worktree.log 2>&1 || echo WORKTREE_FAIL >> $R/logs/build.log
echo "build branch $(date -Is)" >> $R/logs/build.log
CARGO_TARGET_DIR=$HOME/tgt-branch-$RID cargo build --release --locked {build} -p {shlex.quote(cfg['pkg'])} --example {shlex.quote(cfg['example'])} >>$R/logs/build-branch.log 2>&1 || echo BUILD_BRANCH_FAIL >>$R/logs/build.log
cp $HOME/tgt-branch-$RID/release/examples/{shlex.quote(cfg['example'])} $R/bin/branch 2>>$R/logs/build.log || echo CP_BRANCH_FAIL >>$R/logs/build.log
echo "build base $(date -Is)" >> $R/logs/build.log
(cd $HOME/base-$RID && CARGO_TARGET_DIR=$HOME/tgt-base-$RID cargo build --release --locked {build} -p {shlex.quote(cfg['pkg'])} --example {shlex.quote(cfg['example'])} >>$R/logs/build-base.log 2>&1) || echo BUILD_BASE_FAIL >>$R/logs/build.log
cp $HOME/tgt-base-$RID/release/examples/{shlex.quote(cfg['example'])} $R/bin/base 2>>$R/logs/build.log || echo CP_BASE_FAIL >>$R/logs/build.log
sha256sum $R/bin/branch $R/bin/base > $R/bin/sha256.txt 2>/dev/null || echo SHA_FAIL >> $R/logs/build.log
"""
    if mode == "wall":
        pairs = int(cfg["pairs"])
        script += f"PAIRS={pairs}\nseq=0\n"
        script += f"""
run_one () {{
  label=$1
  mkdir -p $R/scratch-$label-$seq
  scratch=$R/scratch-$label-$seq
  resources=$HOME/.local/horizon-client/{lab.VERSION}
  bargs=()
  for tok in {bench_q}; do
    tok=${{tok//\\{{scratch\\}}/$scratch}}
    tok=${{tok//\\{{resources\\}}/$resources}}
    tok=${{tok//\\{{out\\}}/$R/runs/$seq-$label.json}}
    bargs+=("$tok")
  done
  start_ns=$(date +%s%N)
  timeout 900 $R/bin/$label "${{bargs[@]}}" > $R/runs/$seq-$label.stdout 2> $R/logs/$seq-$label.err
  rc=$?
  end_ns=$(date +%s%N)
  printf '{{"label":"%s","seq":%s,"rc":%s,"wall_ns":%s,"stdout_file":"%s.stdout"}}\\n' "$label" "$seq" "$rc" "$((end_ns-start_ns))" "$seq-$label" > $R/runs/$seq-$label.meta.json
  seq=$((seq+1))
}}
for i in $(seq 1 $PAIRS); do
  if [ $((i % 2)) -eq 1 ]; then run_one base; run_one branch; else run_one branch; run_one base; fi
done
"""
    else:  # instruction mode
        tool = cfg["tool"]
        script += f"""
if ! command -v valgrind >/dev/null 2>&1; then
  echo VALGRIND_ABSENT >> $R/logs/valgrind.log
  timeout 240 sudo -n apt-get update -qq >>$R/logs/valgrind.log 2>&1 && timeout 240 sudo -n apt-get install -y -qq valgrind >>$R/logs/valgrind.log 2>&1 || echo VALGRIND_INSTALL_FAILED >>$R/logs/valgrind.log
fi
command -v valgrind > $R/valgrind_path.txt 2>&1 || echo UNAVAILABLE > $R/valgrind_path.txt
if command -v valgrind >/dev/null 2>&1; then
"""
        for label in ("base", "branch"):
            if tool == "callgrind":
                vg = f"valgrind --tool=callgrind --callgrind-out-file=$R/callgrind.out.{label}"
            else:
                vg = f"valgrind --tool=cachegrind --cachegrind-out-file=$R/cachegrind.out.{label}"
            script += f"""  mkdir -p $R/scratch-{label}-vg
  scratch=$R/scratch-{label}-vg
  resources=$HOME/.local/horizon-client/{lab.VERSION}
  vargs=()
  for tok in {bench_q}; do
    tok=${{tok//\\{{scratch\\}}/$scratch}}
    tok=${{tok//\\{{resources\\}}/$resources}}
    tok=${{tok//\\{{out\\}}/$R/runs/vg-{label}.json}}
    vargs+=("$tok")
  done
  timeout 900 {vg} $R/bin/{label} "${{vargs[@]}}" > $R/valgrind-{label}.stdout 2> $R/logs/valgrind-{label}.log || echo VG_{label.upper()}_FAIL >>$R/logs/valgrind.log
"""
        script += "fi\n"
    script += 'echo "done $(date -Is)" > $R/DONE\n'
    return script


def download_box_file(box_id, remote, local):
    res = run_local(["blacksmith", "testbox", "download", "--id", box_id, remote, str(local)])
    return res.returncode == 0


def _wrap_run_output(stdout_path, meta_path, bench_json_path=None):
    """Wrapper meta + bench output. A bench that wrote its JSON to the
    {out} file (chunk_load_bench --json {out}) keeps that document as
    stdout_json instead of being overwritten by human-readable stdout."""
    m = json.loads(Path(meta_path).read_text())
    bench = None
    if bench_json_path is not None and Path(bench_json_path).exists():
        try:
            got = json.loads(Path(bench_json_path).read_text())
            if isinstance(got, dict) and "label" not in got:
                bench = got
        except ValueError:
            bench = None
    if bench is not None:
        m["stdout_json"] = bench
        return m
    raw = Path(stdout_path).read_text(errors="replace")
    parsed = None
    for line in reversed(raw.strip().splitlines()):
        try:
            parsed = json.loads(line)
            break
        except ValueError:
            continue
    m["stdout_json"] = parsed if parsed is not None else raw
    return m


def copy_back(box_id, run_id, out):
    out = Path(out)
    (out / "runs").mkdir(parents=True, exist_ok=True)
    # `testbox download` does not expand ~; use the runner home absolutely.
    remote_base = f"/home/runner/chunkbench-results/{run_id}"
    ok = True
    for name in ("DONE", "machine.txt", "base_commit.txt", "valgrind_path.txt"):
        download_box_file(box_id, f"{remote_base}/{name}", out / name)
    download_box_file(box_id, f"{remote_base}/bin/sha256.txt", out / "bin-sha256.txt")
    for pat_local in ("runs",):
        pass
    # per-run files are known by listing via a short run call outputting names
    res = box_run(box_id, f"ls {remote_base}/runs {remote_base} 2>/dev/null")
    names = [ln.strip() for ln in (res.stdout or "").splitlines() if ln.strip() and "/" not in ln.strip()]
    for name in names:
        if name.endswith((".json", ".stdout", ".txt", ".log")) and "meta" not in name:
            dest = out / "runs" / name if ("-" in name and name[0].isdigit()) else out / name
            if not download_box_file(box_id, f"{remote_base}/runs/{name}" if dest.parent.name == "runs" else f"{remote_base}/{name}", dest):
                download_box_file(box_id, f"{remote_base}/{name}", dest)
        elif name.endswith(".meta.json"):
            download_box_file(box_id, f"{remote_base}/runs/{name}", out / "runs" / name)
    for f in sorted((out / "runs").glob("*.stdout")):
        meta = out / "runs" / (f.stem.replace(".stdout", "") + ".meta.json")
        # stem handling: files are <seq>-<label>.stdout -> meta <seq>-<label>.meta.json
        cand = out / "runs" / (f.name[: -len(".stdout")] + ".meta.json")
        if cand.exists():
            try:
                stem = f.name[: -len(".stdout")]
                m = _wrap_run_output(f, cand, out / "runs" / (stem + ".json"))
                (out / "runs" / (stem + ".json")).write_text(json.dumps(m))
            except (ValueError, OSError):
                pass
    download_box_file(box_id, f"{remote_base}/logs/build.log", out / "build.log")
    # instruction-mode raw outputs (finish_instruction_mode reads them here)
    for label in ("base", "branch"):
        for tool in ("callgrind", "cachegrind"):
            download_box_file(box_id, f"{remote_base}/{tool}.out.{label}", out / f"{tool}.out.{label}")
        (out / "logs").mkdir(parents=True, exist_ok=True)
        download_box_file(box_id, f"{remote_base}/logs/valgrind-{label}.log",
                          out / "logs" / f"valgrind-{label}.log")
        download_box_file(box_id, f"{remote_base}/valgrind-{label}.stdout",
                          out / f"valgrind-{label}.stdout")
    download_box_file(box_id, f"{remote_base}/logs/valgrind.log", out / "logs" / "valgrind.log")
    return ok


def mode_testbox(args):
    if not args.example_cmd:
        print("error: --example-cmd required for testbox mode", file=sys.stderr)
        return 2
    pkg, example, build_extra, bench_after = parse_example_cmd(args.example_cmd)
    bench_args = list(bench_after)
    if args.bench_args:
        bench_args += shlex.split(args.bench_args)
    if args.small and "--small" not in bench_args:
        bench_args.append("--small")
    if args.resources and "{resources}" not in " ".join(bench_args):
        bench_args.append("{resources}")
    run_id = args.run_id or time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    out = Path(args.out) if args.out else ROOT / "benchmarks" / "chunk-loading" / run_id
    if out.exists() and any(out.iterdir()):
        print(f"error: --out {out} already holds artifacts from an earlier run; "
              "choose a fresh directory so stale files cannot decide a verdict",
              file=sys.stderr)
        return 2
    out.mkdir(parents=True, exist_ok=True)
    warmed = False
    box_id = args.box
    try:
        if not box_id:
            box_id = warm_box(args.testbox_yml)
            warmed = True
        print(f"box: {box_id}  run_id: {run_id}  pkg={pkg} example={example} bench_args={bench_args}")
        (out / "box_id.txt").write_text(box_id + "\n")
        if args.resources:
            print("--resources: rsync prepared game files to the box (outside synced checkout)")
            resrc = box_run(box_id, f"mkdir -p ~/.local/horizon-client/{lab.VERSION} && echo RES_OK")
            # SSH rsync needs connection.json; if unavailable, report honestly.
            conn = Path.home() / ".blacksmith" / "testboxes" / box_id / "connection.json"
            if conn.exists():
                import json as _j
                c = _j.loads(conn.read_text())
                ssh = ["ssh", "-i", str(conn.parent / "id_ed25519"), "-p", str(c["ssh_port"]),
                       "-o", f"UserKnownHostsFile={conn.parent / 'known_hosts'}",
                       "-o", "StrictHostKeyChecking=accept-new", "-o", "BatchMode=yes"]
                host = f"runner@{c['ip']}"
                src = args.resources_path
                run_local(ssh + [host, f"mkdir -p ~/.local/horizon-client/{lab.VERSION}"])
                r = run_local(["rsync", "-aL", "-e", " ".join(ssh), f"{src}/",
                               f"{host}:.local/horizon-client/{lab.VERSION}/"])
                if r.returncode != 0:
                    print(f"warning: resources rsync failed rc={r.returncode}", file=sys.stderr)
            else:
                print(f"warning: no connection.json for {box_id}; cannot rsync resources (bench runs will fail honestly)", file=sys.stderr)
        mode = "callgrind" if args.callgrind else "cachegrind" if args.cachegrind else "wall"
        cfg = {"pkg": pkg, "example": example, "build_extra": build_extra,
               "bench_args": bench_args, "pairs": args.pairs, "mode": mode,
               "tool": mode, "run_id": run_id}
        script = remote_worker_script(cfg)
        (out / "remote_run.sh").write_text(script)
        b64 = base64.b64encode(script.encode()).decode()
        start_cmd = (
            f"rm -rf ~/chunkbench-results/{run_id} && mkdir -p ~/chunkbench-results/{run_id} && "
            f"printf %s {shlex.quote(b64)} | base64 -d > ~/chunkbench-results/{run_id}/run_all.sh && "
            f"nohup bash ~/chunkbench-results/{run_id}/run_all.sh > ~/chunkbench-results/{run_id}/run.log 2>&1 & echo STARTED_DETACHED")
        res = box_run(box_id, start_cmd)
        print(res.stdout)
        if "STARTED_DETACHED" not in (res.stdout or ""):
            print(f"error: detached start not confirmed rc={res.returncode}\n{res.stderr}", file=sys.stderr)
            return 2
        deadline = time.monotonic() + args.timeout_minutes * 60
        timed_out = False
        while time.monotonic() < deadline:
            remaining = deadline - time.monotonic()
            try:
                res = box_run(box_id, f"test -f ~/chunkbench-results/{run_id}/DONE && echo DONE_YES || echo NOT_YET; tail -5 ~/chunkbench-results/{run_id}/logs/build.log 2>/dev/null; tail -3 ~/chunkbench-results/{run_id}/run.log 2>/dev/null",
                              timeout=max(1, int(remaining)))
            except subprocess.TimeoutExpired:
                continue  # poll call alone ate the budget; loop re-checks deadline
            out_txt = res.stdout or ""
            if "DONE_YES" in out_txt and time.monotonic() <= deadline:
                break
            if res.returncode != 0 and "NOT_YET" not in out_txt and "DONE_YES" not in out_txt:
                print("box-gone / poll failed. Copied-so-far results (if any) are in "
                      f"{out}. Resume: warm a new box and re-run with --box <new-id> "
                      f"(builds/runs restart; copied JSONs stay valid for --compare-only), "
                      f"or compare what was copied: python3 tools/chunk_loading_bench.py --compare-only {out}")
                copy_back(box_id, run_id, out)
                return 2
            time.sleep(min(args.poll_seconds, max(0.0, deadline - time.monotonic())))
        else:
            timed_out = True
        if timed_out:
            if warmed and not args.keep_box:
                print(f"error: timed out after {args.timeout_minutes} min; the detached job "
                      f"stops with its box ({box_id}), which this invocation stops below. "
                      "Re-run with a larger --timeout-minutes or --keep-box to resume it "
                      f"from ~/chunkbench-results/{run_id}/ (see {out}/remote_run.sh).")
            else:
                print(f"error: timed out after {args.timeout_minutes} min; detached job continues on box {box_id} "
                      f"at ~/chunkbench-results/{run_id}/ (see {out}/remote_run.sh). Poll with: "
                      f"blacksmith testbox run --id {box_id} \"ls ~/chunkbench-results/{run_id}\"")
            return 2
        copy_back(box_id, run_id, out)
        print(f"copied results to {out}")
        if mode in ("callgrind", "cachegrind"):
            return finish_instruction_mode(args, out, mode)
        # wall mode verdict from copied sequence
        return finish_wall(args, out)
    except SystemExit:
        raise
    except Exception as e:  # noqa: BLE001 - top-level CLI guard
        print(f"error: {e}", file=sys.stderr)
        return 2
    finally:
        if warmed and box_id and not args.keep_box:
            if stop_box(box_id):
                print(f"box {box_id} stopped")
            else:
                print(f"warning: stopping box {box_id} failed; stop it manually", file=sys.stderr)


def _load_run_wrappers(out):
    runs = []
    for f in sorted(Path(out).glob("runs/*.json")):
        if f.name.endswith(".meta.json"):
            continue
        try:
            runs.append(json.loads(f.read_text()))
        except ValueError:
            continue
    runs.sort(key=lambda r: r.get("seq", 0))
    return runs


def _binary_hashes(out):
    """{base|branch: sha256} from bin-sha256.txt (sha256sum order branch, base)."""
    sha_file = Path(out) / "bin-sha256.txt"
    by_name = {}
    if sha_file.exists():
        for ln in sha_file.read_text().splitlines():
            parts = ln.split()
            if len(parts) >= 2:
                by_name[Path(parts[1]).name] = parts[0]
    return by_name


def _binary_hash_error(out):
    """None when both digests are present and different, else the error text.
    Both wall and instruction verdicts require this before any measurement."""
    by_name = _binary_hashes(out)
    if "base" not in by_name or "branch" not in by_name:
        return f"missing binary sha256 for base/branch (got {sorted(by_name)})"
    if by_name["base"] == by_name["branch"]:
        return f"identical binaries sha256={by_name['base']} on both sides"
    return None


def finish_wall(args, out):
    runs = _load_run_wrappers(out)
    if not runs:
        print(f"error: no run JSONs copied to {out}/runs (see build.log / poll output)")
        return 2
    hash_err = _binary_hash_error(out)
    if hash_err:
        print(f"error: {hash_err} (bin-sha256.txt)")
        return 2
    by_name = _binary_hashes(out)
    seq = [(r.get("label"), normalise(r)) for r in runs]
    for (lab, n), r in zip(seq, runs):
        n["binary_sha256"] = r.get("binary_sha256")
    # attach per-label sha from bin-sha256.txt (both present and different,
    # enforced just above)
    for lab, n in seq:
        if lab in by_name:
            n["binary_sha256"] = by_name[lab]
    base_norms = [n for lab, n in seq if lab == "base"]
    branch_norms = [n for lab, n in seq if lab == "branch"]
    if not base_norms or not branch_norms:
        print("error: missing base or branch runs")
        return 2
    bsha = base_norms[0].get("binary_sha256")
    nsha = branch_norms[0].get("binary_sha256")
    base_norm = {"phases": _aggregate(base_norms), "hashes": _all_hashes(base_norms),
                 "instructions": None, "binary_sha256": bsha}
    branch_norm = {"phases": _aggregate(branch_norms), "hashes": _all_hashes(branch_norms),
                   "instructions": None, "binary_sha256": nsha}
    rc, report = compare(base_norm, branch_norm, sequence=seq,
                         hash_conflicts=_hash_conflicts(base_norms) + _hash_conflicts(branch_norms))
    print_report(report)
    (Path(out) / "verdict.json").write_text(json.dumps(report, indent=2))
    # sequence.json lets --compare-only <out-dir> re-derive the same verdict;
    # evidence="wall" stops instruction counts inside a wall run proving it.
    for (lab, n), r in zip(seq, runs):
        if n.get("binary_sha256"):
            r["binary_sha256"] = n["binary_sha256"]
    (Path(out) / "sequence.json").write_text(json.dumps({"runs": runs, "evidence": "wall"}, indent=2))
    return rc


def finish_instruction_mode(args, out, tool):
    out = Path(out)
    report = {"tool": tool, "errors": []}
    # A valgrind run that exited nonzero may still print a (partial) total;
    # never score it.
    vg_log = out / "logs" / "valgrind.log"
    failed = [l for l in ("base", "branch")
              if vg_log.exists() and f"VG_{l.upper()}_FAIL" in vg_log.read_text(errors="replace")]
    if failed:
        print(f"error: valgrind exited nonzero for: {', '.join(failed)}")
        report["verdict"] = "ERROR"
        report["errors"].append(f"valgrind failed: {failed}")
        (out / "verdict.json").write_text(json.dumps(report, indent=2))
        return 2
    hash_err = _binary_hash_error(out)
    if hash_err:
        print(f"error: {hash_err} (bin-sha256.txt)")
        report["verdict"] = "ERROR"
        report["errors"].append(hash_err)
        (out / "verdict.json").write_text(json.dumps(report, indent=2))
        return 2
    report["binary_sha256"] = _binary_hashes(out)
    totals = {}
    for label in ("base", "branch"):
        raw_file = out / f"{tool}.out.{label}"
        log_file = out / f"valgrind-{label}.stdout"
        text = ""
        for cand in (raw_file, out / f"logs/valgrind-{label}.log", log_file):
            if cand.exists():
                text += cand.read_text(errors="replace") + "\n"
        if tool == "callgrind":
            val = parse_callgrind_summary(text)
        else:
            val = parse_cachegrind_totals(text)
        totals[label] = val
        report[label] = {"instructions": val,
                         "raw_present": raw_file.exists()}
    vg_path = (out / "valgrind_path.txt")
    if vg_path.exists() and "UNAVAILABLE" in vg_path.read_text():
        print("error: valgrind unavailable on box (see logs/valgrind.log in out dir)")
        report["verdict"] = "ERROR"; report["errors"].append("valgrind unavailable")
        (out / "verdict.json").write_text(json.dumps(report, indent=2))
        return 2
    if totals.get("base") is None or totals.get("branch") is None:
        print(f"error: could not parse instruction totals: {totals}")
        report["verdict"] = "ERROR"
        (out / "verdict.json").write_text(json.dumps(report, indent=2))
        return 2
    drop = totals["branch"] < totals["base"]
    report["instructions"] = {"base": totals["base"], "branch": totals["branch"], "drop": drop}
    report["delta_pct"] = 100.0 * (totals["branch"] - totals["base"]) / totals["base"]
    report["verdict"] = "PROVEN" if drop else "NO-WIN"
    print(f"{tool} instructions: base={totals['base']} branch={totals['branch']} "
          f"delta={report['delta_pct']:+.2f}% verdict={report['verdict']}")
    (out / "verdict.json").write_text(json.dumps(report, indent=2))
    return 0 if drop else 1


# --------------------------------------------------------------------------
# Self-test (synthetic JSONs only; scratch inside --out, never /tmp by default)
# --------------------------------------------------------------------------

def self_test(out_dir):
    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix="selftest-", dir=out))
    results = []

    def check(name, cond, detail=""):
        results.append((name, bool(cond), detail))
        print(f"{'PASS' if cond else 'FAIL'}  {name}  {detail}")

    def norm(phases, hashes=None, instructions=None, sha=None):
        return {"phases": {k: ({"median": float(v), "samples": [float(v)], "mad": 0.0}
                                if isinstance(v, (int, float)) else v) for k, v in phases.items()},
                "hashes": hashes or {}, "instructions": instructions, "binary_sha256": sha}

    # 1. instruction-drop PROVEN
    rc, rep = compare(norm({"read": 100}, {"sha256": "aa"}, 1000, "b1"),
                      norm({"read": 100}, {"sha256": "aa"}, 800, "b2"))
    check("instruction-drop PROVEN", rc == 0 and rep["verdict"] == "PROVEN", f"rc={rc}")

    # 2. interleaved pairs PROVEN (branch wins every adjacent pair beyond MAD)
    def run(lab, val, mad_v=1.0):
        return (lab, norm({"decode": {"median": val, "samples": [val], "mad": mad_v}},
                          {"sha256": "aa"}, None, "base-sha" if lab == "base" else "branch-sha"))
    seq = [run("base", 100), run("branch", 90), run("branch", 91), run("base", 101),
           run("base", 99), run("branch", 89), run("branch", 90), run("base", 100)]
    agg_b = {"phases": _aggregate([n for l, n in seq if l == "base"]), "hashes": {"sha256": "aa"},
             "instructions": None, "binary_sha256": "base-sha"}
    agg_n = {"phases": _aggregate([n for l, n in seq if l == "branch"]), "hashes": {"sha256": "aa"},
             "instructions": None, "binary_sha256": "branch-sha"}
    rc, rep = compare(agg_b, agg_n, sequence=seq)
    check("interleaved-pairs PROVEN", rc == 0 and rep["verdict"] == "PROVEN",
          f"rc={rc} pairs={rep['phases']['decode']['pair_wins']}/{rep['phases']['decode']['pair_total']}")

    # 3. one pair lost -> NO-WIN
    seq3 = [run("base", 100), run("branch", 90), run("branch", 91), run("base", 101),
            run("base", 99), run("branch", 105), run("branch", 90), run("base", 100)]
    rc, rep = compare(agg_b, agg_n, sequence=seq3)
    check("one-lost-pair NO-WIN", rc == 1 and rep["verdict"] == "NO-WIN", f"rc={rc}")

    # 4. hash mismatch -> ERROR 2 naming hash
    rc, rep = compare(norm({"x": 10}, {"sha256": "aa"}, None, "s1"),
                      norm({"x": 9}, {"sha256": "bb"}, None, "s2"))
    check("hash-mismatch ERROR", rc == 2 and "sha256" in str(rep["errors"]), f"rc={rc} {rep['errors']}")

    # 5. identical binary sha -> ERROR 2 (even with instruction drop)
    rc, rep = compare(norm({"x": 10}, {"sha256": "aa"}, 1000, "same"),
                      norm({"x": 9}, {"sha256": "aa"}, 500, "same"))
    check("identical-binary ERROR", rc == 2, f"rc={rc} {rep['errors']}")

    # 6. raw palette_bench shape
    pal = {"benchmark": "palette", "baselines": [
        {"palette_size": 16, "set": {"samples": [10, 11, 12], "median": 11, "mad": 1},
         "compact": {"samples": [5], "median": 5, "mad": 0},
         "to_nbt": {"samples": [7], "median": 7, "mad": 0}}]}
    pn = normalise(pal)
    check("palette shape", "palette.set.P=16" in pn["phases"] and pn["phases"]["palette.set.P=16"]["median"] == 11,
          f"phases={sorted(pn['phases'])}")

    # 7. raw region_write shape + hash extraction
    reg = {"chunks": 512, "ns_per_chunk": 1234, "finish_ns": 99, "sha256": "deadbeef"}
    rn = normalise(reg)
    check("region shape", rn["phases"].get("ns_per_chunk", {}).get("median") == 1234 and
          rn["hashes"].get("sha256") == "deadbeef", f"{rn}")

    # 8. valgrind parsers on synthetic text
    cg = "events: Ir\nsummary: 1,234,567\n"
    check("callgrind parser", parse_callgrind_summary(cg) == 1234567)
    cache = "== I   refs:      1,000\n== D   refs:        400\n== I1  misses:       10\n"
    check("cachegrind parser (I refs only)", parse_cachegrind_totals(cache) == 1000,
          f"got {parse_cachegrind_totals(cache)}")

    # 9. single aggregate no pairs -> NO-WIN (cannot prove wall win)
    rc, rep = compare(norm({"x": 100}, {"sha256": "aa"}, None, "s1"),
                      norm({"x": 50}, {"sha256": "aa"}, None, "s2"))
    check("single-aggregate INCONCLUSIVE", rc == 1, f"rc={rc} verdict={rep['verdict']}")

    # 10. compare-only on files via sequence JSON in scratch
    docs = {"runs": [{"label": lab, "seq": i,
                      "stdout_json": {"phases": {"decode": v}, "hashes": {"sha256": "aa"}},
                      "binary_sha256": "base-sha" if lab == "base" else "branch-sha"}
                     for i, (lab, v) in enumerate(
                         [("base", 100), ("branch", 90), ("branch", 91), ("base", 101),
                          ("base", 99), ("branch", 89), ("branch", 90), ("base", 100)])]}
    # normalise hash from canonical hashes dict inside stdout_json
    p = scratch / "sequence.json"
    p.write_text(json.dumps(docs))
    rc2, rep2 = compare_paths(p, p)
    check("compare-only sequence PROVEN", rc2 == 0, f"rc={rc2} verdict={rep2['verdict']}")

    # 11. invalid phase data -> schema error (ValueError), never a traceback
    bad = scratch / "bad.json"
    bad.write_text(json.dumps({"phases": [1]}))
    try:
        compare_paths(bad, bad)
        bad_ok = False
    except ValueError:
        bad_ok = True
    check("invalid phases ERROR", bad_ok)

    # 12. digest changes within one side (base A/A, branch B then A) -> exit 2
    def hrun(lab, val, digest):
        return (lab, norm({"decode": {"median": val, "samples": [val], "mad": 1.0}},
                          {"sha256": digest}, None,
                          "base-sha" if lab == "base" else "branch-sha"))
    seq_d = [hrun("base", 100, "aa"), hrun("branch", 90, "bb"),
             hrun("branch", 91, "aa"), hrun("base", 101, "aa")]
    agg_db = {"phases": _aggregate([n for l, n in seq_d if l == "base"]),
              "hashes": _all_hashes([n for l, n in seq_d if l == "base"]),
              "instructions": None, "binary_sha256": "base-sha"}
    agg_dn = {"phases": _aggregate([n for l, n in seq_d if l == "branch"]),
              "hashes": _all_hashes([n for l, n in seq_d if l == "branch"]),
              "instructions": None, "binary_sha256": "branch-sha"}
    rc, rep = compare(agg_db, agg_dn, sequence=seq_d,
                      hash_conflicts=_hash_conflicts([n for l, n in seq_d if l == "branch"]))
    check("within-side digest change ERROR", rc == 2 and "inconsistent digest" in str(rep["errors"]),
          f"rc={rc} {rep['errors']}")

    # 13. missing/failed run in pair 2 -> NO-WIN at 1/2, never PROVEN at 1/1
    missing = norm({}, {"sha256": "aa"}, None, "branch-sha")
    missing["rc"] = 124
    seq_m = [run("base", 100), run("branch", 90), run("base", 100), ("branch", missing)]
    rc, rep = compare(agg_b, agg_n, sequence=seq_m)
    check("lost-pair NO-WIN", rc == 1 and rep["phases"]["decode"]["pair_wins"] == 1
          and rep["phases"]["decode"]["pair_total"] == 2,
          f"rc={rc} pairs={rep['phases']['decode']['pair_wins']}/{rep['phases']['decode']['pair_total']}")
    failed_run = norm({"decode": {"median": 80, "samples": [80], "mad": 1.0}},
                      {"sha256": "aa"}, None, "branch-sha")
    failed_run["rc"] = 124
    seq_f = [run("base", 100), run("branch", 90), run("base", 100), ("branch", failed_run)]
    rc, rep = compare(agg_b, agg_n, sequence=seq_f)
    check("rc!=0 run cannot win", rc == 1, f"rc={rc}")

    # 14. separate base/branch inputs are aggregates, never an interleaving
    def seq_doc(pairs):
        return {"runs": [{"label": lab, "seq": i, "stdout_json": {"phases": {"decode": v},
                "hashes": {"sha256": "aa"}},
                "binary_sha256": "base-sha" if lab == "base" else "branch-sha"}
                for i, (lab, v) in enumerate(pairs)]}
    bp, np_ = scratch / "only_base.json", scratch / "only_branch.json"
    bp.write_text(json.dumps(seq_doc([("base", 100), ("base", 101), ("base", 99)])))
    np_.write_text(json.dumps(seq_doc([("branch", 90)])))
    rc, rep = compare_paths(bp, np_)
    check("separate dirs not interleaved", rc == 1, f"rc={rc} verdict={rep['verdict']}")

    # 15. remote script expands placeholders per-token into a quoted array
    cfg_wall = {"pkg": "horizon-world", "example": "palette_bench", "build_extra": [],
                "bench_args": ["--json", "{resources}", "with space"], "pairs": 2,
                "mode": "wall", "tool": "wall", "run_id": "selftest1"}
    sw = remote_worker_script(cfg_wall)
    cfg_vg = dict(cfg_wall, mode="callgrind", tool="callgrind")
    sv = remote_worker_script(cfg_vg)
    check("quoted bench arrays", '"${bargs[@]}"' in sw and '"${vargs[@]}"' in sv
          and "$R/bin/$label $bargs" not in sw and f"horizon-client/{lab.VERSION}" in sw)

    # 16. valgrind nonzero exit -> ERROR even when a total was printed
    vg = scratch / "vgfail"
    (vg / "logs").mkdir(parents=True)
    (vg / "logs" / "valgrind.log").write_text("VG_BRANCH_FAIL\n")
    (vg / "bin-sha256.txt").write_text("bbbb  /x/bin/branch\naaaa  /x/bin/base\n")
    (vg / "callgrind.out.base").write_text("summary: 1000\n")
    (vg / "callgrind.out.branch").write_text("summary: 10\n")
    check("valgrind FAIL ERROR", finish_instruction_mode(None, vg, "callgrind") == 2)

    # 17. {out} bench JSON survives wrapping (not overwritten by stdout text)
    meta_p, stdout_p, bench_p = scratch / "m.meta.json", scratch / "m.stdout", scratch / "m.json"
    meta_p.write_text(json.dumps({"label": "base", "seq": 0, "rc": 0}))
    stdout_p.write_text("human readable\n")
    bench_p.write_text(json.dumps({"cpu_ms": 1.5, "checksum": "x"}))
    wrapped = _wrap_run_output(stdout_p, meta_p, bench_p)
    check("{out} JSON preserved", wrapped["stdout_json"] == {"cpu_ms": 1.5, "checksum": "x"},
          f"{wrapped.get('stdout_json')}")

    # 18. stale --out is refused before any box work
    stale = scratch / "stale"
    stale.mkdir()
    (stale / "old.txt").write_text("previous run\n")
    import argparse as _ap
    stale_args = _ap.Namespace(example_cmd="cargo run -p horizon-world --example palette_bench -- --json",
                               bench_args="", small=False, resources=False, run_id="zz1",
                               out=str(stale), box=None, testbox_yml="testbox.yml",
                               callgrind=False, cachegrind=False, pairs=2, keep_box=False,
                               poll_seconds=1, timeout_minutes=1, resources_path=".")
    check("stale --out refused", mode_testbox(stale_args) == 2)

    # 19. stop_box reports only confirmed stops
    _orig_run_local = run_local
    try:
        globals()["run_local"] = lambda cmd, timeout=None, **kw: type("R", (), {"returncode": 1})()
        stop_failed = stop_box("tbx_x") is False
        globals()["run_local"] = lambda cmd, timeout=None, **kw: type("R", (), {"returncode": 0})()
        stop_ok = stop_box("tbx_x") is True
    finally:
        globals()["run_local"] = _orig_run_local
    check("stop_box confirmed only", stop_failed and stop_ok)

    # 20. both binary hashes required in instruction and wall modes
    nohash = scratch / "nohash"
    nohash.mkdir()
    (nohash / "callgrind.out.base").write_text("summary: 1000\n")
    (nohash / "callgrind.out.branch").write_text("summary: 10\n")
    check("instruction mode requires hashes", finish_instruction_mode(None, nohash, "callgrind") == 2)
    walldir = scratch / "wallnohash"
    (walldir / "runs").mkdir(parents=True)
    for i, lab2 in enumerate(("base", "branch")):
        (walldir / "runs" / f"{i}-{lab2}.json").write_text(json.dumps(
            {"label": lab2, "seq": i, "rc": 0,
             "stdout_json": {"phases": {"decode": 100 if lab2 == "base" else 90},
                             "hashes": {"sha256": "aa"}}}))
    check("wall mode requires hashes", finish_wall(None, walldir) == 2)

    # 21. wall-recorded sequence replays as wall evidence, not instructions
    walldoc = {"evidence": "wall", "runs": [
        {"label": lab, "seq": i,
         "instructions": 1000 if lab == "base" else 800,
         "stdout_json": {"phases": {"decode": v}, "hashes": {"sha256": "aa"}},
         "binary_sha256": "base-sha" if lab == "base" else "branch-sha"}
        for i, (lab, v) in enumerate([("base", 100), ("branch", 110), ("branch", 111), ("base", 101)])]}
    wp = scratch / "wallseq.json"
    wp.write_text(json.dumps(walldoc))
    rcw, repw = compare_paths(wp, wp)
    plain = dict(walldoc)
    plain.pop("evidence")
    pp = scratch / "plainseq.json"
    pp.write_text(json.dumps(plain))
    rcp, repp = compare_paths(pp, pp)
    check("wall evidence replay", rcw == 1 and rcp == 0,
          f"wall rc={rcw} plain rc={rcp}")

    failed = [r for r in results if not r[1]]
    print(f"self-test: {len(results) - len(failed)}/{len(results)} passed (scratch {scratch})")
    return 2 if failed else 0


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--example-cmd", help='e.g. "cargo run --release -p horizon-world --example palette_bench -- --json --repeats 7"')
    ap.add_argument("--bench-args", default="", help="extra args appended to bench binary (after -- in --example-cmd)")
    ap.add_argument("--pairs", type=int, default=4, help="interleaved pairs (ABBA BABA...) for wall mode")
    ap.add_argument("--small", action="store_true", help="pass --small to the bench (required for valgrind modes)")
    ap.add_argument("--callgrind", action="store_true")
    ap.add_argument("--cachegrind", action="store_true")
    ap.add_argument("--resources", action="store_true", help="rsync prepared .local/horizon-client to box (slow, opt-in)")
    ap.add_argument("--resources-path", default=str(Path.home() / "Documents/horizon/.local/horizon-client" / lab.VERSION))
    ap.add_argument("--keep-box", action="store_true")
    ap.add_argument("--box", default=None, help="reuse an existing tbx id (skip warmup; not stopped)")
    ap.add_argument("--testbox-yml", default=None)
    ap.add_argument("--out", default=None, help="output dir (default benchmarks/chunk-loading/<timestamp>)")
    ap.add_argument("--run-id", default=None, help="remote results id (default UTC timestamp)")
    ap.add_argument("--poll-seconds", type=int, default=20)
    ap.add_argument("--timeout-minutes", type=int, default=55)
    ap.add_argument("--compare-only", nargs="+", metavar="PATH",
                    help="local compare: base.json branch.json, or one out-dir/sequence.json")
    ap.add_argument("--self-test", action="store_true", help="synthetic local self-test (no cargo, no box)")
    args = ap.parse_args(argv)
    if args.callgrind and args.cachegrind:
        ap.error("--callgrind and --cachegrind are exclusive")
    if args.testbox_yml is None:
        cand = ROOT / "testbox.yml"
        args.testbox_yml = str(cand) if cand.exists() else str(ROOT / ".github/workflows/testbox.yml")
    if args.self_test:
        out = args.out or str(ROOT / "benchmarks" / "chunk-loading" / "selftest")
        return self_test(out)
    if args.compare_only:
        try:
            if len(args.compare_only) == 1:
                rc, report = compare_paths(args.compare_only[0], args.compare_only[0])
            elif len(args.compare_only) == 2:
                rc, report = compare_paths(args.compare_only[0], args.compare_only[1])
            else:
                print("error: --compare-only takes one sequence/dir or two files", file=sys.stderr)
                return 2
        except (OSError, ValueError, KeyError, AttributeError, TypeError) as e:
            print(f"error: compare-only failed: {e}", file=sys.stderr)
            return 2
        print_report(report)
        if args.out:
            outp = Path(args.out)
            outp.mkdir(parents=True, exist_ok=True)
            (outp / "verdict.json").write_text(json.dumps(report, indent=2))
            print(f"verdict written to {outp}/verdict.json")
        return rc
    if not args.example_cmd:
        ap.error("--example-cmd is required (or use --compare-only / --self-test)")
    return mode_testbox(args)


if __name__ == "__main__":
    raise SystemExit(main())
