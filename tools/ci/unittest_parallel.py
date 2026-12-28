#!/usr/bin/env python3
"""Run tests/ as `python -m unittest discover -s tests` does, with several processes.

Top-level test modules run separately. Each importable package runs as one discovery so its initializer's tests
and its `load_tests` hook are honored. If discovery sees a package hook, its immediate test modules and child
packages also run separately so their tests cannot be left out. A failing workload's whole output is printed,
and any failure exits with status 1. When no workload has a test, the run exits with status 5, as discovery does.

Linux and macOS fork from this process with the common standard-library imports already loaded.
Windows uses fresh `python -c` interpreters.
"""
import argparse
import atexit
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time
import traceback
import types

ROOT = Path(__file__).resolve().parents[2]
COMPLETED = re.compile(r"^@@unittest_parallel:completed:(\d+)@@$", re.M)
# unittest's status when a module has no test to run (Python 3.12+): not a failure beside one that has.
NO_TESTS = 5


# discover's import setup: tests/ first on sys.path, so modules import by their dotted names under it.
LOAD = """
import sys, unittest
loader = unittest.defaultTestLoader
if sys.argv[1] == "discover":
    from tools.ci.unittest_parallel import package_loader
    loader = package_loader()
sys.path.insert(0, "tests")
class CompletedRunner(unittest.TextTestRunner):
    def run(self, test):
        result = super().run(test)
        print(f"\\n@@unittest_parallel:completed:{result.testsRun}@@", flush=True)
        return result
unittest.main(module=None, testLoader=loader, testRunner=CompletedRunner)
"""
PACKAGE_HOOK = "\n@@unittest_parallel:package-hook@@\n"

# Load only the standard library before forking so test workloads do not share imported test state.
PRELOAD = (
    "contextlib", "io", "json", "pathlib", "re", "shutil", "subprocess", "sys", "tempfile", "time", "unittest",
    "unittest.mock",
)


def preload():
    for name in PRELOAD:
        __import__(name)


def package_loader():
    """Report package hooks from the isolated discovery worker."""
    import unittest

    class PackageLoader(unittest.TestLoader):
        hook_seen = False

        def loadTestsFromModule(self, module, *args, **kwargs):
            if not self.hook_seen and hasattr(module, "__path__") and getattr(module, "load_tests", None) is not None:
                self.hook_seen = True
                print(PACKAGE_HOOK, end="", flush=True)
            return super().loadTestsFromModule(module, *args, **kwargs)

    return PackageLoader()


def workloads(folder, prefix=""):
    """Immediate test modules and importable packages, without importing test code."""
    for path in sorted(folder.iterdir()):
        if path.is_file() and path.name.startswith("test") and path.suffix == ".py":
            yield prefix + path.stem, path
        elif path.is_dir() and (path / "__init__.py").is_file():
            yield prefix + path.name, path


def extra_workloads(workload, output):
    """Schedule each child of a package whose hook may have skipped it."""
    name, path = workload
    if path.is_dir() and PACKAGE_HOOK in output:
        return list(workloads(path, f"{name}.")), output.replace(PACKAGE_HOOK, "\n")
    return [], output


def test_arguments(workload):
    name, path = workload
    if path.is_dir():
        return ["discover", "-s", path.relative_to(ROOT).as_posix(), "-t", "tests"]
    return [name]


def report(name, status, output, ran, seconds, failed, times, empty):
    """Print one workload's result, keeping the totals the summary needs."""
    times.append((seconds, name))
    if status == NO_TESTS:
        empty.append(name)
    ok = status in (0, NO_TESTS)
    print(f"{'ok' if ok else 'FAILED':6} {name} ({ran} tests, {seconds:.1f} s)", flush=True)
    if not ok:
        failed.append(name)
        print(output, flush=True)


def summarize(found, jobs, start, tests, times, failed, empty):
    print(f"\nRan {tests} tests in {len(found)} groups, {jobs} at a time, in {time.monotonic() - start:.1f} s")
    print("Slowest: " + ", ".join(f"{name} {seconds:.1f} s" for seconds, name in sorted(times, reverse=True)[:5]))
    if failed:
        print(f"FAILED: {', '.join(sorted(failed))}")
        return 1
    if len(empty) == len(found):
        print("NO TESTS RAN")
        return NO_TESTS
    return 0


