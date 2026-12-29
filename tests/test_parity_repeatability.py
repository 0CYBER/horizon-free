import io
import json
import subprocess
import sys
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

    def test_structured_tick_or_dimension_compares_as_a_document(self):
        for before, after, path in (
            ({"tick": [1]}, {"tick": [2]}, "[1].tick[0]"),
            ({"tick": 1, "dimension": {"id": 1}}, {"tick": 1, "dimension": {"id": 2}}, "[1].dimension.id"),
        ):
            with self.subTest(path=path):
                left = [{"tick": 0}, before]
                right = [{"tick": 0}, after]
                self.assertIsNone(repeatability.first_difference(left, left))
                self.assertEqual(repeatability.first_difference(left, right),
                                 ("<document>", path, 1, 2))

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

    def test_single_row_jsonl_reports_first_differing_tick_and_field(self):
        def row(tick, age):
            return {"tick": tick, "dimension": "minecraft:overworld", "entities": [{"Age": age}]}

        with tempfile.TemporaryDirectory() as tmp:
            left = self.write_jsonl(tmp, "run1.jsonl", [row(30, 20)])
            for name, rows, expected in (
                ("missing_tick", [row(30, 20), row(31, 20)],
                 "first difference at tick 31 (minecraft:overworld), <present>:"),
                ("changed_age", [row(30, 19)],
                 "first difference at tick 30 (minecraft:overworld), entities[0].Age: run1=20 run2=19"),
            ):
                with self.subTest(case=name):
                    right = self.write_jsonl(tmp, "run2.jsonl", rows)
                    result = subprocess.run(
                        [sys.executable, repeatability.__file__, "check", str(left), str(right), "--json"],
                        capture_output=True, text=True, timeout=10,
                    )
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertEqual(result.stderr, "")
                    report = json.loads(result.stdout)
                    self.assertFalse(report["identical"])
                    self.assertIn(expected, report["first_difference"])

    def test_single_row_jsonl_does_not_reclassify_json_documents(self):
        with tempfile.TemporaryDirectory() as tmp:
            for name, left_text, right_text, field in (
                ("run.json", '{"tick": 30, "v": 20}', '{"tick": 30, "v": 19}', "v"),
                ("pretty.jsonl", '{\n"tick": 30, "v": 20\n}', '{\n"tick": 30, "v": 19\n}', "v"),
                ("metadata.jsonl", '{"v": 20}', '{"v": 19}', "v"),
            ):
                with self.subTest(name=name):
                    left, right = Path(tmp) / ("a-" + name), Path(tmp) / ("b-" + name)
                    left.write_text(left_text, encoding="utf-8")
                    right.write_text(right_text, encoding="utf-8")
                    self.assertEqual(repeatability.compare_artifacts(left, right),
                                     (False, ("<document>", field, 20, 19)))

    def test_single_row_jsonl_mixed_document_formats_use_document_comparison(self):
        def check(left, right, expected, difference=None):
            result = subprocess.run(
                [sys.executable, repeatability.__file__, "check", str(left), str(right), "--json"],
                capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
            self.assertEqual(result.stderr, "")
            report = json.loads(result.stdout)
            self.assertEqual(report["identical"], expected == 0)
            if difference is None:
                self.assertIsNone(report["first_difference"])
            else:
                self.assertIn(difference, report["first_difference"])

        with tempfile.TemporaryDirectory() as tmp:
            row = {"tick": 30, "hp": 20}
            left = self.write_jsonl(tmp, "run1.jsonl", [row])
            check(left, left, 0)
            check(left, self.write_jsonl(tmp, "run2.jsonl", [row]), 0)
            for name in ("run2.json", "run2"):
                right = Path(tmp) / name
                right.write_text(json.dumps(row), encoding="utf-8")
                with self.subTest(name=name, identical=True):
                    check(left, right, 0)
                    check(right, left, 0)
                right.write_text(json.dumps({**row, "hp": 19}), encoding="utf-8")
                with self.subTest(name=name, identical=False):
                    check(left, right, 1, "<document>, hp: run1=20 run2=19")
                    check(right, left, 1, "<document>, hp: run1=19 run2=20")
            # A JSON array of records already uses tick alignment.
            right = Path(tmp) / "array.json"
            right.write_text(json.dumps([row]), encoding="utf-8")
            check(left, right, 0)
            check(right, left, 0)

    def test_single_row_jsonl_with_container_keys_compares_as_documents(self):
        with tempfile.TemporaryDirectory() as tmp:
            for field, key in (("tick", {"time": 30}), ("tick", [30]),
                               ("dimension", {"name": "overworld"}), ("dimension", ["overworld"])):
                with self.subTest(field=field, key=key):
                    row = {"tick": 30, "hp": 20, field: key}
                    left = self.write_jsonl(tmp, "run1.jsonl", [row])
                    right = self.write_jsonl(tmp, "run2.jsonl", [row])
                    for changed in (False, True):
                        with self.subTest(changed=changed):
                            if changed:
                                right = self.write_jsonl(tmp, "run2.jsonl", [{**row, "hp": 19}])
                            result = subprocess.run(
                                [sys.executable, repeatability.__file__, "check", str(left), str(right), "--json"],
                                capture_output=True, text=True, timeout=10,
                            )
                            self.assertEqual(result.returncode, int(changed), result.stdout + result.stderr)
                            self.assertEqual(result.stderr, "")
                            report = json.loads(result.stdout)
                            self.assertEqual(report["identical"], not changed)
                            if changed:
                                self.assertIn("<document>, hp: run1=20 run2=19", report["first_difference"])

    def test_single_row_jsonl_scalar_keys_keep_tick_alignment(self):
        with tempfile.TemporaryDirectory() as tmp:
            for tick in (None, "30", True, 30.25):
                with self.subTest(tick=tick):
                    row = {"tick": tick, "dimension": "overworld", "hp": 20}
                    left = self.write_jsonl(tmp, "run1.jsonl", [row])
                    right = self.write_jsonl(tmp, "run2.jsonl", [{**row, "hp": 19}])
                    self.assertEqual(repeatability.compare_artifacts(left, right),
                                     (False, (f"tick {tick} (overworld)", "hp", 20, 19)))
            # Grouping treats True and 1 as the same key, but JSON values distinguish them.
            left = self.write_jsonl(tmp, "run1.jsonl", [{"tick": True}])
            right = self.write_jsonl(tmp, "run2.jsonl", [{"tick": 1}])
            identical, found = repeatability.compare_artifacts(left, right)
            self.assertFalse(identical)
            self.assertEqual(found[1], "tick")
            self.assertIs(found[2], True)
            self.assertIs(type(found[3]), int)

    def test_single_row_jsonl_does_not_align_with_invalid_tick_array(self):
        with tempfile.TemporaryDirectory() as tmp:
            row = {"tick": 30}
            bad = [{"tick": []}]
            left = self.write_jsonl(tmp, "run1.jsonl", [row])
            right = Path(tmp) / "array.json"
            right.write_text(json.dumps(bad), encoding="utf-8")
            self.assertEqual(repeatability.compare_artifacts(left, right),
                             (False, ("<document>", "<root>", row, bad)))
            self.assertEqual(repeatability.compare_artifacts(right, left),
                             (False, ("<document>", "<root>", bad, row)))

    def test_jsonl_keeps_unicode_separators_inside_nbt_strings(self):
        def rows(separator):
            return [{"tick": tick, "dimension": "minecraft:overworld",
                     "block_entities": [{"type": "minecraft:chest", "pos": [0, 64, 0],
                                         "data": {"$c": {"Note": {"$str": "before" + separator + "after"}}}}]}
                    for tick in (1, 2)]

        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1.jsonl", Path(tmp) / "run2.jsonl"
            def write(path, separator, escaped=False, newline="\n", reverse=False):
                entries = rows(separator)
                if reverse:
                    entries.reverse()
                path.write_bytes((newline + newline.join(json.dumps(row, ensure_ascii=escaped)
                                                          for row in entries) + newline).encode("utf-8"))

            write(left, "\u2028")
            for separator, escaped, newline, reverse, expected in (
                ("\u2028", False, "\n", False, 0),
                ("\u2028", True, "\n", True, 0),
                ("\u2028", False, "\r\n", True, 0),
                ("\u2029", False, "\n", False, 1),
                ("\u0085", False, "\r\n", True, 1),
            ):
                with self.subTest(separator=repr(separator), escaped=escaped, newline=repr(newline)):
                    write(right, separator, escaped, newline, reverse)
                    result = subprocess.run(
                        [sys.executable, repeatability.__file__, "check", str(left), str(right), "--json"],
                        capture_output=True, text=True, timeout=10,
                    )
                    self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                    self.assertEqual(result.stderr, "")
                    report = json.loads(result.stdout)
                    self.assertEqual(report["identical"], expected == 0)
                    if expected:
                        self.assertIn("tick 1 (minecraft:overworld), block_entities[0].data.$c.Note.$str:",
                                      report["first_difference"])
                    else:
                        self.assertIsNone(report["first_difference"])
                    self.assertTrue(repeatability.load_artifact(left)[1])
                    self.assertTrue(repeatability.load_artifact(right)[1])

    def test_physical_jsonl_lines_preserve_malformed_log_and_plain_text_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "a.log", Path(tmp) / "b.log"
            left.write_bytes(b'{"tick":1}\r\n\r\nnot JSON\r\n')
            right.write_bytes(b'{"tick":1}\n\nnot JSON\n')
            self.assertFalse(repeatability.load_artifact(left)[1])
            self.assertFalse(repeatability.load_artifact(right)[1])
            self.assertEqual(repeatability.compare_artifacts(left, right), (True, None))
            right.write_text('{"tick":1}\n\nchanged text\n', encoding="utf-8")
            self.assertEqual(repeatability.compare_artifacts(left, right),
                             (False, ("line 3", "<line>", "not JSON", "changed text")))
            left.write_text("one\ntwo\n", encoding="utf-8")
            right.write_text("one\nthree\n", encoding="utf-8")
            self.assertEqual(repeatability.compare_artifacts(left, right),
                             (False, ("line 2", "<line>", "two", "three")))

    def test_check_compares_json_scalars_as_values(self):
        cases = [
            ('"a"', r'"\u0061"', 0, None),
            ('1', '1e0', 0, None),
            ('9007199254740992', '9007199254740993.0', 1, '<root>'),
            ('9007199254740993', '9007199254740993.0', 0, None),
            ('1e400', '2e400', 1, '<root>'),
            ('null', ' null ', 0, None),
            ('true', '1', 1, '<root>'),
            (r'"line\n"', '"line"', 1, '<root>'),
            ('"line"', 'line', 1, '<format>'),
            ('NaN', 'NaN', 0, None),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1", Path(tmp) / "run2"
            for a, b, expected, field in cases:
                with self.subTest(a=a, b=b):
                    left.write_text(a + "\n", encoding="utf-8")
                    right.write_text(b + "\n", encoding="utf-8")
                    with redirect_stdout(io.StringIO()) as out:
                        code = repeatability.main(["check", str(left), str(right), "--json"])
                    report = json.loads(out.getvalue())
                    self.assertEqual(code, expected, report)
                    self.assertEqual(report["identical"], expected == 0)
                    if field is None:
                        self.assertIsNone(report["first_difference"])
                    else:
                        self.assertIn(f"at <document>, {field}:", report["first_difference"])

    def test_check_compares_nested_json_numbers_as_values(self):
        cases = [
            ('{"seed":9007199254740993}', '{"seed":9007199254740993.0}', 0, None),
            ('{"seed":9007199254740992.0}', '{"seed":9007199254740993.0}', 1, 'seed'),
            ('[{"seeds":[9007199254740993]}]', '[{"seeds":[9007199254740993.0]}]', 0, None),
            ('[{"seeds":[9007199254740992.0]}]', '[{"seeds":[9007199254740993.0]}]', 1, '[0].seeds[0]'),
            ('{"value":1e400}', '{"value":2e400}', 1, 'value'),
            ('{"value":1e-400}', '{"value":2e-400}', 1, 'value'),
            ('{"pos":[0.125,64.0,1.5]}', '{"pos":[0.125,64,1.5]}', 0, None),
            ('{"on":true}', '{"on":1.0}', 1, 'on'),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1.json", Path(tmp) / "run2.json"
            for a, b, expected, field in cases:
                with self.subTest(a=a, b=b):
                    left.write_text(a + "\n", encoding="utf-8")
                    right.write_text(b + "\n", encoding="utf-8")
                    with redirect_stdout(io.StringIO()) as out:
                        code = repeatability.main(["check", str(left), str(right), "--json"])
                    report = json.loads(out.getvalue())
                    self.assertEqual(code, expected, report)
                    self.assertEqual(report["identical"], expected == 0)
                    if field is None:
                        self.assertIsNone(report["first_difference"])
                    else:
                        self.assertIn(f"at <document>, {field}:", report["first_difference"])

    def test_tick_jsonl_compares_decimal_fields_by_value(self):
        cases = [
            ('{"tick":1,"seed":9007199254740993}', '{"tick":1,"seed":9007199254740993.0}', 0, None),
            ('{"tick":1,"seed":9007199254740992.0}', '{"tick":1,"seed":9007199254740993.0}', 1, 'seed'),
            ('{"tick":1,"value":1e400}', '{"tick":1,"value":2e400}', 1, 'value'),
            ('{"tick":1,"pos":[0.125,64.0,1.5]}', '{"tick":1,"pos":[0.125,64,1.5]}', 0, None),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1.jsonl", Path(tmp) / "run2.jsonl"
            for a, b, expected, field in cases:
                with self.subTest(a=a, b=b):
                    # A second row forces the JSONL reader rather than the JSON document reader.
                    tail = '\n{"tick":2,"seed":12345}\n'
                    left.write_text(a + tail, encoding="utf-8")
                    right.write_text(b + tail, encoding="utf-8")
                    with redirect_stdout(io.StringIO()) as out:
                        code = repeatability.main(["check", str(left), str(right), "--json"])
                    report = json.loads(out.getvalue())
                    self.assertEqual(code, expected, report)
                    self.assertEqual(report["identical"], expected == 0)
                    if field is None:
                        self.assertIsNone(report["first_difference"])
                    else:
                        self.assertIn(f"at tick 1, {field}:", report["first_difference"])

    def test_decimal_ticks_are_aligned_and_ordered_numerically(self):
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1.jsonl", Path(tmp) / "run2.jsonl"
            left.write_text('{"tick":10,"v":1}\n{"tick":2.0,"v":1}\n', encoding="utf-8")
            right.write_text('{"tick":2.0,"v":2}\n{"tick":10,"v":2}\n', encoding="utf-8")
            identical, found = repeatability.compare_artifacts(left, right)
            self.assertFalse(identical)
            self.assertEqual(found[:2], ("tick 2.0", "v"))
            right.write_text('{"tick":2,"v":1}\n{"tick":10.0,"v":1}\n', encoding="utf-8")
            self.assertEqual(repeatability.compare_artifacts(left, right), (True, None))

            # Distinct large decimal tick keys must not collapse into one duplicate-tick group.
            a = '{"tick":9007199254740992.0,"v":1}\n'
            b = '{"tick":9007199254740993.0,"v":2}\n'
            left.write_text(a + b, encoding="utf-8")
            right.write_text(b + a, encoding="utf-8")
            self.assertEqual(repeatability.compare_artifacts(left, right), (True, None))

    def test_nonstandard_nan_tick_does_not_break_decimal_tick_order(self):
        # The decoder already tolerates the non-JSON NaN constant inside tick dumps.
        # It is unordered and unequal to itself; keep that comparison while letting
        # actual numeric ticks establish the first difference.
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1.jsonl", Path(tmp) / "run2.jsonl"
            a = '{"tick":NaN,"v":1}\n{"tick":0.5,"v":1}\n{"tick":10,"v":1}\n'
            left.write_text(a, encoding="utf-8")
            for b, expected in (
                (a, "tick nan, tick:"),
                ('{"tick":10,"v":2}\n{"tick":0.5,"v":2}\n{"tick":NaN,"v":1}\n', "tick 0.5, v:"),
            ):
                with self.subTest(b=b):
                    right.write_text(b, encoding="utf-8")
                    result = subprocess.run(
                        [sys.executable, repeatability.__file__, "check", str(left), str(right), "--json"],
                        capture_output=True, text=True, timeout=10,
                    )
                    self.assertEqual(result.stderr, "")
                    self.assertEqual(result.returncode, 1)
                    report = json.loads(result.stdout)
                    self.assertFalse(report["identical"])
                    self.assertIn(expected, report["first_difference"])

    def test_infinite_ticks_keep_numeric_order_with_decimal_ticks(self):
        # Unlike NaN, infinities have a numeric order, even against a Decimal.
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1.jsonl", Path(tmp) / "run2.jsonl"
            left.write_text('{"tick":Infinity,"v":1}\n{"tick":0.5,"v":1}\n{"tick":-Infinity,"v":1}\n',
                            encoding="utf-8")
            for b, where in (
                ('{"tick":Infinity,"v":2}\n{"tick":0.5,"v":2}\n{"tick":-Infinity,"v":2}\n', "tick -inf"),
                ('{"tick":Infinity,"v":2}\n{"tick":0.5,"v":2}\n{"tick":-Infinity,"v":1}\n', "tick 0.5"),
            ):
                with self.subTest(b=b):
                    right.write_text(b, encoding="utf-8")
                    identical, found = repeatability.compare_artifacts(left, right)
                    self.assertFalse(identical)
                    self.assertEqual(found[:2], (where, "v"))

    def test_unsupported_decimal_exponents_are_not_compared_as_text(self):
        too_large = "1e1000000000000000000"
        equivalent = "10e999999999999999999"
        a = '{"tick":1,"value":' + too_large + '}\n'
        b = '{"tick":2,"value":2}\n'
        cases = [
            (too_large, too_large),
            ('[' + too_large + ']', '[' + equivalent + ']'),
            ('{"nested":[' + too_large + ']}', '{"nested":[1]}'),
            ('[' + too_large + ']', '[' + too_large + ']'),
            (a + b, b + a),
            (b + a, a + b),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1", Path(tmp) / "run2"
            for a, b in cases:
                with self.subTest(a=a, b=b):
                    left.write_text(a + "\n", encoding="utf-8")
                    right.write_text(b + "\n", encoding="utf-8")
                    result = subprocess.run(
                        [sys.executable, repeatability.__file__, "check", str(left), str(right), "--json"],
                        capture_output=True, text=True, timeout=10,
                    )
                    self.assertEqual(result.returncode, 2, result.stdout)
                    self.assertIn("JSON number outside supported decimal range", result.stderr)
                    self.assertNotIn("Traceback", result.stderr)
                    self.assertEqual(result.stdout, "")

    def test_unsupported_decimal_tokens_in_malformed_logs_remain_text(self):
        too_large = "1e1000000000000000000"
        cases = [
            ('[' + too_large + '] ordinary log', '[' + too_large + '] ordinary log', True),
            ('[' + too_large + '] ordinary log', '[' + too_large + '] different log', False),
            ('{"tick":1,"value":' + too_large + '}\nnot json\n',
             '{"tick":1,"value":' + too_large + '}\nchanged log\n', False),
            ('{"value":' + too_large + '}\n{"value":1}\n',
             '{"value":' + too_large + '}\n{"value":2}\n', False),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "run1", Path(tmp) / "run2"
            for a, b, expected in cases:
                with self.subTest(a=a, b=b):
                    left.write_text(a, encoding="utf-8")
                    right.write_text(b, encoding="utf-8")
                    identical, found = repeatability.compare_artifacts(left, right)
                    self.assertEqual(identical, expected)
                    if expected:
                        self.assertIsNone(found)
                    else:
                        self.assertEqual(found[1], "<line>")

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
