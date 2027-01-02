import argparse
import contextlib
import io
import datetime
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import shlex
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

from tools import lab, pr_ready
from tests.environment import patched_environment

PACKAGES = {"horizon-core": "crates/horizon-core", "horizon-client": "crates/horizon-client",
            "horizon-theme": "crates/horizon-theme", "xtask": "xtask"}
LIBRARIES = set(PACKAGES) - {"xtask"}
DEPENDENCIES = {"horizon-client": {"horizon-core"}}
MODS = ""
CLIPPY = f'status=0\n{pr_ready.CI_CLIPPY} || status=$?\n{pr_ready.CI_CLIPPY_SERVER} || status=$?\nexit "$status"'
# The bash on PATH: Windows' CreateProcess looks in System32 before PATH, so a bare "bash" there is WSL's
# (#5383), which has none of the host's paths; WSL from the Microsoft Store puts its bash on PATH as an app alias in
# WindowsApps instead (#16860). Git Bash on PATH runs the launcher's snippets as on Linux.
BASH = shutil.which("bash")
POSIX_BASH = BASH is not None and not (
    os.name == "nt" and os.path.basename(os.path.dirname(os.path.normcase(BASH))) in ("system32", "windowsapps"))


def args(host="local", quick=False, harnesses=False, serial_python_tests=False, timings=False):
    return argparse.Namespace(host=host, quick=quick, harnesses=harnesses,
                              serial_python_tests=serial_python_tests, timings=timings)


# The fake cargo: `cargo metadata` answers an empty workspace, anything else prints its arguments.
FAKE_CARGO = '#!/bin/sh\nif [ "$1" = metadata ]; then echo \'{"workspace_members": []}\'; else printf \'%s\\n\' "$@"; fi\n'


class GitChangedPathsTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.git("init")
        for key, value in (("core.quotePath", "true"), ("core.autocrlf", "false"),
                           ("core.hooksPath", str(self.root / "no-hooks")), ("commit.gpgsign", "false")):
            self.git("config", key, value)
        for module in (pr_ready, pr_ready.parity):
            patcher = mock.patch.object(module, "ROOT", self.root)
            patcher.start()
            self.addCleanup(patcher.stop)

    def git(self, *arguments):
        return subprocess.run(["git", *arguments], cwd=self.root, capture_output=True,
                              text=True, encoding="utf-8", check=True).stdout

    def write(self, path, text):
        destination = self.root / path
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_text(text, encoding="utf-8", newline="\n")

    def commit(self):
        self.git("add", ".")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-m", "base")

    def test_review_step_runs_checker_and_rejects_uncommitted_then_invalid_records(self):
        self.write("source.rs", "fn fixture() {}\n")
        checker = pr_ready.__file__.replace("pr_ready.py", "check_security_review.py")
        self.write("tools/check_security_review.py", Path(checker).read_text(encoding="utf-8"))
        self.commit()
        base = self.git("rev-parse", "HEAD").strip()
        self.write("docs/security-reviews/invalid.json", "{}\n")
        steps = pr_ready.plan(args(quick=True), "unrelated-moving-ref", {"docs/security-reviews/invalid.json"},
                              {}, set(), {}, review_base=base)
        step = next(step for step in steps if step.name == "Scoped review records")
        self.assertEqual(step.where, "here")
        self.assertIsNone(step.skip)
        for committed, message in ((False, "uncommitted review records"), (True, "expected fields")):
            with self.subTest(committed=committed):
                if committed:
                    self.commit()
                command = [sys.executable, *shlex.split(step.command)[1:]]
                result = subprocess.run(command, cwd=self.root, capture_output=True, text=True)
                self.assertEqual(result.returncode, 1)
                self.assertIn(message, result.stderr)

    @unittest.skipUnless(os.name == "posix", "requires POSIX symlinks and FIFO")
    def test_revision_snapshot_never_reads_symlink_targets_or_nonregular_files(self):
        self.write("tracked.txt", "base\n")
        self.commit()
        (self.root / "dangling").symlink_to("absent")
        (self.root / "directory-link").symlink_to(self.root, target_is_directory=True)
        os.mkfifo(self.root / "pipe")
        actual_git = pr_ready.git
        def git(*arguments):
            if arguments[0] == "ls-files":
                # Git may omit nonregular files; exercise the refusal even if listed.
                return "dangling\0directory-link\0pipe\0"
            return actual_git(*arguments)
        with mock.patch.object(pr_ready, "git", side_effect=git), \
                mock.patch.object(Path, "open", side_effect=AssertionError("must not read untracked objects")):
            before = pr_ready.revision_state()
            self.assertTrue(before[1])
            self.assertIn("absent", before[2])
            self.assertIn("pipe", before[2])
            (self.root / "dangling").unlink()
            (self.root / "dangling").symlink_to("another-absent")
            after = pr_ready.revision_state()
        self.assertNotEqual(before, after)

    def test_branch_size_counts_link_text_before_and_after_staging(self):
        self.git("config", "core.symlinks", "true")
        self.write("source.rs", "#[cfg(test)]\nmod tests {\n}\n")
        self.commit()
        try:
            (self.root / "alias.rs").symlink_to("source.rs")
            # A Unicode line separator is part of the name, not an LF in Git's diff.
            (self.root / "dangling").symlink_to("missing\u2028target")
        except OSError as error:
            self.skipTest(f"cannot create symlinks: {error}")
        changed = {"alias.rs", "dangling"}
        for staged in (False, True):
            if staged:
                self.git("add", "alias.rs", "dangling")
            with self.subTest(staged=staged):
                self.assertEqual(pr_ready.line_counts("HEAD", changed), {"alias.rs": (1, 0), "dangling": (1, 0)})
                self.assertEqual(pr_ready.skipped_in_branch("HEAD", changed), (0, 0))

    def test_self_check_header_identifies_commit_and_dirty_state(self):
        self.write("tracked.txt", "base\n")
        self.write(".gitignore", "ignored-output/\n")
        self.commit()
        head = self.git("rev-parse", "HEAD").strip()
        def header():
            return pr_ready.block(args(), "HEAD", head, [], {}, [], "skip-release", 0,
                                  pr_ready.revision_state()).splitlines()[0]
        self.assertIn(f"commit `{head}`", header())
        self.assertIn("host `", header())
        self.assertNotIn(" dirty", header())
        self.write("ignored-output/log.txt", "ignored\n")
        self.assertNotIn(" dirty", header())
        self.write("untracked.txt", "new\n")
        self.assertIn(f"commit `{head}` dirty", header())
        (self.root / "untracked.txt").unlink()
        self.write("tracked.txt", "edited\n")
        self.assertIn(" dirty", header())
        self.git("add", "tracked.txt")
        self.assertIn(" dirty", header())

    def test_unicode_paths_select_checks_and_keep_line_counts(self):
        tracked = "crates/horizon-core/src/caf\u00e9 edit.rs"
        untracked = "crates/horizon-core/src/\u65b0 file.rs"
        self.write(tracked, "first\n")
        self.commit()
        self.write(tracked, "first\nsecond\n")
        self.write(untracked, "new\nfile\n")
        changed = pr_ready.parity.changed_files("HEAD")
        self.assertEqual(changed, {tracked, untracked})
        self.assertEqual(pr_ready.line_counts("HEAD", changed), {tracked: (1, 0), untracked: (2, 0)})
        self.assertTrue(all(pr_ready.workspace_rust(path) for path in changed))
        self.assertEqual(pr_ready.touched_crates(changed, PACKAGES), ["horizon-core"])

    def test_renamed_rust_source_keeps_both_paths_and_counts(self):
        before, after = "crates/horizon-core/src/moved.rs", "docs/moved.md"
        self.write(before, "fn moved() {\n}\n")
        self.commit()
        (self.root / "docs").mkdir()
        self.git("mv", before, after)
        changed = pr_ready.parity.changed_files("HEAD")
        self.assertEqual(changed, {before, after})
        self.assertEqual(pr_ready.line_counts("HEAD", changed), {before: (0, 2), after: (2, 0)})
        self.assertEqual(pr_ready.touched_crates(changed, PACKAGES), ["horizon-core"])

    @unittest.skipIf(os.name == "nt", "Windows filenames cannot contain tabs or newlines")
    def test_tabs_and_newlines_remain_in_paths(self):
        tracked = "crates/horizon-core/src/tab\tfile.rs"
        untracked = "crates/horizon-core/src/line\r\nfile.rs"
        self.write(tracked, "first\n")
        self.commit()
        self.write(tracked, "first\nsecond\n")
        self.write(untracked, "new\n")
        changed = pr_ready.parity.changed_files("HEAD")
        self.assertEqual(changed, {tracked, untracked})
        self.assertEqual(pr_ready.line_counts("HEAD", changed), {tracked: (1, 0), untracked: (1, 0)})

    def preparation_bash(self):
        bash = BASH if POSIX_BASH else None
        if bash is None and os.name == "nt":
            candidate = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Git/bin/bash.exe"
            if candidate.is_file():
                bash = str(candidate)
        if bash is None:
            self.skipTest("requires POSIX bash")

        # The persistent-cache manifest uses GNU find and sha256sum, including on Git Bash.
        probe = subprocess.run([bash, "-c", "find . -maxdepth 0 -printf x && sha256sum </dev/null"],
                               cwd=self.root, capture_output=True)
        if probe.returncode:
            self.skipTest("persistent cache requires find -printf and sha256sum")
        return bash

    def hosted_prepare_key(self):
        # Independent copy of parity-hosted.yml's restore/save key.
        paths = ("crates/horizon-prepare", "mods/horizon/src/test/java", "research-lock.json",
                 "tools/ci/vanilla-data.sh", "tools/ci/seed_prepared_extras.py",
                 "tools/ci/prepare_vanilla_extras.py", "tools/ci/preparation_step.py", "tools/prepare_output.py")
        listing = subprocess.check_output(["git", "ls-files", "-s", "--", *paths], cwd=self.root)
        return hashlib.sha256(listing).hexdigest()[:16]

    def test_preparation_does_not_publish_outputs_after_input_change(self):
        bash = self.preparation_bash()
        ci = Path(pr_ready.__file__).resolve().parent / "ci"
        for name in ("vanilla-data.sh", "prepare_key.py"):
            self.write(f"tools/ci/{name}", (ci / name).read_text(encoding="utf-8"))
        self.write("research-lock.json", json.dumps({"version": lab.VERSION}) + "\n")
        tracked = "crates/horizon-prepare/src/lib.rs"
        self.write(tracked, "original\n")
        self.commit()
        self.write(tracked, "edited\n")
        dirty = pr_ready.prepare_key()
        for name in ("prepared.json", "manifest.json"):
            self.write(f"source/minecraft/{lab.VERSION}/{name}", "{}")
        (self.root / "source/tools").mkdir()
        # Simulate reverting the edit while the preparer runs, without network or game data.
        self.write("bin/python3", """#!/bin/sh
if [ "$1" = tools/ci/prepare_key.py ]; then exec "$TEST_PYTHON" "$@"; fi
if [ "$2" = resource-export ]; then
  git checkout -- crates/horizon-prepare/src/lib.rs || exit 1
  mkdir -p .local/horizon-client
fi
""")
        (self.root / "bin/python3").chmod(0o755)
        env = dict(os.environ, HORIZON_PERSISTENT_CACHE="true", HORIZON_PREPARE_BINARY="bin/python3",
                   TEST_PYTHON=sys.executable)
        env.pop("HORIZON_PREPARE_KEY", None)
        result = subprocess.run(
            [bash, "-c", 'export PATH="$PWD/bin:$PATH" HORIZON_SHARED_SOURCE="$PWD/source" '
             'HORIZON_PREPARED_CACHE="$PWD/cache" RUNNER_TEMP="$PWD"; exec bash tools/ci/vanilla-data.sh'],
            cwd=self.root, env=env, capture_output=True, text=True, timeout=60,
        )
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("preparation inputs changed", result.stdout + result.stderr)
        self.assertFalse((self.root / "cache/prepared" / dirty).exists())

    def test_prepare_key_tracks_working_tree_inputs_and_matches_vanilla_data_script(self):
        bash = self.preparation_bash()
        vanilla_script = Path(pr_ready.__file__).resolve().parent / "ci/vanilla-data.sh"
        self.write("tools/ci/vanilla-data.sh", vanilla_script.read_text(encoding="utf-8"))
        self.write("tools/ci/prepare_key.py", vanilla_script.with_name("prepare_key.py").read_text(encoding="utf-8"))
        for path in ("tools/ci/preparation_step.py", "tools/ci/seed_prepared_extras.py",
                     "tools/ci/prepare_vanilla_extras.py", "tools/prepare_output.py"):
            self.write(path, "# fixture\n")
        version = lab.VERSION
        self.write("research-lock.json", json.dumps({"version": version}) + "\n")
        self.write("crates/horizon-prepare/src/lib.rs", "pub const V: u32 = 1;\n")
        self.write("mods/horizon/src/test/java/Oracle.java", "class Oracle {}\n")
        self.write(".gitignore", "crates/horizon-prepare/ignored.tmp\n")
        self.commit()

        clean_key = self.hosted_prepare_key()

        # Synthetic valid persistent prepared cache for the clean v1 inputs, with fallback blocked.
        source = self.root / "fixture-source"
        cache = self.root / "fixture-cache"
        tmp = self.root / "fixture-tmp"
        bin_dir = self.root / "fixture-bin"
        for folder in (source / "minecraft" / version, source / "tools",
                       cache / "prepared" / clean_key / "horizon-client" / version / "assets/minecraft/sounds",
                       cache / "prepared" / clean_key / "horizon-client" / version / "assets/minecraft/lang", tmp, bin_dir):
            folder.mkdir(parents=True)
        (source / "minecraft" / version / "prepared.json").write_text("{}", encoding="utf-8")
        (source / "minecraft" / version / "manifest.json").write_text("{}", encoding="utf-8")
        prepared = cache / "prepared" / clean_key
        (prepared / ".entries").write_text("horizon-client\n", encoding="utf-8", newline="\n")
        resources = prepared / "horizon-client" / version / "assets"
        (resources / "pack.mcmeta").write_text("{}", encoding="utf-8", newline="\n")
        (resources / "minecraft/sounds.json").write_text("{}", encoding="utf-8", newline="\n")
        (resources / "minecraft/lang/en_us.json").write_text("{}", encoding="utf-8", newline="\n")
        manifest = subprocess.run(
            [bash, "-c",
             'set -euo pipefail; sha() { if command -v shasum >/dev/null; then shasum -a 256; else sha256sum; fi; }; '
             'cd "$1"; { find . -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum; '
             'find . -type f -printf "mode %-59m  %p\\n" | LC_ALL=C sort -k 3; } | sha | cut -c1-16',
             "_", str(prepared)],
            capture_output=True, text=True, encoding="utf-8", check=True,
        ).stdout.strip()
        (prepared / ".manifest").write_text(manifest + "\n", encoding="utf-8", newline="\n")
        # Stub python3 blocks download-extras and prints the key computed by vanilla-data.sh.
        stub = bin_dir / "python3"
        stub.write_text('#!/bin/sh\n'
                        'if [ "$1" = tools/ci/prepare_key.py ]; then exec "$TEST_PYTHON" "$@"; fi\n'
                        'echo "MISS_KEY=$HORIZON_DIAGNOSTIC_EXPECTED_KEY"\nexit 42\n', encoding="utf-8", newline="\n")
        stub.chmod(0o755)
        env = dict(os.environ, HORIZON_PERSISTENT_CACHE="true", HORIZON_PREPARED_CACHE=str(cache),
                   HORIZON_SHARED_SOURCE=str(source), RUNNER_TEMP=str(tmp), TEST_BIN=str(bin_dir), TEST_PYTHON=sys.executable)
        env.pop("HORIZON_PREPARE_KEY", None)

        def run_shell():
            local_dir = self.root / ".local"
            if local_dir.exists():
                shutil.rmtree(local_dir)
            result = subprocess.run(
                [bash, "-c",
                 'bin=$(command -v cygpath >/dev/null && cygpath -u "$TEST_BIN" || printf "%s" "$TEST_BIN"); '
                 'export PATH="$bin:$PATH"; exec bash tools/ci/vanilla-data.sh'],
                cwd=self.root, env=env, capture_output=True, text=True, encoding="utf-8",
            )
            if result.returncode == 0:
                match = re.search(r"prepared key ([0-9a-f]{16}) fresh", result.stdout)
                self.assertIsNotNone(match, result.stdout + result.stderr)
                return match.group(1), True
            self.assertEqual(result.returncode, 42, result.stdout + result.stderr)
            match = re.search(r"MISS_KEY=([0-9a-f]{16})", result.stdout)
            self.assertIsNotNone(match, result.stdout + result.stderr)
            return match.group(1), False

        def assert_matches_shell(expect_fresh):
            py_key = pr_ready.prepare_key()
            sh_key, fresh = run_shell()
            self.assertEqual(py_key, sh_key)
            self.assertEqual(fresh, expect_fresh)
            return py_key

        # Clean control matches the legacy key and reuses the prepared cache.
        self.assertEqual(assert_matches_shell(True), clean_key)

        # Hosted parity normalizes source mtimes after restoring the clean cache.
        tracked = "crates/horizon-prepare/src/lib.rs"
        lib_rs = self.root / tracked
        with self.subTest(change="timestamp only"):
            os.utime(lib_rs, (946684800, 946684800))
            self.assertEqual(assert_matches_shell(True), clean_key)

        # Neither index flag changes what the preparer reads from disk.
        for flag in ("assume-unchanged", "skip-worktree"):
            with self.subTest(flag=flag):
                self.git("update-index", "--" + flag, tracked)
                try:
                    index = self.root / ".git/index"
                    before = index.read_bytes()
                    self.assertEqual(assert_matches_shell(True), clean_key)
                    self.write(tracked, "pub const V: u32 = 2;\n")
                    self.assertNotEqual(assert_matches_shell(False), clean_key)
                    self.assertEqual(index.read_bytes(), before)
                finally:
                    self.git("update-index", "--no-" + flag, tracked)
                    self.git("checkout", "--", tracked)

        # Unrelated and gitignored files keep the clean key and cache hit.
        self.write("docs/unrelated.md", "note\n")
        self.write("crates/horizon-prepare/ignored.tmp", "scratch\n")
        self.assertEqual(assert_matches_shell(True), clean_key)
        (self.root / "docs/unrelated.md").unlink()
        (self.root / "crates/horizon-prepare/ignored.tmp").unlink()

        # Unstaged edit must not report the v1 cache fresh.
        self.write("crates/horizon-prepare/src/lib.rs", "pub const V: u32 = 2;\n")
        dirty_key = assert_matches_shell(False)
        self.assertNotEqual(dirty_key, clean_key)

        # Staging v2 yields a distinct clean key matching git ls-files -s.
        self.git("add", "crates/horizon-prepare/src/lib.rs")
        staged_key = assert_matches_shell(False)
        self.assertNotIn(staged_key, (clean_key, dirty_key))
        self.assertEqual(staged_key, self.hosted_prepare_key())

        # Reverting v2 to v1 only in the working tree stays distinct from both clean v1 and staged v2.
        self.write("crates/horizon-prepare/src/lib.rs", "pub const V: u32 = 1;\n")
        reverted_dirty_key = assert_matches_shell(False)
        self.assertNotIn(reverted_dirty_key, (clean_key, staged_key))
        self.git("reset", "--hard", "HEAD")
        self.assertEqual(assert_matches_shell(True), clean_key)

        # Untracked non-ignored input (with a space in its path) invalidates the cache and tracks edits.
        untracked = "mods/horizon/src/test/java/nested/New File.java"
        self.write(untracked, "class NewFile { int a = 1; }\n")
        untracked_key_1 = assert_matches_shell(False)
        self.assertNotEqual(untracked_key_1, clean_key)
        self.write(untracked, "class NewFile { int a = 2; }\n")
        untracked_key_2 = assert_matches_shell(False)
        self.assertNotIn(untracked_key_2, (clean_key, untracked_key_1))
        (self.root / untracked).unlink()
        self.assertEqual(assert_matches_shell(True), clean_key)

        # Unstaged deletion of a tracked input invalidates the cache.
        lib_rs.unlink()
        deleted_key = assert_matches_shell(False)
        self.assertNotEqual(deleted_key, clean_key)

        # Replacing a tracked file with a directory is distinct from deleting it.
        lib_rs.mkdir()
        dir_key = assert_matches_shell(False)
        self.assertNotIn(dir_key, (clean_key, deleted_key))
        lib_rs.rmdir()

        # Replacing a tracked parent directory with a regular file also hides the child.
        parent = lib_rs.parent
        parent.rmdir()
        parent.write_text("not a directory\n", encoding="utf-8", newline="\n")
        parent_file_key = assert_matches_shell(False)
        self.assertNotEqual(parent_file_key, clean_key)
        parent.unlink()
        parent.mkdir()
        self.git("checkout", "--", "crates/horizon-prepare/src/lib.rs")
        self.assertEqual(assert_matches_shell(True), clean_key)

        if os.name == "posix":
            # Mode change invalidates the cache when core.fileMode is true.
            self.git("config", "core.fileMode", "true")
            lib_rs.chmod(0o755)
            exec_key = assert_matches_shell(False)
            self.assertNotEqual(exec_key, clean_key)
            lib_rs.chmod(0o644)
            self.assertEqual(assert_matches_shell(True), clean_key)

            # Dangling symlink target changes alter the key without following the symlink.
            link = self.root / "crates/horizon-prepare/link"
            link.symlink_to("target-a")
            link_a = assert_matches_shell(False)
            link.unlink()
            link.symlink_to("target-b")
            link_b = assert_matches_shell(False)
            self.assertNotIn(link_a, (clean_key, link_b))
            self.assertNotEqual(link_b, clean_key)
            link.unlink()

            # Replace a tracked file with a FIFO (Git skips untracked FIFOs) to ensure neither script opens it.
            lib_rs.unlink()
            os.mkfifo(lib_rs)
            self.assertNotIn(assert_matches_shell(False), (clean_key, deleted_key))
            lib_rs.unlink()
            self.git("checkout", "--", "crates/horizon-prepare/src/lib.rs")
            self.assertEqual(assert_matches_shell(True), clean_key)


