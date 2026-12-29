"""The public-tree check scans HEAD's history, not every branch's."""
from contextlib import chdir, redirect_stderr, redirect_stdout
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "tools/check_public_tree.py"


def load_check_public_tree():
    spec = importlib.util.spec_from_file_location("check_public_tree_streaming", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def git(repo, *args):
    subprocess.run(["git", "-C", repo, "-c", "user.name=t", "-c", "user.email=t@example.com", *args],
                   check=True, capture_output=True)


def check(repo, *args):
    return subprocess.run([sys.executable, str(SCRIPT), *args], cwd=repo, capture_output=True, text=True)


class HistoryScopeTests(unittest.TestCase):
    def test_artifact_paths_are_checked_at_every_depth_in_the_index_and_history(self):
        private = [
            "Assets/content.dat", "src/.LOCAL/x.dat", "nested/assets/file.dat",
            "fixtures/HORIZON-DATA.BIN", "crates/horizon-client/assets/Minecraft/pack.dat",
            "launcher/assets/logs/capture.txt", "mods/horizon/src/main/java/dev/horizonlab/run/Local.java",
        ]
        public = [
            "crates/horizon-client/assets/horizon/lang/en_us.json", "launcher/assets/logos/example.png",
            "tools/fixtures/datapacks/horizon_worldgen_test/data/minecraft/worldgen/noise/example.json",
        ]
        with TemporaryDirectory() as directory:
            git(directory, "init", "-q", "-b", "main")
            for name in private + public:
                path = Path(directory) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("fixture\n")
            git(directory, "add", "-f", ".")
            git(directory, "commit", "-qm", "fixtures")
            for args in [(), ("--history",)]:
                result = check(directory, *args)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertEqual(set(result.stderr.splitlines()[1:]), {"  " + p for p in private})

    def test_a_merge_can_drop_a_retired_file_but_a_branch_cannot_reintroduce_it(self):
        module = load_check_public_tree()
        name = "tools/logs/latest.log"
        with TemporaryDirectory() as directory, chdir(directory):
            git(directory, "init", "-q", "-b", "main")

            def add_log():
                Path(name).parent.mkdir(parents=True, exist_ok=True)
                Path(name).touch()
                git(directory, "add", "-f", name)
                git(directory, "commit", "-qm", "log")

            def check_history(expected):
                head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
                update = f"refs/heads/topic {head} refs/heads/topic {'0' * 40}\n"
                for args in [("--history",), ("--pre-push",), ("--range", "main..HEAD")]:
                    with (self.subTest(args=args, expected=expected),
                          redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()) as errors,
                          mock.patch.object(sys, "argv", [str(SCRIPT), *args]),
                          mock.patch.object(sys, "stdin", io.StringIO(update))):
                        self.assertEqual(module.main(), expected, errors.getvalue())
                        if expected:
                            self.assertIn(name, errors.getvalue())

            add_log()
            git(directory, "branch", "topic")
            git(directory, "rm", "-q", name)
            git(directory, "commit", "-qm", "retire log")
            module.HISTORICAL_MAIN = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
            git(directory, "checkout", "-q", "topic")
            git(directory, "commit", "-qm", "unrelated", "--allow-empty")
            git(directory, "merge", "-q", "--no-edit", "main")
            check_history(0)
            add_log()
            git(directory, "rm", "-q", name)
            git(directory, "commit", "-qm", "remove again")
            check_history(1)

    def repo_with_artifact_on_a_branch(self, directory):
        git(directory, "init", "-q", "-b", "main")
        (Path(directory) / "readme.md").write_text("public\n")
        git(directory, "add", "readme.md")
        git(directory, "commit", "-qm", "main")
        git(directory, "checkout", "-qb", "other")
        (Path(directory) / "Leak.java").write_text("class Leak {}\n")
        git(directory, "add", "Leak.java")
        git(directory, "commit", "-qm", "artifact")
        git(directory, "checkout", "-q", "main")

    def test_an_artifact_only_on_another_branch_does_not_fail_head_history(self):
        with TemporaryDirectory() as directory:
            self.repo_with_artifact_on_a_branch(directory)
            result = check(directory, "--history")
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_an_artifact_in_head_history_fails(self):
        with TemporaryDirectory() as directory:
            self.repo_with_artifact_on_a_branch(directory)
            git(directory, "merge", "-q", "--no-edit", "other")
            result = check(directory, "--history")
            self.assertEqual(result.returncode, 1)
            self.assertIn("Leak.java", result.stderr)

    def test_the_jfr_summary_is_allowed_and_another_java_tool_is_not(self):
        with TemporaryDirectory() as directory:
            git(directory, "init", "-q", "-b", "main")
            tools = Path(directory) / "tools"
            tools.mkdir(parents=True)
            (tools / "JfrSummary.java").write_text("class JfrSummary {}\n")
            git(directory, "add", "-A")
            git(directory, "commit", "-qm", "oracle")
            self.assertEqual(check(directory, "--history").returncode, 0)
            (tools / "Other.java").write_text("class Other {}\n")
            git(directory, "add", "-A")
            git(directory, "commit", "-qm", "other")
            self.assertEqual(check(directory, "--history").returncode, 1)


