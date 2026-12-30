import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from contextlib import chdir
from pathlib import Path

from tests.environment import patched_environment, workflow_bash

ROOT = Path(__file__).resolve().parents[1]


class PatchedEnvironmentTests(unittest.TestCase):
    def test_overlays_the_environment_and_restores_it(self):
        original = os.environ.get("HORIZON_TEST_ENVIRONMENT")
        with patched_environment({"HORIZON_TEST_ENVIRONMENT": "inside"}) as environment:
            self.assertEqual(environment["HORIZON_TEST_ENVIRONMENT"], "inside")
            self.assertIs(os.environ, environment)
        self.assertEqual(os.environ.get("HORIZON_TEST_ENVIRONMENT"), original)

        with patched_environment({"ONLY": "kept"}, clear=True):
            self.assertEqual(os.environ, {"ONLY": "kept"})
        self.assertEqual(os.environ.get("HORIZON_TEST_ENVIRONMENT"), original)

    def test_environment_overrides_reach_child_processes_and_restore(self):
        original = os.environ.get("HORIZON_TEST_ENVIRONMENT")
        with patched_environment({"HORIZON_TEST_ENVIRONMENT": "inside"}):
            self.assertEqual(self.child_environment(), "inside")
        self.assertEqual(os.environ.get("HORIZON_TEST_ENVIRONMENT"), original)
        self.assertEqual(self.child_environment(), str(original))

        key = "HORIZON_REMOVED_BY_CLEAR"
        previous = os.environ.get(key)
        os.environ[key] = "present"
        try:
            with patched_environment({"ONLY": "kept"}, clear=True):
                self.assertEqual(self.child_environment("ONLY"), "kept")
                self.assertEqual(self.child_environment(key), "None")
            self.assertEqual(self.child_environment(key), "present")
        finally:
            if previous is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = previous

    def test_clear_hides_and_restores_an_empty_variable_in_children(self):
        key = "HORIZON_EMPTY_FOR_CLEAR"
        with patched_environment({key: ""}):
            self.assertEqual(self.child_environment(key), "")
            with patched_environment(clear=True):
                self.assertEqual(self.child_environment(key), "None")
            self.assertEqual(self.child_environment(key), "")

    def test_nested_edits_reach_children_and_unwind_on_error(self):
        with patched_environment(HORIZON_TEST_ENVIRONMENT="outer"):
            with self.assertRaisesRegex(ValueError, "inside"):
                with patched_environment(HORIZON_TEST_ENVIRONMENT="nested"):
                    self.assertEqual(self.child_environment(), "nested")
                    os.environ.pop("HORIZON_TEST_ENVIRONMENT")
                    self.assertEqual(self.child_environment(), "None")
                    raise ValueError("inside")
            self.assertEqual(self.child_environment(), "outer")

    @unittest.skipUnless(os.name == "nt", "Windows environment names are case insensitive")
    def test_preserves_mixed_case_lookup(self):
        with patched_environment({"PROGRAMDATA": "fixture"}):
            self.assertEqual(os.environ["ProgramData"], "fixture")

    def test_empty_inherited_git_setting_still_reaches_later_git_commands(self):
        env = os.environ.copy()
        index = int(env.get("GIT_CONFIG_COUNT", "0"))
        env["GIT_CONFIG_COUNT"] = str(index + 1)
        env[f"GIT_CONFIG_KEY_{index}"] = "horizon.fixture"
        env[f"GIT_CONFIG_VALUE_{index}"] = ""

        script = textwrap.dedent("""\
            import os
            import subprocess
            import sys
            import tempfile
            from tests.environment import patched_environment

            for clear, values in ((False, {}), (True, os.environ.copy()), (True, {})):
                with patched_environment(values, clear=clear, HORIZON_TEST_ENVIRONMENT="inside"):
                    assert os.environ["HORIZON_TEST_ENVIRONMENT"] == "inside"
                    assert subprocess.run(
                        [sys.executable, "-c", "import os; print(os.environ.get('HORIZON_TEST_ENVIRONMENT'))"],
                        capture_output=True, text=True, check=True).stdout.strip() == "inside"
                with tempfile.TemporaryDirectory() as folder:
                    subprocess.run(["git", "init", "-q"], cwd=folder, check=True)
                    value = subprocess.check_output(["git", "config", "--get", "horizon.fixture"],
                                                    cwd=folder, text=True)
                    assert value == "\\n"
        """)
        result = subprocess.run([sys.executable, "-c", script], cwd=ROOT, env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    @staticmethod
    def child_environment(name="HORIZON_TEST_ENVIRONMENT"):
        return subprocess.run(
            [sys.executable, "-c", f"import os; print(os.environ.get({name!r}))"],
            capture_output=True, text=True, check=True).stdout.strip()


class WorkflowBashTests(unittest.TestCase):
    @unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "needs a POSIX bash")
    def test_bash_from_a_relative_path_runs_in_the_workflow_directory(self):
        bash = Path(shutil.which("bash")).absolute()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "bin").mkdir()
            (root / "bin" / "bash").symlink_to(bash)
            (root / "work").mkdir()
            with chdir(root), patched_environment(PATH="bin"):
                output = subprocess.check_output([workflow_bash(), "-c", "printf ready"], cwd=root / "work")
                self.assertEqual(output, b"ready")

    @unittest.skipUnless(os.name == "nt", "Windows executable lookup")
    def test_wsl_launchers_do_not_mask_native_bash(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cmd = root / "Git" / "cmd"
            git_bash = root / "Git" / "bin" / "bash.exe"
            native = root / "other" / "bash.exe"
            paths = [root / "WindowsApps", root / "System32", cmd]
            for path in [paths[0] / "bash.exe", paths[1] / "bash.exe", cmd / "git.exe", native]:
                path.parent.mkdir(parents=True)
                path.touch()
            # The working directory must not take precedence over the explicit search path.
            with chdir(paths[1]), patched_environment(PATH=os.pathsep.join(map(str, paths))):
                self.assertIsNone(workflow_bash())
                git_bash.parent.mkdir()
                git_bash.touch()
                self.assertEqual(Path(workflow_bash()), git_bash)
                os.environ["PATH"] += os.pathsep + str(native.parent)
                self.assertEqual(Path(workflow_bash()), native)


if __name__ == "__main__":
    unittest.main()
