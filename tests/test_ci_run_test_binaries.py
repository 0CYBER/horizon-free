"""The parallel test-binary runner lists Cargo's test executables and reports every failure."""
import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
import unittest.mock
from tests.environment import patched_environment

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/ci"))
import run_test_binaries as runner


def artifact(executable, test=True, name="horizon-world", kind="lib"):
    return json.dumps({
        "reason": "compiler-artifact", "package_id": f"path+file:///repo/crates/{name}#0.1.0",
        "manifest_path": f"/repo/crates/{name}/Cargo.toml", "profile": {"test": test},
        "target": {"name": name, "kind": [kind], "src_path": f"/repo/crates/{name}/src/lib.rs"},
        "executable": executable,
    })


class RunTestBinariesTests(unittest.TestCase):
    def test_package_identity_reads_both_id_forms(self):
        self.assertEqual(runner.package_identity("horizon-world 0.1.0 (path+file:///repo/crates/horizon-world)"),
                         ("horizon-world", "0.1.0"))
        self.assertEqual(runner.package_identity("path+file:///repo/crates/horizon-world#0.1.0"),
                         ("horizon-world", "0.1.0"))
        self.assertEqual(runner.package_identity("path+file:///repo/docs/modding/examples#horizon-modding-examples@0.0.0"),
                         ("horizon-modding-examples", "0.0.0"))

    def test_only_test_executables_each_once_with_their_package_environment(self):
        messages = "\n".join([
            artifact("/t/a"), artifact("/t/a"), artifact("/t/b", test=False), artifact(None),
            json.dumps({"reason": "build-finished", "success": True}), "not json",
        ])
        binaries = runner.test_binaries(messages)
        self.assertEqual([b["executable"] for b in binaries], ["/t/a"])
        expected_cwd = str(Path("/repo/crates/horizon-world"))
        self.assertEqual(binaries[0]["cwd"], expected_cwd)
        self.assertEqual(binaries[0]["env"]["CARGO_MANIFEST_DIR"], expected_cwd)
        self.assertEqual(binaries[0]["env"]["CARGO_PKG_NAME"], "horizon-world")
        self.assertEqual(binaries[0]["env"]["CARGO_CRATE_NAME"], "horizon_world")

    def test_cargo_records_keep_literal_unicode_line_separators(self):
        for separator in ("\u2028", "\u2029", "\x85"):
            for newline in ("\n", "\r\n"):
                for escaped in (False, True):
                    with self.subTest(separator=repr(separator), newline=repr(newline), escaped=escaped):
                        executable = f"/t/before{separator}after"
                        diagnostic = {"reason": "compiler-message",
                                      "message": {"rendered": f"before{separator}after"}}
                        records = [diagnostic, json.loads(artifact(executable)),
                                   {"reason": "build-finished", "success": True}]
                        messages = newline.join(json.dumps(row, ensure_ascii=escaped) for row in records)
                        binaries = runner.test_binaries(messages)
                        self.assertEqual([binary["executable"] for binary in binaries], [executable])

    def test_a_malformed_artifact_remains_an_error(self):
        with self.assertRaises(json.JSONDecodeError):
            runner.test_binaries(artifact("/t/a")[:-1])

    def fake_toolchain(self, root: Path, binaries: list[Path]) -> Path:
        """A cargo that lists `binaries` (and records its arguments) and a rustc beside it."""
        listing = [artifact(str(binary)).replace("/repo", str(root)) for binary in binaries]
        cargo = root / "cargo"
        cargo.write_text(f'#!/bin/sh\necho "$@" > {root}/cargo-args\ncat <<\'EOF\'\n' + "\n".join(listing) + "\nEOF\n")
        rustc = root / "rustc"
        rustc.write_text(f'#!/bin/sh\ncase "$1" in --print) echo {root}/sysroot ;; *) echo "host: x86_64-unknown-linux-gnu" ;; esac\n')
        for tool in (cargo, rustc):
            tool.chmod(0o755)
        return cargo

    def run_main(self, *argv: str) -> tuple[int, str]:
        with contextlib.redirect_stdout(io.StringIO()) as log:
            code = runner.main(list(argv))
        return code, log.getvalue()

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_every_binary_runs_and_each_failure_is_listed_at_the_end(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()  # the binary's $PWD is resolved (macOS: /var is /private/var)
            package = root / "crates/horizon-world"
            package.mkdir(parents=True)
            passing, failing, unstartable = root / "passing", root / "failing", root / "unstartable"
            passing.write_text('#!/bin/sh\necho "cwd=$PWD pkg=$CARGO_PKG_NAME args=$*"\n')
            failing.write_text("#!/bin/sh\necho 'test a::b ... ok'\necho 'test a::c ... FAILED'\nexit 101\n")
            unstartable.write_text("#!/bin/sh\nexit 0\n")  # Not executable: the binary cannot start.
            for binary in (passing, failing):
                binary.chmod(0o755)
            cargo = self.fake_toolchain(root, [unstartable, passing, failing])
            code, output = self.run_main("--jobs", "2", "--", str(cargo), "test", "--workspace", "--", "--ignored")
            self.assertEqual(code, 1)
            # Arguments after cargo's own -- go to every binary, not to the listing.
            self.assertEqual((root / "cargo-args").read_text().split(),
                             ["test", "--workspace", "--no-run", "--message-format=json-render-diagnostics"])
            self.assertIn(f"cwd={package} pkg=horizon-world args=--ignored", output)
            self.assertIn("ran 3 test binaries", output)
            # std's directory beside the toolchain: a proc-macro crate's test binary links it dynamically.
            self.assertIn(f"{root}/sysroot/lib/rustlib/x86_64-unknown-linux-gnu/lib", output)
            summary = output[output.index("FAILED TESTS"):].splitlines()
            self.assertIn("::error::horizon-world lib.rs (failing): exit 101", summary)
            self.assertIn("    a::c", summary)
            self.assertNotIn("    a::b", summary)
            self.assertTrue(any(line.startswith("::error::horizon-world lib.rs (unstartable): could not start")
                                for line in summary), summary)
            self.assertFalse(any("(passing)" in line for line in summary))

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("timeout") and shutil.which("prlimit"),
                         "hosted Linux test tools")
    def test_verify_bounds_only_the_seeded_shader_test_and_requires_its_result(self):
        name = "translator_fuzzer::seeded_pack_mutations_preserve_translator_invariants"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "crates/horizon-shaders").mkdir(parents=True)
            binary = root / "it"
            binary.write_text(f"""#!{sys.executable}
import os, resource, signal, sys
name = {name!r}
args = sys.argv[1:]
print('fixture pid', os.getpid())
if not args or ('--skip' in args and name in args) or 'ordinary' in args:
    print('test ordinary ... ok')
if not args or ('--exact' in args and '--skip' not in args and name in args):
    print('address space', resource.getrlimit(resource.RLIMIT_AS)[0], flush=True)
    mode = os.environ.get('FIXTURE_MODE')
    if mode == 'wait':
        signal.alarm(3)
        signal.pause()
    if mode == 'fail':
        print('test', name, '... FAILED')
        sys.exit(101)
    if mode != 'missing':
        print('test', name, '... ok')
""")
            binary.chmod(0o755)
            cargo = self.fake_toolchain(root, [])
            record = json.loads(artifact(str(binary), name="horizon-shaders", kind="test").replace("/repo", str(root)))
            record["target"]["name"] = "it"
            messages = root / "messages.json"
            messages.write_text(json.dumps(record) + '\n{"reason":"build-finished","success":true}\n')
            args = ["--jobs", "2", "--from-messages", str(messages), "--", str(cargo), "test"]
            with patched_environment(GITHUB_ACTIONS="false"):
                code, output = self.run_main(*args)
                self.assertEqual(code, 0, output)
                self.assertEqual(output.count("fixture pid"), 1)
            with patched_environment(GITHUB_ACTIONS="true"):
                code, output = self.run_main(*args)
                self.assertEqual(code, 0, output)
                self.assertEqual(len({line for line in output.splitlines() if line.startswith("fixture pid")}), 2)
                self.assertIn("address space 2147483648", output)
                self.assertEqual(output.count(f"test {name} ... ok"), 1)
                self.assertEqual(output.count("test ordinary ... ok"), 1)
                code, output = self.run_main(*args, "--", "ordinary")
                self.assertEqual(code, 0, output)
                self.assertNotIn("address space", output)
                for mode, reason in [("missing", "did not run"), ("fail", "exit 101"), ("wait", "timed out")]:
                    with self.subTest(mode=mode), patched_environment(FIXTURE_MODE=mode), \
                            unittest.mock.patch.object(runner, "SHADER_TEST_SECONDS", 0.5 if mode == "wait" else 120):
                        code, output = self.run_main(*args)
                        self.assertEqual(code, 1, output)
                        self.assertIn(reason, output)
                        self.assertIn("test ordinary ... ok", output)

    @unittest.skipUnless(sys.platform == "linux", "verify's hosted Linux path")
    def test_verify_fails_when_no_binary_holds_the_bounded_shader_test(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "renamed"
            binary.write_text("#!/bin/sh\necho TEST EXECUTED\n")
            binary.chmod(0o755)
            cargo = self.fake_toolchain(root, [])
            messages = root / "messages.json"
            args = ["--jobs", "1", "--from-messages", str(messages), "--", str(cargo), "test", "--workspace"]
            for package, target in (("horizon-shaders", "integration"), ("horizon-shader-fuzz", "it")):
                with self.subTest(package=package, target=target):
                    (root / "crates" / package).mkdir(parents=True)
                    record = json.loads(artifact(str(binary), name=package, kind="test").replace("/repo", str(root)))
                    record["target"]["name"] = target
                    messages.write_text(json.dumps(record) + '\n{"reason":"build-finished","success":true}\n')
                    with patched_environment(GITHUB_ACTIONS="true"):
                        code, output = self.run_main(*args)
                        self.assertEqual(code, 1, output)
                        self.assertIn(f"::error::no horizon-shaders test binary named it, so {runner.SHADER_TEST}", output)
                        self.assertNotIn("TEST EXECUTED", output)
                        # A caller's own filter picks its tests itself, as before.
                        code, output = self.run_main(*args, "--", "ordinary")
                        self.assertEqual(code, 0, output)
                        self.assertIn("TEST EXECUTED", output)
                    with patched_environment(GITHUB_ACTIONS="false"):
                        code, output = self.run_main(*args)
                        self.assertEqual(code, 0, output)

    def test_report_names_failed_tests_with_or_without_a_time(self):
        output = tempfile.TemporaryFile("w+")
        output.write("test a::fast ... ok <0.012s>\ntest a::bad ... FAILED <0.100s>\ntest a::plain ... FAILED\n"
                     "child output test a::x ... FAILED\n")
        result = {"binary": {"label": "pkg"}, "output": output, "seconds": 1.0, "max_rss_kib": 0}
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(runner.report(result), ["a::bad", "a::plain"])

    def test_test_binaries_run_without_wait4(self):
        binary = {"label": "child", "executable": sys.executable, "cwd": str(ROOT), "env": {}}
        for code, expected in ((0, "ok"), (17, "exit 17")):
            with self.subTest(code=code), unittest.mock.patch.object(runner, "os", SimpleNamespace(environ=os.environ)):
                result = runner.run_one(binary, {}, ["-c", f"print('child output'); raise SystemExit({code})"])
                with contextlib.redirect_stdout(io.StringIO()) as output:
                    runner.report(result)
                self.assertEqual(result["status"], expected)
                self.assertIn("child output", output.getvalue())
                self.assertIn("max RSS unavailable", output.getvalue())

    def test_the_log_gives_each_tests_status_and_time(self):
        # The records libtest writes (an ignored test's message follows `ignored:` and may hold spaces and colons).
        self.assertEqual(runner.read_log(
            "ok a::fast <0.012s>\nfailed a::bad <6.250s>\nignored a::skip\nignored: daily a::moved\n"
            "ignored: measurement: cargo test -p x --release y -- --ignored a::measured\nok a::nested\n"
            "ok a::panics_as_expected <0.000s>\n"), {
            "a::fast": ("ok", 0.012), "a::bad": ("failed", 6.25), "a::skip": ("ignored", None),
            "a::moved": ("ignored", None), "a::measured": ("ignored", None), "a::nested": ("ok", None),
            "a::panics_as_expected": ("ok", 0.0)})

    def test_a_passing_binary_without_a_timed_record_for_a_listed_test_is_caught(self):
        result = {"status": "ok", "listed": ["a::timed", "a::ignored", "a::lost", "a::untimed"],
                  "log": {"a::timed": ("ok", 0.1), "a::ignored": ("ignored", None), "a::untimed": ("ok", None)}}
        self.assertEqual(runner.untimed(result), ["a::lost", "a::untimed"])
        self.assertEqual(runner.untimed({**result, "status": "exit 101"}), [])
        self.assertEqual(runner.untimed({**result, "listed": None}), ["(its tests could not be listed)"])

    def test_custom_harnesses_are_classified_from_the_manifest(self):
        with tempfile.TemporaryDirectory() as directory:
            manifest = Path(directory) / "Cargo.toml"
            manifest.write_text('[package]\nname = "p"\n[lib]\nharness = false\n'
                                '[[test]]\nname = "probe"\nharness = false\n[[test]]\nname = "plain"\n')
            self.assertFalse(runner.uses_libtest(str(manifest), {"name": "probe", "kind": ["test"]}))
            self.assertTrue(runner.uses_libtest(str(manifest), {"name": "plain", "kind": ["test"]}))
            for kind in ("lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"):
                with self.subTest(kind=kind):
                    self.assertFalse(runner.uses_libtest(str(manifest), {"name": "p", "kind": [kind]}))
            # A library with no `harness = false` is libtest's, so it is timed.
            manifest.write_text('[package]\nname = "p"\n')
            self.assertTrue(runner.uses_libtest(str(manifest), {"name": "p", "kind": ["lib"]}))

    def test_an_untimed_binary_gets_only_the_callers_arguments(self):
        # Python stands in for the custom harness, so this runs on every system: a libtest flag before `-c` would stop it.
        binary = {"executable": sys.executable, "cwd": str(ROOT), "env": {}, "libtest": False}
        result = runner.run_one(binary, {}, ["-c", "import sys; print(sys.argv[1:])", "--report-time"], timed=True)
        with result["output"] as output:
            output.seek(0)
            self.assertEqual(output.read().strip(), "['--report-time']")
        self.assertEqual(result["status"], "ok")
        self.assertNotIn("listed", result)
        self.assertEqual(runner.untimed(result), [])

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_a_custom_library_harness_keeps_only_caller_arguments_with_timing_enabled(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / "crates/horizon-world"
            package.mkdir(parents=True)
            (package / "Cargo.toml").write_text('[lib]\nharness = false\n')
            binary = root / "custom"
            binary.write_text('#!/bin/sh\necho "args=$*"\n[ "$#" = 1 ] && [ "$1" = "--report-time" ]\n')
            binary.chmod(0o755)
            cargo = self.fake_toolchain(root, [binary])

            code, output = self.run_main("--jobs", "1", "--time-limits", "2,5", "--",
                                         str(cargo), "test", "--", "--report-time")
            self.assertEqual(code, 0, output)
            self.assertIn("args=--report-time\n", output)
            self.assertIn("0 tests timed", output)

    def test_a_listing_counts_only_when_it_is_the_plain_form_with_its_own_total(self):
        binary = {"executable": "x", "cwd": "."}
        for stdout, expected in [
            ("a::b: test\nc::d: test\n\n2 tests, 0 benchmarks\n", ["a::b", "c::d"]),
            ("\n0 tests, 0 benchmarks\n", []),
            ("a::b: test\nbench::x: bench\n\n1 test, 1 benchmark\n", ["a::b"]),
            ('{ "type": "suite", "event": "discovery" }\n', None),
            ("a::b: test\n\n2 tests, 0 benchmarks\n", None),
        ]:
            with unittest.mock.patch.object(runner.subprocess, "run",
                                            return_value=subprocess.CompletedProcess([], 0, stdout, "")):
                self.assertEqual(runner.listed_tests(binary, {}, []), expected, stdout)

    def test_a_test_over_the_limit_fails_by_name_and_one_over_the_target_warns(self):
        errors, warnings = runner.timing_verdict(
            [(0.5, "a::fast", "pkg"), (5.0, "a::at_the_line", "pkg"), (5.01, "a::over", "pkg"), (2.2, "a::slowish", "pkg")],
            2.0, 5.0)
        self.assertEqual(len(errors), 1)
        self.assertTrue(errors[0].startswith("pkg: a::over took 5.01s"))
        self.assertIn('#[ignore = "daily"]', errors[0])
        self.assertEqual([warning.split(" took")[0] for warning in warnings], ["pkg: a::at_the_line", "pkg: a::slowish"])

    # A libtest stand-in: `--list` lists a::slow, a::fast and a::lost; a run writes its log to the --logfile path,
    # with no record for a::lost when LOSE is set, and prints garbled interleaved output on stdout.
    FAKE_LIBTEST = """#!/bin/sh
for arg in "$@"; do case "$arg" in --list) printf 'a::slow: test\\na::fast: test\\na::lost: test\\n\\n3 tests, 0 benchmarks\\n'; exit 0;; esac; done
log=""; previous=""
for arg in "$@"; do [ "$previous" = "--logfile" ] && log="$arg"; previous="$arg"; done
echo "args=$* bootstrap=$RUSTC_BOOTSTRAP"
echo 'child says hi test a::slow ... okok'
[ -n "$log" ] || exit 0
case " $* " in *' --exact '*)
  [ "$NO_RETRY_RECORD" = 1 ] || printf 'ok a::slow <%ss>\\n' "${RETRY_SECONDS:-7.500}" > "$log"
  exit "${RETRY_EXIT:-0}";;
esac
printf 'ok a::slow <7.500s>\\nok a::fast <0.001s>\\n' > "$log"
[ -n "$LOSE" ] || echo 'ok a::lost <0.002s>' >> "$log"
"""

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_time_limits_time_every_test_from_the_log_and_fail_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "crates/horizon-world").mkdir(parents=True)
            binary = root / "timed"
            binary.write_text(self.FAKE_LIBTEST)
            binary.chmod(0o755)
            cargo = self.fake_toolchain(root, [binary])
            code, output = self.run_main("--jobs", "1", "--time-limits", "2,5", "--", str(cargo), "test")
            self.assertEqual(code, 1)
            self.assertIn("args=-Z unstable-options --report-time --logfile ", output)
            self.assertIn("bootstrap=1", output)
            self.assertIn("::error::horizon-world lib.rs (timed): a::slow took 7.50s", output)
            self.assertIn("3 tests timed, 7.5 test-seconds in total; slowest: a::slow 7.50s", output)
            self.assertNotIn("no timed record", output)
            with patched_environment({"LOSE": "1"}):
                code, output = self.run_main("--jobs", "1", "--time-limits", "2,9", "--", str(cargo), "test")
            self.assertEqual(code, 1)
            self.assertIn("::error::horizon-world lib.rs (timed): 1 listed tests have no timed record in libtest's "
                          "log, so the guard cannot judge them: a::lost", output)
            # Without the option nothing is added and the times are not judged.
            code, output = self.run_main("--jobs", "1", "--", str(cargo), "test")
            self.assertEqual(code, 0)
            self.assertIn("args= bootstrap=\n", output)

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_only_an_isolated_passing_measurement_can_clear_a_hard_limit(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "crates/horizon-world").mkdir(parents=True)
            binary = root / "timed"
            binary.write_text(self.FAKE_LIBTEST)
            binary.chmod(0o755)
            cargo = self.fake_toolchain(root, [binary])
            for env, expected, measured in [
                ({"RETRY_SECONDS": "0.125"}, 0, "0.12s"),
                ({"RETRY_SECONDS": "5.001"}, 1, "5.00s"),
                ({"RETRY_SECONDS": "0.125", "RETRY_EXIT": "101"}, 1, "0.12s"),
                ({"NO_RETRY_RECORD": "1"}, 1, "unavailable"),
            ]:
                with self.subTest(env=env), patched_environment(env):
                    code, output = self.run_main("--jobs", "2", "--time-limits", "2,5", "--", str(cargo), "test")
                    self.assertEqual(code, expected, output)
                    self.assertIn("--exact a::slow --test-threads=1 --logfile", output)
                    self.assertEqual(output.count("timing confirmation:"), 1)
                    self.assertIn(f"first 7.50s, isolated {measured}", output)

    def test_a_guarded_run_confirms_a_slow_test_under_the_guard(self):
        binary = {"label": "horizon-world lib.rs"}
        seen = []

        def guarded(invocation, env, timed, shim, run_one):
            seen.append((invocation, shim, run_one))
            return {"binary": binary, "seconds": 0.1, "max_rss_kib": 0, "status": "network guard: socket",
                    "output": io.StringIO(), "log": {"a::slow": ("ok", 0.1)}}

        with unittest.mock.patch.object(runner.network_guard, "run", guarded), \
                contextlib.redirect_stdout(io.StringIO()):
            errors = runner.confirm_slow_tests([(7.5, "a::slow", binary["label"])], [binary], {}, [], 5.0,
                                               Path("/guard.so"))
        self.assertEqual(len(seen), 1)
        (rerun, args), shim, run_one = seen[0]
        self.assertEqual((rerun, shim, run_one), (binary, Path("/guard.so"), runner.run_one))
        self.assertIn("--exact", args)
        self.assertEqual(len(errors), 1)
        self.assertIn("network guard: socket", errors[0])

    def test_a_rerun_that_skips_for_missing_data_reaches_the_verdict(self):
        binary = {"label": "horizon-world lib.rs"}

        def rerun(invocation, env, args, timed=False):
            return {"binary": invocation, "seconds": 0.1, "max_rss_kib": 0, "status": "ok",
                    "output": io.StringIO("skipped: no vanilla data; test=a::slow; skipped tests=1\n"),
                    "log": {"a::slow": ("ok", 0.1)}}

        skips = []
        with unittest.mock.patch.object(runner, "run_one", rerun), contextlib.redirect_stdout(io.StringIO()):
            errors = runner.confirm_slow_tests([(7.5, "a::slow", binary["label"])], [binary], {}, [], 5.0,
                                               data_skips=skips)
        self.assertEqual(errors, [])
        self.assertEqual(skips, [(binary["label"], "a::slow")])

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_a_test_that_skips_for_missing_data_fails_only_with_the_flag(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "crates/horizon-world").mkdir(parents=True)
            skipping, clean = root / "skipping", root / "clean"
            # The second line is libtest's own half-written result line with the skip line inside it.
            skipping.write_text("#!/bin/sh\necho 'skipped: no vanilla data; test=a::one; skipped tests=1'\n"
                                "echo 'test a::two ... skipped: no vanilla data; test=a::two; skipped tests=2'\n"
                                "echo 'skipped: no vanilla data; test=a::one; skipped tests=3'\n"
                                "echo 'test a::three ... ok'\n")
            clean.write_text("#!/bin/sh\necho 'test b::one ... ok'\n")
            for binary in (skipping, clean):
                binary.chmod(0o755)
            cargo = self.fake_toolchain(root, [skipping, clean])
            code, output = self.run_main("--jobs", "2", "--", str(cargo), "test")
            self.assertEqual(code, 0)
            code, output = self.run_main("--jobs", "2", "--no-data-skips", "--", str(cargo), "test")
            self.assertEqual(code, 1)
            errors = [line for line in output.splitlines() if "returns early without vanilla data" in line]
            self.assertEqual(len(errors), 2, errors)
            self.assertTrue(errors[0].startswith("::error::horizon-world lib.rs (skipping): a::one "), errors)
            self.assertTrue(errors[1].startswith("::error::horizon-world lib.rs (skipping): a::two "), errors)
            self.assertIn('#[ignore = "daily"] with a `resources` row', errors[0])
            self.assertIn("or give it a fixture", errors[0])
            self.assertIn("::error::2 tests skipped for missing vanilla data", output)
            self.assertFalse(any("(clean)" in line for line in errors))
            # A binary without the line passes the flag.
            cargo = self.fake_toolchain(root, [clean])
            code, _ = self.run_main("--jobs", "1", "--no-data-skips", "--", str(cargo), "test")
            self.assertEqual(code, 0)

    def test_auto_jobs_is_capped_by_the_cpus_and_by_the_memory(self):
        gib = 1 << 30
        self.assertEqual(runner.auto_jobs(8, 8 * gib), 8)
        self.assertEqual(runner.auto_jobs(16, 8 * gib), 8)  # 8 GiB holds 8 binaries of 1 GiB, not 16
        self.assertEqual(runner.auto_jobs(16, 32 * gib), 16)
        self.assertEqual(runner.auto_jobs(16, 32 * gib, 4096), 8)
        self.assertEqual(runner.auto_jobs(4, 256 << 20), 1)  # never fewer than one
        with self.assertRaises(ValueError):
            runner.auto_jobs(4, 8 * gib, 0)

    @unittest.skipUnless(sys.platform == "linux", "Linux cgroup limits")
    def test_runner_limits_uses_shared_default_discovery(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            mount = root / "cgroup"
            leaf = mount / "slice/job"
            leaf.mkdir(parents=True)
            (mount / "cpu.max").write_text("800000 100000")
            (mount / "memory.max").write_text(str(8 << 30))
            (leaf.parent / "cpu.max").write_text("200000 100000")
            (leaf / "memory.max").write_text(str(1 << 30))
            proc = root / "cgroup-membership"
            proc.write_text("0::/slice/job\n")
            info = root / "mountinfo"
            info.write_text(f"11 1 0:42 / {mount} rw - cgroup2 cgroup rw\n")
            with unittest.mock.patch.object(runner.cargo_jobs, "CGROUP_ROOT", mount), \
                    unittest.mock.patch.object(runner.cargo_jobs, "PROC_CGROUP", proc), \
                    unittest.mock.patch.object(runner.cargo_jobs, "PROC_MOUNTINFO", info), \
                    unittest.mock.patch.object(runner.cargo_jobs, "machine_cpus", return_value=12), \
                    unittest.mock.patch.object(runner.cargo_jobs, "machine_memory", return_value=32 << 30):
                self.assertEqual(runner.runner_limits(), (2, 1 << 30))
                self.assertEqual(runner.auto_jobs(*runner.runner_limits()), 1)

    def test_runner_limits_are_positive_on_any_host(self):
        cpus, memory = runner.runner_limits()
        self.assertGreaterEqual(cpus, 1)
        self.assertGreater(memory, 0)

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_jobs_zero_is_auto_from_the_runner_limits_and_an_explicit_count_is_kept(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "crates/horizon-world").mkdir(parents=True)
            binary = root / "passing"
            binary.write_text("#!/bin/sh\nexit 0\n")
            binary.chmod(0o755)
            cargo = self.fake_toolchain(root, [binary])
            with unittest.mock.patch.object(runner, "runner_limits", return_value=(16, 8 << 30)):
                code, output = self.run_main("--jobs", "0", "--", str(cargo), "test")
            self.assertEqual(code, 0)
            self.assertIn("--jobs 0: 16 CPUs, 8192 MiB memory, 1024 MiB per test binary -> 8 at once", output)
            self.assertIn("running 1 test binaries, 8 at a time", output)
            code, output = self.run_main("--jobs", "3", "--", str(cargo), "test")
            self.assertEqual(code, 0)
            self.assertNotIn("--jobs 0:", output)
            self.assertIn("running 1 test binaries, 3 at a time", output)

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_prebuilt_messages_feed_the_runner_without_relisting(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "crates/horizon-world").mkdir(parents=True)
            passing = root / "passing"
            passing.write_text('#!/bin/sh\necho "cwd=$PWD pkg=$CARGO_PKG_NAME args=$*"\n')
            passing.chmod(0o755)
            cargo = self.fake_toolchain(root, [passing])
            messages = root / "messages.json"
            messages.write_text("\n".join([
                "incidental output before Cargo JSON",
                artifact(str(passing)).replace("/repo", str(root)),
                json.dumps({"reason": "build-finished", "success": True}),
                "incidental output after Cargo JSON", "",
            ]))
            # Verify's own pass wants the bounded shader test's binary too, so this is a run outside GitHub Actions.
            with patched_environment(GITHUB_ACTIONS="false"):
                code, output = self.run_main(
                    "--jobs", "1", "--from-messages", str(messages), "--", str(cargo), "test", "--workspace")
            self.assertEqual(code, 0, output)
            self.assertIn("cwd=", output)
            self.assertFalse((root / "cargo-args").exists(), "the listing pass must not run")

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_prebuilt_messages_with_literal_unicode_diagnostics_run_the_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "crates/horizon-world").mkdir(parents=True)
            passing = root / "passing"
            passing.write_text('#!/bin/sh\necho "TEST EXECUTED"\n')
            passing.chmod(0o755)
            cargo = self.fake_toolchain(root, [passing])
            messages = root / "messages.json"
            record = json.loads(artifact(str(passing)).replace("/repo", str(root)))
            succeeded = {"reason": "build-finished", "success": True}
            for separator in ("\u2028", "\u2029", "\x85"):
                for newline in ("\n", "\r\n"):
                    for escaped in (False, True):
                        with self.subTest(separator=repr(separator), newline=repr(newline), escaped=escaped):
                            diagnostic = {"reason": "compiler-message",
                                          "message": {"rendered": f"before{separator}after"}}
                            lines = [json.dumps(row, ensure_ascii=escaped)
                                     for row in (diagnostic, record, succeeded)]
                            messages.write_bytes((newline.join(lines) + newline).encode("utf-8"))
                            result = subprocess.run(
                                [sys.executable, runner.__file__, "--jobs", "1", "--from-messages",
                                 str(messages), "--", str(cargo), "test", "--workspace"],
                                capture_output=True, text=True, env={**os.environ, "GITHUB_ACTIONS": "false"},
                            )
                            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                            self.assertIn("TEST EXECUTED", result.stdout)
                            self.assertFalse((root / "cargo-args").exists(), "the listing pass must not run")

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_incomplete_or_failed_prebuilt_builds_do_not_run_any_test_binaries(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "crates/horizon-world").mkdir(parents=True)
            passing = root / "passing"
            passing.write_text('#!/bin/sh\necho "TEST EXECUTED"\n')
            passing.chmod(0o755)
            cargo = self.fake_toolchain(root, [passing])
            messages = root / "messages.json"
            record = artifact(str(passing)).replace("/repo", str(root))
            succeeded = json.dumps({"reason": "build-finished", "success": True})
            failed = json.dumps({"reason": "build-finished", "success": False})
            cases = {
                "failed": [record, failed],
                "truncated": [record],
                "missing success": [record, '{"reason":"build-finished"}'],
                "non-boolean success": [record, '{"reason":"build-finished","success":1}'],
                "duplicate footer": [record, succeeded, succeeded],
                "failed then succeeded": [record, failed, succeeded],
                "record after footer": [record, succeeded, record],
                "malformed JSON": [record, '{"reason":"build-finished","success":'],
                "malformed artifact before success": [record[:-1], succeeded],
                "malformed JSON after footer": [record, succeeded, '{"reason":'],
            }
            for case, lines in cases.items():
                with self.subTest(case=case):
                    messages.write_text("\n".join(lines) + "\n")
                    result = subprocess.run(
                        [sys.executable, runner.__file__, "--jobs", "1", "--from-messages", str(messages),
                         "--", str(cargo), "test", "--workspace"],
                        capture_output=True, text=True,
                    )
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertIn("prebuilt cargo messages", result.stdout)
                    self.assertNotIn("TEST EXECUTED", result.stdout)
                    self.assertFalse((root / "cargo-args").exists(), "the listing pass must not run")

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_missing_prebuilt_messages_fails_closed_without_listing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            cargo = self.fake_toolchain(root, [])
            code, output = self.run_main(
                "--jobs", "1", "--from-messages", str(root / "absent.json"), "--", str(cargo), "test")
            self.assertEqual(code, 1)
            self.assertIn("reading the prebuilt cargo messages", output)
            self.assertFalse((root / "cargo-args").exists(), "the listing pass must not run")

    @unittest.skipUnless(os.name == "posix" and shutil.which("sh"), "requires a POSIX shell")
    def test_a_listing_without_test_binaries_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            cargo = self.fake_toolchain(Path(directory), [])
            code, output = self.run_main("--jobs", "2", "--", str(cargo), "test")
            self.assertEqual(code, 1)
            self.assertIn("cargo listed no test binaries", output)


if __name__ == "__main__":
    unittest.main()
