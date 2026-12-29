import contextlib
import io
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest

from tools.ci.source_mtimes import restore_and_snapshot
from tests.environment import patched_environment
from tests.test_ci_concurrency import ROOT, yaml
import re


class SourceMtimesTests(unittest.TestCase):
    def setUp(self):
        # The Cargo fixture's build output stays under this checkout's target.
        target = Path(__file__).resolve().parents[1] / "target"
        target.mkdir(exist_ok=True)
        self.directory = tempfile.TemporaryDirectory(prefix="source-mtimes-", dir=target)
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.snapshot = self.root / "target/ci-source-mtimes.json"
        self.enterContext(patched_environment(GIT_ATTR_NOSYSTEM="1"))
        self.git("init", "--quiet")
        global_attributes = self.root / ".git/fixture-attributes"
        global_attributes.touch()
        self.git("config", "core.attributesFile", str(global_attributes))
        self.git("config", "core.autocrlf", "false")
        self.git("config", "core.eol", "lf")
        (self.root / ".gitignore").write_bytes(b"target/\n")
        (self.root / "src").mkdir()
        (self.root / "src/value.txt").write_bytes(b"original\n")
        self.commit()

    def git(self, *args):
        return subprocess.check_output(["git", "-C", str(self.root), *args])

    def commit(self, *paths):
        self.git("add", "-A", "--", *paths)
        self.git("-c", "user.name=CI test", "-c", "user.email=ci@example.invalid",
                 "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "fixture")

    def test_unchanged_files_and_trees_restore_but_changed_inputs_do_not(self):
        restore_and_snapshot(self.root, self.snapshot)
        original = json.loads(self.snapshot.read_text())
        source = self.root / "src/value.txt"
        later = source.stat().st_mtime_ns + 10_000_000_000
        for name in original:
            os.utime(self.root / name, ns=(later, later))
        restore_and_snapshot(self.root, self.snapshot)
        for name, (_, mtime) in original.items():
            self.assertEqual((self.root / name).stat().st_mtime_ns, mtime)

        # A new file changes the directory tree too, even if an old file is unchanged.
        added = self.root / "src/added.txt"
        added.write_text("new input\n")
        self.commit()
        # An input can even predate the restored build (checkout/cache-save race).
        os.utime(added.parent, ns=(1, 1))
        os.utime(added, ns=(1, 1))
        restore_and_snapshot(self.root, self.snapshot)
        self.assertGreater(added.parent.stat().st_mtime_ns, original["src"][1])
        self.assertGreater(added.stat().st_mtime_ns, original["src"][1])
        self.assertEqual(source.stat().st_mtime_ns, original["src/value.txt"][1])

        # A deletion must invalidate a directory watch as well.
        added.unlink()
        self.commit()
        before = source.parent.stat().st_mtime_ns
        os.utime(source.parent, ns=(1, 1))
        restore_and_snapshot(self.root, self.snapshot)
        self.assertGreater(source.parent.stat().st_mtime_ns, before)

    def test_line_ending_settings_changes_invalidate_mtimes(self):
        source = self.root / "src/value.txt"
        (self.root / ".gitattributes").write_bytes(b"* text\n")
        self.commit()
        for setting, value in (("core.autocrlf", "true"), ("core.eol", "crlf")):
            with self.subTest(setting=setting):
                self.git("config", "core.autocrlf", "false")
                self.git("config", "core.eol", "lf")
                source.unlink()
                self.git("checkout-index", "--force", "--", "src/value.txt")
                self.assertEqual(source.read_bytes(), b"original\n")
                restore_and_snapshot(self.root, self.snapshot)
                original = source.stat().st_mtime_ns

                self.git("config", setting, value)
                source.unlink()
                self.git("checkout-index", "--force", "--", "src/value.txt")
                self.assertEqual(source.read_bytes(), b"original\r\n")
                self.git("diff", "--exit-code", "HEAD", "--")
                os.utime(source, ns=(1, 1))
                restore_and_snapshot(self.root, self.snapshot)
                changed = source.stat().st_mtime_ns
                self.assertGreater(changed, original)

                # The next checkout under the same settings can still use the rebuilt artifacts.
                os.utime(source, ns=(1, 1))
                restore_and_snapshot(self.root, self.snapshot)
                self.assertEqual(source.stat().st_mtime_ns, changed)

    def test_line_ending_attribute_changes_invalidate_the_affected_file(self):
        self.git("config", "core.autocrlf", "false")
        attributes = self.root / ".gitattributes"
        attributes.write_bytes(b"src/value.txt text eol=lf\n")
        unaffected = self.root / "unchanged.txt"
        unaffected.write_bytes(b"unchanged\n")
        self.commit()
        source = self.root / "src/value.txt"
        source.unlink()
        self.git("checkout-index", "--force", "--", "src/value.txt")
        restore_and_snapshot(self.root, self.snapshot)
        old_source = source.stat().st_mtime_ns
        old_unaffected = unaffected.stat().st_mtime_ns

        attributes.write_bytes(b"src/value.txt text eol=crlf\nunchanged.txt fixture-marker=changed\n")
        self.commit()
        source.unlink()
        self.git("checkout-index", "--force", "--", "src/value.txt")
        self.assertEqual(source.read_bytes(), b"original\r\n")
        os.utime(unaffected, ns=(1, 1))
        restore_and_snapshot(self.root, self.snapshot)
        self.assertGreater(source.stat().st_mtime_ns, old_source)
        self.assertEqual(unaffected.stat().st_mtime_ns, old_unaffected)

    def test_literal_unspecified_filter_invalidates_mtime(self):
        source = self.root / "src/value.txt"
        attributes = self.root / ".gitattributes"
        for stage, conversion in (("clean", "lower"), ("smudge", "upper")):
            command = shlex.join([
                Path(sys.executable).as_posix(), "-c",
                f"import sys; sys.stdout.buffer.write(sys.stdin.buffer.read().{conversion}())",
            ])
            self.git("config", f"filter.unspecified.{stage}", command)
        restore_and_snapshot(self.root, self.snapshot)
        original = source.stat().st_mtime_ns
        blob = self.git("rev-parse", "HEAD:src/value.txt")
        self.assertEqual(source.read_bytes(), b"original\n")

        for rules, content in (
            (b"src/*.txt filter=unspecified\n", b"ORIGINAL\n"),
            (b"src/*.txt filter=unspecified\nsrc/value.txt !filter\n", b"original\n"),
        ):
            with self.subTest(rules=rules):
                attributes.write_bytes(rules)
                self.commit(".gitattributes")
                self.assertEqual(self.git("rev-parse", "HEAD:src/value.txt"), blob)
                source.unlink()
                self.git("checkout-index", "--force", "--", "src/value.txt")
                self.assertEqual(source.read_bytes(), content)
                os.utime(source, ns=(1, 1))
                restore_and_snapshot(self.root, self.snapshot)
                changed = source.stat().st_mtime_ns
                self.assertGreater(changed, original)
                original = changed

    def test_a_legacy_snapshot_without_checkout_context_is_not_reused(self):
        source = self.root / "src/value.txt"
        mode, _, oid = self.git("ls-tree", "HEAD", "--", "src/value.txt").decode().split("\t")[0].split()
        self.snapshot.parent.mkdir()
        self.snapshot.write_text(json.dumps({"src/value.txt": [f"{mode} {oid}", 1]}))
        restore_and_snapshot(self.root, self.snapshot)
        self.assertGreater(source.stat().st_mtime_ns, 1)

    @unittest.skipIf(os.name == "nt", "creating a symlink needs a privilege on Windows")
    def test_modified_checkout_is_refused_and_symlinks_are_not_followed(self):
        external = self.root / "untracked.txt"
        external.write_text("not a source\n")
        (self.root / "src/link").symlink_to(external)
        self.git("add", "src/link")
        self.git("-c", "user.name=CI test", "-c", "user.email=ci@example.invalid",
                 "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "link")
        restore_and_snapshot(self.root, self.snapshot)
        self.assertNotIn("src/link", json.loads(self.snapshot.read_text()))
        (self.root / "src/value.txt").write_text("uncommitted\n")
        with self.assertRaises(subprocess.CalledProcessError):
            restore_and_snapshot(self.root, self.snapshot)

    def test_a_synced_worktree_gets_dates_back_by_content_not_by_head(self):
        # A testbox session: main's disk built "original", the tree the CLI syncs has other commits and edits on top.
        source = self.root / "src/value.txt"
        other = self.root / "src/other.txt"
        other.write_text("original\n")
        self.commit()
        restore_and_snapshot(self.root, self.snapshot)
        built = json.loads(self.snapshot.read_text())
        source.write_text("committed since\n")
        self.commit()
        source.write_bytes(b"original\n")  # uncommitted, but what the disk built
        # Edited under a flag that has Git's own index overlook it.
        self.git("update-index", "--assume-unchanged", "src/other.txt")
        other.write_text("uncommitted edit\n")
        os.utime(source, ns=(1, 1))
        os.utime(other, ns=(1, 1))
        index = self.git("ls-files", "--stage")
        restore_and_snapshot(self.root, self.snapshot, worktree=True)
        self.assertEqual(source.stat().st_mtime_ns, built["src/value.txt"][1])
        self.assertGreater(other.stat().st_mtime_ns, built["src/other.txt"][1])
        self.assertGreater((self.root / "src").stat().st_mtime_ns, built["src"][1])
        self.assertEqual(self.git("ls-files", "--stage"), index)

    def test_two_build_folders_get_back_only_the_dates_both_can_keep(self):
        # A testbox builds tests and clippy in folders saved at different times, with one checkout between them.
        other = self.root / "src/other.txt"
        other.write_text("first\n")
        self.commit()
        older = self.root / "target/older.json"
        restore_and_snapshot(self.root, older)
        other.write_text("second\n")
        self.commit()
        source = self.root / "src/value.txt"
        os.utime(source, ns=(source.stat().st_atime_ns, source.stat().st_mtime_ns + 10_000_000_000))
        restore_and_snapshot(self.root, self.snapshot)
        oldest = json.loads(older.read_text())
        newer = json.loads(self.snapshot.read_text())
        restore_and_snapshot(self.root, self.snapshot, also=[older])
        # Never older than either folder recorded, or a build it made from other content in between would pass.
        self.assertGreater(newer["src/value.txt"][1], oldest["src/value.txt"][1])
        self.assertEqual(source.stat().st_mtime_ns, newer["src/value.txt"][1])
        self.assertGreater(other.stat().st_mtime_ns, newer["src/other.txt"][1])

    @unittest.skipIf(os.name == "nt", "the testbox's wrapper is a Unix shell script")
    def test_the_testbox_cargo_wrapper_changes_only_the_builds_that_can_reuse_main(self):
        steps = yaml.safe_load((ROOT / ".github/workflows/testbox.yml").read_text())["jobs"]["testbox"]["steps"]
        script = next(step["run"] for step in steps if ".local/bin/cargo" in step.get("run", ""))
        wrapper = script.split("<<'EOF' > \"$HOME/.local/bin/cargo\"\n", 1)[1].split("\nEOF\n", 1)[0]
        home = self.root / "target/home"
        (home / ".cargo/bin").mkdir(parents=True)
        (home / ".testbox-start").touch()
        stand_in = home / ".cargo/bin/cargo"
        stand_in.write_text('#!/bin/sh\necho "$CARGO_RESOLVER_FEATURE_UNIFICATION|$CARGO_TARGET_DIR|$RUSTFLAGS"\n')
        stand_in.chmod(0o755)
        (home / "cargo").write_text(wrapper.replace("@WORKSPACE@", str(self.root.resolve())))
        clean = {name: value for name, value in os.environ.items()
                 if not name.startswith("CARGO_") and name != "RUSTFLAGS"}

        def cargo(*arguments, **env):
            return subprocess.check_output(["bash", str(home / "cargo"), *arguments], cwd=self.root, text=True,
                                           env={**clean, "HOME": str(home), **env}).strip()

        lint = f"{home}/horizon-lint-target"
        self.assertEqual(cargo("+stable", "-v", "--config", "x", "clippy"), f"workspace|{lint}|-Zthreads=8")
        self.assertEqual(cargo("clippy", RUSTFLAGS="-D warnings"), f"workspace|{lint}|-D warnings -Zthreads=8")
        self.assertEqual(cargo("clippy", "--no-default-features"), f"|{lint}|-Zthreads=8")
        self.assertEqual(cargo("test", "-p", "x"), "workspace||")
        self.assertEqual(cargo("build", "--release"), "||")

    def test_a_damaged_snapshot_is_ignored_with_a_warning(self):
        # A cache entry cut short: nothing is restored, every input dated now, and the job goes on.
        restore_and_snapshot(self.root, self.snapshot)
        whole = self.snapshot.read_text()
        for damaged in (whole[: len(whole) // 2], "[]", '{"src": "x"}'):
            with self.subTest(damaged=damaged[:20]):
                self.snapshot.write_text(damaged)
                os.utime(self.root / "src/value.txt", ns=(1, 1))
                output = io.StringIO()
                with contextlib.redirect_stdout(output):
                    restore_and_snapshot(self.root, self.snapshot)
                self.assertIn("::warning::ci-source-mtimes.json is damaged", output.getvalue())
                self.assertGreater((self.root / "src/value.txt").stat().st_mtime_ns, 1)
                self.assertIn("src/value.txt", json.loads(self.snapshot.read_text()))

    def test_cli_refreshes_unusable_cached_timestamps(self):
        tool = ROOT / "tools/ci/source_mtimes.py"
        source = self.root / "src/value.txt"

        def run():
            return subprocess.run([sys.executable, tool, self.snapshot], cwd=self.root,
                                  capture_output=True, encoding="utf-8", timeout=20)

        result = run()
        self.assertEqual(result.returncode, 0, result.stderr)
        original = json.loads(self.snapshot.read_text())
        result = run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Restored mtimes for {len(original)} unchanged", result.stdout)

        for timestamp, restored in ((False, 0), (2**100, len(original) - 1), (-2**100, len(original) - 1)):
            with self.subTest(timestamp=timestamp):
                damaged = {**original, "src/value.txt": [original["src/value.txt"][0], timestamp]}
                self.snapshot.write_text(json.dumps(damaged), encoding="utf-8")
                os.utime(source, ns=(1, 1))
                result = run()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("::warning::", result.stdout)
                self.assertIn(f"Restored mtimes for {restored} unchanged", result.stdout)
                self.assertGreater(source.stat().st_mtime_ns, 1)
                saved = json.loads(self.snapshot.read_text(encoding="utf-8"))["src/value.txt"][1]
                self.assertGreater(saved, 1)

    def test_clippy_reuses_both_feature_graphs_and_rechecks_changed_source(self):
        # verify runs Python tests before installing its Rust components. The
        # fixture is exercised wherever Clippy is already available.
        if not shutil.which("cargo"):
            self.skipTest("Cargo is not installed")
        available = subprocess.run(["cargo", "clippy", "--version"],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if available.returncode:
            self.skipTest("the Clippy component is not installed")
        (self.root / "Cargo.toml").write_text(
            '[package]\nname = "mtime-fixture"\nversion = "0.0.0"\nedition = "2024"\n'
            '[workspace]\n[features]\ndefault = ["audio"]\naudio = []\n'
        )
        (self.root / "src/lib.rs").write_text('pub const VALUE: &str = include_str!("value.txt");\n')
        (self.root / "build.rs").write_text(
            'fn main() { println!("cargo:rerun-if-changed=src"); }\n'
        )
        self.commit()
        restore_and_snapshot(self.root, self.snapshot)

        def check(*flags):
            # The hosted lint job has no sccache wrapper. Isolate the fixture from
            # a box's wrapper too; it may explicitly forbid incremental builds.
            env = {**os.environ, "CARGO_TARGET_DIR": str(self.root / "target"),
                   "CARGO_INCREMENTAL": "1", "RUSTC_WRAPPER": ""}
            output = subprocess.check_output(
                ["cargo", "clippy", "--offline", "--all-targets", "--message-format=json", *flags,
                 "--", "-D", "warnings"], cwd=self.root, env=env,
            )
            return [item["fresh"] for line in output.splitlines()
                    if (item := json.loads(line))["reason"] == "compiler-artifact"]

        self.assertIn(False, check())
        self.assertIn(False, check("--no-default-features"))
        # As after checkout on another runner: only the source mtimes have changed.
        original = json.loads(self.snapshot.read_text())
        for name, (_, mtime) in original.items():
            os.utime(self.root / name, ns=(mtime + 10_000_000_000, mtime + 10_000_000_000))
        restore_and_snapshot(self.root, self.snapshot)
        self.assertTrue(all(check()))
        self.assertTrue(all(check("--no-default-features")))

        (self.root / "src/value.txt").write_text("changed\n")
        self.commit()
        # Even a backdated changed input must rebuild, not look fresh by accident.
        os.utime(self.root / "src/value.txt", ns=(1, 1))
        restore_and_snapshot(self.root, self.snapshot)
        self.assertIn(False, check())
        self.assertIn(False, check("--no-default-features"))



# Steps that compile into the job's Cargo target: Cargo itself and the tools that run it.
BUILDS = re.compile(r"\bcargo (\+\S+ )?(build|test|check|clippy|rustc|run|doc)\b|vanilla-data\.sh|prebuilt_game\.py|"
                    r"ignored_tests\.py|run_test_binaries\.py")


# Jobs that keep no build folder, so there are no artifacts whose dates could mislead Cargo: the ARM64 cross-check builds
# from scratch in under a minute, and the Windows legs restore a Rust cache, which leaves workspace crates out.
NO_BUILD_FOLDER = {"verify-linux-arm64", "verify-windows-wasm-cache"}


class BlacksmithBuildFolderTests(unittest.TestCase):
    def test_every_verify_build_on_blacksmith_restores_its_own_disk_first(self):
        # A build before the restore would compare against checkout dates and trust another tree's artifacts' dates;
        # two jobs on one disk would each replace the other's build.
        jobs = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["jobs"]
        keys, commits = [], []
        for name, job in jobs.items():
            steps = job.get("steps", [])
            builds = [i for i, step in enumerate(steps) if BUILDS.search(step.get("run", ""))]
            if not builds or "blacksmith-" not in str(job.get("runs-on")):
                continue
            with self.subTest(job=name):
                if name in NO_BUILD_FOLDER:
                    self.assertNotIn("useblacksmith/stickydisk@", str(steps))
                    continue
                mount = next(i for i, step in enumerate(steps)
                             if step.get("uses", "").startswith("useblacksmith/stickydisk@"))
                restore = next(i for i, step in enumerate(steps) if "tools/ci/build_folder.sh" in step.get("run", ""))
                self.assertLess(mount, restore)
                self.assertLess(restore, builds[0])
                self.assertEqual(steps[restore]["run"], f"tools/ci/build_folder.sh {steps[mount]['with']['path']}")
                self.assertEqual(steps[mount]["if"], steps[restore]["if"])
                # Mutually exclusive queue and non-queue jobs must use the
                # same test disk. All concurrently runnable keys stay distinct.
                if name == "verify-queue-test":
                    self.assertEqual(job["if"], "github.event_name == 'merge_group'")
                    self.assertTrue(jobs["verify-test"]["if"].startswith("github.event_name != 'merge_group' && "))
                    self.assertEqual(steps, jobs["verify-test"]["steps"])
                    continue
                keys.append(steps[mount]["with"]["key"])
                commits.append(steps[mount]["with"].get("commit"))
        self.assertGreaterEqual(len(keys), 4)
        self.assertEqual(len(set(keys)), len(keys))
        for key in keys:
            # Forks' pull requests mount main's disks too: a disk of their own was never saved (pull_request jobs
            # cannot), so they built from scratch.
            self.assertTrue(key.endswith("-own"), key)
        # The queue only reads the launcher's disk, which main restores.
        launcher = next(at for at, key in enumerate(keys) if "-verify-launcher-" in key)
        self.assertEqual(commits.pop(launcher),
                         "${{ github.event_name == 'merge_group' && 'false' || env.SAVE_BUILD_DISK }}")
        self.assertEqual(commits, ["${{ env.SAVE_BUILD_DISK }}"] * (len(keys) - 1))

    def test_the_testbox_accepts_the_same_disk_as_verify_test_without_saving_it(self):
        workflows = ROOT / ".github/workflows"
        checks = yaml.safe_load((workflows / "ci.yml").read_text())["jobs"]["verify-test"]["steps"]
        box = yaml.safe_load((workflows / "testbox.yml").read_text())["jobs"]["testbox"]["steps"]
        for steps in (checks, box):
            restore = next(step for step in steps if "tools/ci/build_folder.sh" in step.get("run", ""))
            self.assertEqual(restore["env"]["TRIM_TEST_DISK"], "1")
        mount = next(step for step in box if step.get("uses", "").startswith("useblacksmith/stickydisk@"))
        self.assertIs(mount["with"]["commit"], False)

    def test_the_testbox_builds_with_verify_tests_incremental_setting(self):
        # The testbox mounts verify-test's disk, and the setting is part of every workspace crate's build hash.
        workflows = ROOT / ".github/workflows"
        steps = yaml.safe_load((workflows / "ci.yml").read_text())["jobs"]["verify-test"]["steps"]
        env = next(step.get("env", {}) for step in steps if "tools/ci/build_folder.sh" in step.get("run", ""))
        box = re.search(r"^ *incremental = (true|false)$", (workflows / "testbox.yml").read_text(), re.M).group(1)
        self.assertEqual(box == "true", env.get("BUILD_INCREMENTAL", "1") != "0")


if __name__ == "__main__":
    unittest.main()
