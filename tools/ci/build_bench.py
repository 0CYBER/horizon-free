#!/usr/bin/env python3
"""Build-time bench helper: base vs branch cargo timings on a Blacksmith testbox.

Phase-1 agents reuse this instead of hand-rolling testbox scaffolding. All
compile work happens on the box; this file is only the local control plane
(stdlib only). It never runs cargo locally.

    python3 tools/ci/build_bench.py --crate horizon-core --step check --pairs 4
    python3 tools/ci/build_bench.py --crate horizon-core --pairs 2 --keep-box
    python3 tools/ci/build_bench.py --crate horizon-core --valgrind-small --json

How a run works:

- Warm (or reuse via ``--box-id``) one testbox: ``blacksmith testbox warmup
  testbox.yml --ref testbox/agents --idle-timeout 15``.
- The first ``blacksmith testbox run`` syncs this worktree to the box's
  checkout (``/home/runner/_work/horizon/horizon``; that command starts
  there). The setup command captures that synced path explicitly
  (``BB_SYNC=$PWD`` *before* any ``cd $HOME``, with the ``_work`` checkout
  as fallback, or a literal ``--sync-dir``) and passes it to the runner as
  an argv -- the runner is launched from ``$HOME``, so deriving the sync
  dir from its own cwd would yield ``/home/runner`` and every clone would
  fail. The runner refuses a sync dir with no ``Cargo.toml``. A detached
  runner (``nohup`` python on the box, written by this script) then clones
  two independent checkouts under ``~/wt-base`` and
  ``~/wt-branch`` -- base at the merge-base of ``--branch`` (default
  ``HEAD``) and ``--base`` (default ``origin/main``), branch at the branch
  SHA. Exception: when ``--branch`` resolves to the checked-out ``HEAD``
  and that commit was never pushed, it exists neither in the box's partial
  clone nor on GitHub, so no fetch on the box can obtain it; the branch
  side then uses the synced
  copy as-is (its files are exactly that commit's content, plus any dirty
  edits the overlay re-applies) and the report flags ``branch_source``.
  Checkouts live outside the synced tree so the per-poll syncs cannot
  disturb a build. Each side gets its own ``CARGO_TARGET_DIR``
  (``~/bb-target-base`` / ``~/bb-target-branch``).
- Unless ``--cold``, each side is warmed once (untimed) so dependencies are
  built, then every timed run first does ``cargo clean -p <crate>`` (untimed)
  and times the cargo step itself. ``--cold`` instead wipes *both* sides'
  target dirs at the start of every pair, so every timed run in every pair
  is a true cold build (dependencies included) -- pair 0 is not special,
  and later pairs never reuse a warm target dir by accident.
- Pairs are interleaved in alternating order (pair 0: base, branch; pair 1:
  branch, base; ...) so box drift hits both sides. The runner appends one
  JSON line per run to ``~/bb/<run-id>/results.jsonl``; this script polls it
  with short ``blacksmith testbox run`` calls (each poll is also a keepalive)
  and copies partial results back as they arrive.
- Unless ``--keep-box``, the box is stopped at the end. If the box dies, this
  script exits non-zero and prints the box id and the remote results path;
  whatever JSONL was already copied stays in ``--out``.

Verdict (the swarm evidence bar): ``win`` only when there are at least 4
pairs and branch < base in *every* adjacent interleaved pair. Fewer pairs
all-faster is ``exploratory-win`` (not PR-grade). Runner/box failures
(clone, launch, poll timeout, box death) are labelled ``runner-error`` --
distinct from ``invalid``, which means the runs themselves were bad (a
failed cargo step, or same-side binary sha256 repeats that disagree).
``--valgrind-small``
instead compares total Ir of one small ``cargo check`` per side
(``instruction-win`` iff branch Ir < base Ir); a missing valgrind on the box
is reported as ``valgrind-missing`` (exit 3), never papered over.

Identical-output hook: for ``--step build --bin NAME`` the produced binary's
sha256 is recorded per run; repeats of the same side must agree or the
verdict is ``invalid`` (exit 4). With timings enabled (default) the sorted
cargo-timings unit list (name/target/mode, no durations) is hashed the same
way and mismatches are reported in ``timings_units_sha256``.

Dirty worktrees: the branch side is built from the committed branch SHA. If
the local worktree is dirty, the synced tree is overlaid onto ``~/wt-branch``
and the report flags ``branch_dirty``/``branch_source`` -- treat such a run
as indicative only, and commit before trusting it. Likewise, an unpushed
``HEAD`` branch side is built from the synced copy (the overlay above then
re-applies any dirty edits); its content is the local commit's tree, which
is exactly what a pushed-``HEAD`` run would build, but ``branch_source``
says so. A ``--branch`` ref other than ``HEAD`` never takes this path: its
SHA must be obtainable on the box or the run is a runner-error.

Exit codes: 0 completed (any of win/no-win/exploratory/instruction-*),
1 local/setup error, 2 runner-error (box lost, poll timeout, runner
exception), 3 valgrind missing, 4 invalid (sha mismatch or a failed
cargo run).

Output: ``<out>/build-bench.json`` (schema_version 1) plus the raw
``results.jsonl``. Default ``--out`` is ``target/build-bench/<run-id>`` in
the repo (gitignored), never /tmp.
"""
import argparse
import datetime
import hashlib
import json
from pathlib import Path
import re
import shlex
import statistics
import subprocess
import sys
import time

