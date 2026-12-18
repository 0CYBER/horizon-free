import io
import json
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

from tools import parity_repeatability as repeatability

CHUNK_PROMOTION = {"scenario": "chunk_promotion", "seed": 12345, "prepromoted": False}


class FirstDifferenceTests(unittest.TestCase):
    def test_identical_json_has_no_difference(self):
        value = {"a": [1, {"b": 2}], "c": None}
        self.assertIsNone(repeatability.first_difference(value, json.loads(json.dumps(value))))

    def test_first_difference_names_path_and_both_values_in_sorted_key_order(self):
        left = {"z": 1, "a": {"deep": [0, 1, 2]}}
        right = {"z": 9, "a": {"deep": [0, 5, 2]}}
        where, field, x, y = repeatability.first_difference(left, right)
        self.assertEqual((where, field, x, y), ("<document>", "a.deep[1]", 1, 5))

    def test_a_missing_key_or_length_differs_at_its_path(self):
        self.assertEqual(repeatability.first_difference({"a": 1}, {"a": 1, "b": 2})[1], "b")
        self.assertEqual(repeatability.first_difference([1, 2], [1])[:2], ("<document>", "#len"))

    def test_tick_dumps_align_by_tick_and_name_the_first_differing_tick_and_field(self):
        def dump(ages):
            return [{"tick": i, "entities": [{"type": "minecraft:item", "Age": age}]} for i, age in enumerate(ages)]
        found = repeatability.first_difference(dump([0, 0, 0, 1]), dump([0, 0, 0, 0, 1]))
        self.assertEqual((found[0], found[1]), ("tick 3", "entities[0].Age"))
        self.assertEqual(found[2:], (1, 0))
        self.assertIsNone(repeatability.first_difference(dump([0, 1]), dump([0, 1])))

    def test_json_true_is_not_identical_to_one(self):
        self.assertIsNotNone(repeatability.first_difference({"on": True}, {"on": 1}))
        self.assertIsNone(repeatability.first_difference({"on": True}, {"on": True}))

    def test_mixed_int_and_str_ticks_do_not_raise_and_name_the_dimension(self):
        left = [{"tick": 1, "dimension": "minecraft:overworld", "v": 1}]
        right = [{"tick": "1", "dimension": "minecraft:overworld", "v": 1},
                 {"tick": 1, "dimension": "minecraft:overworld", "v": 2}]
        found = repeatability.first_difference(left, right)
        self.assertEqual(found[0], "tick 1 (minecraft:overworld)")

    def test_duplicate_tick_rows_are_not_collapsed(self):
        def row(age):
            return {"tick": 1, "entities": [{"Age": age}]}
        # A superseded duplicate row that differs must not hide behind the last row per tick.
        found = repeatability.first_difference([row(9), row(1)], [row(1)])
        self.assertEqual((found[0], found[1]), ("tick 1", "entities[0].Age"))
        self.assertEqual(found[2:], (9, 1))
        # Same duplicates on both sides still compare identical, and a count mismatch is named.
        self.assertIsNone(repeatability.first_difference([row(9), row(1)], [row(9), row(1)]))
        found = repeatability.first_difference([row(1), row(1)], [row(1)])
        self.assertEqual((found[0], found[1], found[2:]), ("tick 1", "#rows", (2, 1)))

    def test_tick_order_is_chronological_across_dimensions(self):
        def dump(overworld, nether):
            return [{"tick": 10, "dimension": "minecraft:nether", "v": nether},
                    {"tick": 1, "dimension": "minecraft:overworld", "v": overworld}]
        found = repeatability.first_difference(dump(1, 1), dump(2, 2))
        self.assertEqual(found[0], "tick 1 (minecraft:overworld)")

    def test_text_compares_by_line(self):
        found = repeatability.first_difference("one\ntwo\nthree", "one\n2\nthree")
        self.assertEqual(found, ("line 2", "<line>", "two", "2"))


class ArtifactFileTests(unittest.TestCase):
    def write_jsonl(self, tmp, name, rows):
        path = Path(tmp) / name
        path.write_text("".join(json.dumps(row) + "\n" for row in rows))
        return path

    def test_per_tick_jsonl_files_compare_by_tick_regardless_of_row_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            left = self.write_jsonl(tmp, "run1.jsonl", [
                {"tick": 2, "entities": [{"Age": 0}]},
                {"tick": 1, "entities": [{"Age": 0}]},
                {"tick": 3, "entities": [{"Age": 1}]},
            ])
            right = self.write_jsonl(tmp, "run2.jsonl", [
                {"tick": 3, "entities": [{"Age": 1}]},
                {"tick": 1, "entities": [{"Age": 0}]},
                {"tick": 2, "entities": [{"Age": 0}]},
            ])
            self.assertEqual(repeatability.compare_artifacts(left, right), (True, None))
            differing = self.write_jsonl(tmp, "run3.jsonl", [
                {"tick": 1, "entities": [{"Age": 0}]},
                {"tick": 2, "entities": [{"Age": 7}]},
                {"tick": 3, "entities": [{"Age": 1}]},
            ])
            identical, found = repeatability.compare_artifacts(left, differing)
            self.assertFalse(identical)
            self.assertEqual((found[0], found[1]), ("tick 2", "entities[0].Age"))
            self.assertEqual(found[2:], (0, 7))
            out = io.StringIO()
            with redirect_stdout(out):
                code = repeatability.main(["check", str(left), str(differing)])
            self.assertEqual(code, 1)
            self.assertIn("tick 2", out.getvalue())

    def test_plain_text_starting_with_a_bracket_compares_as_text(self):
        with tempfile.TemporaryDirectory() as tmp:
            left = Path(tmp) / "a.log"
            right = Path(tmp) / "b.log"
            left.write_text("[12:00:00] started\nline two\n")
            right.write_text("[12:00:00] started\nline two\n")
            self.assertEqual(repeatability.compare_artifacts(left, right), (True, None))
            right.write_text("[12:00:00] started\nline 2\n")
            identical, found = repeatability.compare_artifacts(left, right)
            self.assertFalse(identical)
            self.assertEqual(found, ("line 2", "<line>", "line two", "line 2"))


