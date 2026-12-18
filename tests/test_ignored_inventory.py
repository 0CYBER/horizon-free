"""Descriptive ignores cannot vanish between normal and exact-selected daily tests."""
import os
import shutil
import tempfile
import unittest
from pathlib import Path

from tools.ci import ignored_inventory, ignored_tests


class IgnoredInventory(unittest.TestCase):
    @unittest.skipUnless(shutil.which("cargo") or os.environ.get("HORIZON_GAME_DISCOVERY"),
                         "needs cargo, or HORIZON_GAME_DISCOVERY set to a built horizon-game-discovery")
    def test_unselected_descriptive_ignore_and_flattened_daily_selection(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)

            def put(path, text):
                file = root / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(text)

            put("Cargo.toml", '[workspace]\nmembers = ["crates/horizon-client", "crates/horizon-relay"]\n')
            put("launcher/Cargo.toml", '[package]\nname = "horizon-launcher"\n[workspace]\nmembers = []\n')
            put("crates/horizon-client/Cargo.toml", '[package]\nname = "horizon-client"\n')
            put("crates/horizon-client/src/lib.rs", "mod game;\n")
            put("crates/horizon-client/src/game.rs", 'include!(concat!(env!("OUT_DIR"), "/game_modules.rs"));\n')
            put("crates/horizon-client/src/game/blocks/.game-area", "")
            put("crates/horizon-client/src/game/blocks/widget.rs",
                'mod tests { include!("widget_parts/tests.rs"); }\n')
            put("crates/horizon-client/src/game/blocks/widget_parts/tests.rs",
                '#[test] #[ignore = "daily"] fn daily_test() { assert_eq!(1, 1); }\n')
            put("crates/horizon-relay/Cargo.toml",
                '[package]\nname = "horizon-relay"\n[lib]\npath = "../relay-shared/lib.rs"\n')
            put("crates/relay-shared/lib.rs",
                'const EXAMPLE: &str = r#"#[test] #[ignore = "example"] fn not_a_test() {}"#;\n'
                '/* #[test] #[ignore = "comment"] fn also_not_a_test() {} */\n'
                'mod tests { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/ignored_case.rs")); }\n')
            put("crates/horizon-relay/src/ignored_case.rs",
                '#[test] #[ignore = "needs prepared resources"] fn otherwise_unselected() {}\n')
            # Exercise the real source-only traversal: flattened game modules, explicit lib paths,
            # both include! forms, and fake tests in strings/comments. It never builds the game.
            functions = ignored_inventory.tests(root)
            self.assertEqual(len(functions), 2)
            daily = ignored_tests.Row("horizon-client", "game::widget::tests::daily_test", "lib", "daily",
                                      "daily-horizon-client.txt", "resources")
            failures = ignored_inventory.problems([daily], functions, {})
            self.assertEqual(len(failures), 1)
            self.assertIn("horizon-relay tests::otherwise_unselected", failures[0])
            wrong = daily._replace(test="game::blocks::widget::tests::daily_test")
            self.assertEqual(len(ignored_inventory.problems([wrong], functions, {})), 3)
            allowed = {("horizon-relay", "lib", "tests::otherwise_unselected", "needs prepared resources"): {
                "rationale": "An external runner supplies this private fixture."}}
            self.assertEqual(ignored_inventory.problems([daily], functions, allowed), [])
            changed = [function._replace(reason="new descriptive ignore")
                       if function.package == "horizon-relay" else function for function in functions]
            self.assertEqual(len(ignored_inventory.problems([daily], changed, allowed)), 1)
            empty = [function._replace(reason="") if function.package == "horizon-relay" else function
                     for function in functions]
            self.assertEqual(len(ignored_inventory.problems([daily], empty, allowed)), 1)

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
