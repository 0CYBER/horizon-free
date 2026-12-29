"""tools/ci/reexec_include_ignored.py: a test that reruns its own executable selects the test, ignored or not."""
import contextlib
import io
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

from tools.ci import reexec_include_ignored as reexec

ROOT = Path(__file__).resolve().parents[1]


class Reruns(unittest.TestCase):
    def test_each_form_gains_include_ignored_once_and_a_selecting_rerun_is_left(self):
        source = textwrap.dedent('''\
            fn inline() { std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", &t]).status(); }
            fn listed() {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        NAME,
                    ])
                    .output();
            }
            fn chained() { Command::new(current_exe()).arg("--exact").arg(NAME).spawn(); }
            fn built() -> Command {
                let mut c = Command::new(std::env::current_exe().unwrap());
                c.args(["--exact", "actor"]);
                c
            }
            fn selecting() { Command::new(current_exe()).args(["--ignored", "--exact", NAME]).status(); }
            fn other() { Command::new(current_exe()).arg("--version").status(); }
            ''').split("\n")
        self.assertEqual(len(reexec.missing(source)), 4)
        fixed = reexec.fix(list(source))
        text = "\n".join(fixed)
        self.assertEqual(reexec.missing("\n".join(fixed).split("\n")), [])
        self.assertIn('.args(["--include-ignored", "--exact", &t])', text)
        self.assertIn('        "--include-ignored",\n            "--exact",', text)
        self.assertEqual(text.count('"--include-ignored"'), 4)
        self.assertIn('.arg("--include-ignored").arg("--exact")', text)
        self.assertIn('c.args(["--include-ignored", "--exact", "actor"])', text)
        self.assertIn('.args(["--ignored", "--exact", NAME])', text)
        self.assertEqual(reexec.fix(fixed), fixed)

    def test_a_single_arg_keeps_comments_and_whitespace(self):
        for argument in (
            '.arg(/* Keep the child focused. */ "--exact")',
            '.arg( "--exact" )',
            '.arg(/* "--ignored" is intentionally absent. */ "--exact")',
            '.arg(\n        /* Keep the child focused. */\n        "--exact",\n    )',
        ):
            with self.subTest(argument=argument):
                source = f'fn child() {{ Command::new(current_exe()){argument}.arg(NAME).status(); }}'
                fixed = "\n".join(reexec.fix(source.split("\n")))
                self.assertEqual(fixed, source.replace(argument, '.arg("--include-ignored")' + argument, 1))
                self.assertEqual(reexec.missing(fixed.split("\n")), [])

    def test_raw_arguments_keep_their_full_literals_and_comments(self):
        source = textwrap.dedent('''\
            fn one() { Command::new(current_exe()).arg(/* "--ignored" is absent */ r"--exact").arg(NAME).status(); }
            fn hashed() { Command::new(current_exe()).arg(r##"--exact"##).arg(NAME).status(); }
            fn many() { Command::new(current_exe()).args([r"--exact", NAME]).status(); }
            fn multi() {
                Command::new(current_exe())
                    .args([
                        r##"--exact"##,
                        NAME,
                    ])
                    .status();
            }
            fn selecting() { Command::new(current_exe()).args([r#"--ignored"#, r"--exact", NAME]).status(); }
            fn other() { Command::new(current_exe()).arg(r#"--exactly"#).status(); }
            ''').split("\n")
        self.assertEqual(len(reexec.missing(source)), 4)
        fixed = reexec.fix(list(source))
        text = "\n".join(fixed)
        self.assertIn('.arg("--include-ignored").arg(/* "--ignored" is absent */ r"--exact")', text)
        self.assertIn('.arg("--include-ignored").arg(r##"--exact"##)', text)
        self.assertIn('.args(["--include-ignored", r"--exact", NAME])', text)
        self.assertIn('            "--include-ignored",\n            r##"--exact"##,', text)
        self.assertEqual(fixed[-3:], source[-3:])
        self.assertEqual(reexec.missing(fixed), [])

    def test_a_rerun_marked_skip_is_left_alone(self):
        source = textwrap.dedent('''\
            fn game() {
                let mut game = Command::new(&image);
                // reexec_include_ignored: skip, the child reads these as launch arguments
                game.args(["--exact", NAME]).spawn();
            }
            fn unmarked() { Command::new(current_exe()).args(["--exact", NAME]).status(); }
            ''').split("\n")
        self.assertEqual([start for start, _ in reexec.missing(source)], [5])
        self.assertIn('game.args(["--exact", NAME])', "\n".join(reexec.fix(list(source))))

    def test_only_the_statements_of_the_command_itself_count(self):
        for case, source in (
            ("a command between its parts", """
                let mut a = Command::new(exe);
                a.args(["--exact", n]);
                Command::new(exe).args(["--include-ignored", "--exact", m]).output().unwrap();
                a.output().unwrap();"""),
            ("on one line", """
                let mut a = Command::new(exe); a.args(["--exact", n]);
                Command::new(exe).args(["--include-ignored", "--exact", m]).output().unwrap(); a.output().unwrap();"""),
            ("two kept at once", """
                let mut a = std::process::Command::new(exe);
                let mut b: Command = Command::new(exe);
                b.args(["--include-ignored", "--exact", m]);
                a.args(["--exact", n]);
                b.status().unwrap();
                a.status().unwrap();"""),
            ("another one's skip comment", """
                let mut a = Command::new(exe);
                a.args(["--exact", n]);
                Command::new(game)
                    // reexec_include_ignored: skip, launch arguments
                    .args(["--exact", m]).output().unwrap();
                a.output().unwrap();"""),
            ("a comment that ends it early", """
                Command::new(exe)
                    // we call .output() below
                    .args(["--exact", n])
                    .output();"""),
            ("a string that ends it early", """
                Command::new(exe).env("HOW", ".status()")
                    .args(["--exact", n])
                    .output();"""),
            ("the name taken by the next command", """
                let mut a = Command::new(exe);
                a.args(["--exact", n]);
                run(&mut a);
                a = Command::new(exe);
                a.args(["--include-ignored", "--exact", n]).status();"""),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), 1)
                fixed = reexec.fix(list(lines))
                self.assertEqual(reexec.missing(fixed), [])
                changed = [new for old, new in zip(lines, fixed) if old != new]
                self.assertEqual(len(changed), 1)
                self.assertIn('"--include-ignored", "--exact", n]', changed[0])

    def test_a_selecting_command_in_a_variable_is_left_alone(self):
        for source in (
            """
                let mut a = Command::new(exe);
                if ignored { a.arg("--ignored"); }
                a.args(["--exact", n]);
                let child = a.spawn();""",
            """
                let mut a = Command::new(image);
                a.args(["--exact", n]); // reexec_include_ignored: skip, launch arguments
                a.spawn();""",
            """
                let mut a = Command::new(exe);
                a.status().unwrap();
                other(["--exact", a]);""",
        ):
            with self.subTest(source=source):
                self.assertEqual(reexec.missing(textwrap.dedent(source).split("\n")), [])

    def test_a_command_bound_above_or_through_a_block_or_closure_is_followed(self):
        for source in (
            """
                let mut a =
                    Command::new(std::env::current_exe().unwrap());
                a.args(["--exact", "actor"]);
                a.status().unwrap();""",
            """
                let mut a: std::process::Command = {
                    Command::new(exe)
                };
                a.args(["--exact", "actor"]);
                a.status().unwrap();""",
            """
                let base = || Command::new(exe);
                let mut a = base();
                a.args(["--exact", "actor"]);
                a.status().unwrap();""",
        ):
            with self.subTest(source=source):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), 1)
                self.assertIn('a.args(["--include-ignored", "--exact", "actor"]);', "\n".join(reexec.fix(lines)))

    def test_a_command_moved_to_another_variable_is_followed(self):
        for move in ("let mut child = c;", "let child: &mut Command = &mut c;", "let child = c.env(KEY, value);",
                     "let first = c;\nlet mut child = first;", "let mut child = c;\nlet c = Command::new(other);"):
            for flag, found in (("", 1), ('"--include-ignored", ', 0)):
                with self.subTest(move=move, flag=flag), tempfile.TemporaryDirectory() as folder:
                    source = (f'fn f() {{\nlet mut c = Command::new(std::env::current_exe().unwrap());\n{move}\n'
                              f'child.args([{flag}"--exact", "actor"]);\nassert!(child.status().unwrap().success());\n}}\n')
                    path = Path(folder) / "moved.rs"
                    path.write_text(source)
                    with mock.patch.object(reexec, "ROOT", Path(folder)), \
                            mock.patch.object(reexec, "sources", return_value=[path]), \
                            contextlib.redirect_stdout(io.StringIO()):
                        self.assertEqual(reexec.main(True), found)
                        self.assertEqual(path.read_text(), source)
                        self.assertEqual(reexec.main(False), 0)
                        self.assertEqual(path.read_text(), source if not found else
                                         source.replace('"--exact"', '"--include-ignored", "--exact"'))
                        self.assertEqual(reexec.main(True), 0)

    def test_a_moved_from_or_rebound_name_no_longer_counts(self):
        for case, source, found in (
            ("moved from, then reused for a factory command", """
                let mut c = Command::new(exe);
                let mut child = c;
                child.args(["--exact", n]);
                c = make();
                c.arg("--include-ignored");
                child.status();""", 1),
            ("shadowed after a helper ran it", """
                let mut a = Command::new(exe);
                a.args(["--exact", n]);
                run(&mut a);
                let mut a = make();
                a.args(["--include-ignored", "--exact", m]);
                a.status();""", 1),
            ("reassigned from a factory", """
                let mut c = Command::new(exe);
                c.args(["--exact", n]);
                c = make();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("shadowed by a tuple pattern", """
                let mut c = Command::new(exe);
                c.args(["--exact", n]);
                let (c, _x) = pair();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("shadowed by a for loop, outer name resumes after", """
                let mut c = Command::new(exe);
                c.args(["--exact", n]);
                for c in others { c.arg("--include-ignored"); }
                c.status();""", 1),
            ("shadowed in a block, flag only inside it", """
                let mut c = Command::new(exe);
                c.args(["--exact", n]);
                { let mut c = make(); c.arg("--include-ignored"); }
                c.status();""", 1),
            ("shadowed in a block, flag after it counts again", """
                let mut c = Command::new(exe);
                c.args(["--exact", n]);
                { let mut c = make(); c.arg("--include-ignored"); }
                c.arg("--include-ignored");
                c.status();""", 0),
            ("borrowed, both names count", """
                let mut c = Command::new(exe);
                let child = &mut c;
                child.args(["--include-ignored", "--exact", n]);
                child.status();""", 0),
            ("method alias keeps the source name", """
                let mut c = Command::new(exe);
                let child = c.env(KEY, value);
                c.args(["--include-ignored", "--exact", n]);
                child.status();""", 0),
            ("shadowed by itself", """
                let mut c = Command::new(exe);
                let mut c = c;
                c.args(["--include-ignored", "--exact", n]);
                c.status();""", 0),
            ("moved back into the same name", """
                let mut c = Command::new(exe);
                let child = c;
                c = child;
                c.args(["--include-ignored", "--exact", n]);
                c.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_binding_inside_an_argument_does_not_rebind_the_command(self):
        for case, source, found in (
            ("argument-local let after the selection", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", "n"]).env("X", { let c = "value"; c });
                c.status();""", 1),
            ("argument-local let before the selection in the chain", """
                let mut c = Command::new(current_exe());
                c.env("X", { let c = "value"; c }).args(["--exact", "n"]);
                c.status();""", 1),
            ("a flag added to an argument-local shadow does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                c.env("X", { let c = make(); c.arg("--include-ignored"); "v" });
                c.status();""", 1),
            ("a closure parameter in an argument does not rebind it", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", "n"]).env("X", (|c| c)("value"));
                c.status();""", 1),
            ("selecting rerun with an argument-local let is left alone", """
                let mut c = Command::new(current_exe());
                c.args(["--include-ignored", "--exact", "n"]).env("X", { let c = "value"; c });
                c.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_ref_binding_borrows_the_command(self):
        for case, source, found in (
            ("ref mut, selection through the borrow, flag on the original", """
                let mut c = Command::new(current_exe());
                let ref mut child = c;
                child.args(["--exact", "n"]);
                c.arg("--include-ignored");
                c.status();""", 0),
            ("ref, selection through the borrow, flag on the original", """
                let mut c = Command::new(current_exe());
                let ref child = c;
                child.args(["--exact", "n"]);
                c.arg("--include-ignored");
                c.status();""", 0),
            ("ref mut, flag through the borrow, selection on the original", """
                let mut c = Command::new(current_exe());
                let ref mut child = c;
                c.args(["--exact", n]);
                child.arg("--include-ignored");
                c.status();""", 0),
            ("ref mut without the flag is still reported", """
                let mut c = Command::new(current_exe());
                let ref mut child = c;
                child.args(["--exact", "n"]);
                child.status();""", 1),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_conditional_move_or_reassignment_leaves_the_other_path(self):
        for case, source, found in (
            ("conditionally reassigned, then selected", """
                let mut c = Command::new(current_exe());
                if replace {
                    c = make();
                }
                c.args(["--exact", "n"]);
                c.status();""", 1),
            ("conditionally reassigned, then selected with the flag", """
                let mut c = Command::new(current_exe());
                if replace { c = make(); }
                c.args(["--include-ignored", "--exact", n]);
                c.status();""", 0),
            ("a flag only on the replacement in its branch does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if replace { c = make(); c.arg("--include-ignored"); }
                c.status();""", 1),
            ("moved in one branch, selected in the other", """
                let mut c = Command::new(current_exe());
                if consume_it {
                    let child = c;
                    consume(child);
                } else {
                    c.args(["--exact", "n"]);
                    c.status();
                }""", 1),
            ("moved and run in one branch, flagged only in the other", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if consume_it {
                    let child = c;
                    child.status();
                } else {
                    c.arg("--include-ignored");
                    c.status();
                }""", 1),
            ("reassigned in a while body, then selected", """
                let mut c = Command::new(current_exe());
                while replace { c = make(); break; }
                c.args(["--exact", n]);
                c.status();""", 1),
            ("reassigned in a match arm block, then selected", """
                let mut c = Command::new(current_exe());
                match x { Some(_) => { c = make(); } None => {} }
                c.args(["--exact", n]);
                c.status();""", 1),
            ("reassigned in one match arm, selected in another", """
                let mut c = Command::new(current_exe());
                match x { Some(_) => c = make(), None => c.args(["--exact", n]) }
                c.status();""", 1),
            ("reassigned in an else branch, then selected", """
                let mut c = Command::new(current_exe());
                if replace { } else { c = make(); }
                c.args(["--exact", n]);
                c.status();""", 1),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_borrowed_pattern_binding_still_names_the_command(self):
        for case, source, found in (
            ("if let over a wrapped borrow, selected through the binding", """
                let mut c = Command::new(current_exe());
                if let Some(c) = Some(&mut c) {
                    c.args(["--exact", "n"]);
                    c.status();
                }""", 1),
            ("if let over a wrapped borrow, selected with the flag", """
                let mut c = Command::new(current_exe());
                if let Some(c) = Some(&mut c) {
                    c.args(["--include-ignored", "--exact", n]);
                    c.status();
                }""", 0),
            ("while let over a wrapped borrow", """
                let mut c = Command::new(current_exe());
                while let Some(c) = Some(&mut c) { c.args(["--exact", n]); c.status(); break; }""", 1),
            ("if let over a wrapped move, selected through the new name", """
                let mut c = Command::new(current_exe());
                if let Some(child) = Some(c) { child.args(["--exact", n]); child.status(); }""", 1),
            ("let-else over a wrapped borrow, flag on the original", """
                let mut c = Command::new(current_exe());
                let Some(child) = Some(&mut c) else { return };
                child.args(["--exact", n]);
                c.arg("--include-ignored");
                child.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_field_assignment_aliases_no_local(self):
        for case, source, found in (
            ("moved into a field, a flag on the local of that name does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                holder.child = c;
                child.arg("--include-ignored");
                holder.child.status();""", 1),
            ("moved into a field, a selection on the local of that name is not its", """
                let mut c = Command::new(current_exe());
                holder.child = c;
                child.args(["--exact", n]);
                child.status();""", 0),
            ("read from a field, a flag on the local does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                child = holder.c;
                child.arg("--include-ignored");
                c.status();""", 1),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_nested_shadowing_restores_the_outer_binding(self):
        for case, source, found in (
            ("a flag in the outer shadow after an inner shadow ends does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                { let mut c = make(); { let mut c = other(); } c.arg("--include-ignored"); }
                c.status();""", 1),
            ("a block-local alias shadowed inside its block expires with the block", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                { let child = &mut c; { let child = make(); } }
                child.arg("--include-ignored");
                c.status();""", 1),
            ("the alias counts again after the inner shadow ends", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                { let child = &mut c; { let child = make(); } child.arg("--include-ignored"); }
                c.status();""", 0),
            ("re-aliased inside a shadow, then shadowed again", """
                let mut c = Command::new(current_exe());
                let child = &mut c;
                c.args(["--exact", n]);
                { let c = make(); let c = child; { let c = other(); } c.arg("--include-ignored"); }
                c.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_match_arm_or_closure_parameter_shadows_the_command(self):
        for case, source, found in (
            ("a flag on a match-arm parameter does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match x { Some(c) => c.arg("--include-ignored"), None => {} }
                c.status();""", 1),
            ("a flag on a match-arm parameter in a block does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match x { Some(c) => { c.arg("--include-ignored"); } None => {} }
                c.status();""", 1),
            ("a flag on the command in an arm binding another name counts", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match x { Some(d) => c.arg("--include-ignored"), None => {} }
                c.status();""", 0),
            ("a flag through an arm binding over a borrowed scrutinee counts", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match &mut c { c => c.arg("--include-ignored"), _ => {} }
                c.status();""", 0),
            ("a selection through an arm binding over a moved scrutinee counts", """
                let mut c = Command::new(current_exe());
                match c { mut c => { c.args(["--exact", n]); c.status(); } }""", 1),
            ("a flag on a closure parameter does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let f = |c: &mut Command| c.arg("--include-ignored");
                c.status();""", 1),
            ("a flag on a closure parameter in a block does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let f = |c| { c.arg("--include-ignored"); };
                c.status();""", 1),
            ("a flag on a closure parameter in either branch does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let f = |c| if x { c.arg("--include-ignored"); } else { c.arg("--include-ignored"); };
                c.status();""", 1),
            ("a flag on the command in a closure binding another name counts", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let f = |d| c.arg("--include-ignored");
                c.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_struct_pattern_shadows_the_command(self):
        for case, source, found in (
            ("let struct pattern", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let S { c } = pair();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("let struct pattern with a renamed field still names the command", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let S { c: _d } = pair();
                c.arg("--include-ignored");
                c.status();""", 0),
            ("struct pattern nested in a tuple pattern", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let (S { c }, _x) = pair();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("if let struct pattern", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if let S { c } = pair() { c.arg("--include-ignored"); }
                c.status();""", 1),
            ("for struct pattern, outer name resumes after", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                for S { c } in others { c.arg("--include-ignored"); }
                c.status();""", 1),
            ("match struct pattern arm", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match x { S { c } => c.arg("--include-ignored"), _ => {} }
                c.status();""", 1),
            ("match struct pattern arm block", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match x { S { c } => { c.arg("--include-ignored"); } _ => {} }
                c.status();""", 1),
            ("closure struct pattern parameter", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let f = |S { c }| c.arg("--include-ignored");
                c.status();""", 1),
            ("closure struct pattern parameter block", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let f = |S { c }| { c.arg("--include-ignored"); };
                c.status();""", 1),
            ("struct pattern alias from a scrutinee block", """
                let mut c = Command::new(current_exe());
                if let S { child } = { S { child: &mut c } } {
                    child.args(["--exact", n]);
                    child.status();
                }""", 1),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_destructuring_assignment_rebinds_the_command(self):
        for case, source, found in (
            ("tuple destructuring assignment", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                (c, _x) = pair();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("slice destructuring assignment", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                [c, _x] = pair();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("struct destructuring assignment", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                S { c } = pair();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("nested destructuring assignment", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                ((c, _x), _y) = pair();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("destructuring assignment moves the command to the other name", """
                let mut c = Command::new(current_exe());
                let mut child = make();
                (child, _x) = (c, 1);
                child.args(["--exact", n]);
                child.status();""", 1),
            ("destructuring assignment borrows the command", """
                let mut c = Command::new(current_exe());
                let mut child = make();
                (child, _x) = (&mut c, 1);
                child.args(["--exact", n]);
                c.arg("--include-ignored");
                child.status();""", 0),
            ("conditional destructuring assignment leaves the other path", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if replace { (c, _x) = pair(); }
                c.arg("--include-ignored");
                c.status();""", 0),
            ("destructuring assignment swapping two names", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut other = make();
                (c, other) = (other, c);
                other.arg("--include-ignored");
                other.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_an_assignment_in_a_header_or_scrutinee_always_runs(self):
        for case, source, found in (
            ("if condition block", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if { c = make(); true } {}
                c.arg("--include-ignored");
                c.status();""", 1),
            ("while condition block", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                while { c = make(); false } {}
                c.arg("--include-ignored");
                c.status();""", 1),
            ("for iterable block", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                for _x in { c = make(); others } {}
                c.arg("--include-ignored");
                c.status();""", 1),
            ("if let scrutinee block", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if let Some(_x) = { c = make(); opt } {}
                c.arg("--include-ignored");
                c.status();""", 1),
            ("match scrutinee block", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match { c = make(); x } { _ => {} }
                c.arg("--include-ignored");
                c.status();""", 1),
            ("match scrutinee tuple", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match (c = make(), x).1 { _ => {} }
                c.arg("--include-ignored");
                c.status();""", 1),
            ("match scrutinee in a let", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let _y = match (c = make(), x).1 { _ => 1 };
                c.arg("--include-ignored");
                c.status();""", 1),
            ("if condition tuple", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if (c = make(), true).1 {}
                c.arg("--include-ignored");
                c.status();""", 1),
            ("while condition tuple", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                while (c = make(), false).1 {}
                c.arg("--include-ignored");
                c.status();""", 1),
            ("for iterable tuple", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                for _x in (c = make(), others).1 {}
                c.arg("--include-ignored");
                c.status();""", 1),
            ("if let scrutinee tuple", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if let Some(_x) = (c = make(), opt).1 {}
                c.arg("--include-ignored");
                c.status();""", 1),
            ("short-circuited condition assignment leaves the other path", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if cond && (c = make(), true).1 {}
                c.arg("--include-ignored");
                c.status();""", 0),
            ("short-circuited condition block leaves the other path", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if cond && { c = make(); true } {}
                c.arg("--include-ignored");
                c.status();""", 0),
            ("else if condition assignment leaves the other path", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if cond {} else if (c = make(), true).1 {}
                c.arg("--include-ignored");
                c.status();""", 0),
            ("assignment in the body is still conditional", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if { true } { c = make(); }
                c.arg("--include-ignored");
                c.status();""", 0),
            ("flag in the body after a condition assignment does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if { c = make(); true } { c.arg("--include-ignored"); }
                c.status();""", 1),
            ("flag in an arm after a scrutinee assignment does not count", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match { c = make(); x } { _ => c.arg("--include-ignored") }
                c.status();""", 1),
            ("assignment in a match guard block, flag in its arm", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                match x { Some(_) if { c = make(); true } => c.arg("--include-ignored"), _ => {} }
                c.status();""", 1),
            ("assignment in a nested if inside a condition block is conditional", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if { if cond { c = make(); } true } {}
                c.arg("--include-ignored");
                c.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_replace_swap_and_deref_assignment_rebind_the_command(self):
        for case, source, found in (
            ("mem::replace", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                std::mem::replace(&mut c, make());
                c.arg("--include-ignored");
                c.status();""", 1),
            ("mem::swap", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                std::mem::swap(&mut c, &mut other);
                c.arg("--include-ignored");
                c.status();""", 1),
            ("mem::swap moves the command to the other name", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut other = make();
                std::mem::swap(&mut c, &mut other);
                other.arg("--include-ignored");
                other.status();""", 0),
            ("selection on the name a swap moved the command to", """
                let mut c = Command::new(current_exe());
                let mut other = make();
                std::mem::swap(&mut c, &mut other);
                other.args(["--exact", n]);
                other.status();""", 1),
            ("mem::replace returns the command", """
                let mut c = Command::new(current_exe());
                let mut old = std::mem::replace(&mut c, make());
                old.args(["--exact", n]);
                old.status();""", 1),
            ("flag on the command mem::replace returned", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut old = std::mem::replace(&mut c, make());
                old.arg("--include-ignored");
                old.status();""", 0),
            ("assignment through a borrowed alias", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let child = &mut c;
                *child = make();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("conditional mem::replace leaves the other path", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                if replace { std::mem::replace(&mut c, make()); }
                c.arg("--include-ignored");
                c.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_an_alias_through_a_destructure_or_a_call_is_followed(self):
        for case, source, found in (
            ("tuple destructure move", """
                let mut c = Command::new(current_exe());
                let (mut child, _x) = (c, 1);
                child.args(["--exact", n]);
                child.status();""", 1),
            ("tuple destructure borrow, flag on the original", """
                let mut c = Command::new(current_exe());
                let (child, _x) = (&mut c, 1);
                child.args(["--exact", n]);
                c.arg("--include-ignored");
                child.status();""", 0),
            ("slice destructure move", """
                let mut c = Command::new(current_exe());
                let [mut child, _x] = [c, other];
                child.args(["--exact", n]);
                child.status();""", 1),
            ("struct destructure move", """
                let mut c = Command::new(current_exe());
                let S { mut child } = S { child: c };
                child.args(["--exact", n]);
                child.status();""", 1),
            ("nested destructure move", """
                let mut c = Command::new(current_exe());
                let (Some(mut child), _x) = (Some(c), 1);
                child.args(["--exact", n]);
                child.status();""", 1),
            ("identity borrow", """
                let mut c = Command::new(current_exe());
                let child = std::convert::identity(&mut c);
                child.args(["--exact", n]);
                child.status();""", 1),
            ("identity borrow, flag on the original", """
                let mut c = Command::new(current_exe());
                let child = identity(&mut c);
                child.args(["--exact", n]);
                c.arg("--include-ignored");
                child.status();""", 0),
            ("identity move in an assignment", """
                let mut c = Command::new(current_exe());
                let mut child = make();
                child = identity(c);
                child.args(["--exact", n]);
                child.status();""", 1),
            ("wrapped borrow unwrapped", """
                let mut c = Command::new(current_exe());
                let child = Some(&mut c).unwrap();
                child.args(["--exact", n]);
                child.status();""", 1),
            ("wrapped move unwrapped", """
                let mut c = Command::new(current_exe());
                let mut child = Some(c).unwrap();
                child.args(["--exact", n]);
                child.status();""", 1),
            ("wrapped borrow expected, flag on the original", """
                let mut c = Command::new(current_exe());
                let child = Some(&mut c).expect("child");
                child.args(["--exact", n]);
                c.arg("--include-ignored");
                child.status();""", 0),
            ("let-else tuple destructure move", """
                let mut c = Command::new(current_exe());
                let (mut child, _x) = (c, 1) else { return };
                child.args(["--exact", n]);
                child.status();""", 1),
            ("match tuple scrutinee destructure", """
                let mut c = Command::new(current_exe());
                match (c, 1) { (mut child, _x) => { child.args(["--exact", n]); child.status(); } }""", 1),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_closure_that_reassigns_the_command(self):
        # A closure body is read as code that may run (a flag added in one counts, as above), so a
        # reassignment in one is likewise only conditional until the closure is seen to be called:
        # an uncalled or conditionally called closure leaves the path where the flag lands on the
        # original, but a definite call before the flag means the flag lands on the replacement.
        for case, source, found in (
            ("reassigned in a closure that is then called", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut f = || c = make();
                f();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("reassigned in a closure block that is then called", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut f = || { c = make(); };
                f();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("reassigned in an immediately called closure", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                (|| c = make())();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("reassigned in a closure that is never called", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut f = || c = make();
                c.arg("--include-ignored");
                c.status();""", 0),
            ("reassigned in a conditionally called closure", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut f = || c = make();
                if replace { f(); }
                c.arg("--include-ignored");
                c.status();""", 0),
            ("conditionally reassigned in a called closure", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut f = || if replace { c = make(); };
                f();
                c.arg("--include-ignored");
                c.status();""", 0),
            ("reassigned in a closure assigned then called", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut f = || {};
                f = || c = make();
                f();
                c.arg("--include-ignored");
                c.status();""", 1),
            ("reassigned in a closure shadowed at the call", """
                let mut c = Command::new(current_exe());
                c.args(["--exact", n]);
                let mut f = || c = make();
                { let f = || {}; f(); }
                c.arg("--include-ignored");
                c.status();""", 0),
        ):
            with self.subTest(case=case):
                lines = textwrap.dedent(source).split("\n")
                self.assertEqual(len(reexec.missing(lines)), found)
                self.assertEqual(reexec.missing(reexec.fix(list(lines))), [])

    def test_a_command_made_inside_an_argument_is_not_the_outer_one(self):
        nested = 'String::from_utf8(Command::new("pwd").arg({}).output().unwrap().stdout)'
        for flags, found in ((('"--include-ignored"', '"-P"'), 0), (('"-q"', '"--include-ignored"'), 1)):
            for source in (f"""
                let mut a = Command::new(exe);
                a.args(["--exact", "actor"]);
                a.arg({flags[0]}).env("PWD", {nested.format(flags[1])});
                a.status();""", f"""
                Command::new(exe).env("PWD", {nested.format(flags[1])}).args([{flags[0]}, "--exact", n]).status();"""):
                with self.subTest(source=source):
                    self.assertEqual(len(reexec.missing(textwrap.dedent(source).split("\n"))), found)

    def test_commands_whose_statements_alternate_each_gain_the_flag(self):
        lines = textwrap.dedent("""
            let mut a = Command::new(&exe);
            let mut b = Command::new(&exe);
            b.args(["--exact", "b"]);
            a.args(["--exact", "a"]);
            b.status();
            a.status();""").split("\n")
        fixed = reexec.fix(lines)
        self.assertEqual(fixed[3:5], ['b.args(["--include-ignored", "--exact", "b"]);',
                                      'a.args(["--include-ignored", "--exact", "a"]);'])
        self.assertEqual(reexec.fix(fixed), fixed)

    def test_a_copy_of_the_executable_is_scanned_without_current_exe(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "copy.rs"
            path.write_text('fn f() { Command::new(copied()).args(["--exact", NAME]).status(); }\n')
            with mock.patch.object(reexec, "ROOT", Path(folder)), \
                    mock.patch.object(reexec, "sources", return_value=[path]), \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(reexec.main(True), 1)
            self.assertIn("copy.rs:1: reruns its test executable", out.getvalue())

    def test_the_launcher_workspace_is_scanned(self):
        scanned = {path.relative_to(reexec.ROOT).parts[0] for path in reexec.sources()}
        self.assertIn("launcher", scanned)

    def test_the_committed_tree_has_no_rerun_without_it(self):
        result = subprocess.run([sys.executable, str(ROOT / "tools/ci/reexec_include_ignored.py"), "--check"],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout[-2000:])


if __name__ == "__main__":
    unittest.main()
