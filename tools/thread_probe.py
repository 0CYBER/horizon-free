#!/usr/bin/env python3
"""Sample Linux per-thread scheduling counters and compare repeated runs."""
import argparse
from collections import defaultdict
from dataclasses import dataclass
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import time

PROC = Path("/proc")
SYS = Path("/sys")
THREAD_METRICS = ("cpu_ns", "run_delay_ns", "timeslices", "switches", "migrations")


def read(path):
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return ""


def values(text, separator):
    return {key.strip(): value.strip() for line in text.splitlines()
            if len(parts := line.split(separator, 1)) == 2
            for key, value in [parts]}


def stat_row(text):
    # The task name can contain spaces and closing parentheses.
    start, end = text.find("("), text.rfind(")")
    if start < 0 or end <= start:
        raise ValueError("missing task name in proc stat")
    fields = text[end + 1:].split()
    return text[start + 1:end], int(fields[19]), int(fields[11]) + int(fields[12])


def integer(text):
    try:
        return int(text)
    except (TypeError, ValueError):
        return None


def schedstat(text):
    fields = text.split()[:3]
    return tuple(map(integer, fields)) if len(fields) == 3 else (None, None, None)


def steal_ticks(proc):
    for line in read(proc / "stat").splitlines():
        fields = line.split()
        if fields and fields[0] == "cpu":
            return integer(fields[8]) if len(fields) > 8 else None
    return None


def cpu_pressure_us(proc):
    for line in read(proc / "pressure/cpu").splitlines():
        if line.startswith("some "):
            return integer(values("\n".join(line.split()[1:]), "=").get("total"))
    return None


def inventory(proc=PROC, sys_root=SYS):
    cpu = values(read(proc / "cpuinfo"), ":")
    flags = cpu.get("flags", "").split()
    return {
        "kernel": platform.release(),
        "architecture": platform.machine(),
        "available_cpus": len(os.sched_getaffinity(0)),
        "hypervisor_flag": "hypervisor" in flags if flags else None,
        "clock_ticks_per_second": os.sysconf("SC_CLK_TCK"),
        "cpu_steal_available": steal_ticks(proc) is not None,
        "cpu_pressure_available": cpu_pressure_us(proc) is not None,
        "rapl_available": any((sys_root / "class/powercap").glob("*rapl*")),
        "schedstats_enabled": integer(read(proc / "sys/kernel/sched_schedstats")),
    }


@dataclass
class Snapshot:
    comm: str
    counters: dict


def process_snapshot(proc, pid, ticks):
    folder = proc / str(pid)
    try:
        comm, started, process_ticks = stat_row(read(folder / "stat"))
        tasks = list((folder / "task").iterdir())
    except (OSError, IndexError, ValueError):
        return None

    rows = {}
    for task in tasks:
        try:
            name, start, task_ticks = stat_row(read(task / "stat"))
            tid = int(task.name)
        except (IndexError, ValueError):
            continue
        runtime, delay, slices = schedstat(read(task / "schedstat"))
        fields = values(read(task / "sched"), ":")
        try:
            extra_runtime = round(float(fields["se.sum_exec_runtime"]) * 1_000_000)
        except (KeyError, ValueError, OverflowError):
            extra_runtime = None
        # Read stat again to reject rows assembled across a TID reuse.
        try:
            if stat_row(read(task / "stat"))[1] != start:
                continue
        except (IndexError, ValueError):
            continue
        cpu_ns = runtime if runtime else extra_runtime
        if cpu_ns is None:
            cpu_ns = task_ticks * 1_000_000_000 // ticks
        rows[tid, start] = Snapshot(name, dict(zip(THREAD_METRICS, (
            cpu_ns, delay, slices, integer(fields.get("nr_switches")), integer(fields.get("se.nr_migrations")),
        ))))
    try:
        if stat_row(read(folder / "stat"))[1] != started:
            return None
    except (IndexError, ValueError):
        return None
    return started, comm, process_ticks, rows


def delta(first, last):
    return last - first if first is not None and last is not None and last >= first else None


