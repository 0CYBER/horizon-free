"""tools/ci/check_game_boot_tests.py: an unignored test may not boot the game (tools/ci/rust_tests.py reads the source)."""
import contextlib
import io
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest.mock import patch

from tools.ci import check_game_boot_tests as check, rust_tests


class RustTests(unittest.TestCase):
    def test_comments_and_literals_are_blanked_with_their_lines_kept(self):
        source = textwrap.dedent('''\
            let a = "fn fake() { with_game(); }"; // fn comment() {}
            /* fn block() { /* nested */ } */ let b = r#"fn raw() {}"#;
            let c = '{'; let d: &'static str = b"}"; let e = '\\'';
            ''')
        text = rust_tests.blank(source)
        self.assertEqual(text.count("\n"), source.count("\n"))
        self.assertEqual(len(text), len(source))
        self.assertNotIn("fn", text)
        self.assertNotIn("{", text.split("\n")[2])
        self.assertIn("'static", text)

    def test_functions_their_attributes_and_bodies(self):
        source = textwrap.dedent("""\
            #[cfg(test)]
            mod tests {
                #[test]
                #[ignore = "daily"]
                fn ignored() -> Result<(), Box<dyn Fn() -> u8>> { inner() }

                #[tokio::test]
                pub(crate) async fn runtime() { let x = "}"; }

                #[cfg_attr(miri, ignore)]
                #[test]
                fn conditionally_ignored() {}

                fn helper<F: Fn() -> u8>(f: F) where F: Copy { f(); }
                fn declared();
            }
            """)
        found = {function.name: function for function in rust_tests.functions(source)}
        self.assertEqual(set(found), {"ignored", "runtime", "conditionally_ignored", "helper"})
        self.assertEqual(found["ignored"].line, 5)
        self.assertTrue(found["ignored"].is_test and found["ignored"].is_ignored)
        self.assertIn("inner()", found["ignored"].body)
        self.assertTrue(found["runtime"].is_test and not found["runtime"].is_ignored)
        # Conditionally ignored still runs somewhere: not ignored, conservatively.
        self.assertFalse(found["conditionally_ignored"].is_ignored)
        self.assertFalse(found["ignored"].is_daily)
        kept = {function.name: function for function in rust_tests.functions(source, rust_tests.DAILY_KEEP)}
        self.assertTrue(kept["ignored"].is_daily and not kept["runtime"].is_daily)
        self.assertFalse(found["helper"].is_test)
        self.assertIn("f();", found["helper"].body)

    def test_a_test_attribute_behind_a_condition_makes_a_test(self):
        for attribute in ("cfg_attr(test, test)", "cfg_attr(not(miri), tokio :: test(flavor = \"x\"))",
                          "cfg_attr(all(unix, test), allow(dead_code), test)", "cfg_attr(unix, cfg_attr(test, test))"):
            with self.subTest(attribute=attribute):
                source = f"#[{attribute}]\nfn t() {{ with_game(); }}\n"
                self.assertTrue(rust_tests.functions(source)[0].is_test)
                self.assertEqual(check.offenders(source, ["with_game"])[0][1], "with_game")
        for attribute in ("cfg_attr(test, allow(dead_code))", "cfg_attr(test, allow(test))", "cfg_attr(test)",
                          "m([#[cfg_attr(test, test)] fn g() {}])",
                          "cfg_attr(test, m([#[cfg_attr(test, test)] fn g() {}]))"):
            with self.subTest(attribute=attribute):
                self.assertFalse(rust_tests.functions(f"#[{attribute}]\nfn t() {{}}\n")[-1].is_test)

    def test_a_fn_token_tree_inside_an_attribute_is_not_a_function(self):
        # `#[some_macro(...)]` takes a token tree; the `fn generated` in it is not an item and must not
        # inherit the `#[test]` of an earlier item and be reported as a test that boots the game.
        source = textwrap.dedent("""\
            #[test]
            #[some_macro(fn generated() { with_game(); })]
            fn real() {}
            """)
        found = {function.name: function for function in rust_tests.functions(source)}
        self.assertEqual(set(found), {"real"})
        self.assertTrue(found["real"].is_test)
        self.assertEqual([(function.name, chain) for function, chain in check.offenders(source, ["with_game"])], [])
        spaced = source.replace("#[some_macro(", "# [some_macro(")
        self.assertEqual({f.name for f in rust_tests.functions(spaced)}, {"real"})

    def test_a_fn_token_tree_is_excluded_in_every_attribute_form(self):
        # Attributes are matched as whole token trees, so a `fn` inside one is skipped however the tree
        # is written: with `;`/`{}` before the opener, a nested `[`, an inner attribute, or a nested
        # attribute that must not be lent to the `fn` inside it.
        for source in ("#[m(struct S; fn g() {})] fn real() {}",
                       "#[m({} fn g() {})] fn real() {}",
                       "#[m([fn g() {}])] fn real() {}",
                       "#![m(fn g() {})] fn real() {}",
                       "#[m([#[test] fn g() {}])] fn real() {}"):
            with self.subTest(source=source):
                found = {function.name: function for function in rust_tests.functions(source)}
                self.assertEqual(set(found), {"real"})
                self.assertFalse(found["real"].is_test)

    def test_a_function_with_angle_operators_in_its_signature_is_found(self):
        # `<` and `<<` in a const expression are operators, not generic delimiters: they must not hide
        # the function (and its body) from the guards that read it.
        for signature in ("fn f<T: Foo<{ N < M }>>() { body(); }",
                          "fn f<const N: usize = { 1 << 2 }>() { body(); }",
                          "fn f(x: [u8; 1 << 2]) { body(); }",
                          "fn f(_: [u8; { let b = 2 > 1; b as usize }]) { body(); }"):
            with self.subTest(signature=signature):
                found = {function.name: function for function in rust_tests.functions(signature)}
                self.assertEqual(set(found), {"f"})
                self.assertIn("body();", found["f"].body)


