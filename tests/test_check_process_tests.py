"""tools/ci/check_process_tests.py: an unignored test may not start a child process."""
import shutil
import subprocess
import sys
import tempfile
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

    def test_cli_flags_process_command_aliases_and_ignores_unrelated_status_calls(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            tools = root / "tools/ci"
            tools.mkdir(parents=True)
            for name in ("check_process_tests.py", "check_game_boot_tests.py", "rust_tests.py", "process-spawns.txt"):
                shutil.copyfile(ROOT / "tools/ci" / name, tools / name)
            layering = root / "tools/layering"
            layering.mkdir()
            shutil.copyfile(ROOT / "tools/layering/rust_text.py", layering / "rust_text.py")
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/fixture"]\n', encoding="utf-8")
            package = root / "crates/fixture"
            (package / "src").mkdir(parents=True)
            (package / "Cargo.toml").write_text('[package]\nname = "fixture"\nversion = "0.1.0"\n', encoding="utf-8")
            rust = package / "src/lib.rs"
            rust.write_text(textwrap.dedent("""\
                use std::process::Command as ChildCommand;
                use std::process::{Stdio, Command as GroupedCommand};
                use std::{process::{Command as NestedCommand}};
                use crate::ui::Command as UiCommand;

                mod ui {
                    pub struct Command;
                    impl Command {
                        pub fn new() -> Self { Self }
                        pub fn status(&self) {}
                    }
                }

                #[test] fn direct() { std::process::Command::new("not-run").status().unwrap(); }
                #[test] fn alias_status() { ChildCommand::new("not-run").status().unwrap(); }
                #[test] fn alias_output() { GroupedCommand::new("not-run").output().unwrap(); }
                #[test] fn alias_nested() { NestedCommand::new("not-run").status().unwrap(); }
                #[test] fn alias_local() {
                    let mut builder = ChildCommand::new("not-run");
                    builder.status().unwrap();
                }
                #[test] fn borrowed_builder() {
                    let mut builder = ChildCommand::new("not-run");
                    builder.arg("unused");
                    (&mut builder).status().unwrap();
                }
                #[test] fn grouped_constructor() {
                    (ChildCommand::new("not-run").arg("unused")).status().unwrap();
                }
                #[test] fn nested_constructor() {
                    ((ChildCommand::new("not-run")).arg("unused")).output().unwrap();
                }
                #[test] fn grouped_binding() {
                    let mut builder = (ChildCommand::new("not-run"));
                    builder.status().unwrap();
                }
                struct Reply;
                impl Reply { fn status(&self) {} }
                #[test] fn loop_shadow() {
                    let builder = ChildCommand::new("not-run");
                    for builder in [Reply] { builder.status(); }
                    drop(builder);
                }
                #[test] fn match_shadow() {
                    let builder = ChildCommand::new("not-run");
                    match Some(Reply) { Some(builder) => builder.status(), None => {} }
                    drop(builder);
                }
                #[test] fn match_guard_shadow() {
                    let builder = ChildCommand::new("not-run");
                    match Some(Reply) {
                        Some(builder) if { builder.status(); true } => {},
                        _ => {}
                    }
                }
                #[test] fn loop_pattern_shadow() {
                    let builder = ChildCommand::new("not-run");
                    for (ref builder, _) in [(Reply, 0)] { (&builder).status(); }
                }
                #[test] fn loop_restores_outer() {
                    let mut builder = ChildCommand::new("not-run");
                    for builder in [Reply] { builder.status(); }
                    builder.status().unwrap();
                }
                #[test] fn independent_block_after_loop() {
                    let mut builder = ChildCommand::new("not-run");
                    for builder in [Reply] { builder.status(); }
                    { builder.status().unwrap(); }
                }
                #[test] fn loop_unrelated_pattern() {
                    let mut builder = ChildCommand::new("not-run");
                    for reply in [Reply] { builder.status().unwrap(); }
                }
                #[test] fn match_restores_outer() {
                    let mut builder = ChildCommand::new("not-run");
                    match Some(Reply) { Some(builder) => builder.status(), None => {} }
                    builder.status().unwrap();
                }
                #[test] fn match_other_arm_uses_outer() {
                    let mut builder = ChildCommand::new("not-run");
                    match Some(Reply) {
                        Some(builder) => { builder.status(); }
                        None => { builder.status().unwrap(); }
                    }
                }
                #[test] fn loop_iterable_uses_outer() {
                    let mut builder = ChildCommand::new("not-run");
                    for builder in { builder.status().unwrap(); [Reply] } { builder.status(); }
                }
                #[test] fn match_scrutinee_uses_outer() {
                    let mut builder = ChildCommand::new("not-run");
                    match { builder.status().unwrap(); Some(Reply) } {
                        Some(builder) => builder.status(), None => {}
                    }
                }
                struct Container { builder: Reply }
                #[test] fn field_name_does_not_shadow_outer() {
                    let mut builder = ChildCommand::new("not-run");
                    match (Container { builder: Reply }) {
                        Container { builder: reply } => { builder.status().unwrap(); reply.status(); }
                    }
                }
                #[test] fn nested_shadow() {
                    let builder = ChildCommand::new("not-run");
                    match Some(Reply) {
                        Some(builder) => {
                            for builder in [Reply] { builder.status(); }
                            builder.status();
                        }
                        None => {}
                    }
                }
                #[test] fn guard_uses_outer() {
                    let mut builder = ChildCommand::new("not-run");
                    match Some(Reply) {
                        Some(reply) if { builder.status().unwrap(); true } => reply.status(),
                        _ => {}
                    }
                }
                #[test] fn local_inside_shadow() {
                    let builder = ChildCommand::new("not-run");
                    match Some(Reply) {
                        Some(builder) => {
                            let mut builder = ChildCommand::new("not-run");
                            builder.status().unwrap();
                        }
                        None => {}
                    }
                }
                #[test] fn builder_only() {
                    let _builder = ChildCommand::new("not-run");
                    UiCommand::new().status();
                }
                fn ui_command(_: &mut ChildCommand) -> UiCommand { UiCommand::new() }

                #[test] fn borrow_passed_to_unrelated_call() {
                    let mut builder = ChildCommand::new("not-run");
                    builder.arg("unused");
                    ui_command(&mut builder).status();
                }
                #[test] fn grouped_argument_to_unrelated_call() {
                    ui_command((ChildCommand::new("not-run").arg("unused"))).status();
                }
                #[test] fn configured_builder_only() {
                    let mut builder = ChildCommand::new("not-run");
                    builder.arg("unused");
                    UiCommand::new().status();
                }
                #[test] fn shadowed_alias() {
                    use crate::ui::Command as ChildCommand;
                    ChildCommand::new().status();
                }
                #[test] fn rebound_builder() {
                    let builder = ChildCommand::new("not-run");
                    let builder = UiCommand::new();
                    builder.status();
                }
                mod process_support {
                    use std::process::Command as Builder;
                    #[test] fn module_alias() { Builder::new("not-run").status().unwrap(); }
                }
                mod sibling {
                    type Builder = crate::ui::Command;
                    #[test] fn different_builder() { Builder::new().status(); }
                }
                #[test] fn ui_status() {
                    // use std::process::Command as UiCommand;
                    let _example = "use std::process::Command as UiCommand;";
                    UiCommand::new().status();
                }
                """), encoding="utf-8")
            subprocess.run(["git", "add", "--", rust.relative_to(root).as_posix()], cwd=root, check=True)
            result = subprocess.run(
                [sys.executable, str(tools / "check_process_tests.py")],
                cwd=root, capture_output=True, encoding="utf-8", timeout=15,
            )

        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("20 unignored tests start a process", result.stdout)
        for name in ("direct", "alias_status", "alias_output", "alias_nested",
                     "alias_local", "borrowed_builder", "grouped_constructor", "nested_constructor",
                     "grouped_binding", "module_alias", "loop_restores_outer", "loop_unrelated_pattern",
                     "match_restores_outer", "match_other_arm_uses_outer", "local_inside_shadow",
                     "loop_iterable_uses_outer", "match_scrutinee_uses_outer",
                     "field_name_does_not_shadow_outer", "guard_uses_outer", "independent_block_after_loop"):
            self.assertIn(f"test `{name}` starts a process (runs a Command)", result.stdout)

    def test_command_aliases_in_signatures_and_pattern_bindings(self):
        source = """\
            use std::process::Command as C;
            #[derive(Default)]
            struct Ui;
            impl Ui { fn status(&self) {} }
            fn maybe() -> Option<Ui> { Some(Ui) }
            fn make() -> C { C::new("not-run") }
            fn run(b: &mut C) { b.status().unwrap(); }
            fn value_named_like_alias(C: Ui) { C::new("not-run").status().unwrap(); }
            trait Factory { fn new() -> Self; fn status(&self); }
            impl Factory for Ui { fn new() -> Self { Ui } fn status(&self) {} }
            fn generic<C: Factory>() { C::new().status(); }
            fn generic_make<C: Default>() -> C { C::default() }
            fn generic_run<C: Factory>(b: &C) { b.status(); }
            fn builder_with_bound<F: Fn(u8, u8) -> C>() -> C { C::new("not-run") }
            type Callback = fn(u8, u8) -> C;
            fn no_launch(b: &mut C) {
                if let Some(b) = maybe() { b.status(); }
            }
            #[test] fn returned() { make().status().unwrap(); }
            #[test] fn passed() { run(&mut C::new("not-run")); }
            #[test] fn value_namespace() { value_named_like_alias(Ui); }
            #[test] fn generic_type_shadow() { generic::<Ui>(); }
            #[test] fn generic_return_shadow() { generic_make::<Ui>().status(); }
            #[test] fn generic_parameter_shadow() { generic_run(&Ui); }
            #[test] fn nested_generic_bound() { builder_with_bound::<Callback>().status(); }
            #[test] fn alias_parameter_shadow() { no_launch(&mut C::new("not-run")); }
            #[test] fn if_let_shadow() {
                let builder = C::new("not-run");
                if let Some(builder) = maybe() { builder.status(); }
                drop(builder);
            }
            #[test] fn while_let_shadow() {
                let builder = C::new("not-run");
                while let Some(builder) = maybe() { builder.status(); break; }
                drop(builder);
            }
            #[test] fn let_else_shadow() {
                let builder = C::new("not-run");
                let Some(builder) = maybe() else { return; };
                builder.status();
            }
            #[test] fn if_else_restores() {
                let mut builder = C::new("not-run");
                if let Some(builder) = maybe() { builder.status(); }
                else { builder.status().unwrap(); }
            }
            #[test] fn while_restores() {
                let mut builder = C::new("not-run");
                while let Some(builder) = maybe() { builder.status(); break; }
                builder.status().unwrap();
            }
            #[test] fn let_else_failure_uses_outer() {
                let mut builder = C::new("not-run");
                let Some(builder) = maybe() else { builder.status().unwrap(); return; };
                builder.status();
            }
            #[test] fn nested_let_else_restores() {
                let mut builder = C::new("not-run");
                { let Some(builder) = maybe() else { return; }; builder.status(); }
                builder.status().unwrap();
            }
            #[test] fn if_scrutinee_uses_outer() {
                let mut builder = C::new("not-run");
                if let Some(builder) = { builder.status().unwrap(); maybe() } { builder.status(); }
            }
            mod unrelated {
                use crate::Ui as C;
                fn make_ui() -> C { C }
                fn check_ui(b: &C) { b.status(); }
                #[test] fn unrelated_return() { make_ui().status(); }
                #[test] fn unrelated_param() { check_ui(&C); }
            }
            """
        self.assertEqual(names(source), [
            ("returned", "runs a Command"), ("passed", "run -> runs a Command"),
            ("value_namespace", "value_named_like_alias -> runs a Command"),
            ("nested_generic_bound", "runs a Command"),
            ("if_else_restores", "runs a Command"), ("while_restores", "runs a Command"),
            ("let_else_failure_uses_outer", "runs a Command"), ("nested_let_else_restores", "runs a Command"),
            ("if_scrutinee_uses_outer", "runs a Command"),
        ])

    def test_alias_offsets_follow_real_bodies_after_attribute_tokens_and_const_signatures(self):
        source = """\
            use std::process::Command as C;
            #[metadata([#[test] fn phantom() { C::new("not-run").status(); }])]
            fn marker(_: [u8; { 1 << 2 }]) {}
            fn make(_: [u8; { 1 << 2 }]) -> C { C::new("not-run") }
            #[test] fn returned() { make([0; 4]).status(); }
            #[test] fn borrowed_local() {
                use std::process::Command as Local;
                let mut builder = Local::new("not-run");
                (&mut builder).status();
            }
            mod ui {
                struct C;
                impl C { fn new() -> Self { C } fn status(&self) {} }
                #[test] fn unrelated() { C::new().status(); }
            }
            """
        self.assertEqual(names(source), [("returned", "runs a Command"), ("borrowed_local", "runs a Command")])

    def test_command_alias_borrowed_bindings_and_assignments(self):
        source = """\
            use std::process::Command as C;
            struct Ui;
            impl Ui { fn status(&mut self) {} }
            #[test] fn borrowed_rhs() {
             let mut c = C::new("not-run");
             c.arg("x");
             let borrowed = &mut c;
             borrowed.status().unwrap();
            }
            #[test] fn grouped_rhs() {
             let mut c = C::new("not-run");
             c.arg("x");
             let borrowed = &mut (c);
             borrowed.output().unwrap();
            }
            #[test] fn chained_borrow() {
             let mut c = C::new("not-run");
             let mut first = &mut c;
             let borrowed = &mut first;
             borrowed.status().unwrap();
            }
            #[test] fn reassigned_borrow() {
             let mut c = C::new("not-run");
             let mut d = C::new("not-run");
             let mut borrowed = &mut d;
             borrowed = &mut c;
             borrowed.status().unwrap();
            }
            #[test] fn unrelated_borrow() {
             let mut c = C::new("not-run");
             c.arg("x");
             let mut ui = Ui;
             let borrowed = &mut ui;
             borrowed.status();
            }
            #[test] fn shared_borrow_no_launch() {
             let mut c = C::new("not-run");
             c.arg("x");
             let borrowed = &c;
             let _ = borrowed.get_program();
            }
            #[test] fn shadow_borrow() {
             let mut c = C::new("not-run");
             c.arg("x");
             let mut ui = Ui;
             let borrowed = &mut c;
             { let borrowed = &mut ui; borrowed.status(); }
             let _ = borrowed.get_program();
            }
            """
        self.assertEqual(names(source), [
            ("borrowed_rhs", "runs a Command"), ("grouped_rhs", "runs a Command"),
            ("chained_borrow", "runs a Command"), ("reassigned_borrow", "runs a Command"),
        ])

    def test_command_alias_explicit_deref_receivers(self):
        source = """\
            use std::process::Command as C;
            struct Ui;
            impl Ui { fn status(&mut self) {} }
            #[test] fn grouped_deref() {
                let mut c = C::new("not-run");
                c.arg("x");
                let b = &mut c;
                (*b).status().unwrap();
            }
            #[test] fn direct_reborrow() {
                let mut c = C::new("not-run");
                let b = &mut c;
                (&mut *b).output().unwrap();
            }
            #[test] fn bound_reborrow() {
                let mut c = C::new("not-run");
                let b = &mut c;
                let r = &mut *b;
                (*r).status().unwrap();
            }
            #[test] fn multi_deref() {
                let mut c = C::new("not-run");
                let mut b = &mut c;
                let r = &mut b;
                (**r).output().unwrap();
            }
            #[test] fn unrelated_deref() {
                let mut c = C::new("not-run");
                c.arg("x");
                let mut ui = Ui;
                let b = &mut ui;
                (*b).status();
            }
            #[test] fn shadowed_deref() {
                let mut c = C::new("not-run");
                c.arg("x");
                let b = &mut c;
                let mut ui = Ui;
                { let b = &mut ui; (*b).status(); }
                let _ = b.get_program();
            }
            """
        self.assertEqual(names(source), [
            ("grouped_deref", "runs a Command"), ("direct_reborrow", "runs a Command"),
            ("bound_reborrow", "runs a Command"), ("multi_deref", "runs a Command"),
        ])

    def test_a_pattern_that_binds_a_built_command_alias_starts_a_process(self):
        source = """\
            use std::process::Command as C;
            struct Ui;
            impl Ui { fn new(_: C) -> Self { Ui } fn status(&self) {} }
            fn wrap(_: C) -> Option<Ui> { None }
            #[test] fn tuple() { let (mut c,) = (C::new("x"),); c.output().unwrap(); }
            #[test] fn typed_tuple() { let (mut c, _n): (C, u8) = (C::new("x"), 1); c.output().unwrap(); }
            #[test] fn array() { let [a, mut b] = [C::new("x"), C::new("y")]; b.status().unwrap(); }
            #[test] fn bound_before() { let c = C::new("x"); let (n, mut d) = (1, c); d.status().unwrap(); }
            #[test] fn arm() { match C::new("x") { mut c => c.output().unwrap() }; }
            #[test] fn arm_of_two() { match (1, C::new("x").arg("y")) { (0, _) => {}, (_, c) => { c.status().unwrap(); } } }
            #[test] fn if_let() { if let mut c = C::new("x") { c.output().unwrap(); } }
            #[test] fn if_let_some() { if let Some(mut c) = Some(C::new("x")) { c.output().unwrap(); } }
            #[test] fn while_let() { while let mut c = C::new("x") { c.output().unwrap(); break; } }
            #[test] fn let_else() { let Some(mut c) = Some(C::new("x")) else { return }; c.output().unwrap(); }
            #[test] fn for_in() { for mut c in [C::new("x")] { c.output().unwrap(); } }
            #[test] fn for_in_vec() { for (i, mut c) in vec![(0, C::new("x"))] { c.output().unwrap(); } }
            #[test] fn nested() { if let Some((_n, mut c)) = Some((1, C::new("x"))) { c.output().unwrap(); } }
            #[test] fn later_item() { for (n, mut c) in [(1, d()), (2, C::new("x"))] { c.output().unwrap(); } }
            #[test] fn by_reference() { for (n, c) in [(1, C::new("x"))].iter_mut() { c.output().unwrap(); } }
            #[test] fn rest() { let (.., mut c) = (1, 2, C::new("x")); c.output().unwrap(); }
            #[test] fn ok_arm() { match Ok(C::new("x")) { Err(ui) => {}, Ok(mut c) => { c.status().unwrap(); } } }
            #[test] fn other_element() { let (c, ui) = (C::new("x"), Ui); ui.status(); }
            #[test] fn other_nested() { if let Some((_c, ui)) = Some((C::new("x"), Ui)) { ui.status(); } }
            #[test] fn other_of_item() { for (ui, _c) in [(Ui, C::new("x")), (Ui, C::new("y"))] { ui.status(); } }
            #[test] fn other_after_rest() { let (_c, .., ui) = (C::new("x"), 1, Ui); ui.status(); }
            #[test] fn other_arm() { match Ok(C::new("x")) { Err(ui) => ui.status(), Ok(_c) => {} } }
            #[test] fn converted() { if let Some(ui) = Some(C::new("x")).map(Ui::new) { ui.status(); } }
            #[test] fn argument() { if let Some(ui) = wrap(C::new("x")) { ui.status(); } }
            #[test] fn argument_of_new() { for ui in [Ui::new(C::new("x"))] { ui.status(); } }
            #[test] fn builds_only() { let (c, n) = (C::new("x"), 1); let _ = c.get_program(); }
            #[test] fn shadowed() { let mut c = C::new("x"); c.arg("y"); let (c, n) = (Ui, 1); c.status(); }
            #[test] fn after_the_loop() { let c = Ui; for c in [C::new("x")] { drop(c); } c.status(); }
            """
        self.assertEqual([name for name, _ in names(source)], [
            "tuple", "typed_tuple", "array", "bound_before", "arm", "arm_of_two", "if_let", "if_let_some", "while_let",
            "let_else", "for_in", "for_in_vec", "nested", "later_item", "by_reference", "rest", "ok_arm"])

    def test_a_type_alias_of_command_starts_a_process(self):
        source = """\
            type Cmd = std::process::Command;
            type r#Raw = tokio::process::Command;
            type Rooted = ::std::process::Command;
            type Second = First;
            type First = Cmd;
            fn run(command: &mut Cmd) { command.status().unwrap(); }
            fn stage() -> Cmd { Cmd::new("x") }
            #[test] fn direct() { Cmd::new("x").output().unwrap(); }
            #[test] fn bound() { let mut c = Raw::new("x"); c.arg("y"); c.output(); }
            #[test] fn rooted() { Rooted::new("x").output().unwrap(); }
            #[test] fn first() { First::new("x").output().unwrap(); }
            #[test] fn second() { Second::new("x").output().unwrap(); }
            #[test] fn helper() { run(&mut Cmd::new("x")); }
            #[test] fn returned() { stage().output().unwrap(); }
            #[test] fn builds_only() { let _ = Cmd::new("x"); }
            #[test] fn inner() { type Cmd = Ui; Cmd::new("x").status(); }
            mod ui {
                type Cmd = crate::Ui;
                #[test] fn unrelated() { Cmd::new("x").status(); }
            }
            """
        self.assertEqual(names(source), [("direct", "runs a Command"), ("bound", "runs a Command"),
                                         ("rooted", "runs a Command"), ("first", "runs a Command"),
                                         ("second", "runs a Command"),
                                         ("helper", "run -> runs a Command"), ("returned", "runs a Command")])

    def test_a_type_alias_may_stand_before_what_it_names(self):
        test = '#[test] fn t() { Tool::new("x").status().unwrap(); }'
        alias, found = "type Tool = Proc;", [("t", "runs a Command")]
        for named in ("type Proc = std::process::Command;", "use std::process::Command as Proc;",
                      "type Proc = Inner; type Inner = std::process::Command;"):
            for source in (f"{alias} {named} {test}", f"{named} {alias} {test}", f"{test} {alias} {named}",
                           f"fn outer() {{ {alias} {named} {test} }}"):
                self.assertEqual(names(source), found, source)
        # The target is looked up where the alias stands, not where the alias is used.
        inner, use = "mod m { type Proc = std::process::Command; }", 'Tool::new("x").status();'
        self.assertEqual(names(f"{alias} {named} #[test] fn t() {{ type Proc = Ui; {use} }}"), found)
        self.assertEqual(names(f"{alias} struct Proc; {inner} {test}"), [])
        # Aliases that name each other end the search.
        self.assertEqual(names(f"{alias} type Proc = Tool; mod m {{ type Tool = std::process::Command; }} {test}"), [])

    def test_a_type_alias_of_another_command_starts_no_process(self):
        source = """\
            struct Command;
            impl Command { fn new(_: &str) -> Self { Self } fn status(&self) {} }
            type C = Command;
            type D = C;
            #[test] fn own() { C::new("x").status(); }
            #[test] fn own_again() { D::new("x").status(); }
            mod process {
                use std::process::Command;
                type C = Command;
                #[test] fn real() { C::new("x").status().unwrap(); }
            }
            """
        self.assertEqual(names(source), [("real", "runs a Command")])
        # Without another `Command` in the file, the bare name is a process's, wherever it is imported.
        self.assertEqual(names("use std::process::*; type C = Command;\n"
                               '#[test] fn t() { C::new("x").status().unwrap(); }'), [("t", "runs a Command")])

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

    def test_process_aliases_and_qualified_helpers_keep_their_scopes(self):
        source = """\
            use std::process;
            use process::Command as Cmd;
            mod child {
                use tokio::process::Command as AsyncCmd;
                pub async fn run() { AsyncCmd::new("x").status().await.unwrap(); }
            }
            fn run_sync() { let mut cmd = Cmd::new("x"); let b = &mut cmd; (*b).status().unwrap(); }
            #[test] fn sync_helper() { self::run_sync(); }
            #[tokio::test] async fn async_helper() { self::child::run().await; }
            mod unrelated {
                struct Cmd;
                impl Cmd { fn new(_: &str) -> Self { Self } fn status(&self) {} }
                #[test] fn ui() { Cmd::new("x").status(); }
            }
            """
        self.assertEqual(names(source), [
            ("sync_helper", "run_sync -> runs a Command"),
            ("async_helper", "run -> runs a Command"),
        ])

    def test_the_committed_tree_has_no_process_starting_unit_test(self):
        result = subprocess.run([sys.executable, str(ROOT / "tools/ci/check_process_tests.py")],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout[-2000:])
        self.assertIn("0 unignored tests start a process", result.stdout)


if __name__ == "__main__":
    unittest.main()
