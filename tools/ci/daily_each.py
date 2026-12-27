#!/usr/bin/env python3
"""Run a package's daily library tests, each alone in its own process (.github/workflows/daily-tests.yml).

    daily_each.py build PACKAGE DEST        builds PACKAGE's library tests and copies the test program to DEST
    daily_each.py run SHARD PROGRAM REPORT  runs SHARD's tests with it (`horizon-client#3of8`; a bare package: all)

ignored_tests.py runs a leg's tests in one process. With the vanilla data, half of horizon-client's needed over 10 GB
that way and the process died before it was through (2026-12-23), which lost every later result. Here a test that
crashes or hangs costs its own result only, and what it leaves in its working folder is gone before the next one.

Which tests: the `lib` rows marked `daily` of tools/ci/ignored-tests/ and the known failures there (a row without a
mark, and `flaky`), split and judged as ignored_tests.py does. Rows with a reason in SKIPPED are named with it
instead of run; one whose test is gone counts as gone like any other. A test that fails runs once more after all the
others, alone; when it passes then, it counts as passed and is named as `unsteady`.

HORIZON_TEST_RESOURCES points at the prepared vanilla data. What a test prints stays here: the log and REPORT carry
test names, panic locations in tracked sources and fixed words only (ignored_tests.failure_diagnostics). The names are
the rows', which are public. REPORT is written before the first test too, so a job that is stopped still leaves one
that says so. The exit status is 1 when anything is red: a failure no row lists, a known failure that passes now, a
row whose test is gone, or a test without a result.
"""

import argparse
import concurrent.futures
import contextlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.ci import ignored_shards, ignored_tests as policy  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
# Read at most this much output to classify a failure, even when a test prints much more.
OUTPUT_BYTES = 8_000_000
# Libtest's final summary can lie far beyond the retained diagnostic prefix.
SUMMARY_BYTES = 4096
# The log names this many of a leg's slowest tests.
SLOWEST = 15
PASSED = re.compile(rb"test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; "
                    rb"[0-9]+ filtered out; finished in [0-9]+(?:\.[0-9]+)?s")
# The reasons of rows whose tests can't run here, and why.
SKIPPED = {"wasm-fixture": "needs the compiled wasm fixture, no workflow builds it"}


def build(package, dest):
    """`package`'s library tests as one program at `dest`; the exit status of the build."""
    built = subprocess.run(["cargo", "test", "--locked", "-p", package, "--lib", "--no-run",
                            "--message-format=json-render-diagnostics"],
                           # Never a build without the daily tests, whatever the caller's environment says.
                           env={**os.environ, "HORIZON_SKIP_DAILY_TESTS": "0"},
                           stdout=subprocess.PIPE, text=True, cwd=ROOT)
    if built.returncode:
        return built.returncode
    programs = []
    for line in built.stdout.splitlines():
        message = json.loads(line) if line.startswith("{") else {}
        if (message.get("reason") == "compiler-artifact" and message.get("executable")
                and message.get("profile", {}).get("test")):
            programs.append(message["executable"])
    if len(programs) != 1:
        print(f"::error::expected one test program of {package}, found {len(programs)}")
        return 1
    Path(dest).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(programs[0], dest)
    return 0


def selection(package, number, count):
    """({test: known failure's mark}, {test: its policy file}) of this shard; a daily test's mark is `daily`."""
    rows = [row for row in leg_rows(package, number, count) if row.reason not in SKIPPED]
    return {row.test: row.mark for row in rows}, {row.test: row.file for row in rows}


def skipped(package, number, count):
    """{test: its row} of this shard's tests that are named instead of run."""
    return {row.test: row for row in leg_rows(package, number, count) if row.reason in SKIPPED}


def leg_rows(package, number, count):
    return [row for row in policy.listed_entries()
            if row.package == package and policy.in_leg(row.test, number, count)
            and (row.mark in (None, "flaky") or row.mark == "daily" and row.reference == "lib")]


