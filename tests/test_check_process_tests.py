"""tools/ci/check_process_tests.py: an unignored test may not start a child process."""
import subprocess
import sys
import textwrap
import unittest
from pathlib import Path

from tools.ci import check_process_tests as check

ROOT = Path(__file__).resolve().parents[1]


def names(source, listed=()):
    return [(function.name, chain) for function, chain in check.offenders_in(textwrap.dedent(source), list(listed))]


class ProcessTests(unittest.TestCase):
    def test_a_test_that_runs_a_command_or_reaches_one_through_a_helper_is_named(self):
        source = """\
            use std::process::Command;
            fn tool() -> Command { Command::new(env!("CARGO_BIN_EXE_tool")) }
            fn run(args: &[&str]) -> String { String::from_utf8(tool().args(args).output().unwrap().stdout).unwrap() }
            struct Scene;
            impl Scene { fn start() -> Self { let _ = std::process::Command::new("sh").spawn(); Scene } }
            #[test] fn direct() { assert!(Command::new("true").status().unwrap().success()); }
            #[test] fn helper() { run(&["new"]); }
            #[test] fn through_a_type() { Scene::start(); }
            #[test] fn builds_only() { let _ = tool(); }
            #[test] #[ignore = "daily"] fn moved() { run(&[]); }
            #[cfg(windows)] #[test] fn windows_only() { run(&[]); }
            #[cfg(target_os = "windows")] #[test] fn windows_by_name() { run(&[]); }
            """
        self.assertEqual(names(source), [("direct", "runs a Command"), ("helper", "run -> runs a Command"),
                                         ("through_a_type", "start -> runs a Command")])

    def test_a_test_behind_a_condition_is_named(self):
        # The only test of its file: the quick look for a test attribute has to see this spelling too.
        source = '#[cfg_attr(test, test)] fn t() { std::process::Command::new("sh").status().unwrap(); }'
        self.assertEqual(names(source), [("t", "runs a Command")])

    def test_command_parameter_and_bare_builder_call_launch(self):
        source = """\
            use std::process::Command;
            fn succeeds(command: &mut Command) { command.output().unwrap(); }
            fn finish(mut check: std::process::Command) { check.status().unwrap(); }
            fn stage(root: &Path) -> Command { Command::new(root) }
            #[test] fn from_parameter() { succeeds(&mut stage(root())); }
            #[test] fn by_value() { finish(stage(root())); }
            #[test] fn direct_builder() { stage(root()).output().unwrap(); }
            #[test] fn ignored_builder() { stage(root()); }
            #[test] #[ignore = "daily"] fn moved_builder() { stage(root()).status().unwrap(); }
            """
        self.assertEqual(names(source), [
            ("from_parameter", "succeeds -> runs a Command"),
            ("by_value", "finish -> runs a Command"),
            ("direct_builder", "runs a Command"),
        ])

    def test_command_type_without_direct_launch_is_not_a_process(self):
        source = """\
            use std::process::Command;
            fn not_a_launch(command: &Command, effect: Effect) { effect.status(); }
            fn stage(root: &Path) -> Command { Command::new(root) }
            fn answer() -> Effect { Effect::default() }
            #[test] fn unrelated_receiver() { not_a_launch(&stage(root()), effect()); }
            #[test] fn unrelated_status() { answer().status(); }
            #[test] fn other_module() { other::stage(root()).output(); }
            #[test] fn other_method() { other.stage(root()).output(); }
            #[test] fn other_module_spaced() { other :: stage(root()).output(); }
            #[test] fn other_method_spaced() { other . stage(root()).output(); }
            #[test] fn builds_only() { stage(root()); }
            """
        self.assertEqual(names(source), [])

    def test_only_outer_command_parameters_are_used(self):
        source = """\
            use std::process::Command;
            fn check(_factory: fn(command: Command), command: Effect) { command.status(); }
            fn finish<F: Fn((u8, u8)) -> Command>(_factory: F, command: &mut std::process::Command) {
                command.status();
            }
            #[test] fn callback_parameter() { check(factory, effect()); }
            #[test] fn real_parameter() { finish(factory, command()); }
            """
        self.assertEqual(names(source), [("real_parameter", "finish -> runs a Command")])

    def test_only_the_outer_return_type_marks_a_command_builder(self):
        source = """\
            use std::process::Command;
            fn make() -> Command { Command::new("x") }
            fn inspect<F>(_: F) -> Effect where F: Fn() -> Command { Effect }
            fn builder<F: Fn() -> Effect>(_: F) -> Command where F: Clone { Command::new("x") }
            #[test] fn callback_return() { inspect(make).status(); }
            #[test] fn real_return() { builder(effect).status(); }
            """
        self.assertEqual(names(source), [("real_return", "runs a Command")])

    def test_a_turbofish_call_to_a_command_builder_can_launch(self):
        source = """\
            use std::process::Command;
            fn builder<T>() -> Command { Command::new("x") }
            #[test] fn launches() { builder::<Vec<u8>>().status(); }
            #[test] fn spaced() { builder :: <u8> ().output(); }
            #[test] fn builds_only() { builder::<u8>(); }
            #[test] fn unrelated() { other::builder::<u8>().status(); }
            #[test] fn unrelated_spaced() { other . builder::<u8>().status(); }
            """
        self.assertEqual(names(source), [("launches", "runs a Command"), ("spaced", "runs a Command")])

    def test_threads_and_other_status_methods_are_not_processes(self):
        source = """\
            fn spawn() -> u8 { let _ = std::process::Command::new("x").spawn(); 1 }
            #[test] fn a_thread() { std::thread::spawn(move || 1).join().unwrap(); }
            #[test] fn a_builder_thread() { std::thread::Builder::new().spawn(|| 1).unwrap(); }
            #[test] fn an_effect() { let effects = Effects::default(); assert!(effects.status().is_empty()); }
            """
        self.assertEqual(names(source), [])

    def test_a_command_in_a_comment_or_string_is_not_a_process(self):
        # `Command` in a comment or a string is not a constructed process; a `.status()`/`.arg()` on another
        # type must not turn such a mention into a "runs a Command" verdict (the false positive of finding t04).
        source = """\
            #[test] fn only_in_a_comment() {
                // Command is only mentioned here; this test never constructs one.
                let resp = client.get("/");
                assert_eq!(resp.status(), 200);
                parser.arg("ignored");
            }
            #[test] fn only_in_a_string() {
                let text = "Command is just a word in this string";
                assert_eq!(client.get("/").status(), 200);
                parser.args(&["ignored"]);
            }
            """
        self.assertEqual(names(source), [])

    def test_a_listed_helper_and_its_alias_start_a_process(self):
        source = """\
            use crate::runtime_leases::isolated_test as isolated;
            #[test] fn by_alias() { if isolated() { return; } }
            #[test] fn by_path() { horizon_mod_wasm::fixture::cached_answer(&root, exe, &bytes); }
            #[test] fn unrelated() { other::answer(); }
            """
        self.assertEqual(names(source, ["isolated_test", "fixture::cached_answer"]),
                         [("by_alias", "isolated"), ("by_path", "fixture::cached_answer")])

    def test_a_helper_called_through_a_self_or_super_path_is_named(self):
        source = """\
            fn helper() { std::process::Command::new("x").output().unwrap(); }
            mod sub { pub fn nested() { std::process::Command::new("x").status().unwrap(); } }
            #[test] fn by_self() { self::helper(); }
            #[test] fn by_self_spaced() { self :: helper (); }
            #[test] fn by_self_module() { self::sub::nested(); }
            #[test] fn by_super_module() { super::sub::nested(); }
            #[test] fn by_other_module() { other::helper(); }
            """
        self.assertEqual(names(source), [("by_self", "helper -> runs a Command"),
                                         ("by_self_spaced", "helper -> runs a Command"),
                                         ("by_self_module", "nested -> runs a Command"),
                                         ("by_super_module", "nested -> runs a Command")])

    def test_a_command_imported_under_another_name_still_starts_a_process(self):
        source = """\
            use std::process::Command as Cmd;
            use std::{fs, process::{Command as Grouped, Stdio}};
            fn run() { Cmd::new("x").output().unwrap(); }
            fn stage() -> Cmd { Cmd::new("x") }
            fn finish(command: &mut Cmd) { command.status().unwrap(); }
            #[test] fn direct() { Cmd::new("x").output().unwrap(); }
            #[test] fn grouped() { Grouped::new("x").status().unwrap(); }
            #[test] fn through_a_helper() { run(); }
            #[test] fn direct_builder() { stage().output().unwrap(); }
            #[test] fn from_parameter() { finish(&mut stage()); }
            #[test] fn fn_local() { use std::process::Command as Local; Local::new("x").output().unwrap(); }
            #[test] fn builds_only() { let _ = Cmd::new("x"); }
            #[test] #[ignore = "daily"] fn moved() { Cmd::new("x").output().unwrap(); }
            """
        self.assertEqual(names(source), [("direct", "runs a Command"), ("grouped", "runs a Command"),
                                         ("through_a_helper", "run -> runs a Command"),
                                         ("direct_builder", "runs a Command"),
                                         ("from_parameter", "finish -> runs a Command"),
                                         ("fn_local", "runs a Command")])

    def test_a_command_alias_from_elsewhere_is_not_a_process(self):
        # Only an alias of `process::Command` counts: a same-named type imported from another module, a local
        # type, and an alias mentioned in a comment are not child processes.
        source = """\
            use mod_api::Command as ModCommand;
            use super::Command as Parent;
            use crate::process::Command as Crate;
            // use std::process::Command as Commented;
            struct Local;
            impl Local { fn new(_: &str) -> Self { Local } fn output(&self) {} }
            #[test] fn mod_api() { ModCommand::new("x").output(); }
            #[test] fn parent() { Parent::new("x").output(); }
            #[test] fn crate_module() { Crate::new("x").output(); }
            #[test] fn local() { Local::new("x").output(); }
            """
        self.assertEqual(names(source), [])

    def test_the_committed_tree_has_no_process_starting_unit_test(self):
        result = subprocess.run([sys.executable, str(ROOT / "tools/ci/check_process_tests.py")],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout[-2000:])
        self.assertIn("0 unignored tests start a process", result.stdout)


if __name__ == "__main__":
    unittest.main()