class _FakeProcess:
    """A stubbed `git log` process: a BytesIO stdout pipe and a fixed exit code."""

    def __init__(self, data, returncode=0):
        self.stdout = io.BytesIO(data)
        self.returncode = returncode

    def wait(self):
        return self.returncode


class StreamedHistoryPathsTests(unittest.TestCase):
    """History paths stream in chunks; only a partial path carries across a boundary."""

    def history_paths(self, data, returncode=0, error=b""):
        module = load_check_public_tree()
        self.process = _FakeProcess(data, returncode)

        def popen(command, stdout=None, stderr=None):
            self.assertEqual(command[:3], ["git", "--no-replace-objects", "log"])
            if error:
                stderr.write(error)
            return self.process

        # 8-byte chunks: the stream below is several chunks long and its paths straddle them.
        with mock.patch.object(module.subprocess, "Popen", side_effect=popen), \
                mock.patch.object(module, "_HISTORY_CHUNK_SIZE", 8):
            return module.paths_in_repository(True, ["HEAD"])

    def test_paths_straddling_chunk_boundaries_are_collected_once(self):
        data = b"first.txt\0\nsecond-long-path.txt\0first.txt\0\0tail.txt"
        self.assertEqual(self.history_paths(data), {"first.txt", "second-long-path.txt", "tail.txt"})
        self.assertTrue(self.process.stdout.closed)

    def test_a_nonzero_exit_raises_with_stderr_and_closes_the_pipe(self):
        with self.assertRaisesRegex(RuntimeError, "git log failed: fatal: bad revision"):
            self.history_paths(b"partial.txt\0", returncode=128, error=b"fatal: bad revision\n")
        self.assertTrue(self.process.stdout.closed)

    def test_invalid_utf8_raises_and_closes_the_pipe(self):
        with self.assertRaises(UnicodeDecodeError):
            self.history_paths(b"\xffbad.txt\0")
        self.assertTrue(self.process.stdout.closed)


TABLE = "".join(f'"minecraft:stone.{index}": 1,\n' for index in range(60))


class MergeScopeTests(unittest.TestCase):
    """A range answers for what its commits add, not for what a merge brings in from main."""

    def commit(self, directory, name, text):
        (Path(directory) / name).write_text(text)
        git(directory, "add", "-A")
        git(directory, "commit", "-qm", name)

    def branch_behind_main(self, directory):
        """`feature` forks from main's first commit; main then moves on to `moved`."""
        git(directory, "init", "-q", "-b", "main")
        self.commit(directory, "readme.md", "public\n")
        git(directory, "checkout", "-qb", "feature")
        self.commit(directory, "feature.md", "feature\n")
        git(directory, "checkout", "-q", "main")
        self.commit(directory, "moved.md", "main moved\n")

    def test_a_table_main_once_held_does_not_fail_a_branch_that_merged_that_commit(self):
        with TemporaryDirectory() as directory:
            self.branch_behind_main(directory)
            self.commit(directory, "old_table.json", TABLE)
            git(directory, "tag", "held")
            (Path(directory) / "old_table.json").unlink()
            git(directory, "add", "-A")
            git(directory, "commit", "-qm", "gone")
            git(directory, "checkout", "-q", "feature")
            git(directory, "merge", "-q", "--no-edit", "held")
            result = check(directory, "--range", "main..feature")
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_table_a_merge_itself_adds_fails(self):
        with TemporaryDirectory() as directory:
            self.branch_behind_main(directory)
            git(directory, "checkout", "-q", "feature")
            git(directory, "merge", "-q", "--no-commit", "--no-ff", "main")
            (Path(directory) / "hidden.json").write_text(TABLE)
            git(directory, "add", "-A")
            git(directory, "commit", "-qm", "merge")
            result = check(directory, "--range", "main..feature")
            self.assertEqual(result.returncode, 1)
            self.assertIn("hidden.json", result.stderr)

    def test_a_table_in_a_conflict_resolution_fails(self):
        with TemporaryDirectory() as directory:
            git(directory, "init", "-q", "-b", "main")
            self.commit(directory, "data.json", "base\n")
            git(directory, "checkout", "-qb", "feature")
            self.commit(directory, "data.json", "feature\n")
            git(directory, "checkout", "-q", "main")
            self.commit(directory, "data.json", "main\n")
            git(directory, "checkout", "-q", "feature")
            subprocess.run(["git", "-C", directory, "merge", "-q", "main"], capture_output=True)
            (Path(directory) / "data.json").write_text(TABLE)
            git(directory, "add", "-A")
            git(directory, "commit", "-qm", "resolved")
            result = check(directory, "--range", "main..feature")
            self.assertEqual(result.returncode, 1)
            self.assertIn("data.json", result.stderr)

    def test_a_table_from_a_side_branch_fails_through_its_own_commit(self):
        with TemporaryDirectory() as directory:
            self.branch_behind_main(directory)
            git(directory, "checkout", "-qb", "side", "feature")
            self.commit(directory, "side.json", TABLE)
            (Path(directory) / "side.json").unlink()
            git(directory, "add", "-A")
            git(directory, "commit", "-qm", "removed again")
            git(directory, "checkout", "-q", "feature")
            git(directory, "merge", "-q", "--no-edit", "--no-ff", "side")
            result = check(directory, "--range", "main..feature")
            self.assertEqual(result.returncode, 1)
            self.assertIn("side.json", result.stderr)