def completed_result(status, output):
    """Require the actual unittest runner to have returned, even for an empty workload."""
    completed = COMPLETED.findall(output)
    if len(completed) == 1:
        return status, COMPLETED.sub("", output), int(completed[0])
    if status in (0, NO_TESTS):
        status = 1
        output += "\nparallel unittest worker exited without a completed test run\n"
    return status, output, 0


def run(workload):
    """One workload in a fresh `python -c` interpreter (the no-fork platforms)."""
    name, _path = workload
    start = time.monotonic()
    result = subprocess.run(
        [sys.executable, "-c", LOAD, *test_arguments(workload)],
        cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
    )
    status, output, ran = completed_result(result.returncode, result.stdout)
    return name, status, output, ran, time.monotonic() - start


def run_all(found, jobs):
    start = time.monotonic()
    failed, empty, tests, times = [], [], 0, []
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        running = {pool.submit(run, workload): workload for workload in found}
        while running:
            done, _ = wait(running, return_when=FIRST_COMPLETED)
            for future in done:
                workload = running.pop(future)
                name, status, output, ran, seconds = future.result()
                extra, output = extra_workloads(workload, output)
                found.extend(extra)
                running.update((pool.submit(run, work), work) for work in extra)
                tests += ran
                report(name, status, output, ran, seconds, failed, times, empty)
    return summarize(found, jobs, start, tests, times, failed, empty)


def child(arguments, output):
    """Run unittest in the forked child, then exit with its status."""
    code = 1
    try:
        os.dup2(output.fileno(), 1)
        os.dup2(output.fileno(), 2)
        # Subprocess workloads start in ROOT. A fork keeps the original working directory.
        os.chdir(ROOT)
        # A script's sys.path starts with its own directory, links resolved; `python -c` starts with the working
        # directory (ROOT). Only that entry: PYTHONPATH may name the same directory.
        if sys.path[0] == os.path.dirname(os.path.realpath(__file__)):
            sys.path[0] = ""
        # The namespace `python -c` hands the module: __main__ holds only what LOAD imports, argv is its own.
        main = types.ModuleType("__main__")
        sys.modules["__main__"] = main
        sys.argv = ["-c", *arguments]
        try:
            exec(LOAD, main.__dict__)
        except SystemExit as exit:
            code = exit.code if isinstance(exit.code, int) else 0 if exit.code is None else 1
        except BaseException:
            traceback.print_exc()
    finally:
        try:
            sys.stdout.flush()
            sys.stderr.flush()
        finally:
            # os._exit skips atexit, which the subprocess path runs on its own: run it here too, so
            # scratch folders a module made through tools.lab are removed when the child finishes.
            atexit._run_exitfuncs()
            os._exit(code)


def spawn(workload):
    """Fork a child running one workload and return the handle `finish` reads."""
    name, _path = workload
    output = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    sys.stdout.flush()
    sys.stderr.flush()
    start = time.monotonic()
    pid = os.fork()
    if pid == 0:
        child(test_arguments(workload), output)
    return pid, name, start, output


def finish(handle, status):
    _pid, name, start, output = handle
    output.seek(0)
    text = output.read()
    output.close()
    status, text, ran = completed_result(os.waitstatus_to_exitcode(status), text)
    return name, status, text, ran, time.monotonic() - start


def fork_all(found, jobs):
    """`run_all` with one forked child per workload: same scheduling, no interpreter or common-import startup."""
    start = time.monotonic()
    failed, empty, tests, times = [], [], 0, []
    pending, running = list(found), {}
    try:
        while pending or running:
            while pending and len(running) < jobs:
                workload = pending.pop(0)
                handle = spawn(workload)
                running[handle[0]] = handle, workload
            pid, status = os.wait()
            handle, workload = running.pop(pid)
            name, code, output, ran, seconds = finish(handle, status)
            extra, output = extra_workloads(workload, output)
            found.extend(extra)
            pending.extend(extra)
            tests += ran
            report(name, code, output, ran, seconds, failed, times, empty)
    except BaseException:
        for (pid, _name, _start, output), _workload in running.values():
            output.close()
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)
        raise
    return summarize(found, jobs, start, tests, times, failed, empty)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="modules or packages at a time (default: every core)")
    args = parser.parse_args()
    # Start packages first, then larger files, so longer workloads can overlap the others.
    found = sorted(workloads(ROOT / "tests"), key=lambda work: (work[1].is_file(), -work[1].stat().st_size, work[0]))
    if hasattr(os, "fork"):
        preload()
        return fork_all(found, args.jobs)
    return run_all(found, args.jobs)


if __name__ == "__main__":
    sys.exit(main())