SCHEMA_VERSION = 1
MIN_PAIRS_FOR_WIN = 4
REMOTE_DIR = "bb"
BoxId = re.compile(r"tbx_[a-z0-9]+")

# --------------------------------------------------------------------------
# Pure helpers (unit-tested in test_build_bench.py; no box, no cargo).
# --------------------------------------------------------------------------


def pair_order(pair: int) -> list:
    """Alternating order: even pairs run base first, odd pairs branch first."""
    return ["base", "branch"] if pair % 2 == 0 else ["branch", "base"]


def cargo_argv(step: str, crate: str, binary: str = None, timings: bool = True) -> list:
    tail = ["--timings"] if timings else []  # this cargo rejects --timings=html
    if step == "check":
        return ["cargo", "check", "-p", crate] + tail
    if step == "build":
        return ["cargo", "build", "-p", crate] + (["--bin", binary] if binary else []) + tail
    if step == "test-no-run":
        return ["cargo", "test", "-p", crate, "--no-run"] + tail
    if step == "clippy":
        return ["cargo", "clippy", "-p", crate] + tail
    raise ValueError(f"unknown step {step!r}")


def parse_jsonl(text: str) -> list:
    """Parse JSONL lines, ignoring chatter and a torn final line."""
    records = []
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            records.append(json.loads(line))
        except json.JSONDecodeError:
            continue  # partial last line while the box is mid-write
    return records


def parse_callgrind_ir(text: str):
    """Total Ir from callgrind or cachegrind output.

    Standard callgrind stores event names and costs separately: an
    ``events: Ir Dr ...`` line, then a ``summary: <cost> ...`` line with one
    cost per event, in order. The legacy ``summary: Ir N`` shape and
    cachegrind's ``I refs:`` lines are kept as fallbacks.
    """
    events = re.search(r"^events:\s*(.+)$", text, re.M)
    summary = re.search(r"^summary:\s*(.+)$", text, re.M)
    if events and summary:
        names = events.group(1).split()
        values = summary.group(1).split()
        if "Ir" in names and names.index("Ir") < len(values):
            try:
                return int(values[names.index("Ir")].replace(",", ""))
            except ValueError:
                pass
    match = re.search(r"summary:\s*Ir\s+([0-9,]+)", text)
    if match is None:  # cachegrind --cache-sim=no prints "I   refs:" lines
        match = re.search(r"(?:total\s+Ir\s+refs|I\s+refs):\s*([0-9,]+)", text)
    return int(match.group(1).replace(",", "")) if match else None


def instruction_verdict(base_ir, branch_ir) -> str:
    if base_ir is None or branch_ir is None:
        return "valgrind-missing"
    return "instruction-win" if branch_ir < base_ir else "instruction-no-win"


def find_sha_mismatches(runs: list) -> list:
    """Sides whose repeated binary sha256 disagree (build-step oracle)."""
    seen = {}
    for run in runs:
        sha = run.get("binary_sha256")
        if sha:
            seen.setdefault(run.get("side"), set()).add(sha)
    return [{"side": side, "sha256": sorted(shas)}
            for side, shas in sorted(seen.items()) if len(shas) > 1]


def _seconds(runs: list, side: str) -> list:
    return [r["seconds"] for r in runs if r.get("side") == side and r.get("seconds") is not None]


