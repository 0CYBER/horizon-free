"""tools/cpu_bench_compare.py and tools/cpu_bench_callgrind.py verdict/parse logic (no box is used)."""

import sys
import tempfile
import unittest
from pathlib import Path

_saved_path = sys.path[:]
from tools import cpu_bench_callgrind as callgrind  # noqa: E402
from tools import cpu_bench_compare as compare  # noqa: E402
sys.path[:] = _saved_path  # importing must not leave tools/ shadowing unittest discovery


def compare_cfg(**kw):
    cfg = {
        "pairs": 4,
        "metric_regex": r"metric=(?P<value>[0-9.]+)",
        "checksum_regex": r"checksum=(?P<value>\S+)",
    }
    cfg.update(kw)
    return cfg


def write_compare_run(runs, pair, side, n, metric, checksum="abc", exit_code=0):
    runs.mkdir(parents=True, exist_ok=True)
    stem = f"pair{pair}-{side}-{n}"
    text = f"metric={metric}\n"
    if checksum is not None:
        text += f"checksum={checksum}\n"
    (runs / f"{stem}.out").write_text(text)
    (runs / f"{stem}.exit").write_text(f"{exit_code}\n")
    return stem


def write_compare_results(root, base=100, branch=90, base_by_pair=None, branch_by_pair=None,
                          checksum_base="abc", checksum_branch="abc", failed=()):
    runs = root / "runs"
    for pair in range(1, 5):
        base_metric = (base_by_pair or {}).get(pair, base)
        branch_metric = (branch_by_pair or {}).get(pair, branch)
        for n in (1, 2):
            write_compare_run(runs, pair, "base", n, base_metric, checksum_base,
                              1 if (pair, "base", n) in failed else 0)
            write_compare_run(runs, pair, "branch", n, branch_metric, checksum_branch,
                              1 if (pair, "branch", n) in failed else 0)
    return root