class PrReadyTests(unittest.TestCase):
    @unittest.skipUnless(POSIX_BASH and os.name != "nt", "executes the POSIX self-check")
    def test_cold_clippy_hint_precedes_the_step_and_respects_sccache(self):
        for wrapper in (None, "", "other-wrapper", "sccache", "/opt/bin/sccache", "sccache.exe"):
            with self.subTest(wrapper=wrapper):
                env = dict(os.environ)
                env.pop("RUSTC_WRAPPER", None)
                if wrapper is not None:
                    env["RUSTC_WRAPPER"] = wrapper
                steps = [pr_ready.Step(name, "printf 'ran\\n'")
                         for name in ("clippy", "registry clippy", "launcher clippy")]
                with patched_environment(env, clear=True), contextlib.redirect_stderr(io.StringIO()) as log:
                    pr_ready.run_script(steps, "local", verbose=False)
                self.assertEqual([(step.status, step.output.strip()) for step in steps], [("pass", "ran")] * 3)
                expected = wrapper in (None, "", "other-wrapper")
                self.assertEqual(log.getvalue().count(pr_ready.CLIPPY_CACHE_HINT), int(expected))
                if expected:
                    self.assertLess(log.getvalue().index(pr_ready.CLIPPY_CACHE_HINT), log.getvalue().index("  clippy..."))
        step = pr_ready.Step("tests", "printf 'ran\\n'")
        with patched_environment({"RUSTC_WRAPPER": ""}), contextlib.redirect_stderr(io.StringIO()) as log:
            pr_ready.run_script([step], "local", verbose=False)
        self.assertNotIn(pr_ready.CLIPPY_CACHE_HINT, log.getvalue())

    @unittest.skipUnless(POSIX_BASH and os.name != "nt" and hasattr(os, "waitid"), "POSIX with os.waitid")
    def test_a_check_that_leaves_a_child_holding_its_output_does_not_block(self):
        """#17707: a background child keeps the shell's stdout open after the shell exits; its group ends instead."""
        step = pr_ready.Step("tests", "sleep 60 & printf 'ran\\n'")
        runner = threading.Thread(target=pr_ready.run_script, args=([step], "local", False), daemon=True)
        with contextlib.redirect_stderr(io.StringIO()):
            runner.start()
            runner.join(30)
        self.assertFalse(runner.is_alive(), "run_script waited for the check's leftover child")
        self.assertEqual((step.status, step.output.strip()), ("pass", "ran"))

    def test_data_backed_summary_with_and_without_prepared_data(self):
        with tempfile.TemporaryDirectory() as directory, \
                mock.patch.object(pr_ready, "ROOT", Path(directory) / "checkout/repo"), \
                mock.patch.object(pr_ready, "git", side_effect=lambda *args: "a" * 40 if args[0] == "rev-parse" else ""), \
                patched_environment():
            os.environ.pop("HORIZON_TEST_RESOURCES", None)
            step = pr_ready.Step("content root tests", summary=pr_ready.tests_passed)
            step.output = "test result: ok. 3 passed; 0 failed; 0 ignored"
            step.status = "pass"
            step.detail = pr_ready.tests_passed(step.output)
            def render():
                return pr_ready.block(args(), "origin/main", "abcdef123", [], {}, [step], "skip-release", 0,
                                      ("a" * 40, "", ""))
            self.assertIn("data-backed tests not run: no prepared data here", render())
            prepared = pr_ready.ROOT / lab.RESOURCES.relative_to(lab.ROOT)
            prepared.mkdir(parents=True)
            self.assertIn("data-backed tests not run: no prepared data here", render())
            (prepared / "gameplay-facts.json").write_text("{}")
            self.assertIn("data-backed tests: horizon-client-lib mod_content::tests:: (--ignored): 3 passed", render())
            override = Path(directory) / "override"
            override.mkdir()
            os.environ["HORIZON_TEST_RESOURCES"] = str(override)
            self.assertIn("data-backed tests not run: no prepared data here", render())
            (override / "gameplay-facts.json").write_text("{}")
            (prepared / "gameplay-facts.json").unlink()
            self.assertIn("data-backed tests: horizon-client-lib mod_content::tests:: (--ignored): 3 passed", render())
            step.status, step.detail = "skip", "content root untouched"
            self.assertIn("data-backed tests not run: content root untouched", render())

    def test_windows_runner_gives_a_leading_variable_to_the_environment(self):
        step = pr_ready.Step(
            "dispatch tests tests",
            "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4} cargo test --manifest-path a/Cargo.toml --locked",
        )
        with mock.patch.object(pr_ready.process_tree, "popen") as popen, \
                mock.patch.object(pr_ready, "finish"), patched_environment():
            os.environ.pop("CARGO_BUILD_JOBS", None)
            process = popen.return_value.__enter__.return_value
            process.stdout = []
            process.wait.return_value = 0
            process.returncode = 0
            process.job = None
            pr_ready.run_windows([step], False)
        self.assertEqual(popen.call_args.args[0],
                         ["cargo", "test", "--manifest-path", "a/Cargo.toml", "--locked"])
        self.assertEqual(popen.call_args.kwargs["env"]["CARGO_BUILD_JOBS"], "4")
        self.assertEqual(step.status, "pass")

    def test_only_the_parity_step_may_build_the_daily_tests(self):
        # The harnesses run daily tests of horizon-client; no other step does (crates/horizon-test-macros).
        probe = "import os; print(os.getenv('HORIZON_SKIP_DAILY_TESTS'))"
        runners = [lambda steps: pr_ready.run_windows(steps, False)]
        if os.name != "nt":
            runners.append(lambda steps: pr_ready.run_script(steps, "local", verbose=False))
        for run in runners:
            steps = [pr_ready.Step(name, shlex.join([sys.executable, "-c", probe]))
                     for name in ("tests: horizon-client", "Parity")]
            run(steps)
            self.assertEqual([step.output.strip() for step in steps], ["1", "0"])

    def test_windows_cargo_tests_default_to_the_fixture_stack_size(self):
        probe = "import os; print(os.getenv('RUST_MIN_STACK'), os.getenv('HORIZON_TEST_RESOURCES'))"
        for supplied, expected in ((None, "16777216"), ("33554432", "33554432")):
            with self.subTest(supplied=supplied):
                env = os.environ.copy()
                env["HORIZON_TEST_RESOURCES"] = "prepared"
                env.pop("RUST_MIN_STACK", None)
                if supplied is not None:
                    env["RUST_MIN_STACK"] = supplied
                step = pr_ready.Step("tests: horizon-client", shlex.join([sys.executable, "-c", probe]))
                pr_ready.run_windows([step], verbose=False, environment=env)
                self.assertEqual(step.status, "pass", step.output)
                self.assertEqual(step.output.strip(), expected + " prepared")
                self.assertEqual(env.get("RUST_MIN_STACK"), supplied)

    def test_paths_map_to_the_crates_that_own_them(self):
        self.assertEqual(pr_ready.touched_crates({"crates/horizon-core/src/jmath.rs", "crates/horizon-client/build.rs",
                                                  "xtask/src/main.rs", "tools/parity.py"}, PACKAGES),
                         ["horizon-client", "horizon-core", "xtask"])
        self.assertEqual(pr_ready.touched_crates({"crates/horizon-core/README.md"}, PACKAGES), [])
        # The generated stylesheet is checked by horizon-theme's tests.
        self.assertEqual(pr_ready.touched_crates({"crates/horizon-theme/tokens.css"}, PACKAGES), ["horizon-theme"])
        # A crate whose name prefixes another's directory doesn't own it.
        self.assertEqual(pr_ready.touched_crates({"crates/horizon-core-extra/x.rs"}, PACKAGES), [])
        # The workspace manifest and lock touch every crate.
        self.assertIsNone(pr_ready.touched_crates({"Cargo.lock", "crates/horizon-core/src/lib.rs"}, PACKAGES))

    def test_shared_client_sources_select_the_library_without_gameplay(self):
        packages = {**PACKAGES, "horizon-client-lib": "crates/horizon-client-lib"}
        for path in ["src/client_lib.rs", "src/health.rs", "src/lan/hub.rs", "src/bin/horizon-ctl/main.rs",
                     "examples/probe/main.rs", "tests/lan_bot.rs"]:
            self.assertEqual(pr_ready.touched_crates({f"crates/horizon-client/{path}"}, packages),
                             ["horizon-client-lib"])
        for path in ["src/lib.rs", "src/main.rs", "src/entry.rs", "src/entry/runtime_environment.rs",
                     "src/game.rs", "src/game/items/combat.rs", "src/orb_limits.rs", "src/server_impulse.rs",
                     "examples/mob_tick_bench.rs", "examples/commands_bench.rs", "examples/structures_reach_bench.rs",
                     "tests/it/mod_api_hooks.rs", "Cargo.toml", "build.rs"]:
            self.assertEqual(pr_ready.touched_crates({f"crates/horizon-client/{path}"}, packages),
                             ["horizon-client"])

    def test_which_workspace_builds_a_path(self):
        self.assertTrue(pr_ready.workspace_rust("crates/horizon-theme/fonts/x.ttf"))
        self.assertTrue(pr_ready.workspace_rust("Cargo.toml"))
        self.assertFalse(pr_ready.workspace_rust("crates/horizon-client/README.md"))
        self.assertFalse(pr_ready.workspace_rust("launcher/src/main.rs"))
        self.assertTrue(pr_ready.launcher_rust("launcher/src/main.rs"))
        # CI's launcher job also runs for the root workspace's manifests and for its own check.
        self.assertTrue(pr_ready.launcher_rust("Cargo.lock"))
        self.assertTrue(pr_ready.launcher_rust("tools/ci/rust_changes.py"))
        self.assertTrue(pr_ready.launcher_rust("crates/horizon-prepare/src/lib.rs"))
        self.assertTrue(pr_ready.launcher_rust("crates/horizon-theme/src/lib.rs"))
        self.assertTrue(pr_ready.launcher_rust("crates/horizon-system/src/lib.rs"))
        self.assertTrue(pr_ready.launcher_rust("crates/horizon-mod-api-gen/src/injection.rs"))
        self.assertTrue(pr_ready.launcher_rust("launcher/links.json"))
        self.assertFalse(pr_ready.launcher_rust("launcher/README.md"))
        self.assertFalse(pr_ready.launcher_rust("crates/horizon-client/src/game.rs"))

    def test_crate_checks_do_not_link_unrelated_examples(self):
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(quick=True), "origin/main", {"crates/horizon-client/src/game.rs"}, PACKAGES, LIBRARIES, DEPENDENCIES)
        by_name = {step.name: step for step in steps}
        self.assertEqual(by_name["clippy"].command, CLIPPY)
        self.assertEqual(by_name["tests: horizon-client"].command,
                         "cargo test --locked -p horizon-client --tests")
        self.assertEqual(by_name["doc tests"].command, "cargo test --locked -p horizon-client --doc")
        self.assertIsNone(by_name["doc tests"].status)

    def test_content_root_tests_run_only_when_what_they_load_changes(self):
        def content_step(path):
            with mock.patch.object(pr_ready, "affected_here", return_value=[]):
                steps = pr_ready.plan(args(quick=True), "origin/main", {path}, PACKAGES, LIBRARIES, DEPENDENCIES)
            return {step.name: step for step in steps}["content root tests"]
        self.assertEqual(content_step("crates/horizon-client/src/game.rs").skip, "content root untouched")
        for path in ["crates/horizon-client/src/mod_content.rs", "crates/horizon-client/src/mod_content_tests.rs",
                     "crates/horizon-mod-package/src/content.rs", "crates/horizon-assets/src/lib.rs", "Cargo.lock"]:
            with self.subTest(path=path):
                step = content_step(path)
                self.assertIsNone(step.skip)
                self.assertEqual(step.command, pr_ready.CONTENT_ROOT_TESTS)

    def test_dispatch_and_registry_suites_run_when_their_inputs_change(self):
        def suite_steps(path):
            with mock.patch.object(pr_ready, "affected_here", return_value=[]):
                steps = pr_ready.plan(args(quick=True), "origin/main", {path}, PACKAGES, LIBRARIES, DEPENDENCIES)
            return {step.name: step for step in steps}
        for path in ["crates/horizon-mod-api-gen/src/lib.rs",
                     "crates/horizon-mod-api-gen/dispatch-tests/src/lib.rs",
                     "crates/horizon-mod-api-macros/src/lib.rs",
                     "crates/horizon-mod-vocab/src/lib.rs",
                     "crates/horizon-mod-vocab/src/parts/mod.rs",
                     "crates/horizon-mod-vocab/src/hooks/block.rs"]:
            with self.subTest(path=path):
                by_name = suite_steps(path)
                for name in ("dispatch tests clippy", "dispatch tests tests"):
                    self.assertIsNone(by_name[name].skip)
                self.assertIn("crates/horizon-mod-api-gen/dispatch-tests/Cargo.toml",
                              by_name["dispatch tests clippy"].command)
                self.assertIn("--test-threads=4", by_name["dispatch tests tests"].command)
                self.assertEqual(by_name["mod registry tests clippy"].skip, "mod registry untouched")
        for path in ["crates/horizon-mod-registry/src/main.rs", "crates/horizon-mod-registry/Cargo.toml"]:
            with self.subTest(path=path):
                by_name = suite_steps(path)
                for name in ("mod registry tests clippy", "mod registry tests tests"):
                    self.assertIsNone(by_name[name].skip)
                self.assertEqual(by_name["dispatch tests clippy"].skip, "dispatch surface untouched")
        by_name = suite_steps("crates/horizon-core/src/lib.rs")
        self.assertEqual(by_name["dispatch tests clippy"].skip, "dispatch surface untouched")
        self.assertEqual(by_name["mod registry tests tests"].skip, "mod registry untouched")

    def test_shared_rust_configuration_keeps_workspace_coverage(self):
        for path in sorted(pr_ready.ROOT_RUST | {".cargo/config.toml", "crates/unknown/src/lib.rs"}):
            with self.subTest(path=path), mock.patch.object(pr_ready, "affected_here", return_value=[]):
                steps = pr_ready.plan(args(quick=True), "origin/main", {path}, PACKAGES, LIBRARIES, DEPENDENCIES)
                by_name = {step.name: step for step in steps}
                self.assertEqual(by_name["clippy"].command, CLIPPY)
                self.assertEqual(by_name["tests: workspace"].command,
                                 "cargo test --locked --workspace" + MODS + " --tests")
                self.assertEqual(by_name["doc tests"].command, "cargo test --locked --workspace --doc")

    def test_holder_actor_is_built_before_applicable_tests(self):
        packages = {**PACKAGES, "horizon-mod-package": "crates/horizon-mod-package"}
        for path in ("Cargo.lock", "crates/unknown/src/lib.rs",
                     "crates/horizon-mod-package/src/holder.rs"):
            with self.subTest(path=path), mock.patch.object(pr_ready, "affected_here", return_value=[]):
                steps = pr_ready.plan(args(quick=True), "origin/main", {path}, packages,
                                      LIBRARIES, DEPENDENCIES)
                by_name = {step.name: step for step in steps}
                actor = by_name["holder actor"]
                self.assertIsNone(actor.skip)
                self.assertEqual(actor.command, "cargo build --locked -p horizon-mod-package "
                                 "--features runtime-process --example holder_actor")
                # No cd, target-dir or profile override: actor() finds the sibling
                # examples directory in the root test target, including CARGO_TARGET_DIR.
                self.assertLess(steps.index(actor), next(i for i, step in enumerate(steps)
                                if step.name.startswith("tests")))
        for path in ("README.md", "crates/horizon-client/src/lib.rs", "launcher/src/main.rs"):
            with self.subTest(path=path), mock.patch.object(pr_ready, "affected_here", return_value=[]):
                steps = pr_ready.plan(args(quick=True), "origin/main", {path}, packages,
                                      LIBRARIES, DEPENDENCIES)
                self.assertEqual(next(step for step in steps if step.name == "holder actor").skip,
                                 "holder tests untouched")

    def test_tests_get_the_features_ci_s_workspace_run_gives_them(self):
        self.assertEqual(pr_ready.mod_features(["horizon-world"]), "")
        self.assertEqual(pr_ready.mod_features(["horizon-client"]), "")
        self.assertEqual(pr_ready.mod_features(["horizon-mod-package"]),
                         " --features horizon-mod-package/index")
        self.assertEqual(pr_ready.mod_features(None), MODS)

    def test_mod_api_data_inputs_build_and_test_the_consuming_crates(self):
        packages = {**PACKAGES, "horizon-client-render": "crates/horizon-client-render",
                    "horizon-mod-api-gen": "crates/horizon-mod-api-gen"}
        for path in ("crates/horizon-mod-vocab/src/hooks/player.rs",):
            with self.subTest(path=path), mock.patch.object(pr_ready, "affected_here", return_value=[]):
                steps = pr_ready.plan(args(quick=True), "origin/main", {path}, packages,
                                      LIBRARIES | {"horizon-client-render", "horizon-mod-api-gen"}, DEPENDENCIES)
                by_name = {step.name: step for step in steps}
                self.assertIsNone(by_name["clippy"].skip)
                self.assertIsNone(by_name["rustfmt"].skip)
                self.assertEqual(by_name["rustfmt"].command, "python3 tools/ci/format_scan.py")
                tests = next(step for step in steps if step.name.startswith("tests:"))
                self.assertIsNone(tests.skip)
                self.assertEqual(tests.command, "cargo test --locked -p horizon-client -p horizon-client-render "
                                               "-p horizon-mod-api-gen --tests")

    def test_shared_generator_edits_run_launcher_checks(self):
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(quick=True), "origin/main",
                                  {"crates/horizon-mod-api-gen/src/injection.rs"},
                                  {**PACKAGES, "horizon-mod-api-gen": "crates/horizon-mod-api-gen"},
                                  LIBRARIES | {"horizon-mod-api-gen"}, DEPENDENCIES)
        by_name = {step.name: step for step in steps}
        for name in ("launcher rustfmt", "launcher clippy", "launcher tests"):
            self.assertIsNone(by_name[name].skip)
        self.assertIn("cargo test --locked --lib --bins --tests", by_name["launcher tests"].command)

    def split_plan(self, changed, crates=PACKAGES, **options):
        options = argparse.Namespace(**{**vars(args(quick=True)), "part": None, "list_parts": True, "merge": None, **options})
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            return pr_ready.plan(options, "origin/main", changed, crates, LIBRARIES, DEPENDENCIES)

    def test_every_check_belongs_to_exactly_one_part(self):
        names = [name for part in pr_ready.PARTS.values() for name in part]
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(sorted(step.name for step in self.split_plan({"Cargo.lock"})), sorted(names))

    def test_the_split_tests_cover_each_selected_crate_once(self):
        crates = {name: f"crates/{name}" for name in (
            "horizon-client", "horizon-client-lib", "horizon-client-render", "horizon-mod-wasm", "cargo-horizon-mod",
            "horizon-world")}
        for changed, expected in (({"Cargo.lock"}, sorted(crates)),
                                  ({"crates/horizon-world/src/lib.rs", "crates/horizon-client/src/game.rs"},
                                   ["horizon-client", "horizon-world"])):
            with self.subTest(changed=changed):
                steps = {step.name: step for step in self.split_plan(changed, crates)}
                tested = {name: re.findall(r"-p (\S+)", steps[name].command or "") for name in pr_ready.SPLIT_TESTS}
                self.assertEqual(tested.pop("client integration tests"), ["horizon-client"])
                self.assertEqual(sorted(sum(tested.values(), [])), expected)

    def test_split_clippy_keeps_the_server_build(self):
        steps = {step.name: step for step in self.split_plan({"crates/horizon-client/src/game.rs"})}
        self.assertIn("--workspace --all-targets", steps["clippy"].command)
        self.assertIn("--no-default-features", steps["server clippy"].command)
        self.assertEqual({step.skip for step in self.split_plan({"docs/a.md"}) if "clippy" in step.name} & {None}, set())

    def saved_parts(self, folder, changed, base="base", revision=("head", "", ""), changed_during_run=False, **options):
        """Every part's results for these changed files, all passed."""
        steps = self.split_plan(changed, **options)
        for step in steps:
            if step.status is None:
                step.status, step.seconds, step.timings_lines = "pass", 5, ["slow unit"] if step.timings else []
        for part in pr_ready.PARTS:
            pr_ready.save_results(folder, part, base, revision, changed_during_run, 7,
                                  [step for step in steps if pr_ready.part_of(step) == part])

    def merged(self, folder, changed, revision=("head", "", ""), **options):
        steps = self.split_plan(changed, **options)
        due = {step.name for step in steps if step.status is None}
        with contextlib.redirect_stderr(io.StringIO()):
            pr_ready.merge_results(folder, "base", revision, steps)
        return due, {step.name: step for step in steps}

    def test_merging_fails_a_check_without_a_result(self):
        changed = {"crates/horizon-client/src/game.rs"}
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            self.saved_parts(folder, changed)
            saved = json.loads((folder / "clippy.json").read_text(encoding="utf-8"))
            clippy = saved["steps"]["clippy"]
            (folder / "clippy.json").unlink()
            (folder / "python.json").write_text('{"part": "pyt', encoding="utf-8")
            (folder / "unreadable.json").mkdir()
            _, steps = self.merged(folder, changed)
        self.assertEqual({name for name, step in steps.items() if step.status == "fail"},
                         {"clippy", "Python tests"})
        self.assertEqual(steps["client unit tests"].status, "pass")
        # Each malformed file alone at an identity-valid path, so it reaches field validation instead of
        # being turned away by the filename guard, and no other part's result can cover for it.
        for name, broken in (("steps", {"steps": None}), ("fields", {"steps": {"clippy": {"status": "pass"}}}),
                             ("seconds", {"seconds": None}), ("machine", {"machine": "vm"}),
                             ("detail", {"steps": {"clippy": {**clippy, "detail": 1}}}),
                             ("status", {"steps": {"clippy": {**clippy, "status": "skip"}}}),
                             ("timings", {"steps": {"clippy": {**clippy, "timings": 1}}}),
                             ("timing lines", {"steps": {"clippy": {**clippy, "timings": [1]}}}),
                             ("datafix", {"steps": {"clippy": {**clippy, "datafix": "false"}}})):
            with self.subTest(broken=name), tempfile.TemporaryDirectory() as folder:
                folder = Path(folder)
                self.saved_parts(folder, changed)
                (folder / "clippy.json").unlink()
                (folder / "self-check-clippy").mkdir()
                (folder / "self-check-clippy" / "clippy.json").write_text(
                    json.dumps({**saved, **broken}), encoding="utf-8")
                _, steps = self.merged(folder, changed)
                self.assertEqual(steps["clippy"].status, "fail")
                self.assertEqual(steps["Python tests"].status, "pass")

    def test_merging_refuses_results_of_another_checkout(self):
        changed = {"crates/horizon-client/src/game.rs"}
        dirty = ("head", " M tools/pr_ready.py", "diff")
        for saved, merging in (({"revision": ("old", "", "")}, {}), ({"base": "older base"}, {}), ({"revision": dirty}, {}),
                               ({"changed_during_run": True}, {}), ({}, {"revision": dirty})):
            with self.subTest(saved=saved, merging=merging), tempfile.TemporaryDirectory() as folder:
                self.saved_parts(Path(folder), changed, **saved)
                due, steps = self.merged(Path(folder), changed, **merging)
                self.assertEqual({name for name, step in steps.items() if step.status == "fail"}, due)

    def test_merging_reads_the_self_check_artifact_layout(self):
        # self-check.yml downloads each part's artifact into its own self-check-<part> directory.
        changed = {"crates/horizon-client/src/game.rs"}
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            self.saved_parts(folder, changed)
            for part in pr_ready.PARTS:
                (folder / f"self-check-{part}").mkdir()
                (folder / f"{part}.json").rename(folder / f"self-check-{part}" / f"{part}.json")
            due, steps = self.merged(folder, changed)
        self.assertEqual({name for name in due if steps[name].status != "pass"}, set())

    def test_merging_ignores_a_result_written_by_the_wrong_part(self):
        changed = {"crates/horizon-client/src/game.rs"}
        for forged in ("artifact", "foreign step", "stray file"):
            with self.subTest(forged=forged), tempfile.TemporaryDirectory() as folder:
                folder = Path(folder)
                self.saved_parts(folder, changed)
                clippy = json.loads((folder / "clippy.json").read_text(encoding="utf-8"))
                clippy["steps"]["clippy"].update(status="fail", detail="lint error")
                (folder / "clippy.json").write_text(json.dumps(clippy), encoding="utf-8")
                passing = {**clippy, "steps": {"clippy": {**clippy["steps"]["clippy"], "status": "pass"}}}
                if forged == "artifact":  # the python part's artifact carrying a clippy verdict
                    (folder / "self-check-python").mkdir()
                    (folder / "self-check-python" / "clippy.json").write_text(json.dumps(passing), encoding="utf-8")
                elif forged == "foreign step":  # the python part claiming a check it does not run
                    python = json.loads((folder / "python.json").read_text(encoding="utf-8"))
                    python["steps"].update(passing["steps"])
                    (folder / "python.json").write_text(json.dumps(python), encoding="utf-8")
                else:
                    (folder / "zzz.json").write_text(json.dumps({**passing, "part": "python"}), encoding="utf-8")
                _, steps = self.merged(folder, changed)
                self.assertEqual((steps["clippy"].status, steps["clippy"].detail), ("fail", "lint error"))
                # A foreign step rejects the whole python file, its own Python tests verdict included.
                self.assertEqual(steps["Python tests"].status, "fail" if forged == "foreign step" else "pass")
                self.assertEqual(steps["client unit tests"].status, "pass")

    def test_merging_counts_neither_of_two_results_for_one_part(self):
        changed = {"crates/horizon-client/src/game.rs"}
        for flat_status in ("pass", "fail"):
            with self.subTest(flat_status=flat_status), tempfile.TemporaryDirectory() as folder:
                folder = Path(folder)
                self.saved_parts(folder, changed)
                clippy = json.loads((folder / "clippy.json").read_text(encoding="utf-8"))
                clippy["steps"]["clippy"]["status"] = flat_status
                (folder / "clippy.json").write_text(json.dumps(clippy), encoding="utf-8")
                clippy["steps"]["clippy"]["status"] = "fail" if flat_status == "pass" else "pass"
                (folder / "self-check-clippy").mkdir()
                (folder / "self-check-clippy" / "clippy.json").write_text(json.dumps(clippy), encoding="utf-8")
                _, steps = self.merged(folder, changed)
                self.assertEqual(steps["clippy"].status, "fail")
                self.assertIn("duplicate results from the clippy part", steps["clippy"].detail)
                self.assertEqual(steps["Python tests"].status, "pass")

    def test_merging_counts_neither_of_two_parity_results_where_this_machine_lists_or_passes(self):
        duplicate = ("fail", "duplicate results from the parity part; neither counts")
        for planned_status, expected in (("list", duplicate), ("pass", duplicate),
                                         ("skip", ("skip", "intentionally skipped"))):
            with self.subTest(planned_status=planned_status), tempfile.TemporaryDirectory() as folder:
                folder = Path(folder)
                parity = pr_ready.Step("Parity", "python3 tools/parity.py --changed base")
                parity.status, parity.detail = "pass", "1 affected"
                pr_ready.save_results(folder, "parity", "base", ("head", "", ""), False, 7, [parity])
                (folder / "self-check-parity").mkdir()
                (folder / "self-check-parity" / "parity.json").write_text(
                    (folder / "parity.json").read_text(encoding="utf-8"), encoding="utf-8")
                planned = (pr_ready.Step("Parity", skip="intentionally skipped") if planned_status == "skip"
                           else pr_ready.Step("Parity"))
                if planned_status != "skip":
                    planned.status, planned.detail = planned_status, "no harness affected"
                with contextlib.redirect_stderr(io.StringIO()):
                    pr_ready.merge_results(folder, "base", ("head", "", ""), [planned])
                self.assertEqual((planned.status, planned.detail), expected)

    def test_merging_keeps_a_parity_run_that_this_machine_can_only_list(self):
        changed = {"crates/horizon-client/src/game.rs"}
        for status in ("pass", "fail"):
            with self.subTest(status=status), tempfile.TemporaryDirectory() as folder:
                parity = pr_ready.Step("Parity", "python3 tools/parity.py --changed base")
                parity.status, parity.detail = status, "1 affected"
                pr_ready.save_results(Path(folder), "parity", "base", ("head", "", ""), False, 7, [parity])
                _, steps = self.merged(Path(folder), changed)
                self.assertEqual((steps["Parity"].status, steps["Parity"].detail),
                                 (status, "1 affected; as selected on the machine that ran it"))

    def test_merging_with_datafix_refuses_a_parity_run_without_it(self):
        changed = {"crates/horizon-client/src/game.rs"}
        for ran, status in ((False, "list"), (True, "pass")):
            with self.subTest(ran=ran), tempfile.TemporaryDirectory() as folder:
                parity = pr_ready.Step("Parity", "python3 tools/parity.py --changed base")
                parity.status, parity.detail, parity.datafix_selected = "pass", "1 affected", ran
                pr_ready.save_results(Path(folder), "parity", "base", ("head", "", ""), False, 7, [parity])
                _, steps = self.merged(Path(folder), changed, datafix=True)
                self.assertEqual(steps["Parity"].status, status)

    def test_a_parity_failure_shows_where_this_machine_selects_no_harness(self):
        for ran, expected in (("fail", ("fail", "1 failed; as selected on the machine that ran it")),
                              ("pass", ("pass", "no harness affected"))):
            with self.subTest(ran=ran), tempfile.TemporaryDirectory() as folder:
                parity = pr_ready.Step("Parity", "python3 tools/parity.py --changed base")
                parity.status, parity.detail = ran, "1 failed"
                pr_ready.save_results(Path(folder), "parity", "base", ("head", "", ""), False, 7, [parity])
                planned = pr_ready.Step("Parity")
                planned.status, planned.detail = "pass", "no harness affected"
                pr_ready.merge_results(Path(folder), "base", ("head", "", ""), [planned])
                self.assertEqual((planned.status, planned.detail), expected)

    def test_an_untouched_content_root_is_not_blamed_on_missing_data(self):
        content = pr_ready.Step("content root tests", "cargo test", skip="content root untouched")
        with mock.patch.object(pr_ready, "machine_facts",
                               return_value={"gpu_tests_skipped": False, "prepared_data": False}):
            block = pr_ready.block(args(), "origin/main", "abcdef123", [], {}, [content], "skip-release", 0, ("head", "", ""))
        self.assertIn("data-backed tests not run: content root untouched", block)

    def test_merging_refuses_a_result_for_other_crates(self):
        with tempfile.TemporaryDirectory() as folder:
            self.saved_parts(Path(folder), {"crates/horizon-world/src/lib.rs"})
            _, steps = self.merged(Path(folder), {"crates/horizon-world/src/lib.rs", "crates/horizon-core/src/lib.rs"})
        self.assertEqual(steps["other tests"].status, "fail")
        self.assertEqual(steps["Python tests"].status, "pass")

    def test_the_merged_block_describes_the_machines_that_ran_the_parts(self):
        gpu, no_data = "| GPU tests | skipped", "data-backed tests not run: no prepared data here"

        @contextlib.contextmanager
        def machine(backend, prepared):
            with tempfile.TemporaryDirectory() as resources, \
                    patched_environment({"WGPU_BACKEND": backend, "HORIZON_TEST_RESOURCES": resources}), \
                    mock.patch.object(pr_ready.sys, "platform", "linux"):
                if prepared:
                    (Path(resources) / "gameplay-facts.json").write_text("{}", encoding="utf-8")
                yield
        bare, full = ("dx12", False), ("vulkan", True)
        for worker, merger, shown in ((bare, full, True), (full, bare, False)):
            with self.subTest(worker=worker), tempfile.TemporaryDirectory() as folder:
                with machine(*worker):
                    self.saved_parts(Path(folder), {"Cargo.lock"})
                with machine(*merger):
                    _, steps = self.merged(Path(folder), {"Cargo.lock"})
                    block = pr_ready.block(args(), "origin/main", "abcdef123", [], {}, list(steps.values()), "skip-release", 0,
                                           ("head", "", ""))
                self.assertEqual((gpu in block, no_data in block), (shown, shown), block)

    def test_listing_the_parts_prints_only_json(self):
        def noisy(_changed):
            print("a note of the parity runner")
            return []
        out = io.StringIO()
        with mock.patch.object(sys, "argv", ["pr_ready.py", "--base", "HEAD", "--list-parts"]), \
                mock.patch.object(pr_ready.parity, "changed_files", return_value=set()), \
                mock.patch.object(pr_ready, "affected_here", side_effect=noisy), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            pr_ready.main()
        self.assertIn("rules", json.loads(out.getvalue()))

    @unittest.skipIf(os.name == "nt", "--part needs a Unix shell")
    def test_a_part_keeps_results_only_for_the_commit_it_checked(self):
        clean, dirty, other = ("head", "", ""), ("head", " M a", "diff"), ("other", "", "")

        def passes(steps, *_):
            # The base by its commit, not by a name that can move to another one meanwhile.
            self.assertNotIn("--base HEAD", " ".join(step.command or "" for step in steps))
            for step in steps:
                step.status = step.status or "pass"

        def run(folder, *states):
            with mock.patch.object(sys, "argv", ["pr_ready.py", "--base", "HEAD", "--part", "rules", "--results", folder]), \
                    mock.patch.object(pr_ready, "revision_state", side_effect=states), \
                    mock.patch.object(pr_ready.parity, "changed_files", return_value=set()), \
                    mock.patch.object(pr_ready, "run_checks", side_effect=passes), \
                    contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                pr_ready.main()
            return json.loads((Path(folder) / "rules.json").read_text(encoding="utf-8"))["changed_during_run"]
        with tempfile.TemporaryDirectory() as folder:
            with self.assertRaises(SystemExit):
                run(folder, dirty, clean)
            self.assertEqual(os.listdir(folder), [])
            self.assertFalse(run(folder, clean, clean))
            self.assertTrue(run(folder, clean, other))
            with mock.patch.object(pr_ready, "plan", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
                run(folder, clean, clean)
            self.assertEqual(os.listdir(folder), [])  # an interrupted retry leaves no old verdict

    @unittest.skipIf(os.name == "nt", "--part needs a Unix shell")
    def test_a_saved_result_does_not_point_at_the_old_rust_row(self):
        def fails(steps, *_):
            for step in steps:
                step.status, step.detail = "fail", "failed"
        out = io.StringIO()
        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(sys, "argv", ["pr_ready.py", "--base", "HEAD", "--part", "clippy", "--results", folder]), \
                mock.patch.object(pr_ready, "revision_state", return_value=("head", "", "")), \
                mock.patch.object(pr_ready.parity, "changed_files", return_value={"Cargo.lock"}), \
                mock.patch.object(pr_ready, "run_checks", side_effect=fails), \
                mock.patch.object(pr_ready, "packages", return_value=(PACKAGES, LIBRARIES, DEPENDENCIES)), \
                mock.patch.object(pr_ready, "old_rust", return_value="1.0 is old"), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            pr_ready.main()
            saved = json.loads((Path(folder) / "clippy.json").read_text(encoding="utf-8"))["steps"]
        self.assertEqual({step["detail"] for step in saved.values()}, {"failed"})
        self.assertIn("| Rust | ⚠️ 1.0 is old |", out.getvalue())

    def test_merging_keeps_the_parts_timings(self):
        changed = {"crates/horizon-client/src/game.rs"}
        with tempfile.TemporaryDirectory() as folder:
            self.saved_parts(Path(folder), changed, timings=True)
            _, steps = self.merged(Path(folder), changed, timings=True)
            self.assertEqual(steps["clippy"].timings_lines, ["slow unit"])
            _, steps = self.merged(Path(folder), changed)
            self.assertEqual(steps["clippy"].status, "pass")

    @unittest.skipUnless(os.name == "nt", "the Windows runner's own jobs")
    def test_a_windows_check_ends_what_it_left_running(self):
        """A check that exits leaving a child that holds its output: the run goes on, and the child is ended."""
        leaving = ("import subprocess, sys; subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(120)']);"
                   " print('left one')")
        step = pr_ready.Step("leaving", f"python3 -c \"{leaving}\"")
        started = time.monotonic()
        pr_ready.run_windows([step], verbose=False)
        self.assertLess(time.monotonic() - started, 60)
        self.assertEqual((step.status, step.output.strip()), ("pass", "left one"))

    @unittest.skipUnless(shutil.which("cargo"), "needs cargo")
    def test_windows_launcher_checks_include_binary_and_integration_tests(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            launcher = root / "launcher"
            (launcher / "src").mkdir(parents=True)
            (launcher / "Cargo.toml").write_text(
                '[package]\nname = "launcher-check-fixture"\nversion = "0.1.0"\nedition = "2021"\n[workspace]\n')
            (launcher / "src/lib.rs").write_text('#[test]\nfn library_passes() {}\n')
            (launcher / "src/main.rs").write_text(
                'fn main() {}\n#[test]\nfn binary_passes() {}\n')
            (launcher / "tests").mkdir()
            (launcher / "tests/example.rs").write_text(
                '#[test]\nfn integration_fails() { panic!("launcher integration test ran"); }\n')
            with mock.patch.object(pr_ready, "ROOT", root), \
                    patched_environment({"CARGO_TARGET_DIR": str(root / "target")}):
                subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=launcher, check=True,
                               capture_output=True)
                step = pr_ready.Step("launcher tests", "cargo test --locked --lib --bins")
                pr_ready.run_windows([step], verbose=False)
            self.assertEqual(step.status, "fail")
            self.assertIn("test binary_passes ... ok", step.output)
            self.assertIn("launcher integration test ran", step.output)

    @unittest.skipUnless(shutil.which("cargo"), "needs cargo")
    def test_windows_launcher_tests_run_in_a_scratch_home_that_goes_afterwards(self):
        """#16877: the launcher's tests write where the launcher keeps its data, so never in the player's."""
        names = [name for name, _ in pr_ready.LAUNCHER_TEST_HOME]
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            launcher = root / "launcher"
            (launcher / "src").mkdir(parents=True)
            (launcher / "Cargo.toml").write_text(
                '[package]\nname = "launcher-home-fixture"\nversion = "0.1.0"\nedition = "2021"\n[workspace]\n')
            # It prints where the launcher would keep its data, and fails so that cargo shows what it printed.
            (launcher / "src/lib.rs").write_text(
                f"#[test]\nfn where_the_data_goes() {{\n    for name in {json.dumps(names)} {{\n"
                '        println!("{name}={}", std::env::var(name).unwrap_or_default());\n'
                '    }\n    panic!("printed");\n}\n')
            with mock.patch.object(pr_ready, "ROOT", root), \
                    patched_environment({"CARGO_TARGET_DIR": str(root / "target")}):
                subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=launcher, check=True,
                               capture_output=True)
                step = pr_ready.Step("launcher tests", "cargo test --locked --lib --bins")
                pr_ready.run_windows([step], verbose=False)
        printed = {}
        for line in step.output.splitlines():
            name, said, value = line.partition("=")
            if said and name in names:
                printed[name] = value.strip()
        homes = {Path(printed.get(name, "")).parent for name in names}
        self.assertEqual(len(homes), 1, step.output)
        home = homes.pop()
        self.assertTrue(home.name.startswith("horizon-launcher-tests-"), printed)
        self.assertFalse(home.exists(), "the scratch home is removed afterwards")

    @unittest.skipUnless(POSIX_BASH, "needs a bash that is not WSL's")
    @unittest.skipUnless(os.name == "posix", "the fake cargo is a shebang script Windows cannot exec")
    def test_the_launcher_fallback_asks_for_a_feature_the_launcher_has(self):
        """The macOS fallback must name gpui_platform/runtime_shaders: gpui_platform is launcher/Cargo.toml's
        rename of gpui-fast-platform, whose runtime_shaders reaches gpui_macos; the gpui rename (gpui-fast)
        has no such feature, and neither has Linux any fallback."""
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(quick=True), "origin/main", {"launcher/src/main.rs"},
                                  PACKAGES, LIBRARIES, DEPENDENCIES)
        command = {step.name: step for step in steps}["launcher clippy"].command
        for uname, metal, features in (("Darwin", False, ["--features", "gpui_platform/runtime_shaders"]),
                                        ("Darwin", True, []), ("Linux", False, [])):
            with self.subTest(uname=uname, metal=metal):
                self.assertEqual(self.launcher_step_arguments(command, uname, metal),
                                 ["clippy", "--keep-going", "--all-targets", "--locked", *features,
                                  "--message-format=json-diagnostic-rendered-ansi", "--", "--cap-lints=warn"])

    @unittest.skipUnless(POSIX_BASH, "needs a bash that is not WSL's")
    def test_the_launcher_tests_step_runs_them_in_a_scratch_home_that_goes_afterwards(self):
        """#16877: on Linux and macOS (and over rbuild), the step's shell makes the home and removes it."""
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(quick=True), "origin/main", {"launcher/src/main.rs"},
                                  PACKAGES, LIBRARIES, DEPENDENCIES)
        command = {step.name: step for step in steps}["launcher tests"].command
        names = [name for name, _ in pr_ready.LAUNCHER_TEST_HOME]
        cargo = "#!/bin/sh\n" + "".join(f'echo "{name}=${name}"\n' for name in names)
        printed = dict(line.split("=", 1) for line in self.launcher_step_arguments(command, "Linux", False, cargo))
        homes = {printed.get(name, "").rsplit("/", 1)[0] for name in names}
        self.assertEqual(len(homes), 1, printed)
        home = homes.pop()
        self.assertTrue(home, printed)
        self.assertNotEqual(subprocess.run([BASH, "-c", 'test -e "$1"', "bash", home]).returncode, 0,
                            "the scratch home is removed afterwards")

    @unittest.skipUnless(POSIX_BASH, "needs a bash that is not WSL's")
    def test_the_launcher_tests_step_stops_when_it_has_no_scratch_home(self):
        """Without one, the tests would run in the player's launcher data again."""
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(quick=True), "origin/main", {"launcher/src/main.rs"},
                                  PACKAGES, LIBRARIES, DEPENDENCIES)
        command = {step.name: step for step in steps}["launcher tests"].command
        with self.assertRaises(subprocess.CalledProcessError) as stopped:
            self.launcher_step_arguments(command, "Linux", False, "#!/bin/sh\necho cargo ran\n",
                                         fakes={"mktemp": "#!/bin/sh\nexit 1\n"})
        self.assertNotIn("cargo ran", stopped.exception.stdout)

    def test_a_windows_scratch_home_goes_where_the_launcher_builds_in_place(self):
        """A temp folder whose real path has a space or a letter outside ASCII makes the launcher build in
        %ProgramData% instead (backend::build_dir), outside the scratch home: the home goes there then."""
        public = os.path.abspath(os.sep + "pr-ready-public-fixture")
        for temp, base in ((os.path.abspath(os.sep + "pr-ready-temp-fixture"), None),
                           (os.path.abspath(os.sep + "pr-ready John Doe"), public),
                           (os.path.abspath(os.sep + "pr-ready-Кирилл"), public)):
            with self.subTest(temp=temp), mock.patch.object(pr_ready.tempfile, "gettempdir", return_value=temp), \
                    patched_environment({"ProgramData": public}):
                self.assertEqual(pr_ready.launcher_test_base(), base or temp)

    def launcher_step_arguments(self, command, uname, metal, cargo=FAKE_CARGO, fakes=None):
        """Run a launcher step's shell snippet with fake uname, xcrun, pkg-config and cargo; what the fake
        cargo receives is the snippet's observable behaviour."""
        with tempfile.TemporaryDirectory() as fake_bin:
            scripts = {"uname": f"#!/bin/sh\necho {uname}\n",
                       "xcrun": f"#!/bin/sh\nexit {0 if metal else 1}\n",
                       # xkbcommon found: Linux never looks for nix-shell (a NixOS host would have it).
                       "pkg-config": "#!/bin/sh\nexit 0\n",
                       "cargo": cargo, **(fakes or {})}
            if os.name == "nt":
                # Windows may only have python.exe, and its subprocess cannot run the shell
                # script named cargo. Give the real warning checker Git Bash and our fake.
                scripts["python3"] = (
                    '#!/bin/sh\n'
                    'test "$2" = cargo || exit 1\n'
                    'checker=$1\n'
                    'shift 2\n'
                    'exec "$TEST_PYTHON" "$checker" "$TEST_BASH" "$FAKE_BIN/cargo" "$@"\n'
                )
            for name, script in scripts.items():
                path = os.path.join(fake_bin, name)
                # LF on every host: text mode makes the shebang "#!/bin/sh\r" on
                # Windows, which bash cannot run, so the fake names are skipped.
                with open(path, "w", newline="\n") as file:
                    file.write(script)
                os.chmod(path, 0o755)
            env = dict(os.environ)
            if os.name == "nt":
                # Git Bash puts /usr/bin ahead of every Windows PATH entry, so a fake
                # named uname can only win when the shell itself puts its folder first.
                command = 'export PATH="$(cygpath -u "$FAKE_BIN"):$PATH"\n' + command
                env["FAKE_BIN"] = Path(fake_bin).as_posix()
                env["TEST_PYTHON"] = Path(sys.executable).as_posix()
                env["TEST_BASH"] = BASH
            else:
                env["PATH"] = fake_bin + os.pathsep + os.environ["PATH"]
            return subprocess.run([BASH, "-c", command], capture_output=True, text=True,
                                  cwd=pr_ready.ROOT, env=env, check=True).stdout.splitlines()

    def test_python_tests_always_run(self):
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(quick=True), "origin/main", {"crates/horizon-core/src/lib.rs"},
                                  PACKAGES, LIBRARIES, DEPENDENCIES)
        self.assertIsNone({step.name: step for step in steps}["Python tests"].status)

    def test_non_rust_changes_skip_workspace_checks(self):
        for path in ("README.md", "tools/pr_ready.py", "launcher/src/main.rs"):
            with self.subTest(path=path), mock.patch.object(pr_ready, "affected_here", return_value=[]):
                steps = pr_ready.plan(args(quick=True), "origin/main", {path}, PACKAGES, LIBRARIES, DEPENDENCIES)
                by_name = {step.name: step for step in steps}
                for name in ("clippy", "tests", "doc tests"):
                    self.assertEqual(by_name[name].status, "skip")

    def test_multiple_touched_crates_share_the_same_check_scope(self):
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(), "origin/main",
                                  {"crates/horizon-core/src/lib.rs", "crates/horizon-client/examples/probe.rs"}, PACKAGES, LIBRARIES, DEPENDENCIES)
        for step in steps:
            if step.name in ("tests: horizon-client, horizon-core", "doc tests"):
                self.assertIn("-p horizon-client -p horizon-core", step.command)
                self.assertIsNone(step.status)

    def test_binary_only_crates_skip_doc_tests(self):
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(), "origin/main", {"xtask/src/main.rs"}, PACKAGES, LIBRARIES, DEPENDENCIES)
        by_name = {step.name: step for step in steps}
        self.assertEqual(by_name["tests: xtask"].command, "cargo test --locked -p xtask --tests")
        self.assertIsNone(by_name["tests: xtask"].status)
        self.assertEqual(by_name["doc tests"].status, "skip")
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(), "origin/main",
                                  {"xtask/src/main.rs", "crates/horizon-core/src/lib.rs"}, PACKAGES, LIBRARIES, DEPENDENCIES)
        by_name = {step.name: step for step in steps}
        self.assertEqual(by_name["doc tests"].command, "cargo test --locked -p horizon-core --doc")

    def test_clippy_is_ci_s_and_the_server_build_when_the_game_is_affected(self):
        packages = {name: f"crates/{name}" for name in ("core", "world", "horizon-client", "unrelated")}
        dependencies = {"world": {"core"}, "horizon-client": {"world"}, "unrelated": set()}
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            steps = pr_ready.plan(args(), "origin/main", {"crates/core/src/lib.rs"},
                                  packages, set(packages), dependencies)
            unrelated = pr_ready.plan(args(), "origin/main", {"crates/unrelated/src/lib.rs"},
                                      packages, set(packages), dependencies)
        self.assertEqual({step.name: step for step in unrelated}["clippy"].command, pr_ready.CI_CLIPPY)
        by_name = {step.name: step for step in steps}
        self.assertEqual(by_name["clippy"].command, CLIPPY)
        self.assertEqual(by_name["tests: core"].command, "cargo test --locked -p core --tests")
        self.assertEqual(by_name["doc tests"].command, "cargo test --locked -p core --doc")

    def test_dependent_scope_handles_cycles_and_multiple_changed_crates(self):
        dependencies = {"a": {"b"}, "b": {"a"}, "c": {"b"}, "d": set()}
        self.assertEqual(pr_ready.dependent_crates(["a"], dependencies), ["a", "b", "c"])
        self.assertEqual(pr_ready.dependent_crates(["a", "d"], dependencies), ["a", "b", "c", "d"])
        self.assertEqual(pr_ready.dependent_crates([], dependencies), [])
        self.assertIsNone(pr_ready.dependent_crates(None, dependencies))

    def test_metadata_includes_renamed_optional_platform_build_and_dev_consumers(self):
        core = str(pr_ready.ROOT / "crates/core")
        metadata = {"workspace_members": ["core", "optional", "build", "dev"], "packages": [
            {"id": "core", "name": "core", "manifest_path": core + "/Cargo.toml",
             "targets": [{"kind": ["lib"]}], "dependencies": []},
        ]}
        for name, kind in (("optional", None), ("build", "build"), ("dev", "dev")):
            metadata["packages"].append({
                "id": name, "name": name, "manifest_path": str(pr_ready.ROOT / f"crates/{name}/Cargo.toml"),
                "targets": [{"kind": ["bin"]}], "dependencies": [
                    {"name": "core", "rename": "alias", "path": core, "kind": kind,
                     "optional": name == "optional", "target": "cfg(windows)"},
                    {"name": "external", "path": None},
                ],
            })
        # A path dependency outside this workspace must not become a selectable package.
        metadata["packages"].append({"id": "outside", "name": "outside", "manifest_path": "/outside/Cargo.toml"})
        with mock.patch.object(pr_ready.subprocess, "run", return_value=mock.Mock(stdout=json.dumps(metadata))):
            directories, libraries, dependencies = pr_ready.packages()
        self.assertEqual(set(directories), {"core", "optional", "build", "dev"})
        self.assertEqual(libraries, {"core"})
        self.assertEqual(pr_ready.dependent_crates(["core"], dependencies), ["build", "core", "dev", "optional"])

    def test_cargo_metadata_is_read_as_utf8_whatever_the_code_page(self):
        # Cargo prints UTF-8; without an encoding, Windows decodes it with the code page (cp1251 here).
        root = pr_ready.ROOT / "Проекты"
        metadata = {"workspace_members": ["core"], "target_directory": str(root / "target"), "packages": [
            {"id": "core", "name": "core", "manifest_path": str(root / "crates/core/Cargo.toml"),
             "targets": [{"kind": ["lib"]}], "dependencies": []}]}

        def run(command, **kwargs):
            out = json.dumps(metadata, ensure_ascii=False).encode("utf-8")
            return mock.Mock(stdout=out.decode(kwargs.get("encoding") or "cp1251"))

        with mock.patch.object(pr_ready, "ROOT", root), mock.patch.object(pr_ready.subprocess, "run", side_effect=run):
            with self.subTest("packages"):
                self.assertEqual(pr_ready.packages(), ({"core": "crates/core"}, {"core"}, {"core": set()}))
            with self.subTest("timings"), mock.patch.object(pr_ready, "timings_workspace", return_value=""):
                self.assertEqual(pr_ready.timings_target_dir(None, {}), root / "target")

    def test_scope_warns_on_size_and_mixed_areas(self):
        self.assertEqual(pr_ready.scope_warnings({"crates/horizon-client/src/game.rs", "tools/test_food_parity.py",
                                                  "mods/horizon/src/test/java/dev/horizonlab/parity/X.java",
                                                  "docs/native-client.md"}, 120), [])
        self.assertEqual(pr_ready.scope_warnings({"crates/horizon-theme/src/lib.rs", "launcher/src/theme.rs"}, 10), [])
        warnings = pr_ready.scope_warnings({"crates/horizon-client/src/game.rs", "launcher/src/main.rs",
                                            ".github/workflows/ci.yml"}, 3200)
        self.assertEqual(len(warnings), 2)
        self.assertIn("3200 lines of code: over 3000", warnings[0])
        self.assertEqual(warnings[1], "mixes CI, game, launcher")

    def test_documentation_tests_and_translations_are_not_counted_in_the_size(self):
        self.assertTrue(pr_ready.reviewed("tools/pr_ready.py"))
        self.assertTrue(pr_ready.reviewed("crates/horizon-client/src/game.rs"))
        self.assertFalse(pr_ready.reviewed("CONTRIBUTING.md"))
        self.assertFalse(pr_ready.reviewed("tests/test_pr_ready.py"))
        self.assertFalse(pr_ready.reviewed("tools/test_food_parity.py"))
        self.assertFalse(pr_ready.reviewed("crates/horizon-core/tests/jmath.rs"))
        self.assertFalse(pr_ready.reviewed("launcher/lang/zh.json"))
        self.assertFalse(pr_ready.reviewed("crates/horizon-client/assets/horizon/lang/en_us.json"))
        self.assertTrue(pr_ready.reviewed("crates/horizon-client-core/src/lang/plural.rs"))

    def size_skipped(self, before, after):
        """(moved, inline tests) for files given as {path: text} before and after, through a -U0 diff."""
        import difflib
        diff = ""
        for path in sorted(set(before) | set(after)):
            body = list(difflib.unified_diff(before.get(path, "").splitlines(), after.get(path, "").splitlines(),
                                             lineterm="", n=0))[2:]
            diff += f"diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n" + "\n".join(body) + "\n"
        return pr_ready.skipped_lines(diff, lambda path: before.get(path), lambda path: after.get(path))

    FUNCTION = "".join(f"    let value_{n} = compute({n});\n" for n in range(48))
    FUNCTION = "fn heavy() {\n" + FUNCTION + "}\n"

    def test_moving_a_function_between_files_counts_nothing(self):
        before = {"crates/a/src/lib.rs": "fn keep() {}\n" + self.FUNCTION, "crates/b/src/lib.rs": "fn other() {}\n"}
        after = {"crates/a/src/lib.rs": "fn keep() {}\n", "crates/b/src/lib.rs": "fn other() {}\n" + self.FUNCTION}
        self.assertEqual(self.size_skipped(before, after), (100, 0))

    def test_a_move_with_an_edit_counts_the_edit(self):
        before = {"a.rs": "fn keep() {}\n" + self.FUNCTION, "b.rs": ""}
        edited = self.FUNCTION.replace("compute(10)", "compute(11)").replace("compute(30)", "compute(31)")
        after = {"a.rs": "fn keep() {}\n", "b.rs": edited}
        moved, tests = self.size_skipped(before, after)
        total = 2 * len(self.FUNCTION.splitlines())
        self.assertEqual(tests, 0)
        self.assertEqual(total - moved, 4)  # the two edited lines, once removed and once added

    def test_short_runs_are_not_moves(self):
        before = {"a.rs": "fn one() {}\nfn two() {}\n", "b.rs": ""}
        after = {"a.rs": "", "b.rs": "fn one() {}\nfn two() {}\n"}
        self.assertEqual(self.size_skipped(before, after), (0, 0))

    def test_an_added_inline_test_module_is_not_counted(self):
        source = ("fn real() -> u32 {\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n"
                  "    #[test]\n    fn it_works() {\n        assert_eq!(real(), 1);\n    }\n}\n")
        moved, tests = self.size_skipped({"src/lib.rs": ""}, {"src/lib.rs": source})
        self.assertEqual((moved, tests), (0, 9))  # 13 lines minus `fn real` (3) and the blank line

    def test_multi_hunk_size_reads_each_version_once_and_keeps_its_own_test_ranges(self):
        from difflib import unified_diff
        old = ("#[cfg(test)]\nmod tests {\n    fn old_a() {}\n    fn keep() {}\n"
               "    fn old_b() {}\n}\nfn old_live() {}\n")
        new = ("#[cfg(test)]\nmod tests {\n    fn new_a() {}\n    fn keep() {}\n"
               "}\nfn outside_b() {}\nfn new_live() {}\n")
        diff = "".join(unified_diff(old.splitlines(True), new.splitlines(True), "a/x.rs", "b/x.rs", n=0))
        before, after = mock.Mock(return_value=old), mock.Mock(return_value=new)
        # Both versions of a and the removed b are inside. The additions after the closing brace are not.
        self.assertEqual(pr_ready.skipped_lines(diff, before, after), (0, 3))
        before.assert_called_once_with("x.rs")
        after.assert_called_once_with("x.rs")

    def test_braces_in_strings_and_comments_stay_inside_the_test_module(self):
        source = ('fn real() {}\n#[cfg(test)]\nmod tests {\n    // a stray } in a comment\n'
                  '    /* and { another */\n    const BRACE: &str = "}}";\n    const RAW: &str = r#"} " }"#;\n'
                  "    const CHAR: char = '}';\n    fn lifetime<'a>(x: &'a str) {}\n}\nfn after() {}\n")
        self.assertEqual(pr_ready.test_module_ranges(source), [(2, 10)])
        self.assertEqual(pr_ready.test_module_ranges("#[cfg(test)]\nmod tests;\nfn a() {}\n"), [])
        self.assertEqual(pr_ready.test_module_ranges("#[cfg(all(test, unix))]\npub mod t {\n}\n"), [(1, 3)])

    def test_a_removed_inline_test_module_is_not_counted(self):
        before = "fn real() {}\n#[cfg(test)]\nmod tests {\n    fn a() {}\n    fn b() {}\n}\n"
        moved, tests = self.size_skipped({"src/lib.rs": before}, {"src/lib.rs": "fn real() {}\n"})
        self.assertEqual((moved, tests), (0, 5))

    def test_cargo_lock_changes_only_with_a_manifest(self):
        self.assertIsNone(pr_ready.lock_problem({"crates/horizon-core/src/lib.rs"}))
        self.assertIsNone(pr_ready.lock_problem({"Cargo.lock", "crates/horizon-client/Cargo.toml"}))
        self.assertIsNone(pr_ready.lock_problem({"launcher/Cargo.lock", "crates/horizon-theme/Cargo.toml"}))
        self.assertIn("Cargo.lock", pr_ready.lock_problem({"Cargo.lock", "crates/horizon-core/src/lib.rs"}))

    def test_label_follows_what_players_get(self):
        self.assertEqual(pr_ready.suggested_label({"tools/pr_ready.py", "CONTRIBUTING.md"}), "`skip-release`")
        self.assertEqual(pr_ready.suggested_label({"crates/horizon-world/examples/probe.rs"}), "`skip-release`")
        self.assertIn("feature", pr_ready.suggested_label({"crates/horizon-client/src/game.rs"}))
        self.assertIn("feature", pr_ready.suggested_label({"launcher/src/main.rs"}))

    def test_affected_harnesses_come_from_the_parity_runner(self):
        found = {"food": "tools/test_food_parity.py", "datafix#1": "tools/test_datafix_parity.py",
                 "datafix#2": "tools/test_datafix_parity.py"}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            # Exercise the real selector/SourceGraph on the records' tiny workspace, not
            # every crate in this checkout. All three selection cases share this input.
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/horizon-world"]\n')
            crate = root / "crates/horizon-world"
            (crate / "src").mkdir(parents=True)
            (crate / "Cargo.toml").write_text(
                '[package]\nname = "horizon-world"\nversion = "0.0.0"\n')
            (crate / "src/lib.rs").write_text('pub mod food;\npub mod datafix;\n')
            for module in ("food", "datafix"):
                (crate / f"src/{module}.rs").write_text('pub fn run() {}\n')
            found = {name: str(root / script) for name, script in found.items()}
            with mock.patch.object(pr_ready.parity, "harnesses", return_value=found), \
                    mock.patch.object(pr_ready.parity, "load_state", return_value={"harnesses": {
                        "food": {"dependencies": ["crates/horizon-world/src/food.rs"]},
                        "datafix#1": {"dependencies": ["crates/horizon-world/src/datafix.rs"]},
                        "datafix#2": {"dependencies": ["crates/horizon-world/src/datafix.rs"]}}}), \
                    mock.patch.object(pr_ready.parity, "ROOT", root), \
                    mock.patch.object(pr_ready.parity, "SHARED", root / "cache"), \
                    mock.patch.object(pr_ready.parity, "STATE_DIR", root / "cache"):
                self.assertEqual(pr_ready.affected_here({"crates/horizon-world/src/datafix.rs"}), ["datafix"])
                self.assertEqual(pr_ready.affected_here({"README.md"}), [])
                self.assertEqual(pr_ready.affected_here({"Cargo.lock"}), ["food", "datafix"])

    def test_actual_sources_place_food_probe_and_select_reached_source(self):
        # Parse the checkout's actual manifest, probe and reached implementation,
        # not another synthetic Rust program. A narrow root avoids rebuilding the
        # whole-workspace graph whose cost this test-only change removes.
        parity = pr_ready.parity
        probe = "crates/horizon-world/examples/probe/food_fixture.rs"
        source = "crates/horizon-world/src/food.rs"
        dependencies = {
            "crates/horizon-world/examples/probe/main.rs", probe,
            "crates/horizon-world/src/lib.rs", source,
        }
        artifacts = [("example", "probe", None, ["-p", "horizon-world"])]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for path in dependencies | {"crates/horizon-world/Cargo.toml"}:
                destination = root / path
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(pr_ready.ROOT / path, destination)
            graph = parity.parity_reach.SourceGraph(root, parity.rust_code)
            entries = graph.entries(artifacts, dependencies)
            self.assertIn(probe, entries or (), "the actual probe must be placed, not fallback-selected")
            self.assertIn(source, graph.reachable(entries, dependencies),
                          "the actual food probe must reach its food implementation")

    def test_harnesses_are_listed_when_they_cannot_run(self):
        changed = {"crates/horizon-world/src/food.rs"}
        with mock.patch.object(pr_ready, "affected_here", return_value=["food", "light"]):
            steps = pr_ready.plan(args(quick=True), "origin/main", changed, {"horizon-world": "crates/horizon-world"}, {"horizon-world"}, {})
        harness = steps[-1]
        self.assertEqual(harness.status, "list")
        self.assertIn("2 affected, to run in CI (--quick): food, light", harness.detail)
        by_name = {step.name: step for step in steps}
        self.assertIn("tests: horizon-world", by_name)
        # horizon-world is built into the launcher (horizon-platform's world feature), so its checks run too.
        self.assertIsNone(by_name["launcher clippy"].status)
        self.assertIsNone(by_name["clippy"].status)
        with mock.patch.object(pr_ready, "affected_here", return_value=["food"]):
            steps = pr_ready.plan(args(host="macmini", harnesses=True), "origin/main", changed, {"horizon-world": "crates/horizon-world"}, {"horizon-world"}, {})
        self.assertIn("--changed-files", steps[-1].command)
        self.assertIn("crates/horizon-world/src/food.rs", steps[-1].command)

    def test_harnesses_run_only_where_ci_s_parity_job_would(self):
        packages = {"horizon-world": "crates/horizon-world"}
        code = {"crates/horizon-world/src/food.rs"}
        self.assertFalse(pr_ready.runs_parity(code))
        for path in ("tools/test_food_parity.py", "tools/parity.py", "tools/lab.py", "tools/parity_hosts.json",
                     "tools/parity_differences.py", "tools/differences/known-failing-crafter.json",
                     "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaFoodOracle.java",
                     "crates/horizon-world/examples/food_probe.rs", "crates/horizon-client/src/game/sculk_fixture.rs",
                     ".github/workflows/parity-main.yml"):
            with self.subTest(path=path):
                self.assertTrue(pr_ready.runs_parity(code | {path}))
        with mock.patch.object(pr_ready, "affected_here", return_value=["food", "light"]):
            steps = pr_ready.plan(args(host="macmini"), "origin/main", code, packages, {"horizon-world"}, {})
            self.assertEqual(steps[-1].status, "list")
            self.assertIsNone(steps[-1].command)
            self.assertIn("2 affected, left to parity-main on main", steps[-1].detail)
            self.assertIn("--harnesses runs them here", steps[-1].detail)
            steps = pr_ready.plan(args(host="macmini"), "origin/main", code | {"tools/test_food_parity.py"}, packages,
                                  {"horizon-world"}, {})
            self.assertIn("--changed-files", steps[-1].command)

    def test_ci_s_rust_follows_the_six_week_train(self):
        self.assertEqual(pr_ready.ci_rust(datetime.date(2025, 2, 20)), 85)
        self.assertEqual(pr_ready.ci_rust(datetime.date(2025, 6, 26)), 88)
        self.assertEqual(pr_ready.ci_rust(datetime.date(2026, 10, 31)), 99)
        self.assertEqual(pr_ready.ci_rust(datetime.date(2026, 11, 12)), 100)

    def test_an_older_rust_warns_without_failing(self):
        today = datetime.date(2026, 10, 31)
        self.assertIsNone(pr_ready.old_rust((1, 99, 1), today))
        self.assertIsNone(pr_ready.old_rust(None, today))
        warning = pr_ready.old_rust((1, 97, 0), today)
        self.assertIn("1.97.0 is older than CI's stable (1.99)", warning)
        self.assertIn("`rustup update`", warning)
        steps = pr_ready.plan(args(quick=True), "origin/main", {"crates/horizon-core/src/jmath.rs"}, PACKAGES, LIBRARIES,
                              DEPENDENCIES)
        by_name = {step.name: step for step in steps}
        by_name["clippy"].status, by_name["clippy"].detail = "fail", "failed"
        pr_ready.mark_old_rust(steps, warning)
        names = [step.name for step in steps]
        self.assertEqual(names.index("Rust") + 1, names.index("clippy"))
        self.assertEqual(steps[names.index("Rust")].status, "warn")
        self.assertEqual(by_name["clippy"].detail, "failed; likely the old Rust above")
        steps = pr_ready.plan(args(quick=True), "origin/main", {"README.md"}, PACKAGES, LIBRARIES, DEPENDENCIES)
        pr_ready.mark_old_rust(steps, warning)
        self.assertNotIn("Rust", [step.name for step in steps])

    def test_summaries_of_check_output(self):
        output = "test result: ok. 3 passed; 0 failed;\ntest result: FAILED. 4 passed; 1 failed;\n"
        self.assertEqual(pr_ready.tests_passed(output), "7 passed, 1 failed")
        self.assertEqual(pr_ready.unittest_passed("....\nRan 12 tests in 1.0s\n\nOK\n"), "12 passed")
        self.assertEqual(pr_ready.unittest_passed("Ran 12 tests in 1.0s\n\nFAILED (failures=2)\n"),
                         "12 run, FAILED (failures=2)")
        parity_output = ("3 files changed: 2 harnesses depend on them, 2 without a pass for their current inputs.\n"
                         "\n1 passed, 1 failed in 2.0 min.\n  light: /x/.local/parity-runner/logs/light.log\n")
        self.assertEqual(pr_ready.parity_summary(parity_output), "2 affected, 1 passed, failed: light")
        self.assertEqual(pr_ready.parity_summary("2 files changed: 0 harnesses depend on them, 0 without a pass for "
                                                 "their current inputs.\nNothing to run: every harness passed."),
                         "no harness affected")
        self.assertEqual(pr_ready.duration(125), "2 min 5 s")

    def test_unittest_summary_keeps_skips_and_expected_failures(self):
        class Outcomes(unittest.TestCase):
            def test_pass(self):
                self.assertTrue(True)

            @unittest.skip("fixture platform is unavailable")
            def test_skip(self):
                self.fail("must not run")

            @unittest.expectedFailure
            def test_expected_failure(self):
                self.fail("known fixture failure")

        stream = io.StringIO()
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(Outcomes)
        result = unittest.TextTestRunner(stream=stream).run(suite)
        self.assertTrue(result.wasSuccessful())
        self.assertEqual(pr_ready.unittest_passed(stream.getvalue()),
                         "3 run, OK (skipped=1, expected failures=1)")

    def test_python_checks_run_beside_cargo_and_harnesses_after_it(self):
        steps = pr_ready.plan(args(), "origin/main", {"crates/horizon-core/src/lib.rs"}, PACKAGES, LIBRARIES,
                              DEPENDENCIES)
        steps[0].status = "pass"
        steps[-1].where, steps[-1].command, steps[-1].status = "here", "parity", None
        cargo_started = threading.Event()
        runs = []

        def run_script(group, host, verbose, python_processes=None):
            names = [step.name for step in group]
            if "Python tests" in names:
                # Waits for cargo: running them first, alone, would time out here.
                runs.append(("python", cargo_started.wait(2)))
            elif "rustfmt" in names:
                cargo_started.set()
                runs.append(("cargo", host))
            elif names:
                runs.append(("after", names))

        with mock.patch.object(pr_ready, "run_script", run_script), \
                mock.patch.object(pr_ready, "builds_apart", return_value=False):
            pr_ready.run_checks(steps, "local", verbose=False)
        self.assertCountEqual(runs[:2], [("python", True), ("cargo", "local")])
        self.assertEqual(runs[2], ("after", ["Parity"]))

        runs.clear()
        cargo_started.clear()
        with mock.patch.object(pr_ready, "run_script", run_script):
            pr_ready.run_checks(steps, "local", verbose=True)
        self.assertEqual(runs[0], ("python", False))

    def test_the_launcher_runs_beside_the_workspace_where_it_builds_apart(self):
        steps = [pr_ready.Step("clippy", "c"), pr_ready.Step("launcher tests", "l")]
        launcher_started = threading.Event()
        runs = []

        def run_script(group, host, verbose, processes=None):
            names = [step.name for step in group]
            if names == ["launcher tests"]:
                launcher_started.set()
                runs.append("launcher")
            elif names:
                # Times out if the launcher only started after this.
                runs.append(("workspace", names, launcher_started.wait(2)))

        with mock.patch.object(pr_ready, "run_script", run_script), \
                mock.patch.object(pr_ready, "builds_apart", return_value=True):
            pr_ready.run_checks(steps, "local", verbose=False)
        self.assertCountEqual(runs, ["launcher", ("workspace", ["clippy"], True)])

    def test_unittest_passed_aggregates_multiple_worker_results(self):
        multi = (
            "Ran 3 tests in 0.1s\n\nOK (skipped=1)\n"
            "Ran 4 tests in 0.2s\n\nFAILED (failures=1, expected failures=1)\n"
        )
        self.assertEqual(
            pr_ready.unittest_passed(multi),
            "7 run, FAILED (failures=1, skipped=1, expected failures=1)",
        )
        combined = (
            "=== FAIL: tests/test_bad.py ===\n"
            "Ran 2 tests in 0.1s\n\nFAILED (failures=1)\n\n"
            "Ran 10 tests across 3 files in 0.4s\n\n"
            "FAILED (failures=1, skipped=2)\n"
            "Failed files: tests/test_bad.py\n"
        )
        self.assertEqual(
            pr_ready.unittest_passed(combined),
            "10 run, FAILED (failures=1, skipped=2); failed: tests/test_bad.py",
        )

    def test_parallel_python_tests_aggregates_counts_and_names_failing_files(self):
        with tempfile.TemporaryDirectory() as directory:
            tests_dir = Path(directory) / "tests"
            tests_dir.mkdir()
            (tests_dir / "test_alpha.py").write_text(
                "import unittest\n"
                "class Alpha(unittest.TestCase):\n"
                "    def test_one(self): self.assertTrue(True)\n"
                "    def test_two(self): self.assertTrue(True)\n"
                "    @unittest.skip('n/a')\n"
                "    def test_three(self): pass\n",
                encoding="utf-8",
            )
            (tests_dir / "test_beta.py").write_text(
                "import unittest\n"
                "class Beta(unittest.TestCase):\n"
                "    def test_ok(self): self.assertEqual(1, 1)\n",
                encoding="utf-8",
            )
            (tests_dir / "test_empty.py").write_text("VALUE = 1\n", encoding="utf-8")

            step = pr_ready.Step("Python tests", "python3 -m unittest discover -s tests",
                                 where="here", summary=pr_ready.unittest_passed)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                pr_ready.run_python_tests(step, verbose=False, tests_dir=tests_dir, max_workers=2)
            self.assertEqual(step.status, "pass")
            self.assertEqual(step.detail, "4 run, OK (skipped=1)")

            (tests_dir / "test_gamma.py").write_text(
                "import unittest\n"
                "class Gamma(unittest.TestCase):\n"
                "    def test_ok(self): self.assertTrue(True)\n"
                "    def test_boom(self): self.fail('expected boom')\n",
                encoding="utf-8",
            )
            failing = pr_ready.Step("Python tests", "python3 -m unittest discover -s tests",
                                    where="here", summary=pr_ready.unittest_passed)
            verbose_stderr = io.StringIO()
            with contextlib.redirect_stderr(verbose_stderr):
                pr_ready.run_python_tests(failing, verbose=True, tests_dir=tests_dir, max_workers=2)
            self.assertEqual(failing.status, "fail")
            self.assertIn("6 run, FAILED (failures=1, skipped=1)", failing.detail)
            self.assertIn("tests/test_gamma.py", failing.detail)
            self.assertIn("=== FAIL: tests/test_gamma.py ===", failing.output)
            self.assertIn("=== tests/test_alpha.py ===", verbose_stderr.getvalue())
            self.assertIn("Failed files: tests/test_gamma.py", verbose_stderr.getvalue())

    def test_parallel_python_tests_rejects_workers_without_completion(self):
        with tempfile.TemporaryDirectory() as directory:
            tests_dir = Path(directory) / "tests"
            tests_dir.mkdir()
            (tests_dir / "test_ok.py").write_text(
                "import unittest\nclass Test(unittest.TestCase):\n"
                "    def test_ok(self): pass\n", encoding="utf-8")
            (tests_dir / "test_empty.py").write_text("", encoding="utf-8")

            def run():
                step = pr_ready.Step("Python tests", "", summary=pr_ready.unittest_passed)
                with contextlib.redirect_stderr(io.StringIO()):
                    pr_ready.run_python_tests(step, verbose=False, tests_dir=tests_dir, max_workers=2)
                return step

            control = run()
            self.assertEqual(control.status, "pass")
            self.assertIn("Ran 1 test across 2 files", control.output)
            for source in (
                    "import os, unittest\nclass Test(unittest.TestCase):\n"
                    "    def test_abort(self): os._exit(0)\n"
                    "    def test_later(self): self.fail('must not be lost')\n",
                    "import os, unittest\nclass Test(unittest.TestCase):\n"
                    "    def test_abort(self):\n"
                    "        print('Ran 1 test in 0.000s\\n\\nOK', flush=True)\n"
                    "        os._exit(0)\n"):
                with self.subTest(source=source):
                    (tests_dir / "test_early.py").write_text(source, encoding="utf-8")
                    premature = run()
                    self.assertEqual(premature.status, "fail")
                    self.assertIn("1 run, FAILED (errors=1); failed: tests/test_early.py", premature.detail)
                    self.assertIn("worker exited without a completed test run", premature.output)

    def test_python_no_file_fallback_requires_completion(self):
        with tempfile.TemporaryDirectory() as directory:
            tests_dir = Path(directory) / "tests"
            (tests_dir / "suite").mkdir(parents=True)
            initializer = tests_dir / "suite" / "__init__.py"
            initializer.write_text(
                "import unittest\nclass Test(unittest.TestCase):\n"
                "    def test_ok(self): pass\n", encoding="utf-8")

            def run():
                step = pr_ready.Step("Python tests", "", summary=pr_ready.unittest_passed)
                with contextlib.redirect_stderr(io.StringIO()):
                    pr_ready.run_python_tests(step, verbose=False, tests_dir=tests_dir, max_workers=2)
                return step

            self.assertEqual(pr_ready.discover_python_test_files(tests_dir), [])
            self.assertEqual(run().status, "pass")
            initializer.write_text(
                "import os, unittest\nclass Test(unittest.TestCase):\n"
                "    def test_abort(self): os._exit(0)\n"
                "    def test_later(self): self.fail('must not be lost')\n", encoding="utf-8")
            premature = run()
            self.assertEqual(premature.status, "fail")
            self.assertIn("worker exited without a completed test run", premature.output)

    def test_quiet_python_failures_keep_case_names_above_a_long_traceback(self):
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "test_cases.py").write_text(
                "import unittest\n"
                "class Cases(unittest.TestCase):\n"
                "    def test_error(self): raise ValueError('detail\\n' * 60)\n"
                "    def test_failure(self): self.fail('short')\n",
                encoding="utf-8",
            )
            step = pr_ready.Step("Python tests", "", summary=pr_ready.unittest_passed)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                pr_ready.run_python_tests(step, verbose=False, tests_dir=directory)
            output = stderr.getvalue()
            self.assertEqual(step.status, "fail")
            self.assertEqual(output.count("ERROR: test_error"), 1)
            self.assertEqual(output.count("FAIL: test_failure"), 1)
            self.assertLess(output.count("detail"), 60)
            self.assertIn("Failed files:", output)

    def test_parallel_python_tests_interrupt_stops_the_tree_and_skips_queued_files(self):
        for verbose in (False, True):
            with self.subTest(verbose=verbose):
                self.check_parallel_python_interrupt(verbose)

    def test_interrupt_during_python_check_thread_start_stops_the_tests(self):
        self.check_parallel_python_interrupt(verbose=False, interrupt_at="thread start")

    def test_interrupt_during_python_process_registration_stops_the_tree(self):
        self.check_parallel_python_interrupt(verbose=False, interrupt_at="process startup")

    def test_interrupt_during_a_leading_local_check_stops_its_tree(self):
        self.check_parallel_python_interrupt(verbose=False, interrupt_at="leading check")

    def check_parallel_python_interrupt(self, verbose, interrupt_at="running test"):
        with tempfile.TemporaryDirectory() as directory, socket.socket() as listener, contextlib.ExitStack() as cleanup:
            root = Path(directory)
            tests_dir = root / "tests"
            tests_dir.mkdir()
            listener.bind(("127.0.0.1", 0))
            listener.listen()
            listener.settimeout(10)
            finished = tests_dir / "child-finished"
            queued = tests_dir / "queued-started"
            # The descendant inherits stdout. Its connection synchronizes the interrupt, and the timeout
            # lets the fixture finish and record a failure if the runner leaves the descendant alive.
            child = (
                "from pathlib import Path\n"
                "import socket\n"
                f"with socket.create_connection({listener.getsockname()!r}, timeout=10) as channel:\n"
                "    try:\n"
                "        channel.recv(1)\n"
                "    finally:\n"
                f"        Path({str(finished)!r}).touch()\n"
            )
            (tests_dir / "test_active.py").write_text(
                "import subprocess, sys\n"
                f"subprocess.run([sys.executable, '-c', {child!r}], check=True)\n", encoding="utf-8",
            )
            (tests_dir / "test_queued.py").write_text(
                f"from pathlib import Path\nPath({str(queued)!r}).touch()\n", encoding="utf-8",
            )

            def interrupt():
                connection, _ = listener.accept()
                cleanup.enter_context(connection)
                raise KeyboardInterrupt

            checks = pr_ready.run_script
            python_step = pr_ready.Step("Python tests", "python3 -m unittest discover -s tests", where="here")
            host_step = pr_ready.Step("host check")
            steps = [python_step, host_step]
            leading = root / "leading-started"
            if interrupt_at in {"thread start", "leading check"}:
                command = root / "leading.py"
                command.write_text(
                    "from pathlib import Path\nimport runpy\n"
                    f"Path({str(leading)!r}).touch()\n"
                    f"runpy.run_path({str(tests_dir / 'test_active.py')!r})\n", encoding="utf-8",
                )
                steps.insert(0, pr_ready.Step("leading check", shlex.join([sys.executable, str(command)]), where="here"))

            def interrupt_host(steps, *args):
                if steps == [host_step]:
                    interrupt()
                return checks(steps, *args)

            background_threads = []
            registrations_during_stop = []
            if interrupt_at == "thread start":
                start = threading.Thread.start

                def interrupt_thread_start(thread):
                    start(thread)
                    if threading.current_thread() is threading.main_thread():
                        background_threads.append(thread)
                        raise KeyboardInterrupt

                cleanup.enter_context(mock.patch.object(threading.Thread, "start", interrupt_thread_start))
            elif verbose:
                cleanup.enter_context(mock.patch.object(pr_ready.concurrent.futures, "as_completed",
                                                        side_effect=lambda _: interrupt()))
            else:
                cleanup.enter_context(mock.patch.object(pr_ready, "run_script", side_effect=interrupt_host))

            if interrupt_at == "process startup":
                processes = pr_ready.CheckProcesses()
                popen = pr_ready.process_tree.popen

                def wait_to_register(command, **options):
                    process = popen(command, **options)
                    if command[-1] == "test_active.py":
                        registrations_during_stop.append(processes.stopping.wait(10))
                    return process

                cleanup.enter_context(mock.patch.object(pr_ready, "CheckProcesses", return_value=processes))
                cleanup.enter_context(mock.patch.object(pr_ready.process_tree, "popen", side_effect=wait_to_register))

            with mock.patch.object(pr_ready, "ROOT", root), mock.patch.object(pr_ready, "PYTHON_TEST_MAX_WORKERS", 1), \
                    contextlib.redirect_stderr(io.StringIO()), self.assertRaises(KeyboardInterrupt):
                pr_ready.run_checks(steps, "local", verbose)

            for thread in background_threads:
                thread.join(12)
                self.assertFalse(thread.is_alive())
            if interrupt_at == "process startup":
                self.assertEqual(registrations_during_stop, [True])
            self.assertEqual(leading.exists(), interrupt_at == "leading check")
            self.assertEqual([path.name for path in (finished, queued) if path.exists()], [])

    def test_serial_python_tests_flag_uses_single_process_discovery(self):
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            parallel_steps = pr_ready.plan(args(), "origin/main", {"README.md"}, PACKAGES, LIBRARIES, DEPENDENCIES)
            serial_steps = pr_ready.plan(args(serial_python_tests=True), "origin/main", {"README.md"},
                                         PACKAGES, LIBRARIES, DEPENDENCIES)
        parallel_step = {step.name: step for step in parallel_steps}["Python tests"]
        serial_step = {step.name: step for step in serial_steps}["Python tests"]
        self.assertFalse(parallel_step.serial)
        self.assertTrue(serial_step.serial)

        parallel_calls = []
        with mock.patch.object(pr_ready, "run_python_tests",
                               side_effect=lambda step, *args, **kwargs: parallel_calls.append(step.name)):
            pr_ready.run_script([parallel_step], "local", verbose=False)
        self.assertEqual(parallel_calls, ["Python tests"])

        # Serial fallback on Windows dispatches to single-process unittest discover instead of parallel workers.
        seen_commands = []

        class FakeProcess:
            returncode = 0
            stdout = iter(["Ran 2 tests in 0.01s\n", "\n", "OK\n"])
            def __enter__(self): return self
            def __exit__(self, *exc): return False

        def fake_popen(command, **kwargs):
            seen_commands.append(command)
            return FakeProcess()

        with mock.patch.object(pr_ready, "run_python_tests",
                               side_effect=AssertionError("serial fallback must not use parallel workers")), \
                mock.patch.object(pr_ready.process_tree, "popen", side_effect=fake_popen), \
                mock.patch.object(pr_ready.process_tree, "wait"), \
                mock.patch.object(pr_ready.process_tree, "ended"), \
                contextlib.redirect_stderr(io.StringIO()):
            pr_ready.run_windows([serial_step], verbose=False)
        self.assertEqual(seen_commands, [[pr_ready.sys.executable, "-m", "unittest", "discover", "-s", "tests"]])
        self.assertEqual(serial_step.status, "pass")
        self.assertEqual(serial_step.detail, "2 passed")

    def test_timings_flag_marks_only_cargo_steps(self):
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            off = pr_ready.plan(args(quick=True), "origin/main", {"crates/horizon-core/src/lib.rs"},
                                PACKAGES, LIBRARIES, DEPENDENCIES)
            on = pr_ready.plan(args(quick=True, timings=True), "origin/main", {"crates/horizon-core/src/lib.rs"},
                               PACKAGES, LIBRARIES, DEPENDENCIES)
        # Independently enumerated: every cargo test/build/clippy step plan() builds for a horizon-core change
        # (skipped ones included: mark_timings still marks them, and the block reports them as not run).
        expected_timings = {"clippy", "holder actor", "tests: horizon-core", "doc tests", "content root tests",
                            "tokens.css up to date", "dispatch tests clippy", "dispatch tests tests",
                            "mod registry tests clippy", "mod registry tests tests", "launcher clippy",
                            "launcher tests"}
        self.assertEqual({step.name for step in on if step.timings}, expected_timings)
        for before, after in zip(off, on):
            self.assertEqual(before.name, after.name)
            if before.name in expected_timings:
                self.assertTrue(after.timings, after.name)
                self.assertTrue(before.command, after.name)
                self.assertIn("--timings", after.command)
            else:
                self.assertFalse(after.timings, after.name)
                self.assertEqual(before.command, after.command)
        by_name = {step.name: step for step in on}
        # horizon-client depends on horizon-core, so clippy runs both of CI's commands.
        self.assertEqual(by_name["clippy"].command.count("--timings"), 2)
        self.assertEqual(by_name["tests: horizon-core"].command,
                         "cargo test --timings --locked -p horizon-core --tests")
        self.assertEqual(by_name["doc tests"].command, "cargo test --timings --locked -p horizon-core --doc")
        self.assertEqual(by_name["tests: horizon-core"].timings_dir, "target/cargo-timings")
        with mock.patch.object(pr_ready, "affected_here", return_value=[]):
            launcher = pr_ready.plan(args(quick=True, timings=True), "origin/main", {"launcher/src/main.rs"},
                                     PACKAGES, LIBRARIES, DEPENDENCIES)
        launcher_by_name = {step.name: step for step in launcher}
        self.assertTrue(launcher_by_name["launcher clippy"].timings)
        self.assertTrue(launcher_by_name["launcher tests"].timings)
        self.assertFalse(launcher_by_name["launcher rustfmt"].timings)
        self.assertEqual(launcher_by_name["launcher tests"].timings_dir, "launcher/target/cargo-timings")
        # The root workspace is the repository root itself (""), not its target directory.
        self.assertEqual(pr_ready.timings_workspace(by_name["tests: horizon-core"]), "")
        self.assertEqual(pr_ready.timings_workspace(launcher_by_name["launcher tests"]), "launcher")
        self.assertEqual(pr_ready.timings_workspace(by_name["mod registry tests tests"]),
                         "crates/horizon-mod-registry")

    def test_timings_section_keeps_the_table_rows_when_off(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(pr_ready, "ROOT", Path(directory)):
            step = pr_ready.Step("tests: horizon-core", "cargo test --timings --locked -p horizon-core --tests")
            step.status, step.detail = "pass", "3 passed"
            step.timings = True
            step.timings_lines = ["units=1 wall=4.0s summed=4.0s", "     4.0s start=    0.0s horizon-core lib (build)"]
            def render(timings):
                return pr_ready.block(args(timings=timings), "origin/main", "abcdef123", [], {}, [step],
                                      "skip-release", 0, ("a" * 40, "", ""))
            off, on = render(False), render(True)
            self.assertTrue(off.endswith("| Label | skip-release |"), off)
            self.assertNotIn("Cargo timings", off)
            self.assertIn("--timings", on.splitlines()[0])
            table = "| Check | Result |"
            self.assertEqual(on[on.index(table):on.index("| Label |")],
                             off[off.index(table):off.index("| Label |")])
            self.assertIn("Cargo timings (top 10 slowest units per cargo step", on)
            self.assertIn("<summary>tests: horizon-core</summary>", on)
            self.assertIn("units=1 wall=4.0s summed=4.0s", on)

    @unittest.skipUnless(POSIX_BASH and os.name != "nt", "executes the POSIX self-check")
    def test_a_timings_step_reports_its_slowest_units_and_keeps_the_report(self):
        units = [{"name": "slow", "target": "lib", "mode": "build", "start": 0.0, "duration": 9.0},
                 {"name": "fast", "target": "lib", "mode": "build", "start": 0.0, "duration": 1.0}]
        with tempfile.TemporaryDirectory() as directory:
            fake_bin = Path(directory) / "bin"
            fake_bin.mkdir()
            target = Path(directory) / "target"
            report_dir = target / "cargo-timings"
            report_dir.mkdir(parents=True)
            # A stale report from an earlier run must not be summarised as this step's.
            (report_dir / "cargo-timing.html").write_text("const UNIT_DATA = [];\n")
            html = f"<script>\nconst UNIT_DATA = {json.dumps(units)};\n</script>\n"
            stale = f"const UNIT_DATA = {json.dumps([{**units[0], 'duration': 17.0}])};\n"
            other_reports = [report_dir / f"cargo-timing-tests-{crate}.html"
                             for crate in ("horizon-game-discovery", "horizon-gameplay")]
            for other in other_reports:
                other.write_text(stale)
            cargo = Path(fake_bin / "cargo")
            cargo.write_text("#!/bin/sh\n"
                             "mkdir -p \"$CARGO_TARGET_DIR/cargo-timings\"\n"
                             f"printf '%s' {shlex.quote(html)} > \"$CARGO_TARGET_DIR/cargo-timings/cargo-timing.html\"\n"
                             "echo built\n")
            cargo.chmod(0o755)
            step = pr_ready.Step("tests: horizon-game", "cargo test --timings --locked")
            step.timings, step.timings_slug = True, "tests-horizon-game"
            env = {"PATH": str(fake_bin) + os.pathsep + os.environ["PATH"], "CARGO_TARGET_DIR": str(target)}
            with patched_environment(env), contextlib.redirect_stderr(io.StringIO()):
                pr_ready.run_script([step], "local", verbose=False)
            self.assertEqual(step.status, "pass")
            self.assertEqual(step.timings_lines[0], "units=2 wall=9.0s summed=10.0s")
            self.assertIn("slow lib (build)", step.timings_lines[1])
            self.assertTrue((report_dir / "cargo-timing-tests-horizon-game.html").is_file())
            for other in other_reports:
                self.assertEqual(other.read_text(), stale)
            self.assertNotIn("@@pr_ready:timings", step.output)

    @unittest.skipUnless(POSIX_BASH and os.name != "nt", "executes the POSIX self-check")
    def test_a_timings_step_with_two_cargo_runs_combines_both_reports(self):
        def report(name, duration):
            units = [{"name": name, "target": "lib", "mode": "build", "start": 0.0, "duration": duration}]
            return f"<script>\nconst UNIT_DATA = {json.dumps(units)};\n</script>\n"
        with tempfile.TemporaryDirectory() as directory:
            fake_bin = Path(directory) / "bin"
            fake_bin.mkdir()
            target = Path(directory) / "target"
            report_dir = target / "cargo-timings"
            report_dir.mkdir(parents=True)
            cargo = Path(fake_bin / "cargo")
            cargo.write_text("#!/bin/sh\n"
                             'if [ "$1" = metadata ]; then echo built; exit 0; fi\n'
                             'mkdir -p "$CARGO_TARGET_DIR/cargo-timings"\n'
                             'counter="$CARGO_TARGET_DIR/count"\n'
                             'n=0; [ -f "$counter" ] && n=$(cat "$counter"); n=$((n + 1)); '
                             'printf \'%s\' "$n" > "$counter"\n'
                             'if [ "$n" = 1 ]; then\n'
                             f"printf '%s' {shlex.quote(report('first', 5.0))} "
                             "> \"$CARGO_TARGET_DIR/cargo-timings/cargo-timing.html\"\n"
                             "else\n"
                             f"printf '%s' {shlex.quote(report('second', 3.0))} "
                             "> \"$CARGO_TARGET_DIR/cargo-timings/cargo-timing.html\"\n"
                             "fi\n"
                             "echo built\n")
            cargo.chmod(0o755)
            step = pr_ready.Step("clippy", 'status=0\ncargo test --timings --locked || status=$?\n'
                                           'cargo test --timings --locked || status=$?\nexit "$status"')
            step.timings, step.timings_slug = True, "clippy"
            env = {"PATH": str(fake_bin) + os.pathsep + os.environ["PATH"], "CARGO_TARGET_DIR": str(target)}
            with patched_environment(env), contextlib.redirect_stderr(io.StringIO()):
                pr_ready.run_script([step], "local", verbose=False)
            self.assertEqual(step.status, "pass")
            self.assertEqual(step.timings_lines[0], "units=2 wall=8.0s summed=8.0s")
            self.assertIn("first lib (build)", step.timings_lines[1])
            self.assertIn("second lib (build)", step.timings_lines[2])
            self.assertTrue((report_dir / "cargo-timing-clippy--1.html").is_file())
            self.assertTrue((report_dir / "cargo-timing-clippy.html").is_file())

    def test_collect_timings_copies_and_summarises_a_report(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report_dir = root / "target" / "cargo-timings"
            report_dir.mkdir(parents=True)
            (report_dir / "cargo-timing.html").write_text(
                'const UNIT_DATA = [{"name": "slow", "target": "lib", "mode": "build", '
                '"start": 0, "duration": 3}];\n')
            step = pr_ready.Step("tests: horizon-core", "cargo test --timings")
            step.timings, step.timings_slug = True, "tests-horizon-core"
            with mock.patch.object(pr_ready, "ROOT", root):
                self.assertEqual(pr_ready.collect_timings(step, {}),
                                 ["units=1 wall=3.0s summed=3.0s", "     3.0s start=    0.0s slow lib (build)"])
                self.assertTrue((report_dir / "cargo-timing-tests-horizon-core.html").is_file())
                (report_dir / "cargo-timing.html").unlink()
                self.assertEqual(pr_ready.collect_timings(step, {}), [])


class GpuSkipRow(unittest.TestCase):
    def test_a_testbox_without_a_gpu_says_its_gpu_tests_were_skipped(self):
        step = pr_ready.Step("tests: horizon-client", "true")
        step.status = "pass"
        with tempfile.TemporaryDirectory() as home, patched_environment(CARGO_HOME=home):
            os.environ.pop("WGPU_BACKEND", None)
            def block():
                with mock.patch.object(pr_ready.sys, "platform", "linux"):
                    return pr_ready.block(args(), "origin/main", "abcdef123", [], {}, [step], "skip-release", 0,
                                          ("abc", "", ""))
            self.assertNotIn("| GPU tests |", block())
            Path(home, "config.toml").write_text('[env]\nWGPU_BACKEND = "dx12"\n', encoding="utf-8")
            self.assertIn("| GPU tests | skipped", block())


if __name__ == "__main__":
    unittest.main()