class VanillaCommandTests(unittest.TestCase):
    def test_fewer_than_two_runs_is_an_error_not_a_vacuous_pass(self):
        for runs in ("0", "1", "-1"):
            with redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as caught:
                    repeatability.main(["vanilla", "--runs", runs])
            self.assertEqual(caught.exception.code, 2)

    def test_an_explicit_server_jar_takes_precedence_over_the_prepared_jars(self):
        import types

        def forbidden():
            raise AssertionError("prepared jars must not be consulted for an explicit --server-jar")

        original = repeatability.verify_artifacts
        repeatability.verify_artifacts = forbidden
        try:
            args = types.SimpleNamespace(server_jar=Path("explicit-server.jar"), server_libraries=None)
            command = repeatability._vanilla_command(args)
        finally:
            repeatability.verify_artifacts = original
        self.assertIn("explicit-server.jar", command[command.index("-cp") + 1])

    def test_scenario_failures_return_2_not_the_differ_status_1(self):
        original_run, original_command = repeatability.run_chunk_promotion, repeatability._vanilla_command

        def failing_run(*args, **kwargs):
            raise AssertionError("server exited during startup")

        def failing_command(args):
            raise SystemExit("prepared vanilla jars unavailable")

        try:
            with tempfile.TemporaryDirectory() as tmp:
                repeatability.run_chunk_promotion = failing_run
                err = io.StringIO()
                with redirect_stderr(err):
                    code = repeatability.main(
                        ["vanilla", "--server-jar", "server.jar", "--out", tmp])
                self.assertEqual(code, 2)
                self.assertIn("server exited during startup", err.getvalue())
                repeatability._vanilla_command = failing_command
                err = io.StringIO()
                with redirect_stderr(err):
                    code = repeatability.main(["vanilla", "--out", tmp])
                self.assertEqual(code, 2)
                self.assertIn("prepared vanilla jars unavailable", err.getvalue())
        finally:
            repeatability.run_chunk_promotion, repeatability._vanilla_command = original_run, original_command


class CheckCommandTests(unittest.TestCase):
    def run_check(self, left, right, case=None):
        with tempfile.TemporaryDirectory() as tmp:
            a, b = Path(tmp) / "run1.json", Path(tmp) / "run2.json"
            a.write_text(json.dumps(left))
            b.write_text(json.dumps(right))
            argv = ["check", str(a), str(b)] + (["--case", case] if case is not None else [])
            out = io.StringIO()
            with redirect_stdout(out):
                code = repeatability.main(argv)
            return code, out.getvalue()

    def test_identical_runs_pass(self):
        code, text = self.run_check({**CHUNK_PROMOTION, "first_age_step": 1}, {**CHUNK_PROMOTION, "first_age_step": 1})
        self.assertEqual(code, 0)
        self.assertIn("identical", text)

    def test_differing_runs_without_a_case_are_never_quarantined_or_stale(self):
        code, text = self.run_check({"x": 1}, {"x": 2})
        self.assertEqual(code, 1)
        self.assertIn("not quarantined", text)
        self.assertNotIn("quarantined by", text)
        code, text = self.run_check({"x": 1}, {"x": 1})
        self.assertEqual(code, 0)
        self.assertNotIn("stale", text)

    def test_a_differing_chunk_promotion_run_is_quarantined_by_the_registry_entry(self):
        code, text = self.run_check({**CHUNK_PROMOTION, "first_age_step": 17},
                                    {**CHUNK_PROMOTION, "first_age_step": 22}, case="chunk_promotion")
        self.assertEqual(code, 1)
        self.assertIn("first_age_step", text)
        self.assertIn("quarantined by quarantine-chunk-promotion-pacing", text)

    def test_identical_chunk_promotion_runs_report_the_quarantine_entry_stale(self):
        code, text = self.run_check({**CHUNK_PROMOTION, "first_age_step": 1},
                                    {**CHUNK_PROMOTION, "first_age_step": 1}, case="chunk_promotion")
        self.assertEqual(code, 0)
        self.assertIn("stale: quarantine entry quarantine-chunk-promotion-pacing", text)

    def test_an_unquarantined_difference_is_reported_as_a_new_case(self):
        code, text = self.run_check({"x": 1}, {"x": 2}, case="some_new_scenario")
        self.assertEqual(code, 1)
        self.assertIn("not quarantined", text)

    def test_the_registry_holds_the_chunk_promotion_quarantine_entry(self):
        verdict = repeatability.quarantine_verdict("chunk_promotion", False)
        self.assertIn("quarantined by quarantine-chunk-promotion-pacing", verdict)
        self.assertIn("stale", repeatability.quarantine_verdict("chunk_promotion", True))
        self.assertIsNone(repeatability.quarantine_verdict("some_new_scenario", False))


if __name__ == "__main__":
    unittest.main()
