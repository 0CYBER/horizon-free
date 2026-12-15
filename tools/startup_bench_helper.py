#!/usr/bin/env python3
"""Paired base/branch startup-benchmark runs on a Blacksmith testbox.

Builds one `--example` binary twice on the box -- once from the merge-base
with `origin/main` ("base") and once from the synced worktree ("branch") --
into SEPARATE cargo target dirs, copies both binaries out and checks their
sha256 differ, then runs them interleaved (AB, BA, AB, ...) as a detached
`nohup` job on the box so a local shell timeout loses nothing. Results are
copied back as soon as the job finishes and a paired comparison is printed.

    python3 tools/startup_bench_helper.py --crate horizon-world \\
        --example tag_lookup_bench --pairs 4
    python3 tools/startup_bench_helper.py --crate horizon-client-lib \\
        --example shared_json_startup_profile --pairs 2 \\
        --example-arg <prepared resources dir> --example-arg baseline

The metric is external wall time of the example process (one warmup run per
label is discarded). Examples that print their own timings keep their raw
stdout next to `results.jsonl` in the output dir for finer analysis.

Options: `--box-id` reuses an already-warm box (kept alive unless
`--stop-box`), `--keep-box` skips the stop at the end, `--no-sync-data`
skips copying the prepared game files to the box, `--allow-identical`
accepts identical sha256 for base/branch (expected when the branch changes
no Rust in this crate, e.g. a tools-only smoke test -- it then measures
run-to-run noise, which is exactly what a harness smoke test wants).

Exit codes: 0 ok, 2 box/build/run failure, 3 identical binaries without
`--allow-identical`.

This module is also the shared library for `startup_callgrind_compare.py`.
"""
import argparse
import hashlib
import json
import pathlib
import shutil
import statistics
import subprocess
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
try:
    from tools import lab
except ImportError:
    import lab
LOCAL_DATA_CANDIDATES = [
    lab.RESOURCES,
    pathlib.Path("/home/bob/Documents/horizon/.local") / "horizon-client" / lab.VERSION,
]


def log(*a):
    print(*a, flush=True)


def run_local(cmd, timeout=300, check=False):
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    if check and p.returncode != 0:
        raise RuntimeError(f"{cmd[0]} failed ({p.returncode}):\n{p.stdout}\n{p.stderr}")
    return p


# ---------------------------------------------------------------- testbox --

def find_testbox_yml():
    """`testbox.yml` at the root, under .github/workflows, or extracted from
    origin/testbox/agents (without switching branches)."""
    for rel in ("testbox.yml", ".github/workflows/testbox.yml"):
        p = ROOT / rel
        if p.exists():
            return p, None
    tmp = ROOT / ".startup-bench-testbox.yml"
    p = run_local(["git", "-C", str(ROOT), "show", "origin/testbox/agents:.github/workflows/testbox.yml"])
    if p.returncode == 0 and p.stdout:
        tmp.write_text(p.stdout)
        return tmp, tmp
    raise RuntimeError("testbox.yml not found locally and not on origin/testbox/agents")


def warmup_box():
    yml, cleanup = find_testbox_yml()
    try:
        p = run_local(["blacksmith", "testbox", "warmup", str(yml), "--ref", "testbox/agents",
                       "--idle-timeout", "15"], timeout=180, check=True)
    finally:
        if cleanup:
            cleanup.unlink(missing_ok=True)
    for tok in p.stdout.split():
        if tok.startswith("tbx_"):
            log(f"box: {tok}")
            return tok
    raise RuntimeError(f"warmup printed no box id:\n{p.stdout}\n{p.stderr}")


def testbox_run(box_id, remote_cmd, timeout=180):
    """One `blacksmith testbox run` (syncs the worktree, blocks till done)."""
    return run_local(["blacksmith", "testbox", "run", "--id", box_id, remote_cmd], timeout=timeout)


def stop_box(box_id):
    log(f"stopping box {box_id}")
    run_local(["blacksmith", "testbox", "stop", "--id", box_id], timeout=120)


def ssh_for_box(box_id):
    """(ssh_argv_prefix, host, home_dir) from the connection file the first
    `testbox run` writes. Raises if the box has not been contacted yet."""
    conn = pathlib.Path.home() / ".blacksmith/testboxes" / box_id / "connection.json"
    if not conn.exists():
        testbox_run(box_id, "true", timeout=300)  # first contact writes it (and boots the box)
    c = json.loads(conn.read_text())
    t = pathlib.Path.home() / ".blacksmith/testboxes" / box_id
    ssh = ["ssh", "-i", str(t / "id_ed25519"), "-p", str(c["ssh_port"]),
           "-o", f"UserKnownHostsFile={t}/known_hosts", "-o", "StrictHostKeyChecking=accept-new",
           "-o", "BatchMode=yes"]
    return ssh, f"runner@{c['ip']}", c.get("working_directory", "")


