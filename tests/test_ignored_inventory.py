"""Descriptive ignores cannot vanish between normal and exact-selected daily tests."""
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools.ci import ignored_inventory, ignored_tests


class IgnoredInventory(unittest.TestCase):
    def test_explicit_targets_use_conventional_roots_without_discovery(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            fixtures = {
                "Cargo.toml": ('[package]\nname = "fixture"\nversion = "0.1.0"\n'
                               'edition = "2024"\nautotests = false\n'
                               '[workspace]\nmembers = []\n[[test]]\nname = "smoke"\n'),
                "launcher/Cargo.toml": '[workspace]\nmembers = []\n',
                "src/lib.rs": "",
                "tests/smoke/main.rs": "#[test] fn smoke() {}\n",
                "tests/undeclared.rs": "#[test] fn undeclared() {}\n",
            }
            for path, content in fixtures.items():
                file = root / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(content, encoding="utf-8")

            self.assertEqual(ignored_inventory.target_roots(root), [
                ("fixture", "lib", "src/lib.rs", "."),
                ("fixture", "test:smoke", "tests/smoke/main.rs", "."),
            ])

    @unittest.skipUnless(shutil.which("cargo") or os.environ.get("HORIZON_GAME_DISCOVERY"),
                         "needs cargo, or HORIZON_GAME_DISCOVERY set to a built horizon-game-discovery")
    def test_unselected_descriptive_ignore_and_flattened_daily_selection(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)

            def put(path, text):
                file = root / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(text, encoding="utf-8")

            put("Cargo.toml", '[workspace]\nmembers = ["crates/horizon-client", "crates/horizon-relay"]\n')
            put("launcher/Cargo.toml", '[package]\nname = "horizon-launcher"\n[workspace]\nmembers = []\n')
            put("crates/horizon-client/Cargo.toml", '[package]\nname = "horizon-client"\n')
            put("crates/horizon-client/src/lib.rs", "mod game;\n")
            put("crates/horizon-client/src/game.rs", 'include!(concat!(env!("OUT_DIR"), "/game_modules.rs"));\n')
            put("crates/horizon-client/src/game/blocks/.game-area", "")
            put("crates/horizon-client/src/game/blocks/widget.rs",
                'mod tests { include!("widget_parts/tests.rs"); }\n')
            put("crates/horizon-client/src/game/blocks/widget_parts/tests.rs",
                '#[test] #[ignore = "daily"] fn daily_tāst() { assert_eq!(1, 1); }\n')
            put("crates/horizon-relay/Cargo.toml",
                '[package]\nname = "horizon-relay"\n[lib]\npath = "../relāy-shared/lib.rs"\n')
            put("crates/relāy-shared/lib.rs",
                'const EXAMPLE: &str = r#"#[test] #[ignore = "example"] fn not_a_test() {}"#;\n'
                '/* #[test] #[ignore = "comment"] fn also_not_a_test() {} */\n'
                'mod tests { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/ignored_case.rs")); }\n')
            put("crates/horizon-relay/src/ignored_case.rs",
                '#[test] #[ignore = "needs prepared dāta"] fn otherwise_unselected() {}\n')
            put("exceptions.json", json.dumps([{
                "package": "horizon-relay",
                "target": "lib",
                "test": "tests::otherwise_unselected",
                "reason": "needs prepared dāta",
                "rationale": "An external runner supplies this private fixture.",
            }], ensure_ascii=False))
            # Exercise the real source-only traversal: flattened game modules, explicit lib paths,
            # both include! forms, fake tests in strings/comments, and Unicode target paths and
            # test identities. It never builds the game.
            functions = ignored_inventory.tests(root)
            self.assertEqual(len(functions), 2)
            self.assertEqual(ignored_inventory.tests(root, jobs=2), functions)
            daily = ignored_tests.Row("horizon-client", "game::widget::tests::daily_tāst", "lib", "daily",
                                      "daily-horizon-client.txt", "resources")
            failures = ignored_inventory.problems([daily], functions, {})
            self.assertEqual(len(failures), 1)
            self.assertIn("horizon-relay tests::otherwise_unselected", failures[0])
            wrong = daily._replace(test="game::blocks::widget::tests::daily_tāst")
            self.assertEqual(len(ignored_inventory.problems([wrong], functions, {})), 3)
            allowed = ignored_inventory.exceptions(root / "exceptions.json")
            self.assertEqual(ignored_inventory.problems([daily], functions, allowed), [])
            changed = [function._replace(reason="new descriptive ignore")
                       if function.package == "horizon-relay" else function for function in functions]
            self.assertEqual(len(ignored_inventory.problems([daily], changed, allowed)), 1)
            empty = [function._replace(reason="") if function.package == "horizon-relay" else function
                     for function in functions]
            self.assertEqual(len(ignored_inventory.problems([daily], empty, allowed)), 1)

    @unittest.skipUnless(shutil.which("cargo") or os.environ.get("HORIZON_GAME_DISCOVERY"),
                         "needs cargo, or HORIZON_GAME_DISCOVERY set to a built horizon-game-discovery")
    def test_parallel_inventory_preserves_output_and_first_error_across_batches(self):
        # Run the actual binary: aliases of a source are distinct targets, and an error stops output
        # at the same target even with later failures or successful targets already parsed.
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            (root / "test.rs").write_text('#[test] #[ignore = "daily"] fn tāst() {}', encoding="utf-8")
            (root / "bad.rs").write_text("fn broken(", encoding="utf-8")
            (root / "reason.rs").write_text("#[test] #[ignore = bad] fn test() {}", encoding="utf-8")
            rows = [f"p\ttest:alias{index}\ttest.rs\t." for index in range(140)]
            binary = os.environ.get("HORIZON_GAME_DISCOVERY")
            command = [binary] if binary else ["cargo", "run", "--quiet", "--locked", "-p",
                                              "horizon-game-discovery", "--bin", "horizon-game-discovery", "--"]
            def inventory(inputs, jobs):
                return subprocess.run([*command, str(root), "--jobs", str(jobs)],
                                      input="".join(row + "\n" for row in inputs),
                                      capture_output=True, encoding="utf-8", cwd=ignored_inventory.ROOT)

            good = inventory(rows, 2)
            self.assertEqual(good.returncode, 0, good.stderr)
            self.assertEqual([(item["target"], item["name"]) for item in map(json.loads, good.stdout.splitlines())],
                             [(f"test:alias{index}", "tāst") for index in range(140)])
            empty = inventory([], 2)
            self.assertEqual((empty.returncode, empty.stdout), (0, ""))
            self.assertNotEqual(inventory(rows[:1], 9).returncode, 0)
            for first, second, diagnostic in (
                ("p\tbad\tbad.rs\t.", "p\treason\treason.rs\t.", "bad.rs:"),
                ("p\treason\treason.rs\t.", "p\tbad\tbad.rs\t.", "ignore reason must be a string"),
            ):
                with self.subTest(first=first):
                    inputs = rows + [first, rows[0], second]
                    serial, parallel = inventory(inputs, 1), inventory(inputs, 2)
                    self.assertEqual(serial.returncode, 1)
                    self.assertIn(diagnostic, serial.stderr)
                    self.assertEqual(serial.stdout, good.stdout)
                    self.assertEqual((parallel.returncode, parallel.stdout, parallel.stderr),
                                     (serial.returncode, serial.stdout, serial.stderr))

    @unittest.skipUnless(shutil.which("cargo") or os.environ.get("HORIZON_GAME_DISCOVERY"),
                         "needs cargo, or HORIZON_GAME_DISCOVERY set to a built horizon-game-discovery")
    def test_parallel_workers_can_scan_deep_inline_modules(self):
        # A 2 MiB Rust worker stack overflows on this source in a debug build on Linux, even
        # though the main-thread scan succeeds. Pin the smaller setting and exercise the real
        # worker; the standalone tool must not depend on the ambient worker stack size.
        depth = 400
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            (root / "Cargo.toml").write_text(
                '[package]\nname = "fixture"\n[workspace]\nmembers = []\n', encoding="utf-8")
            (root / "launcher").mkdir()
            (root / "launcher/Cargo.toml").write_text('[workspace]\nmembers = []\n', encoding="utf-8")
            (root / "src").mkdir()
            (root / "src/lib.rs").write_text(
                "mod n { " * depth + '#[test] #[ignore = "daily"] fn leaf() {}' + " }" * depth,
                encoding="utf-8")
            (root / "tests").mkdir()
            (root / "tests/plain.rs").write_text("#[test] fn other() {}", encoding="utf-8")
            with mock.patch.dict(os.environ, {"RUST_MIN_STACK": str(2 * 1024 * 1024)}):
                functions = ignored_inventory.tests(root, jobs=2)
            self.assertEqual(functions, (
                ignored_inventory.Test("fixture", "lib", str(Path("src/lib.rs")), 1,
                                       "n::" * depth + "leaf", "daily", True),
                ignored_inventory.Test("fixture", "test:plain", str(Path("tests/plain.rs")), 1, "other", None, False),
            ))

    def test_duplicate_daily_rows_are_reported_not_collapsed(self):
        # Two policy files list the same test identity; problems() used to build `daily` as a dict and
        # silently drop the earlier row, so neither its file nor the ambiguity was ever diagnosed.
        functions = (ignored_inventory.Test("p", "lib", "x.rs", 1, "slow_test", "daily", True),)
        first = ignored_tests.Row("p", "slow_test", "lib", "daily", "topic-a.txt", "slow")
        second = first._replace(file="topic-b.txt")
        problems = ignored_inventory.problems([first, second], functions, {})
        self.assertTrue(problems, "duplicate daily rows must never be silently dropped")
        self.assertTrue(any("topic-a.txt" in line and "topic-b.txt" in line for line in problems),
                        f"a finding must name both conflicting files: {problems}")
        # The ordinary single-row case keeps its quiet behavior: the row is satisfied by the function.
        self.assertEqual(ignored_inventory.problems([first], functions, {}), [])


if __name__ == "__main__":
    unittest.main()
