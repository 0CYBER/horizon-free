"""Offline CLI tests for launcher benchmark comparisons."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


TOOL = Path(__file__).resolve().parents[1] / "tools" / "launcher_perf.py"
VALID_RUN = {"load": {"samples": [10, 12], "median": 11}}
EMPTY_PHASE = {"samples": [], "median": None}


def write_run(root, name, doc):
    (root / f"{name}.stdout").write_text(json.dumps(doc), encoding="utf-8")
    (root / f"{name}.exit").write_text("0\n", encoding="utf-8")


def compare(root, *args):
    return subprocess.run(
        [sys.executable, str(TOOL), "--from-results", str(root), *args],
        capture_output=True, text=True, timeout=30,
    )


class LauncherPerfTests(unittest.TestCase):
    def test_callgrind_requires_an_instruction_total_on_each_side(self):
        profile = "positions: line\nevents: Ir\nfn=example\n10 100\n"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for side in ("base", "branch"):
                write_run(root, f"pair1-{side}", VALID_RUN)
                (root / f"callgrind-{side}.exit").write_text("0\n")
                (root / f"callgrind-{side}.out").write_text(profile + "summary: 100\n")

            result = compare(root, "--callgrind")
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            report = json.loads((root / "comparison.json").read_text())
            self.assertEqual(report["callgrind"]["callgrind"]["delta_pct"], 0.0)

            (root / "callgrind-branch.out").write_text(profile)
            result = compare(root, "--callgrind")
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
            self.assertIn("callgrind-branch.out", result.stdout)
            report = json.loads((root / "comparison.json").read_text())
            self.assertEqual(report["exit_code"], 2)
            comparison = report["callgrind"]["callgrind"]
            self.assertEqual(comparison["base_ir"], 100)
            self.assertIsNone(comparison["branch_ir"])
            self.assertIsNone(comparison["delta_pct"])

    def test_comparison_reads_sidecars_in_a_directory_with_a_stdout_suffix(self):
        with tempfile.TemporaryDirectory() as folder:
            results = Path(folder) / "capture.stdout"
            results.mkdir()
            for side, sample, status in (("base", 100, 0), ("branch", 25, 7)):
                stem = results / f"pair1-{side}"
                stem.with_suffix(".stdout").write_text(json.dumps({"startup": {"samples": [sample], "median": sample}}))
                stem.with_suffix(".wall").write_text("0.25\n")
                stem.with_suffix(".exit").write_text(f"{status}\n")

            run = subprocess.run([sys.executable, str(TOOL), "--from-results", str(results)],
                                 capture_output=True, text=True, timeout=15)
            self.assertEqual(run.returncode, 2, run.stdout + run.stderr)
            self.assertIn("pair1-branch.stdout exited with status 7", run.stdout + run.stderr)
            report = json.loads((results / "comparison.json").read_text())
            self.assertEqual(report["base"]["wall"]["samples"], [0.25])
            self.assertEqual(report["branch"]["wall"]["samples"], [])
            self.assertIsNone(report["phases"]["startup"]["delta_pct"])

    def test_rejects_a_run_without_samples_among_valid_pairs(self):
        for empty_run in ({}, {"load": EMPTY_PHASE}, []):
            with self.subTest(empty_run=empty_run), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                for name in ("pair1-base", "pair1-branch", "pair10-base"):
                    write_run(root, name, VALID_RUN)
                write_run(root, "pair10-branch", empty_run)

                result = compare(root)

                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("pair10-branch.stdout", result.stdout)
                self.assertIn("no phase samples", result.stdout)
                report = json.loads((root / "comparison.json").read_text(encoding="utf-8"))
                self.assertEqual(report["exit_code"], 2)
                phase = report["phases"]["load"]
                self.assertEqual(phase["base"]["samples"], [10, 12, 10, 12])
                self.assertEqual(phase["branch"]["samples"], [10, 12])

    def test_reports_malformed_samples_and_preserves_valid_phases(self):
        for malformed in (3, [5, None], [True], [float("inf")]):
            with self.subTest(malformed=malformed), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write_run(root, "pair1-base", dict(VALID_RUN, save={"samples": [20], "median": 20}))
                write_run(root, "pair1-branch", dict(VALID_RUN, save={"samples": malformed, "median": None}))

                result = compare(root)

                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("pair1-branch.stdout", result.stdout)
                self.assertIn("malformed samples", result.stdout)
                report = json.loads((root / "comparison.json").read_text(encoding="utf-8"))
                self.assertEqual(report["exit_code"], 2)
                self.assertEqual(report["phases"]["load"]["branch"]["samples"], [10, 12])
                self.assertIsNone(report["phases"]["save"]["branch"])

    def test_reports_no_delta_for_an_empty_phase_in_an_otherwise_valid_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_run(root, "pair1-base", dict(VALID_RUN, save={"samples": [20], "median": 20}))
            write_run(root, "pair1-branch", dict(VALID_RUN, save=EMPTY_PHASE))

            result = compare(root)

            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            report = json.loads((root / "comparison.json").read_text(encoding="utf-8"))
            self.assertEqual(report["exit_code"], 0)
            self.assertEqual(report["phases"]["load"]["delta_pct"], 0.0)
            self.assertEqual(report["phases"]["save"]["branch"]["samples"], [])
            self.assertIsNone(report["phases"]["save"]["delta_pct"])

    def test_keeps_hash_error_precedence(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_run(root, "pair1-base", dict(VALID_RUN, output_hash="base"))
            write_run(root, "pair1-branch", dict(VALID_RUN, output_hash="branch"))
            write_run(root, "pair2-branch", {})

            result = compare(root)
            self.assertEqual(result.returncode, 4, result.stdout + result.stderr)

            result = compare(root, "--allow-hash-change")
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)

            write_run(root, "pair2-branch", {"output_hash": "changed"})
            result = compare(root, "--allow-hash-change")
            self.assertEqual(result.returncode, 3, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
