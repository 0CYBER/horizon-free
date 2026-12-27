import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from tests.environment import patched_environment
from tools import check_health, merge_base


def write(root, relative, text):
    path = Path(root) / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


def git_run(tmp, *args):
    return subprocess.run(["git", *args], cwd=tmp, check=True, capture_output=True, text=True,
                          encoding="utf-8").stdout


def init_git_repo(tmp):
    git_run(tmp, "init", "-q", "-b", "main")
    git_run(tmp, "config", "user.name", "Fixture")
    git_run(tmp, "config", "user.email", "fixture@example.invalid")
    git_run(tmp, "config", "commit.gpgsign", "false")


def lose_object(tmp, sha):
    """Make a blob unreadable, as when a partial clone cannot fetch it."""
    path = Path(tmp) / ".git" / "objects" / sha[:2] / sha[2:]
    path.chmod(0o600)  # git writes objects read-only, and Windows does not delete those
    path.unlink()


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

    def test_unconditional_cfg_attr_allows_count_but_conditional_do_not(self):
        # rustc honours cfg_attr(all(), ...) unconditionally, so it is an allow.
        text = ("#[cfg_attr(all(), allow(dead_code))]\n"
                "#[ cfg_attr ( all ( ) , derive(Debug, Clone), allow(unused_variables, clippy::all) ) ]\n"
                "#![cfg_attr(all(all()), allow(inner))]\n"
                '#[cfg_attr(all(), allow(with_reason, reason = "kept, for (reasons)"))]\n'
                "#[cfg_attr(test, allow(conditional))]\n"
                "#[cfg_attr(all(test), allow(also_conditional))]\n"
                "#[cfg_attr(any(), allow(never))]\n"
                "#[cfg_attr( true , allow(bool_true))]\n"
                "#[cfg_attr(not(false), allow(not_false))]\n"
                "#[cfg_attr(all(true, not(false)), allow(nested_bool))]\n"
                "#[cfg_attr(any(false, true), allow(any_bool))]\n"
                "#[cfg_attr(false, allow(bool_false_never))]\n"
                "#[cfg_attr(not(true), allow(not_true_never))]\n"
                "#[cfg_attr(all(true, test), allow(bool_conditional))]\n"
                "#[cfg_attr(any(false, test), allow(bool_also_conditional))]\n"
                '// #[cfg_attr(all(), allow(in_comment))]\n')
        self.assertEqual(check_health.allow_lints(text),
                         {"any_bool": 1, "bool_true": 1, "clippy::all": 1, "dead_code": 1,
                          "inner": 1, "nested_bool": 1, "not_false": 1,
                          "unused_variables": 1, "with_reason": 1})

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
        # ignored_tests is the non-daily (hard) metric; daily is tracked separately.
        self.assertEqual(check_health.count_ignored(text), (1, 1))
        self.assertEqual(check_health.count_ignored_tests(text), 1)
        self.assertEqual(check_health.count_ignored_daily_tests(text), 1)

    def test_unconditional_cfg_attr_ignores_count_but_conditional_do_not(self):
        text = ("#[cfg_attr(all(), ignore)]\n"
                '#[cfg_attr(all(), ignore = "daily")]\n'
                '#[cfg_attr(all(), ignore = "flaky")]\n'
                "#[cfg_attr(test, ignore)]\n"
                "#[cfg_attr(true, ignore)]\n"
                '#[cfg_attr(not(false), ignore = "daily")]\n'
                "#[cfg_attr(false, ignore)]\n"
                "#[cfg_attr(not(true), ignore)]\n"
                "#[cfg_attr(all(true, test), ignore)]\n"
                "#[cfg_attr(all(), ignore_something_else)]\n")
        self.assertEqual(check_health.count_ignored(text), (3, 2))

    def test_daily_ignore_spelling_variants_are_daily(self):
        variants = [
            '#[ignore="daily"]\n',
            '#[ ignore = "daily" ]\n',
            '#[ignore\n    =\n    "daily"]\n',
            '#[ignore /* note */ = /* routine */ "daily"]\n',
            '#[ignore = r#"daily"#]\n',
        ]
        for text in variants:
            with self.subTest(text=text):
                self.assertEqual(check_health.count_ignored(text), (0, 1))

    def test_non_daily_ignore_spellings_are_not_daily(self):
        variants = [
            "#[ignore]\n",
            '#[ignore = "flaky"]\n',
            '#[ignore = "reason"]\n',
            '#[ignore = "Daily"]\n',
            '#[ignore = "daily "]\n',
            '#[ignore /* = "daily" */]\n',
            '#[ignore = /* "daily" */ "flaky"]\n',
        ]
        for text in variants:
            with self.subTest(text=text):
                self.assertEqual(check_health.count_ignored(text), (1, 0))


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
            self.assertEqual(result["crates"]["launcher"], {"ignored_daily_tests": 1})
            self.assertEqual(result["crates"]["xtask"], {"allows": {"unused": 1}})


