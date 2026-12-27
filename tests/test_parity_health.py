"""Tests for the parity-health dashboard."""
import io
import json
import contextlib
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from tools.ci.ignored_tests import Row
from tools.parity_health import (aggregate, inventory_harnesses, main,
                            normalize_aggregate, normalize_marks, render)


def _row(package, test, reference, mark=None, file="ignored-tests/x.txt",
         reason=None):
    return Row(package, test, reference, mark, file, reason)


class Aggregate(unittest.TestCase):
    def _rows(self):
        return [
            _row("horizon-client", "a", "lib", "daily",
                 "ignored-tests/daily-horizon-client.txt", "slow"),
            _row("horizon-client", "b", "lib", "daily",
                 "ignored-tests/daily-horizon-client.txt", "slow"),
            _row("horizon-world", "c", "issue-1", None,
                 "ignored-tests/issue-1.txt"),
            _row("horizon-client", "d", "lib", "manual",
                 "ignored-tests/manual-x.txt"),
        ]

    def test_counts_rows_files_marks_packages_and_topics(self):
        agg = aggregate(self._rows())
        self.assertEqual(agg["total_rows"], 4)
        self.assertEqual(agg["total_files"], 3)
        self.assertEqual(agg["by_mark"]["daily"], 2)
        self.assertEqual(agg["by_mark"]["manual"], 1)
        self.assertEqual(agg["by_mark"][None], 1)
        self.assertEqual(agg["by_package"]["horizon-client"], 3)
        self.assertEqual(agg["by_package"]["horizon-world"], 1)
        # Topics are topic (file stem), most rows first, with a mark split.
        self.assertEqual(agg["topics"][0]["topic"], "daily-horizon-client")
        self.assertEqual(agg["topics"][0]["rows"], 2)
        self.assertEqual(agg["topics"][0]["by_mark"], {"daily": 2})


class Inventory(unittest.TestCase):
    def test_counts_from_a_known_fixture(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "test_alpha_parity.py").write_text("", encoding="utf-8")
            (root / "test_beta_parity.py").write_text("", encoding="utf-8")
            (root / "gamma_corpus.py").write_text("", encoding="utf-8")
            inv = inventory_harnesses(root)
        self.assertEqual(inv["parity_count"], 2)
        self.assertEqual(inv["corpus_count"], 1)
        self.assertEqual(inv["parity_topics"], ["alpha", "beta"])
        self.assertEqual(inv["corpus_topics"], ["gamma"])

    def test_counts_real_harnesses_and_corpus_scripts(self):
        inv = inventory_harnesses()
        self.assertGreater(inv["parity_count"], 500)
        self.assertGreater(inv["corpus_count"], 50)
        # A known harness topic is present, stripped of its filename suffix.
        self.assertIn("redstone", inv["parity_topics"])


class NormalizeMarks(unittest.TestCase):
    def test_none_mark_becomes_a_string_key(self):
        self.assertEqual(normalize_marks({"daily": 3, None: 2}),
                         {"daily": 3, "known_failure": 2})

    def test_json_dumps_mixed_marks_without_error(self):
        import json as _json
        # The exact failure mode: sort_keys over mixed None/str keys.
        out = _json.dumps({"by_mark": normalize_marks({"daily": 3, None: 2})},
                          sort_keys=True)
        self.assertIn("known_failure", out)


class NormalizeAggregate(unittest.TestCase):
    def test_mixed_marks_in_topics_are_stringified(self):
        # A topic mixing a str mark (`daily`) and an unmarked row (None) must
        # be dumpable with sort_keys=True; None keys raise TypeError.
        agg = aggregate([
            _row("horizon-client", "a", "lib", "daily",
                 "ignored-tests/mixed.txt"),
            _row("horizon-client", "b", "lib", None,
                 "ignored-tests/mixed.txt"),
        ])
        # The raw aggregate keeps the unmarked row under the None key.
        self.assertEqual(agg["topics"][0]["by_mark"].get(None), 1)
        normalized = normalize_aggregate(agg)
        topic = normalized["topics"][0]
        self.assertEqual(topic["by_mark"]["daily"], 1)
        self.assertEqual(topic["by_mark"]["known_failure"], 1)
        # The whole aggregate dumps without error.
        import json as _json
        out = _json.dumps(normalized, sort_keys=True)
        self.assertIn("known_failure", out)