class ThreadSeries:
    def __init__(self):
        self.rows = {}

    def observe(self, elapsed, tasks, zero_after):
        for identity, sample in tasks.items():
            if identity not in self.rows:
                baseline = sample.counters
                if identity[1] > zero_after:
                    baseline = {name: 0 if value is not None else None
                                for name, value in baseline.items()}
                self.rows[identity] = (elapsed, baseline, elapsed, sample)
            else:
                first_time, baseline, _, _ = self.rows[identity]
                self.rows[identity] = (first_time, baseline, elapsed, sample)

    def report(self, pid, process_name):
        rows = []
        for (tid, start), (first, baseline, last, sample) in self.rows.items():
            counters = {key: delta(baseline[key], sample.counters[key]) for key in THREAD_METRICS}
            rows.append({
                "tid": tid, "start_ticks": start, "comm": sample.comm,
                "first_s": first, "last_s": last,
                "matches_process_name": tid != pid and sample.comm == process_name,
                **counters,
            })
        return sorted(rows, key=lambda row: (-(row["cpu_ns"] or 0), row["tid"], row["start_ticks"]))


def reap(child, flags):
    pid, status, usage = os.wait4(child.pid, flags)
    if not pid:
        return None
    child.returncode = os.waitstatus_to_exitcode(status)
    return {"exit_code": child.returncode, "cpu_s": usage.ru_utime + usage.ru_stime}


def capture(pid, child, interval, duration, proc=PROC):
    passport = inventory(proc)
    ticks = passport["clock_ticks_per_second"]
    started_at = time.monotonic()
    process_start = None
    initial_cpu = last_cpu = None
    process_name = None
    # A thread first seen later may predate attachment if its first read raced.
    uptime = read(proc / "uptime").split()
    if not child and not uptime:
        raise ValueError("cannot read the Linux boot clock")
    zero_after = -1 if child else math.ceil(float(uptime[0]) * ticks)
    initial_steal = steal_ticks(proc)
    initial_pressure = cpu_pressure_us(proc)
    threads = ThreadSeries()
    result = None

    while True:
        elapsed = time.monotonic() - started_at
        snapshot = process_snapshot(proc, pid, ticks)
        if snapshot is not None and (process_start is None or snapshot[0] == process_start):
            started, process_name, last_cpu, rows = snapshot
            if process_start is None:
                initial_cpu = 0 if child else last_cpu
            threads.observe(elapsed, rows, zero_after)
            process_start = started
        if child:
            result = reap(child, os.WNOHANG)
            if result is not None:
                break
        elif snapshot is None or snapshot[0] != process_start or elapsed >= duration:
            break
        delay = interval if child else min(interval, duration - elapsed)
        time.sleep(max(0, delay))

    if process_start is None and child is None:
        raise ValueError(f"cannot read process {pid}")
    return {
        "machine": passport, "pid": pid, "process_comm": process_name,
        "elapsed_s": time.monotonic() - started_at,
        "process_cpu_ticks": delta(initial_cpu, last_cpu),
        "cpu_steal_ticks": delta(initial_steal, steal_ticks(proc)),
        "cpu_pressure_us": delta(initial_pressure, cpu_pressure_us(proc)),
        "child": result, "threads": threads.report(pid, process_name),
    }


def series_summary(runs, comms):
    totals = []
    counts = []
    by_name = defaultdict(dict)
    for index, run in enumerate(runs):
        counts.append(sum(row["matches_process_name"] for row in run["threads"]))
        names = defaultdict(int)
        selected = (row for row in run["threads"] if not comms or row["comm"] in comms)
        for row in selected:
            if row["cpu_ns"] is not None:
                names[row["comm"]] += row["cpu_ns"]
        totals.append(sum(names.values()) / 1e9)
        for name, cpu_ns in names.items():
            by_name[name][index] = cpu_ns / 1e9
    return {
        "runs": len(runs), "cpu_s": stats(totals), "unnamed_helpers": counts,
        "cpu_s_by_comm": {name: stats([samples.get(i, 0) for i in range(len(runs))])
                          for name, samples in sorted(by_name.items())},
    }


