"""tools/vanilla_coverage.py: resume fingerprint inputs, harness environment, java
selection, and the per-side tallies. The JaCoCo merge/report itself needs the
prepared game jars and a JDK, so it stays with the manual harness runs."""
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
import zipfile
from pathlib import Path
import xml.etree.ElementTree as ET
from tests.environment import patched_environment

ROOT = Path(__file__).resolve().parents[1]
with unittest.mock.patch.object(sys, "path", [str(ROOT / "tools"), *sys.path]):
    spec = importlib.util.spec_from_file_location("vanilla_coverage_under_test", ROOT / "tools/vanilla_coverage.py")
    coverage = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(coverage)


def write(root, relative, text):
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


class FingerprintInputs(unittest.TestCase):
    def tree(self, root):
        write(root, "tools/test_food_parity.py", "harness")
        write(root, "tools/orb_fire_corpus.py", "helper v1")
        write(root, "tools/command_exec_groups/setup.py", "group v1")
        write(root, "tools/parity_hosts.json", "{}")
        write(root, "tools/lab.py", "lab")
        write(root, "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaOracle.java", "oracle")
        write(root, "crates/horizon-world/src/lib.rs", "rust v1")
        write(root, "crates/horizon-world/examples/probe/food_fixture.rs", "probe v1")
        write(root, "crates/horizon-world/Cargo.toml", "[package]\nname = \"horizon-world\"\n")
        write(root, "Cargo.toml", "[workspace]\n")
        write(root, "Cargo.lock", "lock v1")
        write(root, "research-lock.json", "{}")

    def test_the_fingerprint_covers_rust_cargo_and_helper_inputs(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.tree(root)
            paths = {path.relative_to(root).as_posix() for path in coverage.fingerprint_paths(root)}
            for expected in ("tools/orb_fire_corpus.py", "tools/command_exec_groups/setup.py",
                             "tools/parity_hosts.json", "crates/horizon-world/src/lib.rs",
                             "crates/horizon-world/examples/probe/food_fixture.rs",
                             "crates/horizon-world/Cargo.toml", "Cargo.lock",
                             "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaOracle.java"):
                self.assertIn(expected, paths)
            before = coverage.fingerprint({}, root=root)
            for relative, text in (("crates/horizon-world/examples/probe/food_fixture.rs", "probe v2"),
                                   ("tools/orb_fire_corpus.py", "helper v2"),
                                   ("Cargo.lock", "lock v2"),
                                   ("crates/horizon-world/Cargo.toml", "[package]\nname = \"x\"\n")):
                write(root, relative, text)
                after = coverage.fingerprint({}, root=root)
                self.assertNotEqual(before, after, f"{relative} must invalidate a resume")
                before = after

    def test_the_fingerprint_covers_every_file_under_tools_and_crates(self):
        # Regression (#30196): only tools/**/*.py|json and crates/**/*.rs|Cargo.toml
        # were hashed, so fixture/data/shader changes resumed stale coverage.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.tree(root)
            inputs = ("tools/fixture.txt", "tools/data.tsv", "tools/helper.sh",
                      "tools/data.toml", "tools/probe.rs", "tools/Oracle.java",
                      "tools/no_extension", "tools/.hidden",
                      "crates/horizon-world/shader.wgsl", "crates/horizon-world/data.json",
                      "crates/horizon-world/config.toml", "crates/horizon-world/notes.txt")
            for relative in inputs:
                write(root, relative, "v1")
            image = root / "crates/horizon-world/texture.png"
            image.write_bytes(b"\x89PNG v1")
            paths = {path.relative_to(root).as_posix() for path in coverage.fingerprint_paths(root)}
            for relative in (*inputs, "crates/horizon-world/texture.png"):
                self.assertIn(relative, paths)
            before = coverage.fingerprint({}, root=root)
            for relative in inputs:
                write(root, relative, "v2")
                after = coverage.fingerprint({}, root=root)
                self.assertNotEqual(before, after, f"{relative} must invalidate a resume")
                before = after
            image.write_bytes(b"\x89PNG v2")
            self.assertNotEqual(before, coverage.fingerprint({}, root=root))

    def test_generated_outputs_do_not_churn_the_fingerprint(self):
        # Build/cache artifacts that can appear under tools/ or crates/ during a
        # run (see .gitignore and the nested ones); their sources are hashed.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.tree(root)
            generated = ("tools/__pycache__/lab.cpython-312.pyc", "tools/lab.pyc",
                         "tools/lab.pyo", "tools/logs/run.log", "tools/Foo.class",
                         "tools/helper.jar", "tools/.DS_Store",
                         "tools/shader_scenes/reference/scene.png",
                         "tools/shader_scenes/out/scene.png",
                         "tools/shader_scenes/scene.world/level.dat",
                         "crates/horizon-world/target/debug/build-output",
                         "crates/horizon-client/.horizon-cache/cache.bin",
                         "crates/horizon-client/horizon-player.txt",
                         "crates/horizon-mod-wasm/tests/fixture/mod.wasm",
                         "crates/horizon-mod-wasm/tests/fixture/target/wasm32/mod.wasm")
            for relative in generated:
                write(root, relative, "generated v1")
            paths = {path.relative_to(root).as_posix() for path in coverage.fingerprint_paths(root)}
            for relative in generated:
                self.assertNotIn(relative, paths)
            before = coverage.fingerprint({}, root=root)
            for relative in generated:
                write(root, relative, "generated v2")
            self.assertEqual(before, coverage.fingerprint({}, root=root))

    def test_an_in_tree_report_folder_does_not_churn_the_fingerprint(self):
        # --out inside tools/ or crates/: a rerun must not hash its own
        # summary/exec output, or the fingerprint moves and resume never hits.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.tree(root)
            out = root / "tools" / "coverage"
            write(root, "tools/coverage/summary.json", "report v1")
            write(root, "tools/coverage/exec/food/sample.exec", "exec v1")
            write(root, "tools/sibling.txt", "sibling v1")
            paths = {path.relative_to(root).as_posix()
                     for path in coverage.fingerprint_paths(root, exclude=out)}
            self.assertNotIn("tools/coverage/summary.json", paths)
            self.assertNotIn("tools/coverage/exec/food/sample.exec", paths)
            self.assertIn("tools/sibling.txt", paths)
            before = coverage.fingerprint({}, root=root, exclude=out)
            write(root, "tools/coverage/summary.json", "report v2")
            write(root, "tools/coverage/harness/food.json", "record")
            self.assertEqual(before, coverage.fingerprint({}, root=root, exclude=out))
            if os.name != "nt":  # a symlinked --out excludes where it points
                link = root / "coverage-link"
                link.symlink_to(out, target_is_directory=True)
                self.assertEqual(before, coverage.fingerprint({}, root=root, exclude=link))
            write(root, "tools/sibling.txt", "sibling v2")
            self.assertNotEqual(before, coverage.fingerprint({}, root=root, exclude=out))

    def test_report_beside_crate_sources_still_tracks_edits(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.tree(root)
            out = root / "crates/horizon-world"
            before = coverage.fingerprint({}, root=root, exclude=out)
            write(out, "summary.json", "generated")
            self.assertEqual(before, coverage.fingerprint({}, root=root, exclude=out))
            write(out, "src/lib.rs", "rust v2")
            self.assertNotEqual(before, coverage.fingerprint({}, root=root, exclude=out))

    def test_a_report_folder_that_is_a_hashed_tree_keeps_its_inputs(self):
        # --out == tools/ (or the root, or above it): only the report outputs
        # directly under it are skipped, never the inputs beside them.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.tree(root)
            write(root, "tools/summary.json", "report v1")
            write(root, "tools/exec/food/sample.exec", "exec v1")
            for exclude in (root / "tools", root, root.parent):
                with self.subTest(exclude=exclude):
                    paths = {path.relative_to(root).as_posix()
                             for path in coverage.fingerprint_paths(root, exclude=exclude)}
                    self.assertIn("tools/orb_fire_corpus.py", paths)
                    if exclude == root / "tools":
                        self.assertNotIn("tools/summary.json", paths)
                        self.assertNotIn("tools/exec/food/sample.exec", paths)
            before = coverage.fingerprint({}, root=root, exclude=root / "tools")
            write(root, "tools/summary.json", "report v2")
            write(root, "tools/exec/food/sample.exec", "exec v2")
            self.assertEqual(before, coverage.fingerprint({}, root=root, exclude=root / "tools"))
            write(root, "tools/orb_fire_corpus.py", "helper v2")
            self.assertNotEqual(before, coverage.fingerprint({}, root=root, exclude=root / "tools"))

    def test_the_fingerprint_covers_the_test_resources_environment(self):
        # harness_environment preserves HORIZON_TEST_RESOURCES for the run, so a
        # different resources tree must not resume coverage from another one.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.tree(root)
            # patched_environment restores removals too; it has no "unset"
            # value, so pop inside it and set values in nested patches.
            with patched_environment():
                os.environ.pop("HORIZON_TEST_RESOURCES", None)
                default = coverage.fingerprint({}, root=root)
                # Naming the default explicitly is the same run, not a new input.
                with patched_environment(
                        {"HORIZON_TEST_RESOURCES": str(Path(coverage.lab.RESOURCES))}):
                    self.assertEqual(default, coverage.fingerprint({}, root=root))
                with patched_environment(
                        {"HORIZON_TEST_RESOURCES": str(root / "other-resources")}):
                    self.assertNotEqual(default, coverage.fingerprint({}, root=root))

    @unittest.skipIf(os.name == "nt", "POSIX symlink and exec-bit semantics")
    def test_symlinks_and_exec_bits(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.tree(root)
            # The target sits outside every hashed tree (only named root
            # files are hashed), so the fingerprint can only move through
            # the link itself, never through the target's own entry.
            target = write(root, "real_fixture.txt", "v1")
            (root / "tools/linked_fixture.txt").symlink_to(target)
            (root / "tools/broken.txt").symlink_to(root / "tools/missing.txt")
            (root / "tools/loop").symlink_to(root / "tools", target_is_directory=True)
            paths = {path.relative_to(root).as_posix() for path in coverage.fingerprint_paths(root)}
            self.assertIn("tools/linked_fixture.txt", paths)
            self.assertNotIn("real_fixture.txt", paths)
            self.assertNotIn("tools/broken.txt", paths)
            self.assertNotIn("tools/loop", paths)
            before = coverage.fingerprint({}, root=root)
            target.write_text("v2", encoding="utf-8")  # through the symlink, too
            after = coverage.fingerprint({}, root=root)
            self.assertNotEqual(before, after)
            script = write(root, "tools/helper.sh", "#!/bin/sh\n")
            script.chmod(0o644)
            before = coverage.fingerprint({}, root=root)
            script.chmod(0o755)  # same bytes, now runnable: a different input
            self.assertNotEqual(before, coverage.fingerprint({}, root=root))


class HarnessEnvironment(unittest.TestCase):
    def test_reuse_switches_are_cleared_and_the_selected_java_is_passed_through(self):
        with tempfile.TemporaryDirectory() as folder, \
                patched_environment({"TRADING_REUSE": "1", "REUSE_VANILLA": "1",
                                                      "JAVA_TOOL_OPTIONS": "-Xmx64m",
                                                      "VANILLA_COVERAGE_EXEC_DIR": "/stale",
                                                      "VANILLA_COVERAGE_JAVA": "/stale/java"}):
            environment = coverage.harness_environment(
                Path(folder) / "shim", Path(folder) / "agent.jar", "/usr/bin", Path(folder),
                java=Path(folder) / "jdk" / "bin" / "java")
        for variable in ("TRADING_REUSE", "REUSE_VANILLA", "JAVA_TOOL_OPTIONS", "VANILLA_COVERAGE_EXEC_DIR"):
            self.assertNotIn(variable, environment)
        self.assertEqual(environment["VANILLA_COVERAGE_JAVA"],
                         str((Path(folder) / "jdk" / "bin" / "java").resolve()))
        self.assertEqual(environment["PARITY_JAVA_CACHE"], "0")
        self.assertTrue(environment["PATH"].startswith(str(Path(folder) / "shim")))

    def test_no_selected_java_means_no_stale_wrapper_java(self):
        with tempfile.TemporaryDirectory() as folder, \
                patched_environment({"VANILLA_COVERAGE_JAVA": "/stale/java"}):
            environment = coverage.harness_environment(Path(folder), Path(folder) / "a.jar", "/bin", Path(folder))
        self.assertNotIn("VANILLA_COVERAGE_JAVA", environment)


@unittest.skipIf(os.name == "nt", "POSIX execv shebang wrapper test")
class WrapperJava(unittest.TestCase):
    def test_the_wrapper_runs_the_selected_java_not_the_path_one(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            real = write(root, "jdk/bin/java", "#!/bin/sh\necho selected-java \"$@\"\n")
            real.chmod(0o755)
            wrapper = coverage.write_wrapper(root / "shim", root / "agent.jar")
            env = {**os.environ, "VANILLA_COVERAGE_JAVA": str(real), "VANILLA_COVERAGE_REAL_PATH": "/nonexistent",
                   "VANILLA_COVERAGE_EXEC_DIR": "", "PATH": "/usr/bin:/bin"}
            result = subprocess.run([sys.executable, str(wrapper), "--version"],
                                    capture_output=True, text=True, env=env)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("selected-java --version", result.stdout)


class SideTallies(unittest.TestCase):
    def jar(self, path, classes):
        with zipfile.ZipFile(path, "w") as archive:
            for name in classes:
                archive.writestr(name + ".class", b"")

    def test_a_server_only_class_counts_in_the_server_package_and_area(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            server_jar, client_jar = root / "server.jar", root / "client.jar"
            self.jar(server_jar, ["net/minecraft/ServerOnly", "net/minecraft/Shared"])
            self.jar(client_jar, ["net/minecraft/Shared", "net/minecraft/ClientOnly"])

            def counters(covered, missed):
                return "".join(f'<counter type="{kind}" covered="{covered}" missed="{missed}"/>'
                               for kind in coverage.COUNTERS)

            xml = root / "report.xml"
            xml.write_text(
                '<report name="vanilla coverage"><package name="net/minecraft">'
                f'<class name="net/minecraft/ServerOnly" sourceFileName="ServerOnly.java">{counters(3, 1)}</class>'
                f'<class name="net/minecraft/Shared" sourceFileName="Shared.java">{counters(2, 6)}</class>'
                f'<class name="net/minecraft/ClientOnly" sourceFileName="ClientOnly.java">{counters(5, 5)}</class>'
                "</package></report>", encoding="utf-8")
            ET.parse(xml)  # the fixture is well-formed before summarise reads it
            summary = coverage.summarise(xml, {"server": server_jar, "client": client_jar}, [],
                                         {"generated_at": "2026-01-01T00:00:00Z", "selected": 0,
                                          "passed": 0, "failed": 0, "exec_files": 0})
            package = summary["packages"]["net.minecraft"]
            self.assertEqual(package["server"]["BRANCH"], {"covered": 5, "missed": 7, "total": 12, "pct": 41.6667})
            self.assertEqual(package["client_only"]["BRANCH"]["covered"], 5)
            self.assertEqual(package["server_only"]["BRANCH"]["covered"], 3)
            self.assertEqual(summary["areas"]["net.minecraft"]["server"]["BRANCH"]["covered"], 5)
            self.assertEqual(summary["groups"]["server"]["BRANCH"]["covered"], 5)
            self.assertEqual(summary["groups"]["overall"]["BRANCH"]["covered"], 10)


class RunnerErrorRecord(unittest.TestCase):
    def test_a_runner_error_is_a_failed_record_with_no_exec_data(self):
        record = coverage.runner_error_record("food", FileExistsError("stuck home"))
        self.assertEqual(record["status"], "fail")
        self.assertEqual(record["exec_files"], [])
        self.assertIn("FileExistsError", record["runner_error"])


class HarnessResume(unittest.TestCase):
    def test_bad_cache_records_rerun_the_harness(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            script = write(root, "synthetic.py",
                           'import os\nfrom pathlib import Path\n'
                           'Path("ran").touch()\n'
                           'Path(os.environ["VANILLA_COVERAGE_EXEC_DIR"], "sample.exec").touch()\n')
            output, ran = root / "report", root / "ran"
            args = ("synthetic", script, dict(os.environ), output, 10, "same inputs", True, {})
            unreadable = output / "exec" / "synthetic" / "unreadable.exec"
            is_file = Path.is_file

            def check_file(path):
                if path == unreadable:
                    raise PermissionError("cached exec file is inaccessible")
                return is_file(path)

            with unittest.mock.patch.object(coverage, "ROOT", root), \
                    unittest.mock.patch.object(Path, "is_file", check_file):
                original = coverage.run_harness(*args)
                self.assertEqual(original["status"], "pass")
                self.assertEqual(original["exec_files"], ["sample.exec"])
                ran.unlink()
                self.assertTrue(coverage.run_harness(*args)["resumed"])
                self.assertFalse(ran.exists())

                cache = output / "harness" / "synthetic.json"
                cache.write_text(json.dumps(dict(original, exec_files=[])), encoding="utf-8")
                self.assertTrue(coverage.run_harness(*args)["resumed"])
                self.assertFalse(ran.exists())

                for case, contents in (
                    ("unreadable JSON", "{"),
                    ("array", "[{}]"),
                    ("missing file list", json.dumps({k: v for k, v in original.items() if k != "exec_files"})),
                    ("null file list", json.dumps(dict(original, exec_files=None))),
                    ("numeric filename", json.dumps(dict(original, exec_files=[1]))),
                    ("unusable timing", json.dumps(dict(original, seconds="missing"))),
                    ("unformattable timing", json.dumps(dict(original, seconds=10 ** 400))),
                    ("unreadable exec file", json.dumps(dict(original, exec_files=[unreadable.name]))),
                    ("wrong harness", json.dumps(dict(original, label="other"))),
                ):
                    with self.subTest(case=case):
                        ran.unlink(missing_ok=True)
                        cache.write_text(contents, encoding="utf-8")
                        record = coverage.run_harness(*args)
                        self.assertTrue(ran.exists())
                        self.assertEqual(record["status"], "pass")
                        self.assertEqual(record["exec_files"], ["sample.exec"])


if __name__ == "__main__":
    unittest.main()