def build_report(meta: dict, records: list) -> dict:
    """Summarise runner records into the final report + verdict (pure)."""
    timed = [r for r in records if r.get("type") == "run" and r.get("phase") == "cargo"]
    pairs = []
    for pair in sorted({r.get("pair") for r in timed}):
        sides = {}
        for side in ("base", "branch"):
            match = [r for r in timed if r.get("pair") == pair and r.get("side") == side]
            sides[side] = match[0] if match else None
        pairs.append({
            "pair": pair,
            "order": pair_order(pair),
            "base_seconds": sides["base"]["seconds"] if sides["base"] else None,
            "branch_seconds": sides["branch"]["seconds"] if sides["branch"] else None,
            "branch_faster": bool(sides["base"] and sides["branch"]
                                  and sides["branch"]["seconds"] < sides["base"]["seconds"]),
        })
    by_side = {}
    for side in ("base", "branch"):
        values = _seconds(timed, side)
        by_side[side] = {
            "seconds": values,
            "median": statistics.median(values) if values else None,
            "spread": (max(values) - min(values)) if len(values) > 1 else 0.0,
        }
    base_med, branch_med = by_side["base"]["median"], by_side["branch"]["median"]
    improvement = (base_med - branch_med) if base_med is not None and branch_med is not None else None
    within_spread = max(by_side["base"]["spread"], by_side["branch"]["spread"])
    faster = sum(1 for p in pairs if p["branch_faster"])
    complete = [p for p in pairs if p["base_seconds"] is not None and p["branch_seconds"] is not None]

    valgrind = {}
    for rec in records:
        if rec.get("type") == "valgrind" and rec.get("side") and rec.get("ir_total") is not None:
            valgrind[rec["side"]] = rec["ir_total"]
    mismatches = find_sha_mismatches(timed)
    # Every cargo execution counts, not just timed ones: a failed warmup or a
    # failed profiled (valgrind) run invalidates the verdict even when the
    # timed pairs that remain look faster.
    executed = [r for r in records if r.get("type") in ("run", "valgrind")]
    failed = [r for r in executed if r.get("exit_code") not in (0, None)]
    errors = [r for r in records if r.get("type") in ("error", "valgrind") and r.get("error")]
    runner_errors = [r for r in records if r.get("type") == "error"]
    requested = meta.get("pairs_requested")
    incomplete = (requested is not None and not meta.get("valgrind_small")
                  and len(complete) < requested)
    sync_dir_resolved = next(
        (r.get("sync_dir") for r in records
         if r.get("type") == "stage" and r.get("stage") == "setup"), None)

    if runner_errors:
        verdict = "runner-error"
    elif mismatches or failed:
        verdict = "invalid"
    elif incomplete:
        # A truncated snapshot (e.g. the final download failed after the
        # poll saw BB_DONE) must never drop a slow pair and report a win.
        verdict = "runner-error"
    elif meta.get("valgrind_small"):
        verdict = instruction_verdict(valgrind.get("base"), valgrind.get("branch"))
    elif not complete or base_med is None or branch_med is None:
        verdict = "insufficient"
    elif faster == len(complete):
        verdict = "win" if len(complete) >= MIN_PAIRS_FOR_WIN else "exploratory-win"
    else:
        verdict = "no-win"

    def shas(side, key):
        return sorted({r[key] for r in timed if r.get("side") == side and r.get(key)})

    report = dict(meta)
    report.update({
        "schema_version": SCHEMA_VERSION,
        "verdict": verdict,
        "pairs": pairs,
        "pairs_total": len(complete),
        "pairs_branch_faster": faster,
        "all_pairs_branch_faster": bool(complete) and faster == len(complete),
        "medians": {
            "base_seconds": base_med,
            "branch_seconds": branch_med,
            "base_spread": by_side["base"]["spread"],
            "branch_spread": by_side["branch"]["spread"],
            "within_spread_max": within_spread,
            "improvement_seconds": improvement,
            "improvement_pct": (100.0 * improvement / base_med
                                if improvement is not None and base_med else None),
            "beyond_within_spread": bool(improvement is not None and improvement > within_spread),
        },
        "binary_sha256": {"base": shas("base", "binary_sha256"), "branch": shas("branch", "binary_sha256")},
        "timings_units_sha256": {"base": shas("base", "timings_units_sha256"),
                                 "branch": shas("branch", "timings_units_sha256")},
        "sha_mismatches": mismatches,
        "failed_runs": [{"pair": r.get("pair"), "phase": r.get("phase") or r.get("type"),
                         "side": r.get("side"), "exit_code": r.get("exit_code")}
                        for r in failed],
        "errors": errors,
        "runner_errors": [r.get("error") for r in runner_errors] + (
            [f"only {len(complete)} of {requested} requested pairs have both sides"]
            if incomplete and not runner_errors else []),
        "sync_dir_resolved": sync_dir_resolved,
        "valgrind_ir": {"base": valgrind.get("base"), "branch": valgrind.get("branch")},
    })
    return report


def exit_code_for(report: dict) -> int:
    return {"runner-error": 2, "valgrind-missing": 3, "invalid": 4}.get(report["verdict"], 0)


# --------------------------------------------------------------------------
# Remote runner: written to the box by the setup call, runs detached.
# --------------------------------------------------------------------------