def skip_lines(rows):
    """What a log or summary says of skipped tests: how many, why, and which."""
    lines = []
    for reason, why in SKIPPED.items():
        if tests := sorted(test for test, row in rows.items() if row.reason == reason):
            lines += [f"{len(tests)} skipped: {why}", *(f"- `{test}`" for test in tests)]
    return lines


def listed(program):
    """Every test the program has."""
    listing = subprocess.run([program, "--list", "--include-ignored"], capture_output=True, text=True, errors="replace")
    names = {found[1] for line in listing.stdout.splitlines() if (found := policy.LISTED.match(line))}
    if listing.returncode or not names:
        sys.exit("::error::the test program lists no tests")
    return names


@contextlib.contextmanager
def private_folder(folder):
    """A stand-in for `folder`, the package's folder, for one test: a new folder at the same depth, with links to what
    is there and beside each folder above it. Tests leave files in their working folder (player data, a config), and
    another test that finds them can fail for that."""
    with tempfile.TemporaryDirectory(prefix="horizon-daily-") as scratch:
        real, here = ROOT, Path(scratch)
        for part in (*folder.relative_to(ROOT).parts, None):
            for entry in real.iterdir():
                if entry.name != part:
                    (here / entry.name).symlink_to(entry)
            if part is not None:
                real, here = real / part, here / part
                here.mkdir()
        yield here


def run_one(program, test, folder, timeout):
    """(passed, how its process ended: None, `timed out` or `signal N`, its output) of one test."""
    with policy.scratch_env() as env, private_folder(folder) as cwd, tempfile.TemporaryFile() as output:
        env["CARGO_MANIFEST_DIR"] = str(folder)
        # Its own process group: a test that starts processes of its own takes them with it when it hangs.
        process = subprocess.Popen([program, "--include-ignored", "--exact", test], stdout=output,
                                   stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, env=env, cwd=cwd,
                                   start_new_session=True)
        ended = None
        try:
            status = process.wait(timeout)
            if status < 0:
                ended = f"signal {-status}"
        except subprocess.TimeoutExpired:
            status, ended = 1, "timed out"
        finally:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass  # the group is gone
            except PermissionError:  # macOS answers so for a group with only ended processes left in it
                if process.poll() is None:
                    raise
            process.wait()
        # A child fixture can print its own summary, so only the complete final line of
        # the successful process counts, not a matching substring earlier in its output.
        if status == 0:
            start = max(0, output.seek(0, os.SEEK_END) - SUMMARY_BYTES)
            output.seek(start)
            tail = output.read(SUMMARY_BYTES)
            if start:
                tail = tail.partition(b"\n")[2]  # discard a possibly cut line
            footer = tail.rstrip(b"\r\n").rsplit(b"\n", 1)[-1]
            if PASSED.fullmatch(footer):
                return True, ended, ""
        output.seek(0)
        text = output.read(OUTPUT_BYTES).decode("utf-8", errors="replace")
    return False, ended, text


def diagnose(test, ended, text):
    """Prints what is safe to show of a failure; the report's entry for it."""
    policy._panic_locations.clear()
    print(f"{test}: " + (ended or "failed"), flush=True)
    policy.failure_diagnostics(text)
    return {"test": test, "panic": policy._panic_locations.get(test), "ended": ended}


def verdict(marks, files, names, results):
    """The report's lists, from {test: (passed, ended, output)} (a missing test was not run)."""
    report = {"failed": [], "passes_now": [], "gone": [], "not_run": 0, "known": 0, "passed": 0}
    for test, mark in sorted(marks.items()):
        row = {"test": test, "policy": files[test]}
        if test not in names:
            report["gone"].append(row)
        elif test not in results:
            report["not_run"] += 1
        elif results[test][0]:
            if mark is None:
                report["passes_now"].append(row)
            else:
                report["passed"] += 1
        elif mark == "daily":
            report["failed"].append(diagnose(test, *results[test][1:]))
        else:
            report["known"] += 1
    return report