class CompareTests(unittest.TestCase):
    def test_equal_and_decreased_counts_pass_and_report_lowered(self):
        baseline = baseline_with({"allows": {"dead_code": 2}, "ignored_daily_tests": 2, "ignored_tests": 3,
                                  "oversized_files": {"crates/demo/src/lib.rs": 9}, "paint_only_buttons": 1})
        current = baseline_with({"allows": {"dead_code": 1}, "ignored_daily_tests": 1, "ignored_tests": 3,
                                 "oversized_files": {"crates/demo/src/lib.rs": 9}, "paint_only_buttons": 1})
        problems, lowered = check_health.compare(current, baseline)
        self.assertEqual(problems, [])
        self.assertEqual(lowered, ["demo: allows[dead_code] 2 -> 1",
                                   "demo: ignored_daily_tests 2 -> 1"])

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

    def test_daily_ignore_increase_does_not_fail(self):
        baseline = baseline_with({"ignored_daily_tests": 1, "ignored_tests": 1})
        current = baseline_with({"ignored_daily_tests": 9, "ignored_tests": 1})
        problems, lowered = check_health.compare(current, baseline)
        self.assertEqual(problems, [])
        self.assertEqual(lowered, [])
        self.assertEqual(check_health.tracked_changes(current, baseline),
                         ["demo: ignored_daily_tests 1 -> 9"])

    def test_legacy_oversized_growth_passes_but_new_oversized_file_fails(self):
        baseline = {"crates": {"demo": {"oversized_files": {"crates/demo/src/lib.rs": 4}}}, "max_file_lines": 3}
        grown = {"crates": {"demo": {"oversized_files": {"crates/demo/src/lib.rs": 5}}}, "max_file_lines": 3}
        problems, _ = check_health.compare(grown, baseline)
        self.assertEqual(problems, [])  # already oversized at the baseline: report-only (Option A)
        self.assertEqual(check_health.tracked_changes(grown, baseline),
                         ["demo: oversized_files[crates/demo/src/lib.rs] 4 -> 5"])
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

    def test_baseline_lowered_below_the_tree_is_gutted_but_untouched_drift_is_not(self):
        base = baseline_with({"allows": {"dead_code": 2}, "ignored_tests": 1, "paint_only_buttons": 1,
                              "oversized_files": {"crates/demo/src/lib.rs": 9}})
        zeroed = {"crates": {}, "max_file_lines": check_health.MAX_FILE_LINES}
        problems = check_health.baseline_gutted_problems(zeroed, base, base)
        for expected in ("allows[dead_code] lowered 2 -> 0", "ignored_tests lowered 1 -> 0",
                         "paint_only_buttons lowered 1 -> 0", "oversized_files[crates/demo/src/lib.rs] dropped"):
            self.assertTrue(any(expected in problem for problem in problems), problems)
        # The same counts are fine once the tree actually dropped to them, and an
        # untouched baseline keeps the pure-delta tolerance for drift on the base.
        self.assertEqual(check_health.baseline_gutted_problems(zeroed, base, zeroed), [])
        drifted = baseline_with({"allows": {"dead_code": 9}})
        self.assertEqual(check_health.baseline_gutted_problems(base, base, drifted), [])

    def test_tracked_only_baseline_refreshes_are_accepted(self):
        # A baseline synced via --update may refresh daily counts and the line counts
        # of files already oversized at the base; no new oversized path may appear.
        base = baseline_with({"allows": {"dead_code": 1}, "ignored_daily_tests": 1, "ignored_tests": 1,
                              "oversized_files": {"crates/demo/src/lib.rs": 9}})
        refreshed = baseline_with({"allows": {"dead_code": 1}, "ignored_daily_tests": 7, "ignored_tests": 1,
                                   "oversized_files": {"crates/demo/src/lib.rs": 12}})
        self.assertEqual(check_health.compare_baselines(refreshed, base), [])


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

    def test_legacy_oversized_growth_passes_against_a_small_baseline_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\n")
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            check_health.write_baseline(baseline, {"crates": {"demo": {"oversized_files": {
                "crates/demo/src/lib.rs": 4}}}, "max_file_lines": 3})
            args = ["--root", tmp, "--baseline", baseline]
            code, out = run_main(*args)
            self.assertEqual(code, 0, out)
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\ne\n")
            code, out = run_main(*args)  # already oversized at the baseline: report-only
            self.assertEqual(code, 0, out)

    def test_crossing_to_oversized_or_a_new_big_file_fails_full_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", "a\nb\n")
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            check_health.write_baseline(baseline, {"crates": {}, "max_file_lines": 3})
            args = ["--root", tmp, "--baseline", baseline]
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\n")  # crossed 3 -> 4 lines
            code, out = run_main(*args)
            self.assertEqual(code, 1, out)
            self.assertIn("new oversized_files[crates/demo/src/lib.rs]", out)
            write(tmp, "crates/demo/src/lib.rs", "a\nb\n")
            write(tmp, "crates/demo/src/big.rs", "a\nb\nc\nd\n")  # brand-new oversized file
            code, out = run_main(*args)
            self.assertEqual(code, 1, out)
            self.assertIn("new oversized_files[crates/demo/src/big.rs]", out)

    def test_shrunk_legacy_file_locks_back_in_when_it_grows_again(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\n")
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            check_health.write_baseline(baseline, {"crates": {"demo": {"oversized_files": {
                "crates/demo/src/lib.rs": 4}}}, "max_file_lines": 3})
            args = ["--root", tmp, "--baseline", baseline]
            write(tmp, "crates/demo/src/lib.rs", "a\nb\n")  # drops to/under the limit
            code, out = run_main(*args, "--update")
            self.assertEqual(code, 0, out)
            data = json.loads(baseline.read_text(encoding="utf-8"))
            self.assertEqual(data["crates"], {})  # the file left oversized_files
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\n")  # growing back now hard-fails
            code, out = run_main(*args)
            self.assertEqual(code, 1, out)
            self.assertIn("new oversized_files[crates/demo/src/lib.rs]", out)

    def test_daily_ignore_growth_passes_but_bare_ignore_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.fixture(tmp, '#[ignore = "daily"]\n')
            self.assertEqual(run_main(*args, "--init")[0], 0)
            write(tmp, "crates/demo/src/lib.rs", '#[ignore = "daily"]\n#[ignore = "daily"]\n')
            code, out = run_main(*args)
            self.assertEqual(code, 0, out)
            write(tmp, "crates/demo/src/lib.rs", '#[ignore = "daily"]\n#[ignore]\n')
            code, out = run_main(*args)
            self.assertEqual(code, 1, out)
            self.assertIn("ignored_tests increased 0 -> 1", out)

    def test_update_refreshes_tracked_counts_and_lowers_hard_counts(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", '#[allow(dead_code)]\n#[ignore = "daily"]\na\nb\nc\n')
            baseline = Path(tmp) / "tools" / "health_baseline.json"
            check_health.write_baseline(baseline, {"crates": {"demo": {
                "allows": {"dead_code": 1}, "ignored_daily_tests": 1,
                "oversized_files": {"crates/demo/src/lib.rs": 4}}}, "max_file_lines": 3})
            args = ["--root", tmp, "--baseline", baseline]
            # Daily 1 -> 2 and the legacy file 5 -> 6 lines are tracked refreshes; the
            # allow is gone, a hard lowering.
            write(tmp, "crates/demo/src/lib.rs",
                  '#[ignore = "daily"]\n#[ignore = "daily"]\na\nb\nc\nd\n')
            code, out = run_main(*args, "--update")
            self.assertEqual(code, 0, out)
            data = json.loads(baseline.read_text(encoding="utf-8"))
            self.assertEqual(data["crates"]["demo"],
                             {"ignored_daily_tests": 2,
                              "oversized_files": {"crates/demo/src/lib.rs": 6}})
            code, out = run_main(*args)
            self.assertEqual(code, 0, out)

    def test_report_prints_totals_and_exits_0_without_a_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs",
                  '#[allow(dead_code)]\n#[ignore]\n#[ignore = "daily"]\nscreen_draw::button(());\n')
            write(tmp, "crates/demo/src/big.rs", "x\n" * 1501)
            code, out = run_main("--root", tmp, "--report")
            self.assertEqual(code, 0, out)
            self.assertIn("crates with entries: 1", out)
            self.assertIn("allows: 1", out)
            self.assertIn("oversized files: 1", out)
            self.assertIn("paint-only buttons: 1", out)
            self.assertIn("ignored tests (non-daily): 1", out)
            self.assertIn("ignored daily tests: 1", out)
            self.assertIn("crates/demo/src/big.rs: 1501 lines", out)

    def test_missing_baseline_fails_with_init_hint(self):
        with tempfile.TemporaryDirectory() as tmp:
            write(tmp, "crates/demo/src/lib.rs", "")
            code, out = run_main("--root", tmp, "--baseline", Path(tmp) / "nope.json")
            self.assertEqual(code, 1)
            self.assertIn("--init", out)


class PrDeltaTests(unittest.TestCase):
    """Pure --base mode: only .rs files changed since the merge base are checked."""

    def repo(self, tmp, files, baseline_data=None):
        init_git_repo(tmp)
        for relative, text in files.items():
            write(tmp, relative, text)
        baseline = Path(tmp) / "tools" / "health_baseline.json"
        check_health.write_baseline(baseline, baseline_data if baseline_data is not None
                                    else {"crates": {}, "max_file_lines": check_health.MAX_FILE_LINES})
        git_run(tmp, "add", "-A")
        git_run(tmp, "commit", "-q", "-m", "base")
        return ["--root", tmp, "--baseline", baseline]

    def test_unrelated_baseline_drift_in_an_untouched_file_is_ignored(self):
        with tempfile.TemporaryDirectory() as tmp:
            # The baseline undercounts other.rs (drift already on the base), but the
            # PR only touches touched.rs: full mode fails, pure --base mode passes.
            args = self.repo(tmp, {"crates/demo/src/other.rs": "#[allow(dead_code)]\n",
                                   "crates/demo/src/touched.rs": "fn g() {}\n"})
            code, _ = run_main(*args)
            self.assertEqual(code, 1)
            write(tmp, "crates/demo/src/touched.rs", "// a harmless comment\nfn g() {}\n")
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)
            self.assertIn("PR delta", out)

    def test_deleted_baseline_fails_base_when_the_merge_base_had_one(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": "#[allow(dead_code)]\n"},
                             baseline_with({"allows": {"dead_code": 1}}))
            (Path(tmp) / "tools" / "health_baseline.json").unlink()
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 1, out)
            self.assertIn("tools/health_baseline.json was deleted since the merge base", out)

    def test_zeroed_baseline_fails_base_until_the_code_actually_shrinks(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": "#[allow(dead_code)]\n"},
                             baseline_with({"allows": {"dead_code": 1}}))
            check_health.write_baseline(Path(tmp) / "tools" / "health_baseline.json",
                                        {"crates": {}, "max_file_lines": check_health.MAX_FILE_LINES})
            code, out = run_main(*args, "--base", "HEAD")  # zeroed, but the allow is still there
            self.assertEqual(code, 1, out)
            self.assertIn("baseline allows[dead_code] lowered 1 -> 0", out)
            write(tmp, "crates/demo/src/lib.rs", "fn f() {}\n")  # now the shrink is real
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)

    def test_added_hard_metrics_fail_base(self):
        cases = [
            ("#[allow(dead_code)]\n", "new allows[dead_code]"),
            ("screen_draw::button(());\n", "paint_only_buttons increased 0 -> 1"),
            ("#[ignore]\n", "ignored_tests increased 0 -> 1"),
            ('#[ignore = "flaky"]\n', "ignored_tests increased 0 -> 1"),
        ]
        for added, expected in cases:
            with self.subTest(added=added), tempfile.TemporaryDirectory() as tmp:
                args = self.repo(tmp, {"crates/demo/src/lib.rs": ""})
                write(tmp, "crates/demo/src/lib.rs", added)
                code, out = run_main(*args, "--base", "HEAD")
                self.assertEqual(code, 1, out)
                self.assertIn(expected, out)

    def test_added_daily_ignore_is_report_only_in_base_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": ""})
            write(tmp, "crates/demo/src/lib.rs", '#[ignore = "daily"]\n')
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)
            self.assertIn("ignored_daily_tests increased 0 -> 1", out)

    def test_pure_move_of_an_allow_within_a_crate_passes_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/a.rs": "#[allow(dead_code)]\nfn a() {}\n",
                                   "crates/demo/src/b.rs": "fn b() {}\n"})
            write(tmp, "crates/demo/src/a.rs", "fn a() {}\n")
            write(tmp, "crates/demo/src/b.rs", "#[allow(dead_code)]\nfn b() {}\n")
            code, out = run_main(*args, "--base", "HEAD")  # net delta 0 in the crate
            self.assertEqual(code, 0, out)

    def test_code_moved_to_another_crate_brings_its_old_allow_along_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/a.rs": "#[allow(dead_code)]\nfn a() {}\n",
                                   "crates/other/src/b.rs": "fn b() {}\n"})
            write(tmp, "crates/demo/src/a.rs", "")
            write(tmp, "crates/other/src/b.rs", "fn b() {}\n#[allow(dead_code)]\nfn a() {}\n")
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)
            write(tmp, "crates/other/src/b.rs", "#[allow(dead_code)]\nfn b() {}\n#[allow(dead_code)]\nfn a() {}\n")
            code, out = run_main(*args, "--base", "HEAD")  # one moved, one new
            self.assertEqual(code, 1, out)
            self.assertIn("other: allows[dead_code]", out.replace("new allows", "allows"))

    def test_legacy_oversized_growth_passes_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": "a\nb\nc\nd\n"},
                             {"crates": {"demo": {"oversized_files": {
                                 "crates/demo/src/lib.rs": 4}}}, "max_file_lines": 3})
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\ne\nf\n")
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)
            self.assertIn("oversized_files[crates/demo/src/lib.rs] 4 -> 6", out)

    def test_crossing_or_new_oversized_file_only_warns_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": "a\nb\n"},
                             {"crates": {}, "max_file_lines": 3})
            write(tmp, "crates/demo/src/lib.rs", "a\nb\nc\nd\n")
            write(tmp, "crates/demo/src/new.rs", "a\nb\nc\nd\ne\n")  # untracked brand-new file
            with patched_environment(GITHUB_ACTIONS=""):
                code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)
            self.assertIn("warning: crates/demo/src/lib.rs now has 4 lines (it had 2;", out)
            self.assertIn("warning: crates/demo/src/new.rs now has 5 lines (it had 0;", out)
            with patched_environment(GITHUB_ACTIONS="true"):
                code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)
            self.assertIn("\n::warning file=crates/demo/src/new.rs::", "\n" + out)

    def test_unreadable_old_contents_are_an_error_not_an_empty_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": "#[allow(dead_code)]\nfn a() {}\n"})
            blob = git_run(tmp, "rev-parse", "HEAD:crates/demo/src/lib.rs").strip()
            write(tmp, "crates/demo/src/lib.rs", "#[allow(dead_code)]\nfn b() {}\n")
            lose_object(tmp, blob)
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 1, out)
            self.assertIn("could not compare the changed files", out)
            self.assertNotIn("allows[dead_code]", out)

    def test_unreadable_old_baseline_is_an_error_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": "a\n"}, {"crates": {}, "max_file_lines": 3})
            blob = git_run(tmp, "rev-parse", "HEAD:tools/health_baseline.json").strip()
            lose_object(tmp, blob)
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 1, out)
            self.assertIn("cannot read tools/health_baseline.json", out)

    @unittest.skipIf(os.name == "nt", "Windows has no such file names")
    def test_a_file_name_cannot_write_its_own_log_lines_or_hide_a_file_base(self):
        for name in ("a,foo::bar\n::notice::x.rs", "a\rb.rs"):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                args = self.repo(tmp, {"crates/demo/src/lib.rs": "a\n"}, {"crates": {}, "max_file_lines": 3})
                write(tmp, "crates/demo/src/" + name, "#[allow(dead_code)]\nb\nc\nd\n")
                with patched_environment(GITHUB_ACTIONS="true"):
                    code, out = run_main(*args, "--base", "HEAD")
                self.assertEqual(code, 1, out)
                self.assertEqual(len(out.splitlines()), 1, out)

    def test_names_from_the_pull_request_cannot_write_workflow_commands_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/a##[notice]b/src/lib.rs": "a\nb\nc\nd\n"},
                             {"crates": {}, "max_file_lines": 3})
            write(tmp, "crates/a##[notice]b/src/lib.rs", "a\nb\nc\nd\ne\n")
            check_health.write_baseline(Path(tmp) / "tools" / "health_baseline.json",
                                        {"crates": {"demo": {"allows": {"x\n::notice::y": 1}}}, "max_file_lines": 3})
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 1, out)
            self.assertIn("4 -> 5", out)
            self.assertIn("x\\n::notice::y", out)
            self.assertNotIn("##[", out)
            self.assertFalse([line for line in out.splitlines() if line.lstrip().startswith("::")], out)

    def test_update_reports_an_unreadable_old_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": "a\n"}, {"crates": {}, "max_file_lines": 3})
            lose_object(tmp, git_run(tmp, "rev-parse", "HEAD:tools/health_baseline.json").strip())
            code, out = run_main(*args, "--base", "HEAD", "--update")
            self.assertEqual(code, 1, out)
            self.assertIn("cannot read tools/health_baseline.json", out)

    def test_pure_rename_of_a_legacy_oversized_file_passes_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/big.rs": "a\nb\nc\nd\n"},
                             {"crates": {"demo": {"oversized_files": {
                                 "crates/demo/src/big.rs": 4}}}, "max_file_lines": 3})
            git_run(tmp, "mv", "crates/demo/src/big.rs", "crates/demo/src/renamed.rs")
            code, out = run_main(*args, "--base", "HEAD")
            self.assertEqual(code, 0, out)

    def test_staged_and_committed_allow_additions_fail_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": ""})
            base_sha = git_run(tmp, "rev-parse", "HEAD").strip()
            write(tmp, "crates/demo/src/lib.rs", "#[allow(dead_code)]\n")
            git_run(tmp, "add", "crates/demo/src/lib.rs")  # staged, not committed
            code, out = run_main(*args, "--base", base_sha)
            self.assertEqual(code, 1, out)
            self.assertIn("new allows[dead_code]", out)
            git_run(tmp, "commit", "-q", "-m", "add an allow")  # now committed on the branch
            code, out = run_main(*args, "--base", base_sha)
            self.assertEqual(code, 1, out)
            self.assertIn("new allows[dead_code]", out)

    def test_staged_deletion_counts_the_nonignored_working_file_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = "crates/demo/src/lib.rs"
            original = "#[allow(dead_code)]\nfn old_helper() {}\n"
            args = self.repo(tmp, {path: original}, {"crates": {}, "max_file_lines": 1})
            git_run(tmp, "rm", "--cached", "--", path)
            self.assertEqual(git_run(tmp, "diff", "--name-status", "HEAD").strip(), f"D\t{path}")
            self.assertEqual(git_run(tmp, "ls-files", "--others", "--exclude-standard").strip(), path)
            argv = [sys.executable, check_health.__file__, *map(str, args), "--base", "HEAD"]
            for state, status, message in (
                ("unchanged", 0, "Code-health ratchet passed"),
                ("increased", 1, "allows[dead_code] increased 1 -> 2"),
                ("ignored", 0, "Code-health ratchet passed"),
            ):
                with self.subTest(state=state):
                    if state == "increased":
                        write(tmp, path, original + "#[allow(dead_code)]\nfn new_helper() {}\n")
                    elif state == "ignored":
                        write(tmp, ".gitignore", f"/{path}\n")
                        self.assertEqual(git_run(tmp, "ls-files", "--others", "--exclude-standard").strip(),
                                         ".gitignore")
                    result = subprocess.run(argv, cwd=tmp, capture_output=True, encoding="utf-8", timeout=30)
                    self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                    self.assertIn(message, result.stdout)
                    self.assertNotIn(f"{path} now has", result.stdout)

    def test_pull_request_merge_is_checked_against_its_first_parent(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = self.repo(tmp, {"crates/demo/src/lib.rs": "fn g() {}\n"})
            base_sha = git_run(tmp, "rev-parse", "HEAD").strip()
            git_run(tmp, "checkout", "-q", "-b", "work")
            write(tmp, "crates/demo/src/lib.rs", "// work\nfn g() {}\n")
            git_run(tmp, "commit", "-q", "-am", "work")
            git_run(tmp, "checkout", "-q", "main")
            # Main drifts after the branch left it: a new allow in an untouched file.
            write(tmp, "crates/demo/src/other.rs", "#[allow(dead_code)]\n")
            git_run(tmp, "add", "-A")
            git_run(tmp, "commit", "-q", "-m", "main drift")
            git_run(tmp, "checkout", "-q", "--detach", "main")
            git_run(tmp, "merge", "-q", "--no-ff", "-m", "merge work", "work")
            with mock.patch.object(merge_base, "ROOT", Path(tmp)):
                code, out = run_main(*args, "--base", base_sha, "--pull-request-merge")
                self.assertEqual(code, 0, out)  # main's drift is in the first parent, not the PR
                code, out = run_main(*args, "--base", base_sha)
                self.assertEqual(code, 1, out)  # against the old base it is charged to the merge
                self.assertIn("new allows[dead_code]", out)


if __name__ == "__main__":
    unittest.main()