class Render(unittest.TestCase):
    def test_render_contains_the_key_sections(self):
        inv = {"parity_count": 750, "corpus_count": 118}
        agg = {
            "total_rows": 7918, "total_files": 1283,
            "by_mark": {"daily": 7730, "manual": 119, None: 5},
            "by_package": {"horizon-client": 5915, "horizon-world": 310},
            "topics": [
                {"topic": "daily-horizon-client-issue-4451", "rows": 2774,
                 "by_mark": {"daily": 2774}},
                {"topic": "daily-horizon-client-lib", "rows": 505,
                 "by_mark": {"daily": 505}},
            ],
        }
        text = render(inv, agg, top=10, packages=10)
        self.assertIn("Parity test inventory", text)
        self.assertIn("750 parity", text)
        self.assertIn("7918 rows across 1283 files", text)
        self.assertIn("Ignored rows by mark:", text)
        self.assertIn("Ignored rows by package", text)
        # The ranking is a test inventory, not "unfinished work".
        self.assertIn("Test inventory by topic", text)
        self.assertNotIn("Hotspots", text)
        self.assertIn("must-pass, not backlog", text)
        self.assertIn("port_ledger.py", text)
        self.assertIn("daily-horizon-client-issue-4451", text)

    def test_a_daily_heavy_topic_is_inventory_not_backlog(self):
        # A topic with many passing daily rows and zero known failures must be
        # described as well-tested inventory, never as outstanding work.
        inv = {"parity_count": 10, "corpus_count": 0}
        agg = {
            "total_rows": 300, "total_files": 1,
            "by_mark": {"daily": 300},
            "by_package": {"horizon-client": 300},
            "topics": [
                {"topic": "well-tested-area", "rows": 300,
                 "by_mark": {"daily": 300}},
            ],
        }
        text = render(inv, agg, top=10, packages=10)
        self.assertIn("well-tested-area", text)
        self.assertIn("daily 300", text)
        # It is framed as inventory with the must-pass note, not as a gap.
        self.assertIn("Test inventory by topic", text)
        self.assertIn("must-pass, not backlog", text)
        self.assertNotIn("gap", text.lower())


class Main(unittest.TestCase):
    def _run(self, argv):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = main(argv)
        return code, out.getvalue()

    def _run_with_dir(self, argv, tools_dir):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = main(argv, tools_dir=tools_dir)
        return code, out.getvalue()

    def test_text_runs_and_exits_zero(self):
        code, out = self._run(["--top", "3", "--packages", "3"])
        self.assertEqual(code, 0)
        self.assertIn("Parity test inventory", out)
        self.assertIn("Test inventory by topic", out)

    def test_json_harness_counts_are_literal_from_a_fixture(self):
        # Independent expected values: a temp tools dir with known filenames,
        # not derived from the discovery function's own output.
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "test_one_parity.py").write_text("", encoding="utf-8")
            (root / "two_corpus.py").write_text("", encoding="utf-8")
            code, out = self._run_with_dir(["--json"], root)
        self.assertEqual(code, 0)
        data = json.loads(out)
        self.assertEqual(data["harnesses"]["parity_count"], 1)
        self.assertEqual(data["harnesses"]["corpus_count"], 1)
        # by_mark keys are strings even with mixed marks.
        self.assertTrue(all(isinstance(k, str)
                            for k in data["ignored"]["by_mark"]))

    def test_json_is_valid(self):
        code, out = self._run(["--json"])
        self.assertEqual(code, 0)
        data = json.loads(out)
        self.assertGreater(data["ignored"]["total_rows"], 0)
        self.assertIn("by_mark", data["ignored"])
        self.assertIn("topics", data["ignored"])


if __name__ == "__main__":
    unittest.main()