def stats(samples):
    median = statistics.median(samples)
    mad = statistics.median(abs(value - median) for value in samples)
    ratio = mad / median if median else None
    return {"median": median, "mad": mad, "mad_ratio": ratio,
            "dirty": len(samples) >= 5 and ratio is not None and ratio > 0.05}


def compare(before, after):
    def change(first, last, floor):
        if first is None or last is None or first["median"] == 0:
            return {"relative_delta": None, "verdict": "no baseline"}
        relative = (last["median"] - first["median"]) / first["median"]
        verdict = "dirty" if first["dirty"] or last["dirty"] else (
            "noise" if abs(relative) < floor else "above noise floor")
        return {"relative_delta": relative, "verdict": verdict}

    return {
        "before": before, "after": after,
        "cpu_s": change(before["cpu_s"], after["cpu_s"], 0.05),
        "cpu_s_by_comm": {name: change(before["cpu_s_by_comm"].get(name),
                                       after["cpu_s_by_comm"].get(name), 0.10)
                          for name in sorted(before["cpu_s_by_comm"].keys()
                                             | after["cpu_s_by_comm"].keys())},
    }


def positive(value):
    number = float(value)
    if not math.isfinite(number) or number <= 0:
        raise argparse.ArgumentTypeError("expected a positive finite number")
    return number


def load_runs(paths):
    return [json.loads(path.read_text(encoding="utf-8")) for path in paths]


def main(argv=None):
    if argv is None:
        argv = sys.argv[1:]
    # Split at the first separator so the child's flags never go through argparse.
    command = []
    if "--" in argv:
        index = argv.index("--")
        argv, command = argv[:index], argv[index + 1:]
        if not command:
            raise SystemExit("expected a command after --")
    parser = argparse.ArgumentParser(description=__doc__)
    verbs = parser.add_subparsers(dest="verb", required=True)
    verbs.add_parser("inventory")
    run = verbs.add_parser("run", epilog="Use -- before a command to spawn, or attach with --pid.")
    run.add_argument("--pid", type=int)
    run.add_argument("--interval", type=positive, default=0.02)
    run.add_argument("--duration", type=positive, help="attach duration in seconds (default 10)")
    summarize = verbs.add_parser("summarize")
    summarize.add_argument("runs", nargs="+", type=Path)
    summarize.add_argument("--comm", action="append")
    summarize.add_argument("--check-thread-names", action="store_true")
    comparison = verbs.add_parser("compare")
    comparison.add_argument("--before", nargs="+", type=Path, required=True)
    comparison.add_argument("--after", nargs="+", type=Path, required=True)
    comparison.add_argument("--comm", action="append")
    args = parser.parse_args(argv)
    if command and args.verb != "run":
        parser.error("a command after -- requires run")

    if args.verb in {"run", "inventory"} and sys.platform != "linux":
        parser.error(f"{args.verb} requires Linux /proc")
    if args.verb == "inventory":
        report = inventory()
    elif args.verb == "run":
        if (args.pid is None) == (not command) or (command and args.duration is not None):
            parser.error("supply either --pid (optionally --duration) or -- COMMAND")
        if args.pid is not None and args.pid <= 0:
            parser.error("--pid must be positive")
        if command:
            with subprocess.Popen(command, stdout=sys.stderr) as child:
                try:
                    report = capture(child.pid, child, args.interval, None)
                finally:
                    if child.returncode is None:
                        child.kill()
        else:
            report = capture(args.pid, None, args.interval, args.duration or 10)
    elif args.verb == "summarize":
        report = series_summary(load_runs(args.runs), args.comm)
        print(json.dumps(report, indent=2))
        return int(args.check_thread_names and any(report["unnamed_helpers"]))
    else:
        report = compare(series_summary(load_runs(args.before), args.comm),
                         series_summary(load_runs(args.after), args.comm))
    print(json.dumps(report, indent=2))
    child = report.get("child")
    if not child:
        return 0
    code = child["exit_code"]
    return code if code >= 0 else 128 - code


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError) as error:
        sys.exit(str(error))
