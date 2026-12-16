#!/usr/bin/env python3
"""Run tests/ as `python -m unittest discover -s tests` does, one module per process, several at a time.

verify's Python step: the suite took about 2 minutes in one process while the runner's other cores idled. Each module
runs alone in its own process (`discover -s tests -p <file>`, so imports resolve exactly as in one discovery).
Modules in importable subpackages are found as discover finds them and run under their dotted names, each once.
A failing module's whole output is printed, and the exit status is 1 when any module failed.

On platforms with fork (Linux, macOS) each module runs in a child forked from this process, so the interpreter and
the stdlib imports below are already warm and only the module itself is imported per run; on Windows each module
gets a fresh `python -c` interpreter.
"""
import argparse
import atexit
from concurrent.futures import ThreadPoolExecutor, as_completed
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
RAN = re.compile(r"^Ran (\d+) tests? in ", re.M)
# unittest's status when a module has no test to run (Python 3.12+): not a failure.
NO_TESTS = 5


# discover's import setup: tests/ first on sys.path, so modules import by their dotted names under it.
LOAD = "import sys, unittest; sys.path.insert(0, 'tests'); unittest.main(module=None)"

# Loaded once here, inherited by every forked module: stdlib only, so no test module sees another's state.
PRELOAD = (
    "contextlib", "io", "json", "pathlib", "re", "shutil", "subprocess", "sys", "tempfile", "time", "unittest",
    "unittest.mock",
)


def preload():
    for name in PRELOAD:
        __import__(name)


def modules(folder, package=""):
    """The modules `discover -s tests` loads: test*.py files, descending into folders that are packages."""
    for path in sorted(folder.iterdir()):
        if path.is_file() and path.name.startswith("test") and path.suffix == ".py":
            yield package + path.stem, path
        elif path.is_dir() and (path / "__init__.py").is_file():
            yield from modules(path, f"{package}{path.name}.")


def report(name, status, output, ran, seconds, failed, times):
    """Print one module's result, keeping the totals the summary needs."""
    times.append((seconds, name))
    ok = status in (0, NO_TESTS)
    print(f"{'ok' if ok else 'FAILED':6} {name} ({ran} tests, {seconds:.1f} s)", flush=True)
    if not ok:
        failed.append(name)
        print(output, flush=True)


def summarize(found, jobs, start, tests, times, failed):
    print(f"\nRan {tests} tests in {len(found)} modules, {jobs} at a time, in {time.monotonic() - start:.1f} s")
    print("Slowest: " + ", ".join(f"{name} {seconds:.1f} s" for seconds, name in sorted(times, reverse=True)[:5]))
    if failed:
        print(f"FAILED: {', '.join(sorted(failed))}")
        return 1
    return 0


def run(module):
    """One module in a fresh `python -c` interpreter (the no-fork platforms)."""
    name, _path = module
    start = time.monotonic()
    result = subprocess.run(
        [sys.executable, "-c", LOAD, name],
        cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
    )
    ran = RAN.search(result.stdout)
    return name, result.returncode, result.stdout, int(ran.group(1)) if ran else 0, time.monotonic() - start


def run_all(found, jobs):
    start = time.monotonic()
    failed, tests, times = [], 0, []
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        for future in as_completed([pool.submit(run, module) for module in found]):
            name, status, output, ran, seconds = future.result()
            tests += ran
            report(name, status, output, ran, seconds, failed, times)
    return summarize(found, jobs, start, tests, times, failed)


def child(name, output):
    """Runs in the forked child: one module, its output in `output`, then exits with unittest's status."""
    code = 1
    try:
        os.dup2(output.fileno(), 1)
        os.dup2(output.fileno(), 2)
        # The subprocess runner ran the module from ROOT; a fork keeps whatever directory this was started in.
        os.chdir(ROOT)
        # A script's sys.path starts with its own directory; `python -c` starts with the working directory (ROOT).
        here = os.path.dirname(os.path.abspath(__file__))
        sys.path[:] = ["" if entry == here else entry for entry in sys.path]
        # The namespace `python -c` hands the module: __main__ holds only what LOAD imports, argv is its own.
        main = types.ModuleType("__main__")
        sys.modules["__main__"] = main
        sys.argv = ["-c", name]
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


def spawn(name):
    """Fork a child running one module; returns the handle `finish` reads."""
    output = tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace")
    sys.stdout.flush()
    sys.stderr.flush()
    start = time.monotonic()
    pid = os.fork()
    if pid == 0:
        child(name, output)
    return pid, name, start, output


def finish(handle, status):
    _pid, name, start, output = handle
    output.seek(0)
    text = output.read()
    output.close()
    ran = RAN.search(text)
    return name, os.waitstatus_to_exitcode(status), text, int(ran.group(1)) if ran else 0, time.monotonic() - start


def fork_all(found, jobs):
    """`run_all` with one forked child per module: same scheduling, no interpreter or common-import startup."""
    start = time.monotonic()
    failed, tests, times = [], 0, []
    pending, running = list(found), {}
    try:
        while pending or running:
            while pending and len(running) < jobs:
                handle = spawn(pending.pop(0)[0])
                running[handle[0]] = handle
            pid, status = os.wait()
            handle = running.pop(pid)
            name, code, output, ran, seconds = finish(handle, status)
            tests += ran
            report(name, code, output, ran, seconds, failed, times)
    except BaseException:
        for pid, _name, _start, output in running.values():
            output.close()
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)
        raise
    return summarize(found, jobs, start, tests, times, failed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="modules at a time (default: every core)")
    args = parser.parse_args()
    # The biggest files first, so a long module doesn't start last and finish alone.
    found = sorted(modules(ROOT / "tests"), key=lambda module: (-module[1].stat().st_size, module[0]))
    if hasattr(os, "fork"):
        preload()
        return fork_all(found, args.jobs)
    return run_all(found, args.jobs)


if __name__ == "__main__":
    sys.exit(main())
