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
