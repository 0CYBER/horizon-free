#!/usr/bin/env python3
"""The dedicated server's start, step by step: starts `horizon-client --dedicated --nogui` in a fresh folder
(`eula.txt`, `server.properties` with offline mode, a seed and a free port) with `HORIZON_STARTUP_TRACE` set,
waits for the log's `Done (`, sends `stop`, and prints the timeline the server wrote
(`tools/startup_trace.py`'s format) and the time from launch to `Done`.

    python3 tools/server_startup_trace.py --bin target/fast/horizon-client --runs 3            # new worlds
    python3 tools/server_startup_trace.py --bin target/fast/horizon-client --runs 3 --reopen   # one world, reopened
    python3 tools/server_startup_trace.py --bin base/horizon-client --bin target/fast/horizon-client --runs 3

Each `--bin` is measured in turn, run by run (base, branch, base, branch...), so a comparison shares the
machine's state. `--reopen` makes the world once first and measures later starts of it (its caches filled).
"""
import argparse
import pathlib
import re
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time

try:
    from . import lab
    from .startup_trace import print_timeline, read_trace, scratch_env, step_stats, summarize
except ImportError:
    import lab
    from startup_trace import print_timeline, read_trace, scratch_env, step_stats, summarize

DONE = re.compile(r"Done \((\d+(?:\.\d+)?)s\)")


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def make_server_folder(folder, seed):
    (folder / "server").mkdir(parents=True, exist_ok=True)
    (folder / "server" / "eula.txt").write_text("eula=true\n")
    (folder / "server" / "server.properties").write_text(
        f"online-mode=false\nlevel-seed={seed}\nserver-port={free_port()}\nserver-ip=127.0.0.1\n")
    return folder / "server"


def run_once(args, binary, folder, label):
    """(steps, marks, launch→Done ms, the server's own Done seconds), or None when it never got there."""
    server = folder / "server"
    trace = folder / f"trace-{label}.jsonl"
    trace.unlink(missing_ok=True)
    env = scratch_env(folder / "scratch")
    env["HORIZON_STARTUP_TRACE"] = str(trace)
    env["HORIZON_TELEMETRY_URL"] = "off"
    log_path = folder / f"server-{label}.log"
    log = open(log_path, "w")
    started = time.monotonic()
    proc = subprocess.Popen([binary, "--resources", args.resources, "--dedicated", "--nogui"], cwd=server,
                            env=env, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT, text=True)
    done = None
    deadline = started + args.timeout
    while time.monotonic() < deadline and proc.poll() is None:
        if match := DONE.search(log_path.read_text(errors="replace")):
            done = ((time.monotonic() - started) * 1000, float(match.group(1)))
            break
        time.sleep(0.01)
    if proc.poll() is None:
        try:
            proc.stdin.write("stop\n")
            proc.stdin.flush()
            proc.wait(60)
        except (BrokenPipeError, subprocess.TimeoutExpired):
            proc.kill()
            proc.wait()
    log.close()
    if done is None:
        print(f"{label}: no `Done (` within {args.timeout} s (log: {log_path})", file=sys.stderr)
        return None
    steps, marks = summarize(read_trace(trace))
    return steps, marks, done[0], done[1]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", action="append", help="horizon-client to measure (repeat to compare)")
    ap.add_argument("--resources", default=str(lab.RESOURCES))
    ap.add_argument("--seed", type=int, default=12345)
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--reopen", action="store_true", help="measure later starts of one world made by a first start")
    ap.add_argument("--timeout", type=float, default=180)
    ap.add_argument("--floor", type=float, default=5, help="hide steps shorter than this (ms)")
    ap.add_argument("--timeline", action="store_true", help="print every run's timeline, not only the last")
    ap.add_argument("--stats", action="store_true", help="print median/p95/total duration for every named step")
    args = ap.parse_args()
    bins = [str(pathlib.Path(b).resolve()) for b in (args.bin or [lab.binary(lab.ROOT / "target/release",
                                                                          "horizon-client")])]
    args.resources = str(pathlib.Path(args.resources).resolve())

    root = pathlib.Path(tempfile.mkdtemp(prefix="horizon-server-startup-"))
    folders = {}
    if args.reopen:
        for i, binary in enumerate(bins):
            folders[binary] = root / f"bin{i}"
            make_server_folder(folders[binary], args.seed)
            if run_once(args, binary, folders[binary], "first") is None:
                sys.exit(1)
    results = {b: [] for b in bins}
    for run in range(args.runs):
        for i, binary in enumerate(bins):
            if args.reopen:
                folder = folders[binary]
            else:
                folder = root / f"bin{i}-run{run + 1}"
                make_server_folder(folder, args.seed)
            got = run_once(args, binary, folder, f"run{run + 1}")
            if got is None:
                continue
            results[binary].append(got)
            steps, marks, wall, own = got
            print(f"== {binary} run {run + 1} ({'reopened' if args.reopen else 'new'} world): "
                  f"launch→Done {wall:.0f} ms (server says {own:.3f} s)")
            if args.timeline or run == args.runs - 1:
                print_timeline(steps, marks, args.floor)
            if not args.reopen:
                shutil.rmtree(folder, ignore_errors=True)
    shutil.rmtree(root, ignore_errors=True)
    print("== medians")
    for binary, runs in results.items():
        if not runs:
            print(f"{binary}: no run reached Done")
            continue
        print(f"{binary}: launch→Done {statistics.median(r[2] for r in runs):.0f} ms, server says "
              f"{statistics.median(r[3] for r in runs):.3f} s (n={len(runs)})")
        if args.stats:
            print("name                                      n   median      p95     total")
            for name, s in step_stats([r[0] for r in runs]).items():
                print(f"{name:<40} {s['n']:3} {s['median_ms']:8.1f} {s['p95_ms']:8.1f} {s['total_ms']:8.1f}")


if __name__ == "__main__":
    main()