def sync_game_data(box_id):
    """Copy the prepared game files to ~/.local/horizon-client/<version> on the box."""
    src = next((p for p in LOCAL_DATA_CANDIDATES if p.exists()), None)
    if src is None:
        log("WARNING: no prepared game data found locally; skipping data sync "
            "(examples that need resources will fail on the box)")
        return
    ssh, host, _ = ssh_for_box(box_id)
    run_local(ssh + [host, "mkdir -p ~/.local/horizon-client"], timeout=120, check=True)
    log(f"syncing game data {src} -> {host}:.local/horizon-client/{lab.VERSION}")
    p = run_local(["rsync", "-a", "--timeout=120", "-e", " ".join(ssh), str(src), f"{host}:.local/horizon-client/"],
                  timeout=900)
    if p.returncode != 0:
        log(f"WARNING: data rsync failed ({p.returncode}):\n{p.stderr[-2000:]}")


def ensure_box(box_id):
    """Warm a box (or reuse `--box-id`); ensures the SSH connection file exists."""
    if not box_id:
        box_id = warmup_box()
    ssh_for_box(box_id)
    # A reused box with an existing connection file skips ssh_for_box's
    # first-contact sync; force one sync now so builds see local sources.
    testbox_run(box_id, "true", timeout=300)
    return box_id


def shell_args(exargs):
    """Shell-quote example args for the box job script. A leading `~/` is
    expanded by the BOX's shell ($HOME), not the local one."""
    parts = []
    for a in exargs:
        if a == "~":
            parts.append('"$HOME"')
        elif a.startswith("~/"):
            rest = a[2:].replace('"', '\\"').replace("$", "\\$").replace("`", "\\`")
            parts.append(f'"$HOME/{rest}"')
        else:
            parts.append("'" + a.replace("'", "'\\''") + "'")
    return " ".join(parts)


# ------------------------------------------------------------- remote jobs --

def launch_job(box_id, runid, script):
    """Write `script` to ~/bench/<runid>/job.sh on the box and start it detached."""
    ssh, host, _ = ssh_for_box(box_id)
    d = f"~/bench/{runid}"
    run_local(ssh + [host, f"mkdir -p {d}/out"], timeout=120, check=True)
    p = subprocess.run(ssh + [host, f"cat > {d}/job.sh"], input=script, capture_output=True, text=True, timeout=120)
    if p.returncode != 0:
        raise RuntimeError(f"writing job script failed:\n{p.stderr}")
    p = run_local(ssh + [host, f"chmod +x {d}/job.sh; nohup bash {d}/job.sh > {d}/job.log 2>&1 & echo $!"],
                  timeout=120, check=True)
    log(f"detached job pid {p.stdout.strip()} on {box_id} (~/bench/{runid}/job.log)")
    return f"{host}:{d}"


def wait_job(box_id, runid, timeout_min, poll_interval=20):
    """Poll (one short testbox run per poll = box keepalive) till DONE/FAILED."""
    deadline = time.monotonic() + timeout_min * 60
    remote = (f"W=~/bench/{runid}/out; cat $W/status.txt 2>/dev/null; "
              f"test -f $W/DONE && echo STATE=DONE; test -f $W/FAILED && echo STATE=FAILED; "
              f"tail -2 ~/bench/{runid}/job.log 2>/dev/null")
    last = ""
    while time.monotonic() < deadline:
        p = testbox_run(box_id, remote, timeout=180)
        out = (p.stdout or "") + (p.stderr or "")
        if "STATE=DONE" in out:
            log(f"job done:\n{out.strip()}")
            return True
        if "STATE=FAILED" in out:
            log(f"job FAILED:\n{out.strip()}")
            return False
        if out.strip() and out.strip() != last:
            last = out.strip()
            log("remote:", last.replace("\n", "\nremote: "))
        time.sleep(poll_interval)
    log(f"ERROR: job did not finish within {timeout_min} min; box {box_id} left running, "
        f"results (if any) at ~/bench/{runid}/ on the box")
    return None


def copy_back(box_id, runid, local_out):
    ssh, host, _ = ssh_for_box(box_id)
    local_out.mkdir(parents=True, exist_ok=True)
    p = run_local(["rsync", "-a", "--timeout=120", "-e", " ".join(ssh),
                   f"{host}:bench/{runid}/", str(local_out) + "/"], timeout=900)
    if p.returncode != 0:
        log(f"ERROR: rsync back failed ({p.returncode}); results are missing or stale:\n{p.stderr[-2000:]}")
        return None
    return local_out