RUNNER_SRC = r'''
import hashlib, json, os, re, shutil, subprocess, sys, time
from pathlib import Path

cfg = json.loads(Path(sys.argv[1]).read_text())
BOX = Path.home() / "bb" / cfg["run_id"]
BOX.mkdir(parents=True, exist_ok=True)
JSONL = BOX / "results.jsonl"
# setup_command waits for this: it runs, with its output open.
print("runner started", flush=True)
(BOX / "started").touch()
HOME = Path.home()
SYNC = Path(sys.argv[2]) if len(sys.argv) > 2 else Path.cwd()

def emit(rec):
    with JSONL.open("a") as fh:
        fh.write(json.dumps(rec) + "\n"); fh.flush(); os.fsync(fh.fileno())

def logged(argv, cwd, env, logname):
    log = BOX / logname
    t0 = time.monotonic()
    with log.open("w") as lf:
        proc = subprocess.run(argv, cwd=str(cwd), env=env, stdout=lf,
                              stderr=subprocess.STDOUT, text=True)
    return time.monotonic() - t0, proc.returncode, log

def tail(log, limit=1200):
    try:
        return log.read_text(errors="replace")[-limit:]
    except OSError:
        return ""

def units_sha(target):
    reports = sorted(Path(target).glob("cargo-timings/*.html"),
                     key=lambda p: p.stat().st_mtime if p.exists() else 0)
    if not reports:
        return None
    m = re.search(r"const UNIT_DATA = (\[.*?\]);", reports[-1].read_text(errors="replace"), re.S)
    if not m:
        return None
    units = sorted([u.get("name"), u.get("target"), u.get("mode")] for u in json.loads(m.group(1)))
    return hashlib.sha256(json.dumps(units).encode()).hexdigest()

def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()

def clone_at(dest, sha, synced_fallback=False):
    if dest.exists():
        shutil.rmtree(dest)
    # The synced checkout is a blob:none partial clone: a local
    # `git clone` from it dies in upload-pack trying to serve blobs it
    # does not have locally ("could not fetch ... from promisor remote").
    # Copy the tree+gitdir instead (rsync, no git transport); the copied
    # promisor config then lazy-fetches missing blobs from origin on
    # checkout. Fall back to a plain clone only if rsync is unavailable.
    method = None
    if shutil.which("rsync"):
        secs, code, log = logged(["rsync", "-a", "--exclude=target", "--exclude=.local",
                                  str(SYNC) + "/", str(dest) + "/"],
                                 HOME, dict(os.environ), f"clone-{dest.name}.log")
        if code == 0 and (dest / ".git").exists():
            method = "rsync from synced checkout"
        else:
            shutil.rmtree(dest, ignore_errors=True)
    if method is None:
        secs, code, log = logged(["git", "clone", "-q", "--no-checkout", str(SYNC), str(dest)],
                                 HOME, dict(os.environ), f"clone-{dest.name}.log")
        if code != 0:
            raise RuntimeError(f"clone for {dest.name} failed: " + tail(log, 400))
        method = "git clone from synced checkout"
    url = subprocess.run(["git", "-C", str(SYNC), "remote", "get-url", "origin"],
                         capture_output=True, text=True).stdout.strip()
    remotes = ["origin"]
    if url:
        subprocess.run(["git", "-C", str(dest), "remote", "add", "github", url],
                       capture_output=True)
        remotes.insert(0, "github")
    have = lambda: subprocess.run(["git", "-C", str(dest), "rev-parse", "-q", "--verify",
                                   sha + "^{commit}"], capture_output=True).returncode == 0
    fetched = None
    for remote in remotes:
        if have():
            break
        for argv in (["fetch", "-q", remote, sha], ["fetch", "-q", "--unshallow", remote],
                     ["fetch", "-q", remote, "main"]):
            subprocess.run(["git", "-C", str(dest)] + argv, capture_output=True)
            if have():
                fetched = remote + ": " + " ".join(argv); break
        if fetched:
            break
    if fetched:
        method = fetched
    if not have():
        if (synced_fallback and method == "rsync from synced checkout"
                and (dest / "Cargo.toml").is_file()):
            # Unpushed HEAD: the commit object is on neither the box clone
            # nor GitHub, but the rsynced files ARE that commit's tree
            # (blacksmith syncs the worktree files). Build them as-is:
            # checkout would fail and `clean -fdx` would delete this
            # commit's new files (untracked relative to the copied .git).
            # The dirty overlay in main() re-applies on top if dirty.
            return method + "; synced tree (branch sha unavailable on box)"
        raise RuntimeError(f"{dest.name}: cannot obtain {sha} ({tail(log, 400)})")
    # Force: the rsync copy above carries any dirty synced files into both
    # destinations, and a plain checkout preserves edits whose committed
    # contents match sha -- the base build would then include branch edits.
    # Clean likewise drops copied untracked files (the branch-only dirty
    # overlay in main() is applied afterwards, to the branch side only).
    secs, code, log = logged(["git", "-C", str(dest), "checkout", "-q", "-f", sha],
                             HOME, dict(os.environ), f"checkout-{dest.name}.log")
    if code != 0:
        raise RuntimeError(f"checkout {sha} in {dest.name} failed: " + tail(log, 400))
    secs, code, log = logged(["git", "-C", str(dest), "clean", "-fdx"],
                             HOME, dict(os.environ), f"clean-{dest.name}.log")
    if code != 0:
        raise RuntimeError(f"clean {dest.name} failed: " + tail(log, 400))
    return method

def parse_ir(text):
    events = re.search(r"^events:\s*(.+)$", text, re.M)
    summary = re.search(r"^summary:\s*(.+)$", text, re.M)
    if events and summary:
        names = events.group(1).split(); values = summary.group(1).split()
        if "Ir" in names and names.index("Ir") < len(values):
            try:
                return int(values[names.index("Ir")].replace(",", ""))
            except ValueError:
                pass
    m = re.search(r"summary:\s*Ir\s+([0-9,]+)", text) or re.search(r"(?:total\s+Ir\s+refs|I\s+refs):\s*([0-9,]+)", text)
    return int(m.group(1).replace(",", "")) if m else None

def main():
    free = shutil.disk_usage(HOME).free
    emit({"type": "stage", "stage": "setup", "sync_dir": str(SYNC), "disk_free_gb": round(free / 1e9, 1)})
    if SYNC == HOME or not (SYNC / "Cargo.toml").is_file():
        raise RuntimeError(f"sync dir {SYNC} is not the synced checkout (no Cargo.toml there); "
                           "refusing to clone from $HOME -- launch from the worktree root or pass --sync-dir")
    if free < 15e9:
        raise RuntimeError(f"box disk has only {free / 1e9:.1f}GB free (<15GB)")
    wt = {"base": HOME / "wt-base", "branch": HOME / "wt-branch"}
    base_method = clone_at(wt["base"], cfg["base_sha"])
    branch_method = clone_at(wt["branch"], cfg["branch_sha"],
                             synced_fallback=bool(cfg.get("branch_from_synced")))
    emit({"type": "stage", "stage": "cloned", "base_method": base_method,
          "branch_method": branch_method})
    if cfg.get("overlay_dirty"):
        if not shutil.which("rsync"):
            raise RuntimeError("dirty worktree overlay requires rsync, which is not on this box")
        secs, code, log = logged(["rsync", "-a", "--delete", "--exclude=.git", "--exclude=target",
                "--exclude=.local", str(SYNC) + "/", str(wt["branch"]) + "/"],
               HOME, dict(os.environ), "overlay.log")
        if code != 0:
            raise RuntimeError("dirty overlay onto wt-branch failed: " + tail(log, 400))
        emit({"type": "stage", "stage": "dirty-overlay"})
    targets = {"base": HOME / "bb-target-base", "branch": HOME / "bb-target-branch"}

    def env_for(side):
        env = dict(os.environ)
        env["CARGO_TARGET_DIR"] = str(targets[side])
        env["CARGO_TERM_COLOR"] = "never"
        return env

    def clean(side, tag):
        if cfg.get("cold") and tag == "cargo":
            return  # the pair loop wipes both target dirs before each pair
        secs, code, log = logged(cfg["clean_argv"], wt[side], env_for(side), f"clean-{side}-{tag}.log")
        if code != 0:  # the run after it would find its artifacts in place and measure nothing
            raise RuntimeError(f"cargo clean of {side} before {tag} failed: " + tail(log, 400))

    def timed_run(side, phase, pair):
        clean(side, phase)
        tag = f"{phase}-{side}-p{pair if pair is not None else 'x'}"
        secs, code, log = logged(cfg["cargo_argv"], wt[side], env_for(side), tag + ".log")
        binary_sha = None
        if cfg.get("bin"):
            candidate = targets[side] / "debug" / cfg["bin"]
            if candidate.is_file():
                binary_sha = sha256(candidate)
        emit({"type": "run", "phase": phase, "pair": pair, "side": side,
              "seconds": round(secs, 3), "exit_code": code, "log": tag + ".log",
              "binary_sha256": binary_sha,
              "timings_units_sha256": units_sha(targets[side]) if cfg.get("timings") else None,
              "log_tail": tail(log)})
        return code

    if cfg.get("valgrind_small"):
        for side in ("base", "branch"):
            timed_run(side, "warmup", None)
        if not shutil.which("valgrind"):
            emit({"type": "valgrind", "side": None, "error": "valgrind-missing",
                  "error_detail": "valgrind not found on this box; install it or do not use --valgrind-small"})
            return
        for side in ("base", "branch"):
            clean(side, "valgrind")
            prefix = BOX / f"callgrind-{side}"
            # --trace-children=yes: cargo execs rustc, and valgrind does not
            # instrument exec'd children by default, so without it the Ir
            # totals would measure only the cargo driver, not compilation.
            argv = ["valgrind", "--tool=callgrind", "--trace-children=yes", f"--callgrind-out-file={prefix}.%p"] + cfg["valgrind_cargo_argv"]
            secs, code, log = logged(argv, wt[side], env_for(side), f"valgrind-{side}.log")
            total, files = 0, 0
            for out in sorted(BOX.glob(f"callgrind-{side}.*")):
                ir = parse_ir(out.read_text(errors="replace"))
                if ir is not None:
                    total += ir; files += 1
            emit({"type": "valgrind", "side": side, "ir_total": total if files else None,
                  "files": files, "seconds": round(secs, 3), "exit_code": code,
                  "log_tail": tail(log)})
        return
    if not cfg.get("cold"):
        for side in ("base", "branch"):
            timed_run(side, "warmup", None)
    for pair in range(cfg["pairs"]):
        if cfg.get("cold"):
            # Every pair, both arms: wipe both target dirs so each timed
            # run rebuilds dependencies cold, not just pair 0.
            for target in targets.values():
                shutil.rmtree(target, ignore_errors=True)
                if target.exists():
                    raise RuntimeError(f"{target} could not be wiped before pair {pair}")
        order = ["base", "branch"] if pair % 2 == 0 else ["branch", "base"]
        for side in order:
            timed_run(side, "cargo", pair)

try:
    main()
except Exception as exc:  # emit + done marker so the poller stops with the error
    emit({"type": "error", "error_kind": "runner-error", "error": f"{type(exc).__name__}: {exc}"})
finally:
    (BOX / "done").write_text("done\n")
'''


