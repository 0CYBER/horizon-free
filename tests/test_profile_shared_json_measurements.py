"""Admission regression for profile_shared_json measurements.

A standalone executable fixture prints child-reported measurement lines; the
real profiler CLI runs it through --variant. Invalid samples (NaN, infinity,
negative, malformed, missing required) must exit nonzero with a diagnostic that
names the binary, mode and field, and must leave an existing report untouched.
Valid zero/finite samples must produce a report a strict JSON decoder accepts.
No game, game data or network is involved.
"""
import json
import math
import os
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

from tools import profile_shared_json as profile

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "profile_shared_json.py"

FIXTURE = f"""#!{sys.executable}
import os, sys
sys.stdout.write(os.environ.get("PROFILE_FIXTURE_LINES", ""))
"""

class HostFallbackTests(unittest.TestCase):
    """No wait4/getloadavg on this host (Windows): the tool still answers, minus rusage."""

    def test_load_average_is_none_without_getloadavg(self):
        with mock.patch.object(os, "getloadavg", None, create=True):
            self.assertIsNone(profile.load_average())

    def test_load_average_delegates_to_getloadavg(self):
        with mock.patch.object(os, "getloadavg", lambda: (1.0, 2.0, 3.0), create=True):
            self.assertEqual(profile.load_average(), (1.0, 2.0, 3.0))

    @unittest.skipUnless(os.name == "nt", "exercises the native Windows profiler subprocess")
    def test_gameplay_decode_reports_both_phases_without_load_average(self):
        with tempfile.TemporaryDirectory() as name:
            scratch = Path(name)
            resources = scratch / "resources"
            resources.mkdir()
            binary = scratch / "probe.cmd"
            binary.write_bytes(b'@echo off\r\nif "%~2"=="validate" (echo phase_ms=5) else (echo phase_ms=2)\r\n'
                               b'echo total_ms=8\r\n')
            tool = ROOT / "tools" / "profile_gameplay_decode.py"
            result = subprocess.run([sys.executable, tool, "--binary", binary, "--resources", resources,
                                     "--repeats", "1"], cwd=scratch, capture_output=True, encoding="utf-8", timeout=20)
            self.assertEqual(result.returncode, 0, result.stderr)
            report = json.loads(result.stdout)
            self.assertEqual(report["load_averages_before_after"], [None, None])
            for mode, phase in (("validate", 5.0), ("typed", 2.0)):
                self.assertEqual(report["metrics"][mode]["phase_ms"]["samples"], [phase])
                self.assertEqual(report["metrics"][mode]["total_ms"]["samples"], [8.0])

    def test_run_without_wait4_omits_rusage_measurements(self):
        class FakePopen:
            def __init__(self, argv, stdout=None, stderr=None):
                self.pid = 4242
                self.returncode = None
                stdout.write("phase_ms=1.5\ntotal_ms=3.25\n")
                stdout.flush()

            def wait(self):
                self.returncode = 0
                return 0

        with mock.patch.object(os, "wait4", None, create=True), \
                mock.patch.object(profile.subprocess, "Popen", FakePopen):
            result = profile.run(Path("fixture"), Path("resources"), "deferred")
        self.assertEqual(result, {"phase_ms": 1.5, "total_ms": 3.25})

    def test_run_without_wait4_reports_child_stderr(self):
        class FakePopen:
            def __init__(self, argv, stdout=None, stderr=None):
                self.pid = 4242
                self.returncode = None
                stderr.write(b"FATAL_DIAGNOSTIC\n")
                stderr.flush()

            def wait(self):
                self.returncode = 7
                return 7

        with mock.patch.object(os, "wait4", None, create=True), \
                mock.patch.object(profile.subprocess, "Popen", FakePopen):
            with self.assertRaises(RuntimeError) as raised:
                profile.run(Path("fixture"), Path("resources"), "deferred")
        self.assertIn("FATAL_DIAGNOSTIC", str(raised.exception))


class PeakRssUnitTests(unittest.TestCase):
    """`ru_maxrss` is bytes on macOS and KiB on Linux; the report is KiB on both (#29905)."""

    def run_with_peak(self, platform, ru_maxrss):
        class FakePopen:
            def __init__(self, argv, stdout=None, stderr=None):
                self.pid = 4242
                self.returncode = None
                stdout.write("phase_ms=1.5\ntotal_ms=3.25\n")
                stdout.flush()

        usage = mock.Mock(ru_utime=0.5, ru_stime=0.25, ru_maxrss=ru_maxrss)
        with mock.patch.object(os, "wait4", lambda pid, options: (pid, 0, usage), create=True), \
                mock.patch.object(os, "waitstatus_to_exitcode", lambda status: 0, create=True), \
                mock.patch.object(profile.sys, "platform", platform), \
                mock.patch.object(profile.subprocess, "Popen", FakePopen):
            return profile.run(Path("fixture"), Path("resources"), "deferred")["peak_rss_kib"]

    def test_the_same_64_mib_peak_reads_as_65536_kib_on_macos_and_linux(self):
        self.assertEqual(self.run_with_peak("darwin", 64 * 1024 * 1024), 65536)
        self.assertEqual(self.run_with_peak("linux", 64 * 1024), 65536)


SENTINEL = "SENTINEL_REPORT_MUST_NOT_CHANGE\n"


def strict_loads(raw):
    """Decode JSON, rejecting nonstandard NaN/Infinity tokens outright."""
    def reject_constant(token):
        raise AssertionError(f"nonstandard JSON token {token!r} in report")

    def finite_float(text):
        value = float(text)
        if not math.isfinite(value):
            raise AssertionError(f"non-finite number {text!r} in report")
        return value

    return json.loads(raw, parse_constant=reject_constant, parse_float=finite_float)