class CompareAnalyzeTests(unittest.TestCase):
    def test_win_when_every_pair_lower_beyond_spread_and_oracle_agrees(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = compare.analyze(write_compare_results(Path(tmp)), compare_cfg())
        self.assertEqual(summary["verdict"], "WIN")
        self.assertTrue(summary["complete_evidence"])
        self.assertTrue(summary["oracle_checksum_identical"])

    def test_checksum_mismatch_gates_win(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = compare.analyze(
                write_compare_results(Path(tmp), checksum_branch="xyz"), compare_cfg())
        self.assertEqual(summary["verdict"], "INCONCLUSIVE (checksum oracle mismatch)")
        self.assertTrue(summary["complete_evidence"])
        self.assertFalse(summary["oracle_checksum_identical"])
        self.assertEqual(summary["checksums"], ["abc", "xyz"])

    def test_missing_checksum_reading_gates_win(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = write_compare_results(Path(tmp))
            stem = "pair1-branch-1"
            (root / "runs" / f"{stem}.out").write_text("metric=90\n")
            summary = compare.analyze(root, compare_cfg())
        self.assertEqual(summary["verdict"], "INCONCLUSIVE (checksum oracle unavailable)")
        self.assertIsNone(summary["oracle_checksum_identical"])

    def test_failed_run_is_excluded_and_evidence_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = compare.analyze(
                write_compare_results(Path(tmp), failed={(2, "branch", 1)}), compare_cfg())
        self.assertEqual(summary["verdict"], "INCONCLUSIVE (incomplete evidence)")
        self.assertFalse(summary["complete_evidence"])
        self.assertEqual(summary["failed_runs"], ["pair2-branch-1"])
        self.assertEqual(summary["valid_runs"], 15)

    def test_within_spread_is_not_a_win(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for pair in range(1, 5):
                write_compare_run(root / "runs", pair, "base", 1, 80)
                write_compare_run(root / "runs", pair, "base", 2, 120)
                write_compare_run(root / "runs", pair, "branch", 1, 79)
                write_compare_run(root / "runs", pair, "branch", 2, 81)
            summary = compare.analyze(root, compare_cfg())
        self.assertEqual(summary["verdict"], "INCONCLUSIVE (within spread)")
        self.assertTrue(summary["complete_evidence"])

    def test_no_win_when_a_pair_is_not_lower(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = compare.analyze(
                write_compare_results(Path(tmp), branch_by_pair={4: 110}), compare_cfg())
        self.assertEqual(summary["verdict"], "NO WIN")


def write_callgrind(path, summary_ir, body="fn=foo\n10 1\n"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"events: Ir\nsummary: {summary_ir}\n{body}")


def write_callgrind_compare(root, base_ir=1000, branch_ir=900, base_exit=0, branch_exit=0,
                            base_checksum="abc", branch_checksum="abc"):
    write_callgrind(root / "callgrind-base.out.111", base_ir, "fn=foo\n10 100\n")
    write_callgrind(root / "callgrind-branch.out.222", branch_ir, "fn=foo\n10 90\n")
    (root / "exit-base.txt").write_text(f"{base_exit}\n")
    (root / "exit-branch.txt").write_text(f"{branch_exit}\n")
    (root / "stdout-base.txt").write_text(
        f"checksum={base_checksum}\n" if base_checksum is not None else "no checksum here\n")
    (root / "stdout-branch.txt").write_text(
        f"checksum={branch_checksum}\n" if branch_checksum is not None else "no checksum here\n")
    return {"mode": "compare", "checksum_regex": r"checksum=(?P<value>\S+)"}


class CallgrindParseTests(unittest.TestCase):
    def test_parse_compressed_positions_and_file_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "callgrind.out.1"
            path.write_text(
                "events: Ir Dr\n"
                "summary: 300 999\n"
                "fn=(1) foo\n"
                "fi=foo.rs\n"
                "10 100\n"
                "* 50\n"
                "+2 30\n"
                "-1 20\n"
                "fe=bar.rs\n"
                "+1 40\n"
                "cfn=(2) bar\n"
                "calls=1 0\n"
                "20 999\n"
                "fn=(2)\n"
                "5 60\n"
                "cob=0\n"
                "7 999\n"
                "summary: 1 2\n"
            )
            summary, funcs = callgrind.parse_callgrind_file(path)
        self.assertEqual(summary, 300)
        self.assertEqual(funcs, {"foo": 240, "bar": 60})

    def test_collect_ir_sums_files_and_aggregates_functions(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_callgrind(root / "callgrind-base.out.1", 100, "fn=foo\n10 70\nfn=bar\n10 30\n")
            write_callgrind(root / "callgrind-base.out.2", 50, "fn=foo\n10 10\n")
            total, top = callgrind.collect_ir(root, "base")
            missing_total, missing_top = callgrind.collect_ir(root, "branch")
        self.assertEqual(total, 150)
        self.assertEqual(top, [("foo", 80), ("bar", 30)])
        self.assertIsNone(missing_total)
        self.assertEqual(missing_top, [])


class CallgrindAnalyzeTests(unittest.TestCase):
    def test_win_when_ir_drops_and_checksum_agrees(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            summary = callgrind.analyze(root, write_callgrind_compare(root))
        self.assertEqual(summary["verdict"], "WIN (Ir drop)")
        self.assertEqual(summary["delta_ir"], -100)
        self.assertTrue(summary["oracle_checksum_identical"])

    def test_checksum_mismatch_gates_win(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            summary = callgrind.analyze(root, write_callgrind_compare(root, branch_checksum="xyz"))
        self.assertEqual(summary["verdict"], "INCONCLUSIVE (checksum oracle mismatch)")
        self.assertEqual(summary["delta_ir"], -100)
        self.assertFalse(summary["oracle_checksum_identical"])

    def test_missing_checksum_reading_gates_win(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            summary = callgrind.analyze(root, write_callgrind_compare(root, branch_checksum=None))
        self.assertEqual(summary["verdict"], "INCONCLUSIVE (checksum oracle unavailable)")
        self.assertIsNone(summary["oracle_checksum_identical"])

    def test_nonzero_exit_is_incomplete_not_a_win(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            summary = callgrind.analyze(root, write_callgrind_compare(root, branch_exit=3))
        self.assertTrue(summary["verdict"].startswith("INCOMPLETE"))
        self.assertEqual(summary["delta_ir"], -100)

    def test_profile_all_excludes_partial_profiles_from_ranking(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixtures = [
                ("gen_light_bench", 1000, 0),
                ("chunk_load_bench", 500, 139),
                ("model_library_bench", 2000, 0),
                ("pack_load_bench", None, None),
            ]
            for i, (name, ir, exit_code) in enumerate(fixtures):
                label = f"preset{i}-{name}"
                if ir is not None:
                    write_callgrind(root / f"callgrind-{label}.out.1", ir)
                if exit_code is not None:
                    (root / f"exit-{label}.txt").write_text(f"{exit_code}\n")
            summary = callgrind.analyze(root, {"mode": "profile-all"})
        self.assertEqual([r["bench"] for r in summary["ranked_by_ir"]],
                         ["model_library_bench", "gen_light_bench"])
        self.assertEqual(summary["total_ir"], 3000)
        self.assertEqual({r["bench"] for r in summary["partial_profiles"]},
                         {"chunk_load_bench", "pack_load_bench"})
        self.assertAlmostEqual(summary["ranked_by_ir"][0]["share_pct"], 200.0 / 3)
        self.assertIsNone(summary["partial_profiles"][0]["share_pct"])

    def test_profile_all_rejects_compare_only_options(self):
        for argv in (
            ["--profile-all", "--base-ref", "abc123"],
            ["--profile-all", "--checksum-regex", r"checksum=(?P<value>\S+)"],
            ["--profile-all", "--no-require-differ"],
        ):
            with self.subTest(argv=argv), self.assertRaises(SystemExit):
                callgrind.main(argv)


if __name__ == "__main__":
    unittest.main()
