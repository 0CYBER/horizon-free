import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

from tools import check_health


def write(root, relative, text):
    path = Path(root) / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


def run_main(*args):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = check_health.main([str(arg) for arg in args])
    return code, out.getvalue()


def baseline_with(entry, crate="demo"):
    return {"crates": {crate: entry}, "max_file_lines": check_health.MAX_FILE_LINES}


class AllowParsingTests(unittest.TestCase):
    def test_single_and_multi_lint_allows_count_each_lint(self):
        text = "#[allow(dead_code)]\n#[allow(dead_code, unused_variables)]\n"
        self.assertEqual(check_health.allow_lints(text), {"dead_code": 2, "unused_variables": 1})

    def test_inner_allow_multiline_and_reason_are_parsed(self):
        text = ('#![allow(\n    clippy::all,\n    dead_code,\n    reason = "kept, for (reasons)"\n)]\n'
                '#[allow(reason = "because", unused_variables)]\n')
        self.assertEqual(check_health.allow_lints(text),
                         {"clippy::all": 1, "dead_code": 1, "unused_variables": 1})

    def test_allows_in_comments_and_strings_are_ignored(self):
        text = ("// #[allow(line_comment)]\n"
                "/* #[allow(block)] /* #[allow(nested)] */ #[allow(still_block)] */\n"
                'let a = "#[allow(in_string)]";\n'
                'let b = "escaped \\" #[allow(after_escape)]";\n'
                'let c = r#"#[allow(raw_string)]"#;\n'
                "let d = '\"';\n"
                "#[allow(real)]\n")
        self.assertEqual(check_health.allow_lints(text), {"real": 1})

    def test_hex_escape_char_and_byte_literals_are_masked(self):
        self.assertEqual(check_health.allow_lints("let c = '\\x22';\nlet b = b'\\x27';\n#[allow(real)]\n"),
                         {"real": 1})
        self.assertEqual(check_health.mask_rust("let c = '\\x22';\n"), "let c = " + " " * 6 + ";\n")


class PaintAndIgnoreParsingTests(unittest.TestCase):
    def test_paint_only_button_calls_count_but_definitions_do_not(self):
        text = ("screen_draw::button(a);\n"
                "graphics_style::button(b);\n"
                "horizon_client::screen_draw::button(c);\n"
                "// screen_draw::button(commented_out);\n"
                'let s = "graphics_style::button(in_string)";\n'
                "fn button() {}\n"
                "pub fn button(x: u8) { let _ = x; }\n")
        self.assertEqual(check_health.count_paint_only_buttons(text), 3)

    def test_ignored_tests_bare_and_with_reason_count(self):
        text = ("#[test]\n#[ignore]\nfn bare() {}\n"
                "#[test]\n#[ignore = \"daily\"]\nfn daily() {}\n"
                "// #[ignore]\n"
                'let s = "#[ignore]";\n'
                "#[ignore_something_else]\n")
        self.assertEqual(check_health.count_ignored_tests(text), 2)