class BlobLessCloneTests(unittest.TestCase):
    """CI's pull request clone has no blobs: the check fetches the ones it reads in batches, and never skips one."""

    def clones(self, directory):
        source, clone = Path(directory) / "source", Path(directory) / "clone"
        source.mkdir()
        git(source, "init", "-q", "-b", "main")
        git(source, "config", "uploadpack.allowFilter", "true")
        git(source, "config", "uploadpack.allowAnySHA1InWant", "true")
        (source / "readme.md").write_text("public\n")
        git(source, "add", "-A")
        git(source, "commit", "-qm", "main")
        git(source, "checkout", "-qb", "feature")
        (source / "hidden.json").write_text(TABLE)
        (source / "other.md").write_text("other\n")
        git(source, "add", "-A")
        git(source, "commit", "-qm", "feature")
        subprocess.run(["git", "clone", "-q", "--filter=blob:none", "--no-checkout", source.as_uri(), str(clone)],
                       check=True, capture_output=True)
        return clone

    def test_a_table_in_a_blob_less_clone_fails_the_range(self):
        with TemporaryDirectory() as directory:
            clone = self.clones(directory)
            result = check(clone, "--range", "origin/main..origin/feature")
            self.assertEqual(result.returncode, 1)
            self.assertIn("hidden.json", result.stderr)

    def test_prefetch_brings_every_candidate_blob_in(self):
        module = load_check_public_tree()
        with TemporaryDirectory() as directory:
            clone = self.clones(directory)
            blobs = subprocess.run(["git", "-C", str(clone), "rev-parse", "origin/feature:hidden.json",
                                    "origin/feature:other.md"], check=True, capture_output=True, text=True).stdout.split()
            cwd = os.getcwd()
            os.chdir(clone)
            try:
                self.assertEqual(sorted(module.missing_objects(blobs)), sorted(blobs))
                module.prefetch_blobs(blobs)
                self.assertEqual(module.missing_objects(blobs), [])
            finally:
                os.chdir(cwd)

    def test_nothing_to_read_is_not_an_error(self):
        module = load_check_public_tree()
        with TemporaryDirectory() as directory:
            clone = self.clones(directory)
            cwd = os.getcwd()
            os.chdir(clone)
            try:
                with mock.patch.object(module.time, "sleep"):
                    module.prefetch_blobs([])  # An empty list once read as one blank object, and fetched a ref "missing".
            finally:
                os.chdir(cwd)

    def test_blobs_that_cannot_be_fetched_are_an_error_not_a_pass(self):
        module = load_check_public_tree()
        with TemporaryDirectory() as directory:
            clone = self.clones(directory)
            blob = subprocess.run(["git", "-C", str(clone), "rev-parse", "origin/feature:hidden.json"],
                                  check=True, capture_output=True, text=True).stdout.strip()
            # Leave read-only Git objects to TemporaryDirectory's Windows cleanup.
            git(clone, "remote", "set-url", "origin", (Path(directory) / "missing").as_uri())
            cwd = os.getcwd()
            os.chdir(clone)
            try:
                with mock.patch.object(module.time, "sleep") as sleep:
                    with self.assertRaisesRegex(RuntimeError, "git fetch of 1 blobs failed"):
                        module.prefetch_blobs([blob])
                self.assertEqual(sleep.call_count, module.PREFETCH_ATTEMPTS - 1)
            finally:
                os.chdir(cwd)