def red(report):
    return bool(not report["complete"] or report["failed"] or report["passes_now"] or report["gone"])


def run(shard, program, report_path, jobs, timeout, minutes):
    package, number, count = policy.parse_shard(shard)
    folder = ROOT / ignored_shards.workspace_members()[package][0]
    marks, files = selection(package, number, count)
    names = listed(program)
    skips = skipped(package, number, count)
    tests = sorted(marks.keys() & names)
    # A shard with policy rows still needs a report when every test is gone or skipped.
    if not marks and not skips:
        sys.exit(f"::error::{shard} has no tests")
    Path(report_path).parent.mkdir(parents=True, exist_ok=True)
    policy.write_report(report_path, {"shard": shard, "tests": len(marks), "complete": False})
    print(f"{shard}: {len(tests)} tests, {jobs} at a time", flush=True)
    started = time.monotonic()
    results, unsteady, seconds = {}, [], {}

    def attempt(test):
        if time.monotonic() - started > minutes * 60:
            return test, None
        began = time.monotonic()
        result = run_one(program, test, folder, timeout)
        seconds[test] = seconds.get(test, 0) + time.monotonic() - began
        return test, result

    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        for done, future in enumerate(concurrent.futures.as_completed([pool.submit(attempt, test) for test in tests]), 1):
            test, result = future.result()
            if result is not None:
                results[test] = result
            if done % 50 == 0:
                print(f"{done} of {len(tests)} after {round((time.monotonic() - started) / 60)} min", flush=True)
    for test in [test for test in tests if test in results and not results[test][0] and marks[test] == "daily"]:
        _, again = attempt(test)
        if again and again[0]:
            unsteady.append(test)
            results[test] = again
    report = {"shard": shard, "tests": len(marks), **verdict(marks, files, names, results), "unsteady": unsteady,
              "minutes": round((time.monotonic() - started) / 60)}
    report["complete"] = report["not_run"] == 0
    # By name: daily_summary.py compares them with the rows itself, not with this leg's own count.
    report["ran"] = sorted(results)
    report["skipped"] = sorted(skips.keys() & names)
    report["gone"] += [{"test": test, "policy": skips[test].file} for test in sorted(skips.keys() - names)]
    policy.write_report(report_path, report)
    for kind, text in (("failed", "failed, and isn't a known failure"), ("passes_now", "passes now: take its row off"),
                       ("gone", "has a row but no longer exists")):
        for item in report[kind]:
            print(f"::error::{package} {item['test']}: {text}" + (f" {item['policy']}" if "policy" in item else ""))
    print(f"{shard}: {report['passed']} passed, {len(report['failed'])} failed, {report['known']} known failures, "
          f"{len(unsteady)} passed on the second try, {report['not_run']} not run, {report['minutes']} min")
    for test in sorted(seconds, key=seconds.get, reverse=True)[:SLOWEST]:
        print(f"slowest: {seconds[test]:.0f} s {test}")
    print(*skip_lines({test: skips[test] for test in report["skipped"]}), sep="\n")
    return 1 if red(report) else 0


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    builder = commands.add_parser("build")
    builder.add_argument("package")
    builder.add_argument("dest")
    runner = commands.add_parser("run")
    runner.add_argument("shard")
    runner.add_argument("program")
    runner.add_argument("report")
    runner.add_argument("--jobs", type=int, default=os.cpu_count())
    runner.add_argument("--timeout", type=int, default=1500, help="seconds for one test")
    runner.add_argument("--minutes", type=int, default=240, help="start no test after this long")
    args = parser.parse_args(arguments)
    if args.command == "build":
        return build(args.package, args.dest)
    if not os.environ.get("HORIZON_TEST_RESOURCES"):
        sys.exit("::error::HORIZON_TEST_RESOURCES is unset: these tests need the prepared vanilla data")
    return run(args.shard, str(Path(args.program).resolve()), args.report, args.jobs, args.timeout, args.minutes)


if __name__ == "__main__":
    sys.exit(main())