def all_finite_nonnegative(value):
    if isinstance(value, bool):
        return True
    if isinstance(value, (int, float)):
        return math.isfinite(value) and value >= 0
    if isinstance(value, list):
        return all(all_finite_nonnegative(item) for item in value)
    if isinstance(value, dict):
        return all(all_finite_nonnegative(item) for item in value.values())
    return True


@unittest.skipUnless(hasattr(os, "wait4"),
                     "cpu_ms/peak_rss_kib are wait4 rusage measurements, which Windows lacks")
class MeasurementAdmissionTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.dir = Path(temporary.name)
        self.resources = self.dir / "res"
        self.resources.mkdir()
        self.binary = self.dir / "fixture.py"
        self.binary.write_text(FIXTURE)
        self.binary.chmod(0o755)
        self.report = self.dir / "report.json"
        self.env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1", TMPDIR="/tmp/opencode")

    def profile(self, lines):
        env = dict(self.env, PROFILE_FIXTURE_LINES=lines)
        return subprocess.run(
            [sys.executable, str(TOOL), "--resources", str(self.resources),
             "--repeats", "1", "--variant", f"fix={self.binary}@deferred",
             "--output", str(self.report)],
            capture_output=True, text=True, env=env, timeout=30,
        )

    def runtime_error_line(self, proc):
        diagnostics = [line for line in proc.stderr.splitlines()
                       if line.startswith("RuntimeError:")]
        self.assertTrue(diagnostics, f"no RuntimeError diagnostic: {proc.stderr[-1500:]}")
        return diagnostics[-1]

    def test_invalid_measurement_matrix_is_rejected_without_touching_report(self):
        cases = [
            ("phase_ms=nan\ntotal_ms=2.0\n", "phase_ms", "not finite"),
            ("phase_ms=inf\ntotal_ms=2.0\n", "phase_ms", "not finite"),
            ("phase_ms=-1\ntotal_ms=2.0\n", "phase_ms", "negative"),
            ("phase_ms=abc\ntotal_ms=2.0\n", "phase_ms", "not numeric"),
            ("phase_ms=1=2\ntotal_ms=2.0\n", "phase_ms", "not numeric"),
            ("phase_ms=1.5\ntotal_ms=nan\n", "total_ms", "not finite"),
            ("phase_ms=1.5\ntotal_ms=inf\n", "total_ms", "not finite"),
            ("phase_ms=1.5\ntotal_ms=-0.25\n", "total_ms", "negative"),
            ("phase_ms=1.5\ntotal_ms=2.0\nfacts_ms=nan\n", "facts_ms", "not finite"),
            ("phase_ms=1.5\ntotal_ms=2.0\nfacts_ms=inf\n", "facts_ms", "not finite"),
            ("phase_ms=1.5\ntotal_ms=2.0\nfacts_ms=-5\n", "facts_ms", "negative"),
            ("phase_ms=1.5\ntotal_ms=2.0\nbehaviour_json_ms=-2.5\n",
             "behaviour_json_ms", "negative"),
            ("phase_ms=1.5\ntotal_ms=2.0\npost_rss_kib=-1\n", "post_rss_kib", "negative"),
            ("total_ms=2.0\n", "phase_ms", "missing"),
        ]
        for lines, field, reason in cases:
            with self.subTest(lines=lines):
                self.report.write_text(SENTINEL)
                proc = self.profile(lines)
                self.assertNotEqual(proc.returncode, 0,
                                    f"invalid measurement accepted: {lines!r}")
                diagnostic = self.runtime_error_line(proc)
                self.assertIn(field, diagnostic)
                self.assertIn("deferred", diagnostic)
                self.assertIn(str(self.binary), diagnostic)
                self.assertIn(reason, diagnostic)
                self.assertEqual(self.report.read_text(), SENTINEL)
                self.assertNotIn('"scope"', proc.stdout)

    def test_valid_zero_and_finite_samples_produce_strict_json(self):
        controls = [
            ("phase_ms=0\ntotal_ms=0\nfacts_ms=0\npost_rss_kib=0\n",
             {"phase_ms": 0.0, "total_ms": 0.0, "facts_ms": 0.0, "post_rss_kib": 0.0}),
            ("phase_ms=1.5\ntotal_ms=3.25\nbehaviour_json_ms=0.125\n",
             {"phase_ms": 1.5, "total_ms": 3.25, "behaviour_json_ms": 0.125}),
        ]
        for lines, expected in controls:
            with self.subTest(lines=lines):
                self.report.write_text(SENTINEL)
                proc = self.profile(lines)
                self.assertEqual(proc.returncode, 0,
                                 f"valid measurement rejected: {proc.stderr[-1500:]}")
                printed = strict_loads(proc.stdout)
                saved = strict_loads(self.report.read_text())
                self.assertEqual(printed, saved)
                self.assertTrue(all_finite_nonnegative(saved))
                metrics = saved["metrics"]["fix"]
                self.assertEqual(set(metrics),
                                 set(expected) | {"cpu_ms", "peak_rss_kib"})
                for field, value in expected.items():
                    stat = metrics[field]
                    self.assertEqual(stat["samples"], [value])
                    self.assertEqual(stat["median"], value)
                    self.assertEqual(stat["min"], value)
                    self.assertEqual(stat["max"], value)


if __name__ == "__main__":
    unittest.main()
