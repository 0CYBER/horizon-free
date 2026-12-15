#!/usr/bin/env python3
"""Instruction-count comparison (valgrind callgrind Ir) base vs branch.

Reuses `startup_bench_helper`'s testbox machinery: builds one `--example`
twice on a Blacksmith testbox with `RUSTFLAGS=-Cdebuginfo=2` into SEPARATE
cargo target dirs (base = merge-base with origin/main), installs valgrind
on the box if needed (`sudo -n apt-get install -y valgrind`), then runs
`valgrind --tool=callgrind` once per binary as a detached nohup job and
compares the total Ir counts. Wall time is not used: Ir is deterministic
for a deterministic example, so one run per side is enough.

    python3 tools/startup_callgrind_compare.py --crate horizon-world \\
        --example tag_lookup_bench -- --repeats 1

Exits NON-ZERO when valgrind is unavailable (3), the job fails (2), or the
total Ir count is missing from either callgrind file (4) -- a missing count
must never look like a pass. A branch that executes MORE instructions still
exits 0; the delta is reported, numbers are the verdict.

Default `--timeout-min` is 55 (box lifetime); cold debuginfo builds of a
large crate will not fit -- pick a small example or reuse `--box-id` from a
helper run that already built targets... note target dirs are per-run, so a
reused box only saves the warmup/data sync, not the build.
"""
import argparse
import json
import pathlib
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import startup_bench_helper as H

ROOT = H.ROOT


def job_script(runid, crate, example, exargs, run_timeout, checkout=""):
    exargs_sh = H.shell_args(exargs)
    return f"""#!/bin/bash
set -u
W=$HOME/bench/{runid}; OUT=$W/out; mkdir -p $OUT
cd '{checkout}' 2>/dev/null || cd "$(git rev-parse --show-toplevel)" || {{ echo "not in a checkout" > $OUT/status.txt; touch $OUT/FAILED; exit 1; }}
fail() {{ echo "FAILED: $*" > $OUT/status.txt; touch $OUT/FAILED; exit 1; }}
if ! command -v valgrind >/dev/null 2>&1; then
  echo "installing valgrind" > $OUT/status.txt
  sudo -n apt-get update -qq >> $W/apt.log 2>&1 && sudo -n apt-get install -y -qq valgrind >> $W/apt.log 2>&1
fi
command -v valgrind >/dev/null 2>&1 || fail "valgrind unavailable after apt-get install (see apt.log)"
valgrind --version > $OUT/valgrind-version.txt 2>&1
echo "building branch" > $OUT/status.txt
TB=$HOME/bench-cg-target-branch-{runid}; CB=$HOME/bench-cg-target-base-{runid}
CARGO_TARGET_DIR=$TB RUSTFLAGS="-Cdebuginfo=2" cargo build --release --locked -p {crate} --example {example} > $W/build-branch.log 2>&1 || fail "branch build (see build-branch.log)"
cp $TB/release/examples/{example} $OUT/branch-{example} || fail "copy branch binary"
git fetch -q origin main || fail "git fetch origin main"
MB=$(git merge-base HEAD FETCH_HEAD)
git worktree add -f --detach $HOME/base-{runid} $MB > $W/worktree.log 2>&1 || fail "base worktree"
echo "building base $MB" > $OUT/status.txt
(cd $HOME/base-{runid} && CARGO_TARGET_DIR=$CB RUSTFLAGS="-Cdebuginfo=2" cargo build --release --locked -p {crate} --example {example} > $W/build-base.log 2>&1) || fail "base build (see build-base.log)"
cp $CB/release/examples/{example} $OUT/base-{example} || fail "copy base binary"
sha256sum $OUT/base-{example} $OUT/branch-{example} > $OUT/sha256.txt
rm -rf $TB $CB $HOME/base-{runid}
export HORIZON_NO_AUDIO=1 HORIZON_TELEMETRY_URL=off
for label in base branch; do
  echo "callgrind $label" > $OUT/status.txt
  timeout {int(run_timeout)} valgrind --tool=callgrind --callgrind-out-file=$OUT/$label.callgrind $OUT/$label-{example} {exargs_sh} > $OUT/$label.stdout.txt 2> $OUT/$label.valgrind.log || fail "callgrind $label (see $label.valgrind.log)"
  callgrind_annotate --auto=no $OUT/$label.callgrind > $OUT/$label.annotate.txt 2>&1 || echo "annotate failed" >> $OUT/$label.valgrind.log
done
echo "base=$MB" >> $OUT/status.txt
echo DONE > $OUT/DONE
"""


def total_ir(callgrind_file):
    """Total Ir from a callgrind output file's `totals:` line, or None."""
    try:
        lines = callgrind_file.read_text(errors="replace").splitlines()
    except OSError:
        return None
    events = ["Ir"]
    for ln in lines:
        if ln.startswith("events:"):
            events = ln.split(":", 1)[1].split()
        elif ln.startswith("totals:"):
            vals = ln.split(":", 1)[1].split()
            if "Ir" in events and events.index("Ir") < len(vals):
                try:
                    return int(vals[events.index("Ir")])
                except ValueError:
                    return None
            return None
    return None