# How long the box's shell waits for the runner to say that it started, in seconds.
LAUNCH_WAIT = 20


def setup_command(run_id: str, config: dict, sync_dir: str = None) -> str:
    """One short blacksmith call: write runner+config, launch detached.

    The synced checkout path is passed to the runner explicitly as argv.
    It is captured here, before the ``cd $HOME`` that launches the runner
    (``blacksmith testbox run`` starts in the synced checkout, so ``$PWD``
    is that checkout; ``$HOME/_work/horizon/horizon`` is the fallback), or
    taken literally from ``sync_dir``. It must never be derived from the
    runner's own cwd/$HOME -- that was the ``SYNC=/home/runner`` bug.
    """
    remote = f"$HOME/{REMOTE_DIR}/{run_id}"
    payload = json.dumps(config)
    if sync_dir:
        if "\n" in sync_dir:
            raise ValueError("sync_dir must be a single path")
        resolve = f"BB_SYNC={shlex.quote(sync_dir)}; "
    else:
        resolve = (
            "BB_SYNC=$PWD; "
            "if [ ! -f \"$BB_SYNC/Cargo.toml\" ]; then BB_SYNC=$HOME/_work/horizon/horizon; fi; "
            "if [ ! -f \"$BB_SYNC/Cargo.toml\" ]; then "
            "for d in \"$HOME\"/_work/*/*; do "
            "if [ -f \"$d/Cargo.toml\" ]; then BB_SYNC=$d; break; fi; done; fi; "
        )
    # One chain: BB_LAUNCHED only follows when every step before it worked. A background job counts as started once it
    # is forked, whatever becomes of it, so the runner itself says that it runs. Without that word the wait ends as
    # soon as the job is gone (with a second's grace: setsid may fork), or after LAUNCH_WAIT seconds.
    return (
        f"mkdir -p {remote} && "
        f"cat > {remote}/runner.py <<'BBEOF' &&\n{RUNNER_SRC.rstrip()}\nBBEOF\n"
        f"cat > {remote}/config.json <<'BBEOF2' &&\n{payload}\nBBEOF2\n"
        f"{{ {resolve}cd $HOME; }} && command -v setsid >/dev/null && command -v nohup >/dev/null && "
        f"command -v python3 >/dev/null && rm -f {remote}/started && "
        f"{{ setsid nohup python3 {remote}/runner.py {remote}/config.json \"$BB_SYNC\" "
        f"</dev/null >{remote}/runner.log 2>&1 & }} && BB_PID=$! && "
        f"{{ BB_TRIES=0; until [ -e {remote}/started ] || [ $BB_TRIES -ge {LAUNCH_WAIT * 10} ]; do "
        f"sleep 0.1; BB_TRIES=$((BB_TRIES + 1)); "
        f"kill -0 $BB_PID 2>/dev/null || {{ sleep 1; break; }}; done; "
        f"if [ -e {remote}/started ]; then echo BB_LAUNCHED; else kill $BB_PID 2>/dev/null; "
        f"echo 'the runner did not start:' >&2; tail -c 2000 {remote}/runner.log >&2; false; fi; }}"
    )


