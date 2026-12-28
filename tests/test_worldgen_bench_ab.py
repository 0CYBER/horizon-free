"""Offline CLI checks for the worldgen A/B benchmark."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


TOOL = Path(__file__).resolve().parents[1] / "tools" / "worldgen_bench_ab.py"
OUTPUT_HASH = "a" * 64


def analyze(results):
    return subprocess.run(
        [sys.executable, str(TOOL), "--analyze-only", str(results)],
        capture_output=True,
        text=True,
    )


class AnalyzeOnlyTests(unittest.TestCase):
    def test_callgrind_metadata_requires_instruction_counts_for_both_arms(self):
        with tempfile.TemporaryDirectory() as tmp:
            results = Path(tmp)
            for arm, ir in (("base", 100), ("branch", 90)):
                (results / f"callgrind-{arm}.meta.json").write_text(json.dumps({
                    "arm": arm, "exit_code": 0, "output_sha256": OUTPUT_HASH,
                }), encoding="utf-8")
                (results / f"callgrind-{arm}.json").write_text(json.dumps({
                    "tool": "callgrind", "ir_total": ir,
                }), encoding="utf-8")

            complete = analyze(results)
            self.assertEqual(complete.returncode, 0, complete.stderr)
            self.assertIn("Ir delta (branch-base): -10 (-10.00%)", complete.stdout)

            for arm in ("base", "branch"):
                (results / f"callgrind-{arm}.json").unlink()
                with self.subTest(removed_through=arm):
                    incomplete = analyze(results)
                    self.assertEqual(incomplete.returncode, 1, incomplete.stdout + incomplete.stderr)
                    self.assertIn("callgrind JSON missing for an arm", incomplete.stdout)

    def test_wall_only_results_need_no_callgrind_measurements(self):
        with tempfile.TemporaryDirectory() as tmp:
            results = Path(tmp)
            for seq, (arm, wall_s) in enumerate((("base", 1.0), ("branch", 0.9))):
                stem = f"{seq}-{arm}"
                (results / f"{stem}.meta.json").write_text(json.dumps({
                    "arm": arm, "seq": seq, "exit_code": 0, "output_sha256": OUTPUT_HASH,
                }), encoding="utf-8")
                (results / f"{stem}.stdout").write_text(
                    "BENCH " + json.dumps({"wall_s": wall_s, "chunks": 1}),
                    encoding="utf-8",
                )
            wall = analyze(results)

        self.assertEqual(wall.returncode, 0, wall.stdout + wall.stderr)
        self.assertIn("branch vs base median ns/chunk delta -10.00%", wall.stdout)
        self.assertNotIn("callgrind JSON missing", wall.stdout)


    def test_incomplete_wall_repeat_rejects_unpaired_comparison(self):
        with tempfile.TemporaryDirectory() as tmp:
            results = Path(tmp)
            for seq, (arm, wall_s) in enumerate((
                    ("base", 1.0), ("branch", 0.9), ("branch", 1.2), ("base", 1.01))):
                stem = f"{seq}-{arm}"
                (results / f"{stem}.meta.json").write_text(json.dumps({
                    "arm": arm, "seq": seq, "exit_code": 0, "output_sha256": OUTPUT_HASH,
                }), encoding="utf-8")
                (results / f"{stem}.stdout").write_text(
                    "BENCH " + json.dumps({"wall_s": wall_s, "chunks": 1}),
                    encoding="utf-8",
                )
            complete = analyze(results)
            self.assertEqual(complete.returncode, 0, complete.stdout + complete.stderr)
            missing = results / "2-branch.stdout"
            for contents in ("", "partial BENCH log with no measurement row"):
                with self.subTest(contents=contents):
                    missing.write_text(contents, encoding="utf-8")
                    incomplete = analyze(results)
                    self.assertEqual(incomplete.returncode, 1, incomplete.stdout + incomplete.stderr)
                    self.assertIn("no wall measurements parsed for arm=branch seq=2", incomplete.stdout)
            missing.unlink()
            absent = analyze(results)
            self.assertEqual(absent.returncode, 1, absent.stdout + absent.stderr)
            self.assertIn("no wall measurements parsed for arm=branch seq=2", absent.stdout)
            self.assertNotIn("Traceback", absent.stderr)


    def test_partial_or_duplicate_wall_phase_rejects_unpaired_comparison(self):
        with tempfile.TemporaryDirectory() as tmp:
            results = Path(tmp)
            for seq, arm in enumerate(("base", "branch", "branch", "base")):
                stem = f"{seq}-{arm}"
                (results / f"{stem}.meta.json").write_text(json.dumps({
                    "arm": arm, "seq": seq, "exit_code": 0, "output_sha256": OUTPUT_HASH,
                }), encoding="utf-8")
                rows = [{"phase": phase, "wall_s": wall, "chunks": 10}
                        for phase, wall in (("generate", 1.0), ("decorate", 2.0))]
                (results / f"{stem}.stdout").write_text(
                    "\n".join("BENCH " + json.dumps(row) for row in rows) + "\n",
                    encoding="utf-8",
                )
            complete = analyze(results)
            self.assertEqual(complete.returncode, 0, complete.stdout + complete.stderr)
            repeated = results / "2-branch.stdout"
            rows = repeated.read_text(encoding="utf-8").splitlines()
            for variant in (rows[:1], rows + rows[1:]):
                with self.subTest(rows=len(variant)):
                    repeated.write_text("\n".join(variant) + "\n", encoding="utf-8")
                    incomplete = analyze(results)
                    self.assertEqual(incomplete.returncode, 1, incomplete.stdout + incomplete.stderr)
                    self.assertIn("wall phase counts differ for arm=branch seq=2", incomplete.stdout)


if __name__ == "__main__":
    unittest.main()
