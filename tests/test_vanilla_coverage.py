"""tools/vanilla_coverage.py: resume fingerprint inputs, harness environment, java
selection, and the per-side tallies. The JaCoCo merge/report itself needs the
prepared game jars and a JDK, so it stays with the manual harness runs."""
import importlib.util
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


if __name__ == "__main__":
    unittest.main()