def top_functions(annotate_file, n=12):
    """First `n` ranked-function lines from callgrind_annotate output."""
    try:
        lines = annotate_file.read_text(errors="replace").splitlines()
    except OSError:
        return []
    out, in_ranked = [], False
    for ln in lines:
        if "PROGRAM TOTALS" in ln:
            in_ranked = True
            continue
        if in_ranked:
            s = ln.strip()
            if not s:
                if out:
                    break
                continue
            if set(s) == {"-"} or s.startswith("Ir file:") or s == "Ir":
                continue
            out.append(s)
            if len(out) >= n:
                break
    return out


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--example", default="tag_lookup_bench", help="small deterministic example (default tag_lookup_bench)")
    ap.add_argument("--crate", default="horizon-world", help="crate package (default horizon-world)")
    ap.add_argument("--example-arg", action="append", default=[], help="arg for the example binary (repeatable)")
    ap.add_argument("--box-id", help="reuse a warm testbox (kept unless --stop-box)")
    ap.add_argument("--keep-box", action="store_true", help="do not stop the box at the end")
    ap.add_argument("--stop-box", action="store_true", help="stop even a --box-id box at the end")
    ap.add_argument("--no-sync-data", action="store_true", help="skip copying prepared game files to the box")
    ap.add_argument("--run-timeout", type=float, default=1800, help="per-callgrind-run timeout seconds (default 1800)")
    ap.add_argument("--timeout-min", type=float, default=55, help="overall job timeout minutes (default 55)")
    ap.add_argument("--out", help="local results dir (default startup-callgrind-results/<example>-<timestamp>)")
    ap.add_argument("rest", nargs=argparse.REMAINDER,
                    help="example arguments after -- (e.g. -- --repeats 1); appended to --example-arg values")
    a = ap.parse_args(argv)
    if a.rest[:1] == ["--"]:
        a.rest = a.rest[1:]
    a.example_arg = a.example_arg + a.rest

    runid = f"callgrind-{a.example}-{int(time.time())}"
    outdir = pathlib.Path(a.out) if a.out else ROOT / "startup-callgrind-results" / runid
    box_id = H.ensure_box(a.box_id)
    keep = a.keep_box or (a.box_id is not None and not a.stop_box)
    rc = 2
    try:
        if not a.no_sync_data:
            H.sync_game_data(box_id)
        _, _, checkout = H.ssh_for_box(box_id)
        H.launch_job(box_id, runid, job_script(runid, a.crate, a.example, a.example_arg, a.run_timeout, checkout))
        done = H.wait_job(box_id, runid, a.timeout_min)
        if done is None:
            keep = True  # job still running on the box; do not stop it
        if H.copy_back(box_id, runid, outdir) is None:
            H.log(f"ERROR: results were not transferred from the box; not comparing (box {box_id}, "
                  f"~/bench/{runid}/ on the box)")
            return 2
        status = (outdir / "out/status.txt").read_text(errors="replace").strip() if (outdir / "out/status.txt").exists() else ""
        if "valgrind unavailable" in status:
            H.log("ERROR: valgrind could not be installed on the box (sudo -n apt-get install -y valgrind failed). "
                  "Instruction counts are unavailable; this is a hard failure, not a pass.")
            log_path = outdir / "apt.log"
            if log_path.exists():
                H.log("apt.log tail:\n" + "\n".join(log_path.read_text(errors="replace").splitlines()[-20:]))
            return 3
        ir = {lb: total_ir(outdir / f"out/{lb}.callgrind") for lb in ("base", "branch")}
        H.log(f"Ir base={ir['base']} branch={ir['branch']}  ({status})")
        if ir["base"] is None or ir["branch"] is None:
            H.log("ERROR: total Ir count missing from a callgrind output file; refusing to report a comparison")
            rc = 4
        elif done is not True:
            rc = 2
        else:
            delta = (ir["branch"] - ir["base"]) / ir["base"] * 100 if ir["base"] else float("nan")
            H.log(f"total Ir: base={ir['base']:,} branch={ir['branch']:,} delta={ir['branch'] - ir['base']:+,} ({delta:+.3f}%)")
            summary = {"example": a.example, "crate": a.crate, "example_args": a.example_arg,
                       "ir_base": ir["base"], "ir_branch": ir["branch"], "delta_pct": delta,
                       "status": status,
                       "top_base": top_functions(outdir / "out/base.annotate.txt"),
                       "top_branch": top_functions(outdir / "out/branch.annotate.txt")}
            (outdir / "comparison.json").write_text(json.dumps(summary, indent=2))
            H.log("comparison.json written; top functions:")
            for lb in ("base", "branch"):
                H.log(f"  {lb}:")
                for ln in summary[f"top_{lb}"]:
                    H.log(f"    {ln}")
            rc = 0
        H.log(f"results: {outdir}  (box {box_id}, ~/bench/{runid}/ on the box)")
    finally:
        if not keep:
            H.stop_box(box_id)
        else:
            H.log(f"box {box_id} kept running (stop it with: blacksmith testbox stop --id {box_id})")
    return rc


if __name__ == "__main__":
    sys.exit(main())