# --------------------------------------------------------------------------
# Local control plane.
# --------------------------------------------------------------------------


def git(repo: Path, *args: str) -> str:
    out = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True)
    if out.returncode != 0:
        raise SystemExit(f"git {' '.join(args)} failed: {out.stderr.strip()}")
    return out.stdout.strip()


def branch_from_synced_tree(repo: Path, branch_sha: str) -> bool:
    """True when the branch side must be built from the synced tree on the box.

    Only the ``--branch HEAD`` case qualifies: the branch commit is HEAD
    and that commit is on no remote-tracking ref, so it was never pushed
    and the box cannot fetch it. Any other ref resolves to a commit the
    worktree may not be on, so the runner must obtain the SHA itself or
    fail.
    """
    head = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD^{commit}"],
                          capture_output=True, text=True)
    if head.returncode != 0 or head.stdout.strip() != branch_sha:
        return False
    containing = subprocess.run(
        ["git", "-C", str(repo), "branch", "-r", "--contains", branch_sha],
        capture_output=True, text=True)
    return containing.returncode != 0 or not containing.stdout.strip()


def run_box(repo: Path, box_id: str, command: str, timeout: int = 300):
    return subprocess.run(["blacksmith", "testbox", "run", "--id", box_id, command],
                          cwd=repo, capture_output=True, text=True, timeout=timeout)