class GameBootCheck(unittest.TestCase):
    NAMES = ["Game::new", "with_game"]

    def offenders(self, source):
        return [(function.name, chain) for function, chain in check.offenders(textwrap.dedent(source), self.NAMES)]

    def test_a_test_that_boots_directly_or_through_a_same_file_helper_is_named(self):
        self.assertEqual(self.offenders("""\
            fn server_game() -> Game { Game::new(1) }
            fn silent_game() -> Game { let g = server_game(); g }
            #[test]
            fn direct() { with_game(|game| {}); }
            #[test]
            fn through_helpers() { let game = silent_game(); }
            #[test]
            #[ignore = "daily"]
            fn moved() { with_game(|game| {}); }
            #[test]
            fn unit() { let text = "with_game(x)"; // with_game(y)
            }
            #[test]
            fn other_new() { Vec::new(); without_game(); }
            """), [("direct", "with_game"), ("through_helpers", "silent_game -> server_game -> Game::new")])

    def test_a_turbofish_on_the_type_does_not_hide_the_fixture_call(self):
        pattern = check.call("Game::new")
        for snippet in ("Game::new()", "Game :: new ()", "Game::<T>::new()",
                        "Game::<'a, T>::new()", "Game::<T>::new::<U>()"):
            with self.subTest(snippet=snippet):
                self.assertIsNotNone(pattern.search(snippet), snippet)
        self.assertIsNone(pattern.search("Game::<T>::new"), "a bare path is not a call")
        self.assertEqual(self.offenders("""\
            #[test]
            fn boots() { Game::<T>::new(1); }
            #[test]
            #[ignore = "daily"]
            fn moved() { Game::<'a, T>::new(1); }
            """), [("boots", "Game::new")])

    def test_a_qualified_path_spelling_does_not_hide_the_fixture(self):
        pattern = check.call("Game::new")
        for snippet in ("<Game>::new()", "<crate::Game>::new()", "<Game<T>>::new()"):
            with self.subTest(snippet=snippet):
                self.assertIsNotNone(pattern.search(snippet), snippet)
        for snippet in ("Vec<Game>::new()", "Vec::<Game>::new()", "something::<Game>::new()"):
            with self.subTest(snippet=snippet):
                self.assertIsNone(pattern.search(snippet), snippet)
        self.assertEqual(self.offenders("""\
            #[test]
            fn qualified_value() { let make = <Game>::new; let _ = make(); }
            #[test]
            fn crate_qualified_value() { let make = <crate::Game>::new; let _ = make(); }
            #[test]
            fn qualified_call() { <Game>::new(1); }
            #[test]
            fn generic_qualified_value() { let make = <Game<T>>::new; }
            #[test]
            fn non_fixture_type() { let make = <Other>::new; let _ = make(); }
            #[test]
            fn non_fixture_crate_type() { let make = <crate::Other>::new; let _ = make(); }
            #[test]
            fn generic_argument_type() { let v = Vec::<Game>::new(); }
            """), [
                ("qualified_value", "Game::new"),
                ("crate_qualified_value", "Game::new"),
                ("qualified_call", "Game::new"),
                ("generic_qualified_value", "Game::new"),
            ])

    def test_a_fixture_taken_as_a_value_boots_the_game(self):
        self.assertEqual(self.offenders("""\
            use crate::fixtures::{with_game as with_base_game, Game as LoadedGame};
            fn helper() { run(with_game); }
            #[test]
            fn bound() { let boot = with_game; boot(|game| {}); }
            #[test]
            fn passed() { run(with_game); }
            #[test]
            fn paired() { let pair = (with_game, Game::new); }
            #[test]
            fn aliased() { run(with_base_game); }
            #[test]
            fn aliased_type() { let make = LoadedGame::new; }
            #[test]
            fn path_qualified() { run(crate::fixtures::with_game); }
            #[test]
            fn turbofish_value() { let boot = with_game::<T>; }
            #[test]
            fn turbofish_type_value() { let make = Game::new::<T>; }
            #[test]
            fn through_helper() { run(helper); }
            #[test]
            fn called_and_taken() { with_game::<T>(|game| {}); run(with_game); }
            #[test]
            #[ignore = "daily"]
            fn moved() { run(with_game); }
            """), [
                ("bound", "with_game"),
                ("passed", "with_game"),
                ("paired", "Game::new"),
                ("aliased", "with_base_game -> with_game"),
                ("aliased_type", "LoadedGame::new -> Game::new"),
                ("path_qualified", "with_game"),
                ("turbofish_value", "with_game"),
                ("turbofish_type_value", "Game::new"),
                ("through_helper", "helper -> with_game"),
                ("called_and_taken", "with_game"),
            ])

    def test_a_name_that_is_not_the_fixture_does_not_boot_the_game(self):
        self.assertEqual(self.offenders("""\
            #[test]
            fn field_and_method() { let x = obj.with_game; }
            #[test]
            fn longer_names() { run(with_game_at); run(my_with_game); let x = Game::newer; let y = MyGame::new; }
            #[test]
            fn macro_name() { with_game!(x); with_game!{x} with_game![x]; }
            #[test]
            fn field_name() { let s = S { with_game: 1 }; }
            #[test]
            fn mentioned() { let text = "with_game"; // with_game
            }
            #[test]
            fn imported_only() { use crate::fixtures::with_game; }
            #[test]
            fn longer_path() { run(with_game::thing); }
            """), [])

    def test_a_helper_may_be_a_method_but_its_field_namesake_is_not_it(self):
        self.assertEqual(self.offenders("""\
            fn boot() { with_game(|game| {}); }
            #[test]
            fn method() { obj.boot(); }
            #[test]
            fn value() { run(boot); }
            #[test]
            fn field() { let x = obj.boot; }
            """), [("method", "boot -> with_game"), ("value", "boot -> with_game")])

    def test_a_function_that_binds_the_name_is_searched_for_calls_only(self):
        self.assertEqual(self.offenders("""\
            #[test]
            fn local() { let with_game = 1; run(with_game); }
            #[test]
            fn qualified_call() { let with_game = 1; crate::fixtures::with_game(|_| {}); }
            """), [("qualified_call", "with_game")])

    def test_import_aliases_reach_fixtures_directly_and_through_helpers(self):
        self.assertEqual(self.offenders("""\
            use crate::fixtures::{other, with_game as with_base_game};
            use crate::fixtures::Game as LoadedGame;
            // use crate::fixtures::with_game as commented;
            const MENTION: &str = "use crate::fixtures::with_game as quoted;";
            fn helper() { with_base_game(|game| {}); }
            #[test]
            fn direct() { with_base_game(|game| {}); }
            #[test]
            fn via_helper() { helper(); }
            #[test]
            fn via_type() { LoadedGame::<T>::new(1); }
            #[test]
            #[ignore = "daily"]
            fn moved() { with_base_game(|game| {}); }
            #[test]
            fn unit() { commented(); quoted(); }
            """), [
                ("direct", "with_base_game -> with_game"),
                ("via_helper", "helper -> with_base_game -> with_game"),
                ("via_type", "LoadedGame::new -> Game::new"),
            ])

    def test_comments_within_an_import_do_not_hide_the_alias(self):
        self.assertEqual(self.offenders("""\
            use crate::fixtures::with_game /* original fixture */ as /* local name */ with_base_game;
            #[test]
            fn boots() { with_base_game(|game| {}); }
            """), [("boots", "with_base_game -> with_game")])

    def test_unicode_aliases_are_reported_under_a_non_utf8_locale(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "fixture.rs"
            path.write_text(textwrap.dedent("""\
                use crate::fixtures::{with_game as \u6771\u4eac, with_game as \u2118};
                #[test]
                fn unicode() { \u6771\u4eac(|game| {}); }
                #[test]
                fn unicode_symbol() { \u2118(|game| {}); }
                """), encoding="utf-8")
            env = {**os.environ, "PYTHONIOENCODING": "ascii"}
            result = subprocess.run([sys.executable, "-X", "utf8=0", check.__file__, str(path)],
                                    env=env, capture_output=True, timeout=15)
        self.assertEqual(result.returncode, 1, result.stderr)
        output = result.stdout.decode("utf-8")
        self.assertIn("test `unicode` boots the game (\u6771\u4eac -> with_game)", output)
        self.assertIn("test `unicode_symbol` boots the game (\u2118 -> with_game)", output)

    def test_raw_aliases_match_both_spellings_for_functions_and_types(self):
        self.assertEqual(self.offenders("""\
            use crate::fixtures::{r#with_game as r#boot, r#Game as r#LoadedGame};
            #[test]
            fn plain_function() { boot(|game| {}); }
            #[test]
            fn raw_function() { r#boot(|game| {}); }
            #[test]
            fn plain_type() { LoadedGame::new(1); }
            #[test]
            fn raw_type() { r#LoadedGame::r#new(1); }
            """), [
                ("plain_function", "boot -> with_game"),
                ("raw_function", "boot -> with_game"),
                ("plain_type", "LoadedGame::new -> Game::new"),
                ("raw_type", "LoadedGame::new -> Game::new"),
            ])

    def test_alias_chains_stop_when_an_alias_from_another_scope_repeats_a_name(self):
        self.assertEqual(self.offenders("""\
            use crate::fixtures::with_game as first;
            use self::first as second;
            mod other { use super::second as first; }
            #[test]
            fn direct() { first(|game| {}); }
            #[test]
            fn chained() { second(|game| {}); }
            """), [("direct", "first -> with_game"), ("chained", "second -> first -> with_game")])

    def test_a_file_without_a_fixture_call_is_not_read_further(self):
        with patch.object(check.rust_tests, "functions") as functions:
            self.assertEqual(check.offenders("#[test]\nfn plain() { Game::default(); }\n", self.NAMES), [])
        functions.assert_not_called()

    def test_the_fixture_list_reads_names_and_refuses_anything_else(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "fixtures.txt"
            path.write_text("# note\nwith_game  # the usual one\n\nGame::new\n")
            self.assertEqual(check.fixtures(path), ["with_game", "Game::new"])
            path.write_text("with_game(\n")
            with self.assertRaises(SystemExit):
                check.fixtures(path)

    def test_the_committed_list_names_fixtures_that_exist(self):
        for name in check.fixtures():
            function = name.rsplit("::", 1)[-1]
            found = subprocess.run(["git", "grep", "-q", "-w", "-E", f"fn {function}", "--", "crates/*.rs"],
                                   cwd=check.ROOT)
            self.assertEqual(found.returncode, 0, f"{name} is not defined anywhere under crates/")

    def test_main_fails_naming_each_offender(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "a.rs").write_text("#[test]\nfn boots() { with_game(|g| {}); }\n")
            (root / "b.rs").write_text("#[test]\nfn fine() {}\n")
            launcher = root / "launcher/src"
            launcher.mkdir(parents=True)
            (launcher / "sdk.rs").write_text(
                "use crate::sdk::{with_game as with_mock, Game as MockGame};\n"
                "#[test]\nfn mocked_sdk() { with_game(|g| {}); with_mock(|g| {}); MockGame::new(); }\n"
            )
            (launcher / "integration.rs").write_text("#[test]\nfn loads_client() { with_game_at(|g| {}); }\n")
            with patch.object(check, "ROOT", root), \
                    patch.object(check, "fixtures", return_value=[*self.NAMES, "with_game_at"]), \
                    contextlib.redirect_stdout(io.StringIO()) as log:
                self.assertEqual(check.main(["a.rs", "b.rs"]), 1)
                self.assertEqual(check.main(["launcher/../a.rs"]), 1)
                self.assertEqual(check.main(["b.rs", "launcher/src/sdk.rs"]), 0)
                self.assertEqual(check.main(["launcher/src/integration.rs"]), 1)
        self.assertIn("::error::a.rs:2: test `boots` boots the game (with_game)", log.getvalue())
        self.assertIn("test `loads_client` boots the game (with_game_at)", log.getvalue())
        self.assertNotIn("mocked_sdk", log.getvalue())


if __name__ == "__main__":
    unittest.main()