def sha256_of(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


RUNNER_PY = r'''
import json, os, subprocess, sys, time
W, example, pairs, run_timeout = sys.argv[1], sys.argv[2], int(sys.argv[3]), float(sys.argv[4])
exargs = sys.argv[5:]
out = os.path.join(W, "out")
env = dict(os.environ, HORIZON_NO_AUDIO="1", HORIZON_TELEMETRY_URL="off")
recs = []
def one(label, pair, idx, warmup=False):
    name = f"{label}-pair{pair}-run{idx}" + ("-warmup" if warmup else "")
    t = time.monotonic()
    try:
        p = subprocess.run([os.path.join(out, f"{label}-{example}"), *exargs],
                           capture_output=True, text=True, env=env, timeout=run_timeout)
        rc, so, se = p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired as e:
        rc, so, se = -9, (e.stdout or b"").decode("utf-8", "replace"), "TIMEOUT"
    wall = (time.monotonic() - t) * 1000.0
    open(os.path.join(out, name + ".stdout.txt"), "w").write(so)
    open(os.path.join(out, name + ".stderr.txt"), "w").write(se)
    rec = {"label": label, "pair": pair, "run_in_pair": idx, "warmup": warmup,
           "wall_ms": round(wall, 3), "exit_code": rc}
    recs.append(rec)
    with open(os.path.join(out, "results.jsonl"), "a") as f:
        f.write(json.dumps(rec) + "\n")
    print(f"{name}: {wall:.1f} ms rc={rc}", flush=True)
    return rc
for label in ("base", "branch"):
    if one(label, 0, 0, warmup=True) != 0:
        sys.exit(f"warmup failed for {label}")
for pair in range(1, pairs + 1):
    order = ("base", "branch") if pair % 2 == 1 else ("branch", "base")
    for idx, label in enumerate(order, 1):
        if one(label, pair, idx) != 0:
            sys.exit(f"run failed: {label} pair {pair}")
print("RUNS_OK")
'''


def build_job_script(runid, crate, example, pairs, exargs, run_timeout, keep_targets, checkout=""):
    exargs_sh = shell_args(exargs)
    return f"""#!/bin/bash
set -u
W=$HOME/bench/{runid}; OUT=$W/out; mkdir -p $OUT
cd '{checkout}' 2>/dev/null || cd "$(git rev-parse --show-toplevel)" || {{ echo "not in a checkout" > $OUT/status.txt; touch $OUT/FAILED; exit 1; }}
fail() {{ echo "FAILED: $*" > $OUT/status.txt; touch $OUT/FAILED; exit 1; }}
echo "branch=$(git rev-parse --short HEAD) base_pending" > $OUT/status.txt
TB=$HOME/bench-target-branch-{runid}; CB=$HOME/bench-target-base-{runid}
CARGO_TARGET_DIR=$TB cargo build --release --locked -p {crate} --example {example} > $W/build-branch.log 2>&1 || fail "branch build (see build-branch.log)"
cp $TB/release/examples/{example} $OUT/branch-{example} || fail "copy branch binary"
git fetch -q origin main || fail "git fetch origin main"
MB=$(git merge-base HEAD FETCH_HEAD)
echo "branch=$(git rev-parse --short HEAD) base=$MB" > $OUT/status.txt
git worktree add -f --detach $HOME/base-{runid} $MB > $W/worktree.log 2>&1 || fail "base worktree"
(cd $HOME/base-{runid} && CARGO_TARGET_DIR=$CB cargo build --release --locked -p {crate} --example {example} > $W/build-base.log 2>&1) || fail "base build (see build-base.log)"
cp $CB/release/examples/{example} $OUT/base-{example} || fail "copy base binary"
sha256sum $OUT/base-{example} $OUT/branch-{example} > $OUT/sha256.txt
ls -la $OUT/ >> $W/job.log 2>&1
cat > $W/runner.py <<'PYEOF'
{RUNNER_PY}
PYEOF
python3 $W/runner.py $W {example} {pairs} {run_timeout} {exargs_sh} > $W/runs.log 2>&1 || fail "example runs (see runs.log)"
{"# targets kept" if keep_targets else f"rm -rf $TB $CB $HOME/base-{runid}"}
echo DONE > $OUT/DONE
echo "OK base=$MB" >> $OUT/status.txt
"""


# ------------------------------------------------------------- comparison --

def compare(results, sha_note):
    pairs = {}
    for r in results:
        if not r.get("warmup"):
            pairs.setdefault(r["pair"], {})[r["label"]] = r["wall_ms"]
    rows = [(p, v["base"], v["branch"], v["branch"] / v["base"]) for p, v in sorted(pairs.items())
            if "base" in v and "branch" in v]
    if not rows:
        log("no complete pairs to compare")
        return {"pairs": []}
    med = lambda i: statistics.median(row[i] for row in rows)
    wins = sum(1 for r in rows if r[3] < 1.0)
    log("")
    log("pair   base_ms   branch_ms   branch/base")
    for p, b, br, ratio in rows:
        log(f"{p:<5}  {b:9.1f} {br:10.1f}   {ratio:.4f}")
    log(f"median {med(1):9.1f} {med(2):10.1f}   {med(3):.4f}  ({(med(3) - 1) * 100:+.2f}%)")
    log(f"branch faster in {wins}/{len(rows)} pairs; {sha_note}")
    return {"pairs": [{"pair": p, "base_ms": b, "branch_ms": br, "ratio": r} for p, b, br, r in rows],
            "median_base_ms": med(1), "median_branch_ms": med(2), "median_ratio": med(3),
            "branch_faster_pairs": wins, "sha256": sha_note}


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--example", required=True, help="example binary name, e.g. shared_json_startup_profile")
    ap.add_argument("--crate", required=True, help="crate package, e.g. horizon-client-lib")
    ap.add_argument("--pairs", type=int, default=4, help="interleaved base/branch pairs (default 4)")
    ap.add_argument("--example-arg", action="append", default=[], help="arg for the example binary (repeatable)")
    ap.add_argument("--box-id", help="reuse a warm testbox instead of warming one (kept unless --stop-box)")
    ap.add_argument("--keep-box", action="store_true", help="do not stop the box at the end")
    ap.add_argument("--stop-box", action="store_true", help="stop even a --box-id box at the end")
    ap.add_argument("--no-sync-data", action="store_true", help="skip copying prepared game files to the box")
    ap.add_argument("--allow-identical", action="store_true",
                    help="accept identical base/branch sha256 (tools-only change / smoke test)")
    ap.add_argument("--keep-targets", action="store_true", help="keep the cargo target dirs on the box")
    ap.add_argument("--run-timeout", type=float, default=600, help="per-run timeout seconds (default 600)")
    ap.add_argument("--timeout-min", type=float, default=55, help="overall job timeout minutes (default 55)")
    ap.add_argument("--out", help="local results dir (default startup-bench-results/<example>-<timestamp>)")
    ap.add_argument("rest", nargs=argparse.REMAINDER,
                    help="example arguments after -- (e.g. -- --repeats 1); appended to --example-arg values")
    a = ap.parse_args(argv)
    if a.rest[:1] == ["--"]:
        a.rest = a.rest[1:]
    a.example_arg = a.example_arg + a.rest

    runid = f"startup-{a.example}-{int(time.time())}"
    outdir = pathlib.Path(a.out) if a.out else ROOT / "startup-bench-results" / runid
    box_id = ensure_box(a.box_id)
    keep = a.keep_box or (a.box_id is not None and not a.stop_box)
    rc = 2
    try:
        if not a.no_sync_data:
            sync_game_data(box_id)
        _, _, checkout = ssh_for_box(box_id)
        script = build_job_script(runid, a.crate, a.example, a.pairs, a.example_arg, a.run_timeout, a.keep_targets, checkout)
        launch_job(box_id, runid, script)
        done = wait_job(box_id, runid, a.timeout_min)
        if done is None:
            keep = True  # job still running on the box; do not stop it
        if copy_back(box_id, runid, outdir) is None:
            log(f"ERROR: results were not transferred from the box; not comparing (box {box_id}, "
                f"~/bench/{runid}/ on the box)")
            return 2
        results_file = outdir / "out/results.jsonl"
        sha_file = outdir / "out/sha256.txt"
        sha_note = "sha256 missing (job failed before copying binaries)"
        identical = False
        if sha_file.exists():
            lines = sha_file.read_text().strip().splitlines()
            hashes = [ln.split()[0] for ln in lines if ln.strip()]
            if len(hashes) == 2:
                identical = hashes[0] == hashes[1]
                sha_note = ("base and branch sha256 IDENTICAL" if identical else
                            f"sha256 differ (base {hashes[0][:12]}…, branch {hashes[1][:12]}…)")
            log(sha_note)
            log(sha_file.read_text().strip())
        summary = {}
        if results_file.exists():
            results = [json.loads(ln) for ln in results_file.read_text().splitlines() if ln.strip()]
            summary = compare(results, sha_note)
            (outdir / "comparison.json").write_text(json.dumps(summary, indent=2))
        log(f"results: {outdir}  (box {box_id}, ~/bench/{runid}/ on the box)")
        if done is True and summary.get("pairs"):
            rc = 3 if identical and not a.allow_identical else 0
            if rc == 3:
                log("ERROR: base/branch binaries are identical; pass --allow-identical only for a "
                    "tools-only smoke test (this measures noise, not a code change)")
        else:
            log("ERROR: job did not complete cleanly; see out/status.txt and job.log in the results dir")
    finally:
        if not keep:
            stop_box(box_id)
        else:
            log(f"box {box_id} kept running (stop it with: blacksmith testbox stop --id {box_id})")
    return rc


if __name__ == "__main__":
    sys.exit(main())