def download(repo: Path, box_id: str, remote: str, local: Path) -> bool:
    # A raised TimeoutExpired/OSError must fall back to the polled records,
    # not skip report persistence in finish().
    try:
        out = subprocess.run(["blacksmith", "testbox", "download", "--id", box_id, remote, str(local)],
                             cwd=repo, capture_output=True, text=True, timeout=300)
    except (subprocess.TimeoutExpired, OSError):
        return False
    return out.returncode == 0 and local.exists()


def stop_box(repo: Path, box_id: str) -> bool:
    # finish() writes the report after stopping the box; a raised stop must
    # not lose it.
    try:
        out = subprocess.run(["blacksmith", "testbox", "stop", "--id", box_id],
                             cwd=repo, capture_output=True, text=True, timeout=300)
    except (subprocess.TimeoutExpired, OSError):
        return False
    return out.returncode == 0


def summarize(report: dict) -> str:
    med = report.get("medians") or {}
    lines = [
        f"verdict: {report['verdict']}  pairs: {report.get('pairs_branch_faster', 0)}/{report.get('pairs_total', 0)} branch faster",
        f"median base {med.get('base_seconds')}s  branch {med.get('branch_seconds')}s  "
        f"improvement {med.get('improvement_seconds')}s ({med.get('improvement_pct')}%)  "
        f"within-spread max {med.get('within_spread_max')}s  beyond-spread {med.get('beyond_within_spread')}",
    ]
    if report.get("valgrind_ir", {}).get("base") is not None:
        lines.append(f"valgrind Ir total: base {report['valgrind_ir']['base']}  branch {report['valgrind_ir']['branch']}")
    for err in report.get("errors", []):
        lines.append(f"error: {err.get('error')} {err.get('error_detail', '')}".rstrip())
    return "\n".join(lines)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--crate", default="horizon-core")
    parser.add_argument("--step", choices=["check", "build", "test-no-run", "clippy"], default="check")
    parser.add_argument("--bin", default=None, help="binary name for --step build sha256 hook")
    parser.add_argument("--pairs", type=int, default=4, help="interleaved base/branch pairs (default 4)")
    parser.add_argument("--base", default="origin/main", help="base ref for the merge-base (default origin/main)")
    parser.add_argument("--branch", default="HEAD", help="branch ref (default HEAD)")
    parser.add_argument("--box-id", default=None, help="reuse this testbox instead of warming a new one")
    parser.add_argument("--sync-dir", default=None,
                        help="synced-checkout path on the box (default: $PWD at launch, before "
                             "cd $HOME; must not be the box $HOME)")
    parser.add_argument("--keep-box", action="store_true", help="do not stop the box at the end")
    parser.add_argument("--out", type=Path, default=None, help="results dir (default target/build-bench/<id> in repo)")
    parser.add_argument("--cold", action="store_true",
                        help="wipe both target dirs before every pair (every timed run fully cold)")
    parser.add_argument("--timings", action=argparse.BooleanOptionalAction, default=True,
                        help="record cargo --timings unit-list hash per run (default on)")
    parser.add_argument("--valgrind-small", action="store_true",
                        help="compare callgrind Ir totals of one small cargo check per side")
    parser.add_argument("--poll-seconds", type=int, default=20)
    parser.add_argument("--timeout-minutes", type=float, default=50.0, help="poll budget (default 50)")
    parser.add_argument("--json", dest="json_out", action="store_true", help="print only the JSON report")
    args = parser.parse_args(argv)
    if args.pairs < 1:
        parser.error("--pairs must be >= 1")

    repo = Path(git(Path.cwd(), "rev-parse", "--show-toplevel"))
    base_sha = git(repo, "merge-base", args.branch, args.base)
    branch_sha = git(repo, "rev-parse", f"{args.branch}^{{commit}}")
    from_synced = branch_from_synced_tree(repo, branch_sha)
    dirty = bool(git(repo, "status", "--porcelain"))
    run_id = datetime.datetime.now().strftime("%Y%m%dT%H%M%S") + "-" + str(int(time.time()) % 100000)
    out_dir = args.out or repo / "target" / "build-bench" / run_id
    out_dir.mkdir(parents=True, exist_ok=True)
    remote_dir = f"~/{REMOTE_DIR}/{run_id}"

    created_box = args.box_id is None
    box_id = args.box_id
    if created_box:
        warm = subprocess.run(["blacksmith", "testbox", "warmup", "testbox.yml",
                               "--ref", "testbox/agents", "--idle-timeout", "15"],
                              cwd=repo, capture_output=True, text=True, timeout=600)
        match = BoxId.search(warm.stdout + warm.stderr)
        if warm.returncode != 0 or not match:
            print(f"warmup failed (rc={warm.returncode}): {warm.stdout} {warm.stderr}", file=sys.stderr)
            return 1
        box_id = match.group(0)
    print(f"box {box_id}  run {run_id}  base {base_sha[:12]}  branch {branch_sha[:12]}"
          f"{' (dirty worktree)' if dirty else ''}", file=sys.stderr)

    config = {
        "run_id": run_id, "crate": args.crate, "bin": args.bin, "pairs": args.pairs,
        "cold": args.cold, "timings": args.timings, "valgrind_small": args.valgrind_small,
        "base_sha": base_sha, "branch_sha": branch_sha, "overlay_dirty": dirty,
        "branch_from_synced": from_synced,
        "clean_argv": ["cargo", "clean", "-p", args.crate],
        "cargo_argv": cargo_argv(args.step, args.crate, args.bin, args.timings),
        "valgrind_cargo_argv": cargo_argv("check", args.crate, None, timings=False),
    }
    meta = {
        "box_id": box_id, "created_box": created_box, "keep_box": args.keep_box,
        "run_id": run_id, "crate": args.crate, "step": args.step, "bin": args.bin,
        "pairs_requested": args.pairs, "cold": args.cold, "timings": args.timings,
        "valgrind_small": args.valgrind_small,
        "base_ref": args.base, "branch_ref": args.branch,
        "git": {"base_sha": base_sha, "branch_sha": branch_sha},
        "branch_dirty": dirty,
        "branch_source": ("synced-tree-overlay" if dirty else
                          "synced-tree-unpushed-head" if from_synced else "committed-sha"),
        "sync_dir": args.sync_dir,
        "remote_results_dir": remote_dir,
    }

    def finish(report, code):
        report["box_stopped"] = False if args.keep_box else stop_box(repo, box_id)
        (out_dir / "build-bench.json").write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps(report, indent=2) if args.json_out
              else summarize(report) + f"\nreport: {out_dir / 'build-bench.json'}")
        return code

    def runner_error_report(message):
        report = build_report(meta, [])
        report["verdict"] = "runner-error"
        report["errors"] = [{"error": message}]
        report["runner_errors"] = [message]
        return report

    try:
        launched = run_box(repo, box_id, setup_command(run_id, config, args.sync_dir), timeout=600)
    except (subprocess.TimeoutExpired, OSError) as exc:
        print(f"launch failed: {exc}\nbox {box_id}, remote results {remote_dir}", file=sys.stderr)
        return finish(runner_error_report(str(exc)), 2)
    if "BB_LAUNCHED" not in launched.stdout:
        print(f"launch not confirmed:\n{launched.stdout}\n{launched.stderr}", file=sys.stderr)
        return finish(runner_error_report("runner launch unconfirmed"), 2)

    poll_cmd = (f"cat {remote_dir}/results.jsonl 2>/dev/null; "
                f"test -f {remote_dir}/done && echo BB_DONE; true")
    records, failures = [], 0
    deadline = time.monotonic() + args.timeout_minutes * 60
    box_lost = False
    while time.monotonic() < deadline:
        try:
            poll = run_box(repo, box_id, poll_cmd, timeout=300)
        except (subprocess.TimeoutExpired, OSError):
            poll = None
        if poll is None or poll.returncode != 0:
            failures += 1
            if failures >= 3:
                box_lost = True
                break
        else:
            failures = 0
            records = parse_jsonl(poll.stdout)
            (out_dir / "results.jsonl").write_text(
                "".join(json.dumps(r) + "\n" for r in records))
            if "BB_DONE" in poll.stdout or any(r.get("type") in ("error", "valgrind")
                                               and r.get("error") for r in records):
                break
        time.sleep(max(1, args.poll_seconds))
    else:
        box_lost = True

    if box_lost:
        print(f"box lost/timeout after partial results ({len(records)} records)\n"
              f"box {box_id}\nremote results: {remote_dir}\nlocal partial: {out_dir}",
              file=sys.stderr)
        report = build_report(meta, records)
        report["verdict"] = "runner-error"
        return finish(report, exit_code_for(report))

    # Prefer a full download of the raw artifacts; fall back to polled JSONL.
    if download(repo, box_id, f"{remote_dir}/results.jsonl", out_dir / "results.jsonl"):
        records = parse_jsonl((out_dir / "results.jsonl").read_text(errors="replace"))
    download(repo, box_id, f"{remote_dir}/runner.log", out_dir / "runner.log")
    # build_report already labels runner exceptions "runner-error".
    report = build_report(meta, records)
    return finish(report, exit_code_for(report))


if __name__ == "__main__":
    sys.exit(main())