class ScanTests(unittest.TestCase):
    def test_oversized_files_over_the_limit_are_recorded_with_line_counts(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/at_limit.rs", "a\nb\nc\n")
            write(tmp, "crates/demo/src/over.rs", "a\nb\nc\nd\n")
            result = check_health.scan(tmp, max_file_lines=3)
            self.assertEqual(result["crates"]["demo"]["oversized_files"],
                             {"crates/demo/src/over.rs": 4})

    def test_default_limit_is_1500_lines(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/big.rs", "x\n" * 1501)
            result = check_health.scan(tmp)
            self.assertEqual(result["max_file_lines"], 1500)
            self.assertEqual(result["crates"]["demo"]["oversized_files"]["crates/demo/src/big.rs"], 1501)

    def test_unicode_line_separators_in_strings_do_not_inflate_line_count(self):
        self.assertEqual(check_health.line_count(""), 0)
        self.assertEqual(check_health.line_count("a"), 1)
        self.assertEqual(check_health.line_count("a\n"), 1)
        self.assertEqual(check_health.line_count("a\r\nb\r\n"), 2)
        self.assertEqual(check_health.line_count("a\u2028b\u2029c\n"), 1)
        with tempfile.TemporaryDirectory() as tmp:
            # 1500 physical lines (at the limit), each holding U+2028/U+2029 in a string:
            # splitlines() would wrongly report 4500.
            write(tmp, "crates/demo/src/lib.rs", 'let s = "a\u2028b\u2029c";\n' * 1500)
            result = check_health.scan(tmp)
            self.assertEqual(result["crates"], {})

    def test_scan_propagates_walk_errors_instead_of_reporting_zero_metrics(self):
        def failing_walk(top, onerror=None, **_kwargs):
            self.assertIsNotNone(onerror)
            onerror(OSError("denied"))
            yield top, [], []  # unreachable when onerror re-raises, as check_health's does

        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", "#[allow(dead_code)]\n")
            with mock.patch.object(check_health.os, "walk", failing_walk):
                with self.assertRaisesRegex(OSError, "denied"):
                    check_health.scan(tmp)

    def test_scan_attributes_files_to_their_crate_and_skips_build_dirs(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", "#[allow(dead_code)]\n#[ignore]\nscreen_draw::button(());\n")
            write(tmp, "launcher/src/lib.rs", "#[ignore = \"daily\"]\n")
            write(tmp, "xtask/src/main.rs", "#[allow(unused)]\n")
            write(tmp, "crates/demo/target/generated.rs", "#[allow(never_counted)]\n#[ignore]\n")
            write(tmp, "crates/demo/.local/hidden.rs", "#[allow(never_counted)]\n")
            result = check_health.scan(tmp)
            self.assertEqual(set(result["crates"]), {"demo", "launcher", "xtask"})
            self.assertEqual(result["crates"]["demo"],
                             {"allows": {"dead_code": 1}, "ignored_tests": 1, "paint_only_buttons": 1})
            self.assertEqual(result["crates"]["launcher"], {"ignored_tests": 1})
            self.assertEqual(result["crates"]["xtask"], {"allows": {"unused": 1}})


class CompareTests(unittest.TestCase):
    def test_equal_and_decreased_counts_pass_and_report_lowered(self):
        baseline = baseline_with({"allows": {"dead_code": 2}, "ignored_tests": 3,
                                  "oversized_files": {"crates/demo/src/lib.rs": 9}, "paint_only_buttons": 1})
        current = baseline_with({"allows": {"dead_code": 1}, "ignored_tests": 3,
                                 "oversized_files": {"crates/demo/src/lib.rs": 9}, "paint_only_buttons": 1})
        problems, lowered = check_health.compare(current, baseline)
        self.assertEqual(problems, [])
        self.assertEqual(lowered, ["demo: allows[dead_code] 2 -> 1"])

    def test_increased_and_new_allows_fail(self):
        baseline = baseline_with({"allows": {"dead_code": 1}})
        problems, _ = check_health.compare(baseline_with({"allows": {"dead_code": 2}}), baseline)
        self.assertTrue(any("allows[dead_code] increased 1 -> 2" in p for p in problems), problems)
        problems, _ = check_health.compare(baseline_with({"allows": {"unused_variables": 1}}), baseline)
        self.assertTrue(any("new allows[unused_variables]" in p for p in problems), problems)

    def test_paint_and_ignored_increases_fail(self):
        baseline = baseline_with({"ignored_tests": 1, "paint_only_buttons": 1})
        current = baseline_with({"ignored_tests": 2, "paint_only_buttons": 2})
        problems, _ = check_health.compare(current, baseline)
        self.assertTrue(any("paint_only_buttons increased 1 -> 2" in p for p in problems), problems)
        self.assertTrue(any("ignored_tests increased 1 -> 2" in p for p in problems), problems)

    def test_oversized_growth_and_new_oversized_file_fail(self):
        baseline = {"crates": {"demo": {"oversized_files": {"crates/demo/src/lib.rs": 4}}}, "max_file_lines": 3}
        grown = {"crates": {"demo": {"oversized_files": {"crates/demo/src/lib.rs": 5}}}, "max_file_lines": 3}
        problems, _ = check_health.compare(grown, baseline)
        self.assertTrue(any("grew 4 -> 5" in p for p in problems), problems)
        new_file = {"crates": {"demo": {"oversized_files": {"crates/demo/src/lib.rs": 4,
                                                            "crates/demo/src/new.rs": 6}}}, "max_file_lines": 3}
        problems, _ = check_health.compare(new_file, baseline)
        self.assertTrue(any("new oversized_files[crates/demo/src/new.rs]" in p for p in problems), problems)


class CompareBaselinesTests(unittest.TestCase):
    def test_raised_counts_and_new_entries_are_rejected(self):
        base = baseline_with({"allows": {"dead_code": 1}, "ignored_tests": 1, "paint_only_buttons": 1,
                              "oversized_files": {"crates/demo/src/lib.rs": 9}})
        cases = [
            (baseline_with({"allows": {"dead_code": 2}, "ignored_tests": 1, "paint_only_buttons": 1,
                            "oversized_files": {"crates/demo/src/lib.rs": 9}}),
             "allows[dead_code] increased 1 -> 2"),
            (baseline_with({"allows": {"dead_code": 1, "unused_variables": 1}, "ignored_tests": 1,
                            "paint_only_buttons": 1, "oversized_files": {"crates/demo/src/lib.rs": 9}}),
             "new allows[unused_variables]"),
            (baseline_with({"allows": {"dead_code": 1}, "ignored_tests": 2, "paint_only_buttons": 1,
                            "oversized_files": {"crates/demo/src/lib.rs": 9}}),
             "ignored_tests increased 1 -> 2"),
            (baseline_with({"allows": {"dead_code": 1}, "ignored_tests": 1, "paint_only_buttons": 2,
                            "oversized_files": {"crates/demo/src/lib.rs": 9}}),
             "paint_only_buttons increased 1 -> 2"),
            (baseline_with({"allows": {"dead_code": 1}, "ignored_tests": 1, "paint_only_buttons": 1,
                            "oversized_files": {"crates/demo/src/lib.rs": 10}}),
             "oversized_files[crates/demo/src/lib.rs] grew 9 -> 10"),
            (baseline_with({"allows": {"dead_code": 1}, "ignored_tests": 1, "paint_only_buttons": 1,
                            "oversized_files": {"crates/demo/src/lib.rs": 9, "crates/demo/src/new.rs": 10}}),
             "new oversized_files[crates/demo/src/new.rs]"),
            (baseline_with({"allows": {"dead_code": 1}, "ignored_tests": 1, "paint_only_buttons": 1,
                            "oversized_files": {"crates/demo/src/lib.rs": 9}}, crate="other"),
             "other: new allows[dead_code]"),
            ({"crates": {"demo": {"allows": {"dead_code": 1}, "ignored_tests": 1, "paint_only_buttons": 1,
                                  "oversized_files": {"crates/demo/src/lib.rs": 9}}}, "max_file_lines": 2000},
             "max_file_lines increased 1500 -> 2000"),
        ]
        for current, expected in cases:
            with self.subTest(expected=expected):
                problems = check_health.compare_baselines(current, base)
                self.assertTrue(any(expected in problem for problem in problems), problems)

    def test_equal_and_lowered_baselines_are_accepted(self):
        base = baseline_with({"allows": {"dead_code": 2}, "ignored_tests": 3, "paint_only_buttons": 1,
                              "oversized_files": {"crates/demo/src/lib.rs": 9, "crates/demo/src/old.rs": 8}})
        self.assertEqual(check_health.compare_baselines(base, base), [])
        lowered = {"crates": {"demo": {"allows": {"dead_code": 1}, "ignored_tests": 3}},
                   "max_file_lines": 1000}
        self.assertEqual(check_health.compare_baselines(lowered, base), [])


class CliTests(unittest.TestCase):
    def fixture(self, tmp, text):
        write(tmp, "crates/demo/src/lib.rs", text)
        baseline = Path(tmp) / "tools" / "health_baseline.json"
        return ["--root", tmp, "--baseline", baseline]

    def test_init_then_default_passes_and_new_lint_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.fixture(tmp, "#[allow(dead_code)]\nfn f() {}\n")
            code, _ = run_main(*args, "--init")
            self.assertEqual(code, 0)
            data = json.loads((Path(tmp) / "tools" / "health_baseline.json").read_text(encoding="utf-8"))
            self.assertEqual(data["max_file_lines"], 1500)
            self.assertEqual(data["crates"]["demo"], {"allows": {"dead_code": 1}})
            code, out = run_main(*args)
            self.assertEqual(code, 0, out)
            write(tmp, "crates/demo/src/lib.rs", "#[allow(unused_variables)]\nfn f() {}\n")
            code, out = run_main(*args)
            self.assertEqual(code, 1)
            self.assertIn("new allows[unused_variables]", out)

    def test_default_pass_on_a_drop_hints_at_update(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.fixture(tmp, "#[allow(dead_code)]\n")
            self.assertEqual(run_main(*args, "--init")[0], 0)
            write(tmp, "crates/demo/src/lib.rs", "")
            code, out = run_main(*args)
            self.assertEqual(code, 0)
            self.assertIn("python3 tools/check_health.py --update", out)

    def test_update_lowers_counts_and_removes_zeroed_entries(self):
        with tempfile.TemporaryDirectory() as tmp:
            text = ("#[allow(dead_code, unused_variables)]\n#[allow(dead_code)]\n"
                    "#[ignore = \"daily\"]\nscreen_draw::button(());\n")
            args = self.fixture(tmp, text)
            self.assertEqual(run_main(*args, "--init")[0], 0)
            write(tmp, "crates/demo/src/lib.rs", "#[allow(dead_code)]\n")
            code, out = run_main(*args, "--update")
            self.assertEqual(code, 0, out)
            data = json.loads((Path(tmp) / "tools" / "health_baseline.json").read_text(encoding="utf-8"))
            self.assertEqual(data["crates"]["demo"], {"allows": {"dead_code": 1}})

    def test_update_refuses_increases_without_raising_the_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.fixture(tmp, "#[allow(dead_code)]\n")
            self.assertEqual(run_main(*args, "--init")[0], 0)
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            before = baseline.read_bytes()
            write(tmp, "crates/demo/src/lib.rs", "#[allow(dead_code)]\n#[ignore]\n")
            code, out = run_main(*args, "--update")
            self.assertEqual(code, 1)
            self.assertIn("ignored_tests increased 0 -> 1", out)
            self.assertEqual(baseline.read_bytes(), before)

    def test_update_that_lowers_nothing_does_not_rewrite_the_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.fixture(tmp, "#[allow(dead_code)]\n")
            self.assertEqual(run_main(*args, "--init")[0], 0)
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            before = baseline.read_bytes()
            sentinel = 946_684_800_000_000_000  # 2000-01-01; a rewrite would stamp "now" instead
            os.utime(baseline, ns=(sentinel, sentinel))
            code, out = run_main(*args, "--update")
            self.assertEqual(code, 0, out)
            self.assertIn("unchanged", out)
            self.assertEqual(baseline.read_bytes(), before)
            self.assertEqual(baseline.stat().st_mtime_ns, sentinel)

    def test_failed_scan_fails_update_without_wiping_the_baseline(self):
        def failing_walk(top, onerror=None, **_kwargs):
            if onerror is not None:
                onerror(OSError("denied"))
            yield top, [], []  # unreachable when onerror re-raises, as check_health's does

        with tempfile.TemporaryDirectory() as tmp:
            args = self.fixture(tmp, "#[allow(dead_code)]\n")
            self.assertEqual(run_main(*args, "--init")[0], 0)
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            before = baseline.read_bytes()
            with mock.patch.object(check_health.os, "walk", failing_walk):
                code, out = run_main(*args, "--update")
            self.assertEqual(code, 1)
            self.assertIn("cannot scan", out)
            self.assertEqual(baseline.read_bytes(), before)

    def test_base_rejects_a_raised_baseline_and_accepts_equal_or_lowered(self):
        with tempfile.TemporaryDirectory() as tmp:
            def git(*arguments):
                return subprocess.run(["git", *arguments], cwd=tmp, check=True,
                                      capture_output=True, text=True).stdout

            git("init", "-q", "-b", "main")
            git("config", "user.name", "Fixture")
            git("config", "user.email", "fixture@example.invalid")
            git("config", "commit.gpgsign", "false")
            write(tmp, "crates/demo/src/lib.rs", "#[allow(dead_code)]\n")
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            check_health.write_baseline(baseline, baseline_with({"allows": {"dead_code": 1}}))
            git("add", "-A")
            git("commit", "-q", "-m", "base")
            args = ["--root", tmp, "--baseline", baseline, "--base", "HEAD"]

            code, out = run_main(*args)  # equal to the base baseline
            self.assertEqual(code, 0, out)

            check_health.write_baseline(baseline, baseline_with({"allows": {"dead_code": 2}}))
            code, out = run_main(*args)  # raised above the base baseline, though the scan still passes it
            self.assertEqual(code, 1, out)
            self.assertIn("allows[dead_code] increased 1 -> 2", out)

            write(tmp, "crates/demo/src/lib.rs", "")
            check_health.write_baseline(baseline, {"crates": {}, "max_file_lines": 2000})
            code, out = run_main(*args)  # raised limit
            self.assertEqual(code, 1, out)
            self.assertIn("max_file_lines increased 1500 -> 2000", out)

            check_health.write_baseline(baseline, {"crates": {}, "max_file_lines": 1500})
            code, out = run_main(*args)  # lowered counts
            self.assertEqual(code, 0, out)

    def test_base_is_skipped_when_there_is_no_baseline_at_the_merge_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            def git(*arguments):
                return subprocess.run(["git", *arguments], cwd=tmp, check=True,
                                      capture_output=True, text=True).stdout

            git("init", "-q", "-b", "main")
            git("config", "user.name", "Fixture")
            git("config", "user.email", "fixture@example.invalid")
            git("config", "commit.gpgsign", "false")
            write(tmp, "crates/demo/src/lib.rs", "#[allow(dead_code)]\n")
            git("add", "-A")
            git("commit", "-q", "-m", "before the baseline existed")
            args = self.fixture(tmp, "#[allow(dead_code)]\n")  # rewrites the same source, adds a baseline
            self.assertEqual(run_main(*args, "--init")[0], 0)
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)
            code, out = run_main(*args, "--base", "no-such-ref")
            self.assertEqual(code, 0, out)

    def test_oversized_growth_fails_against_a_small_baseline_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\n")
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            check_health.write_baseline(baseline, {"crates": {"demo": {"oversized_files": {
                "crates/demo/src/lib.rs": 4}}}, "max_file_lines": 3})
            args = ["--root", tmp, "--baseline", baseline]
            code, out = run_main(*args)
            self.assertEqual(code, 0, out)
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\ne\n")
            code, out = run_main(*args)
            self.assertEqual(code, 1)
            self.assertIn("grew 4 -> 5", out)

    def test_missing_baseline_fails_with_init_hint(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", "")
            code, out = run_main("--root", tmp, "--baseline", Path(tmp) / "nope.json")
            self.assertEqual(code, 1)
            self.assertIn("--init", out)


if __name__ == "__main__":
    unittest.main()