class CleanBlobRecordTests(unittest.TestCase):
    """A push skips blobs an earlier push found clean under the same table rule; every commit is still scanned."""

    def commit(self, directory, name, text):
        (Path(directory) / name).write_text(text)
        git(directory, "add", "-A")
        git(directory, "commit", "-qm", name)

    def blob(self, directory, path):
        return subprocess.run(["git", "-C", directory, "rev-parse", f"HEAD:{path}"], capture_output=True, text=True,
                              check=True).stdout.strip()

    def push(self, directory):
        head = subprocess.run(["git", "-C", directory, "rev-parse", "HEAD"], capture_output=True, text=True,
                              check=True).stdout.strip()
        return subprocess.run([sys.executable, str(SCRIPT), "--pre-push"], cwd=directory,
                              input=f"refs/heads/feature {head} refs/heads/feature {'0' * 40}\n",
                              capture_output=True, text=True)

    def record(self, directory):
        return Path(directory) / ".git" / "public-tree-clean-blobs"

    def rule_key(self):
        # The key holds the Python version: compute it with the interpreter the pushes run under.
        return subprocess.run([sys.executable, "-c", "import importlib.util, sys; "
                               "s = importlib.util.spec_from_file_location('c', sys.argv[1]); "
                               "m = importlib.util.module_from_spec(s); s.loader.exec_module(m); "
                               "print(m.table_rule_key())", str(SCRIPT)],
                              capture_output=True, text=True, check=True).stdout.strip()

    def repository_with_a_table(self, directory):
        git(directory, "init", "-q", "-b", "main")
        self.commit(directory, "readme.md", "public\n")
        self.commit(directory, "data.json", TABLE)
        return self.blob(directory, "data.json")

    def test_a_passing_push_records_the_blobs_it_read_under_the_rule(self):
        with TemporaryDirectory() as directory:
            git(directory, "init", "-q", "-b", "main")
            self.commit(directory, "readme.md", "public\n")
            self.commit(directory, "notes.md", "notes\n")
            self.assertEqual(self.push(directory).returncode, 0)
            key, *blobs = self.record(directory).read_text().splitlines()
            self.assertEqual(key, self.rule_key())
            self.assertEqual(blobs, [self.blob(directory, "notes.md")])

    def test_a_table_is_never_recorded_clean(self):
        with TemporaryDirectory() as directory:
            table = self.repository_with_a_table(directory)
            result = self.push(directory)
            self.assertEqual(result.returncode, 1)
            self.assertIn("data.json", result.stderr)
            recorded = self.record(directory).read_text() if self.record(directory).exists() else ""
            self.assertNotIn(table, recorded)

    def test_a_record_under_another_rule_is_not_used(self):
        with TemporaryDirectory() as directory:
            table = self.repository_with_a_table(directory)
            self.record(directory).write_text(f"{'0' * 64}\n{table}\n")
            self.assertEqual(self.push(directory).returncode, 1)

    def test_a_record_under_the_rule_is_used_by_pushes_only(self):
        with TemporaryDirectory() as directory:
            table = self.repository_with_a_table(directory)
            # A record (here a wrong one, to show it is read) skips the blob in a push only.
            self.record(directory).write_text(f"{self.rule_key()}\n{table}\n")
            self.assertEqual(self.push(directory).returncode, 0)
            for args in (["--history"], ["--range", "HEAD~1..HEAD"]):
                with self.subTest(args=args):
                    result = subprocess.run([sys.executable, str(SCRIPT), *args], cwd=directory, capture_output=True,
                                            text=True)
                    self.assertEqual(result.returncode, 1)
                    self.assertIn("data.json", result.stderr)

    def test_history_and_range_checks_write_no_record(self):
        with TemporaryDirectory() as directory:
            git(directory, "init", "-q", "-b", "main")
            self.commit(directory, "readme.md", "public\n")
            self.commit(directory, "notes.md", "notes\n")
            for args in (["--history"], ["--range", "HEAD~1..HEAD"]):
                self.assertEqual(subprocess.run([sys.executable, str(SCRIPT), *args], cwd=directory,
                                                capture_output=True).returncode, 0)
            self.assertFalse(self.record(directory).exists())


if __name__ == "__main__":
    unittest.main()
