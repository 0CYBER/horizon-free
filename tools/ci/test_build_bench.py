"""Pure verdict/parse logic for the testbox build-bench helper (no box, no cargo).

The remote runner is tested by executing RUNNER_SRC in a subprocess against
a fixture git repo (with faked cargo/valgrind executables) and asserting on
its records and filesystem effects -- never on source substrings, so a
reworded message stays green while a syntax/runtime error goes red.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path
from unittest import mock

from tools.ci import build_bench
from tools.ci.build_bench import (
    RUNNER_SRC,
    branch_from_synced_tree,
    build_report,
    cargo_argv,
    download,
    exit_code_for,
    find_sha_mismatches,
    instruction_verdict,
    pair_order,
    parse_callgrind_ir,
    parse_jsonl,
    setup_command,
    stop_box,
    summarize,
)


def run(pair, side, seconds, **extra):
    rec = {"type": "run", "phase": "cargo", "pair": pair, "side": side,
           "seconds": seconds, "exit_code": 0}
    rec.update(extra)
    return rec


def pairs(base_secs, branch_secs):
    return [r for pair, (b, c) in enumerate(zip(base_secs, branch_secs))
            for r in (run(pair, "base", b), run(pair, "branch", c))]


class PairOrderTest(unittest.TestCase):
    def test_alternates_both_orders(self):
        self.assertEqual(pair_order(0), ["base", "branch"])
        self.assertEqual(pair_order(1), ["branch", "base"])
        self.assertEqual(pair_order(2), ["base", "branch"])
        self.assertEqual(pair_order(3), ["branch", "base"])


class CargoArgvTest(unittest.TestCase):
    def test_step_mapping(self):
        self.assertEqual(cargo_argv("check", "horizon-core", timings=False),
                         ["cargo", "check", "-p", "horizon-core"])
        self.assertEqual(cargo_argv("check", "horizon-core"),
                         ["cargo", "check", "-p", "horizon-core", "--timings"])
        self.assertEqual(cargo_argv("build", "horizon-core", "horizon-server", timings=False),
                         ["cargo", "build", "-p", "horizon-core", "--bin", "horizon-server"])
        self.assertEqual(cargo_argv("test-no-run", "horizon-core", timings=False),
                         ["cargo", "test", "-p", "horizon-core", "--no-run"])
        self.assertEqual(cargo_argv("clippy", "horizon-core", timings=False),
                         ["cargo", "clippy", "-p", "horizon-core"])

    def test_unknown_step_rejected(self):
        with self.assertRaises(ValueError):
            cargo_argv("bench", "horizon-core")


class VerdictTest(unittest.TestCase):
    def report(self, records, **meta):
        return build_report({"valgrind_small": False, **meta}, records)

    def test_win_requires_four_pairs_all_branch_faster(self):
        report = self.report(pairs([10, 10, 10, 10], [9, 9, 9, 9]))
        self.assertEqual(report["verdict"], "win")
        self.assertEqual(report["pairs_total"], 4)
        self.assertEqual(report["pairs_branch_faster"], 4)
        self.assertTrue(report["all_pairs_branch_faster"])
        self.assertEqual(report["medians"]["improvement_seconds"], 1)
        self.assertEqual(report["medians"]["improvement_pct"], 10.0)
        # Improvement of 1s does not beat a 0s spread? spread is 0, so it does.
        self.assertTrue(report["medians"]["beyond_within_spread"])

    def test_three_pairs_all_faster_is_only_exploratory(self):
        report = self.report(pairs([10, 10, 10], [9, 8, 9]))
        self.assertEqual(report["verdict"], "exploratory-win")
        self.assertTrue(report["all_pairs_branch_faster"])

    def test_one_slow_pair_is_no_win_even_with_better_median(self):
        report = self.report(pairs([10, 10, 10, 10], [9, 9, 11, 9]))
        self.assertEqual(report["verdict"], "no-win")
        self.assertEqual(report["pairs_branch_faster"], 3)
        self.assertFalse(report["all_pairs_branch_faster"])

    def test_identical_sides_are_no_win(self):
        report = self.report(pairs([10, 11, 10, 11], [10, 11, 10, 11]))
        self.assertEqual(report["verdict"], "no-win")
        self.assertEqual(report["medians"]["within_spread_max"], 1)

    def test_improvement_inside_spread_is_not_beyond_spread(self):
        report = self.report(pairs([10, 14, 10, 14], [9, 13, 9, 13]))
        self.assertEqual(report["verdict"], "win")  # every pair faster
        self.assertFalse(report["medians"]["beyond_within_spread"])  # median diff 1 < spread 4

    def test_warmup_and_failed_runs_do_not_count_as_pairs(self):
        records = pairs([10, 10], [9, 9]) + [
            {"type": "run", "phase": "warmup", "pair": None, "side": "base", "seconds": 99, "exit_code": 0},
        ]
        report = self.report(records)
        self.assertEqual(report["pairs_total"], 2)
        self.assertEqual(report["medians"]["base_seconds"], 10)

    def test_failed_cargo_run_is_invalid(self):
        records = pairs([10, 10, 10, 10], [9, 9, 9, 9])
        records[1] = {**records[1], "exit_code": 101}
        report = self.report(records)
        self.assertEqual(report["verdict"], "invalid")
        self.assertEqual(exit_code_for(report), 4)

    def test_failed_warmup_is_invalid_even_when_timed_pairs_win(self):
        records = pairs([10, 10, 10, 10], [9, 9, 9, 9]) + [
            {"type": "run", "phase": "warmup", "pair": None, "side": "base",
             "seconds": 99, "exit_code": 101},
        ]
        report = self.report(records)
        self.assertEqual(report["verdict"], "invalid")
        self.assertEqual(exit_code_for(report), 4)
        self.assertEqual(report["failed_runs"][0]["phase"], "warmup")

    def test_incomplete_requested_pairs_cannot_win(self):
        # A truncated snapshot keeps only the faster pairs; the missing
        # fourth pair must not let the verdict become a win.
        report = self.report(pairs([10, 10, 10], [9, 9, 9]), pairs_requested=4)
        self.assertEqual(report["verdict"], "runner-error")
        self.assertEqual(exit_code_for(report), 2)
        self.assertIn("3 of 4 requested pairs", report["runner_errors"][0])

    def test_no_runs_is_insufficient(self):
        self.assertEqual(self.report([])["verdict"], "insufficient")

    def test_binary_sha_repeats_must_agree_per_side(self):
        records = pairs([10, 10], [9, 9])
        records[0]["binary_sha256"] = records[2]["binary_sha256"] = "aaa"
        records[1]["binary_sha256"] = records[3]["binary_sha256"] = "bbb"
        self.assertEqual(find_sha_mismatches(records), [])
        records[2]["binary_sha256"] = "ccc"
        mismatches = find_sha_mismatches(records)
        self.assertEqual(mismatches, [{"side": "base", "sha256": ["aaa", "ccc"]}])
        report = self.report(records)
        self.assertEqual(report["verdict"], "invalid")
        self.assertEqual(report["binary_sha256"]["branch"], ["bbb"])


class RunnerErrorTest(unittest.TestCase):
    def report(self, records, **meta):
        return build_report({"valgrind_small": False, **meta}, records)

    def test_runner_exception_is_runner_error_not_invalid(self):
        records = pairs([10, 10], [9, 9]) + [
            {"type": "error", "error_kind": "runner-error",
             "error": "RuntimeError: clone for wt-base failed"}]
        report = self.report(records)
        self.assertEqual(report["verdict"], "runner-error")
        self.assertEqual(report["runner_errors"], ["RuntimeError: clone for wt-base failed"])
        self.assertEqual(exit_code_for(report), 2)

    def test_runner_error_beats_sha_invalid(self):
        records = pairs([10, 10], [9, 9])
        records[0]["binary_sha256"] = records[2]["binary_sha256"] = "aaa"
        records[1]["binary_sha256"] = "bbb"
        records[3]["binary_sha256"] = "ccc"  # branch repeats disagree -> invalid on its own
        records.append({"type": "error", "error": "RuntimeError: box died"})
        self.assertEqual(self.report(records)["verdict"], "runner-error")

    def test_failed_cargo_stays_invalid_not_runner_error(self):
        records = pairs([10, 10], [9, 9])
        records[1] = {**records[1], "exit_code": 101}
        self.assertEqual(self.report(records)["verdict"], "invalid")

    def test_sync_dir_resolved_from_setup_stage(self):
        records = [{"type": "stage", "stage": "setup",
                    "sync_dir": "/home/runner/_work/horizon/horizon"}] + pairs([10], [9])
        report = self.report(records)
        self.assertEqual(report["sync_dir_resolved"], "/home/runner/_work/horizon/horizon")
        self.assertNotEqual(report["sync_dir_resolved"], "/home/runner")

    def test_summarize_tolerates_empty_medians(self):
        text = summarize({"verdict": "runner-error", "medians": {}, "errors": [{"error": "boom"}]})
        self.assertIn("runner-error", text)
        self.assertIn("boom", text)


class InstructionCountTest(unittest.TestCase):
    def test_callgrind_summary_parse(self):
        # Standard callgrind layout: event names and summary costs are
        # separate lines, one cost per event in order.
        self.assertEqual(parse_callgrind_ir("events: Ir\nsummary: 1,234,567\n"), 1234567)
        self.assertEqual(parse_callgrind_ir("events: Ir Dr Dw\nsummary: 100 200 300\n"), 100)
        self.assertEqual(parse_callgrind_ir("events: Dr Ir\nsummary: 200 100\n"), 100)

    def test_cachegrind_parse(self):
        self.assertEqual(parse_callgrind_ir("total Ir refs:        42\n"), 42)
        self.assertEqual(parse_callgrind_ir("I   refs:      7\n"), 7)

    def test_unparseable_is_none(self):
        self.assertIsNone(parse_callgrind_ir("nothing here\n"))

    def test_instruction_verdict(self):
        self.assertEqual(instruction_verdict(100, 90), "instruction-win")
        self.assertEqual(instruction_verdict(100, 100), "instruction-no-win")
        self.assertEqual(instruction_verdict(100, 110), "instruction-no-win")
        self.assertEqual(instruction_verdict(None, 90), "valgrind-missing")
        self.assertEqual(instruction_verdict(100, None), "valgrind-missing")

    def test_valgrind_report_uses_ir_totals_not_seconds(self):
        records = [
            {"type": "valgrind", "side": "base", "ir_total": 1000},
            {"type": "valgrind", "side": "branch", "ir_total": 900},
        ]
        report = build_report({"valgrind_small": True}, records)
        self.assertEqual(report["verdict"], "instruction-win")
        self.assertEqual(report["valgrind_ir"], {"base": 1000, "branch": 900})

    def test_failed_valgrind_run_is_invalid_not_instruction_verdict(self):
        records = [
            {"type": "valgrind", "side": "base", "ir_total": 1000, "exit_code": 101},
            {"type": "valgrind", "side": "branch", "ir_total": 900, "exit_code": 0},
        ]
        report = build_report({"valgrind_small": True}, records)
        self.assertEqual(report["verdict"], "invalid")
        self.assertEqual(exit_code_for(report), 4)


class ParseJsonlTest(unittest.TestCase):
    def test_skips_chatter_and_torn_last_line(self):
        text = ("Changes synced in 1ms (remote-fetch)\n"
                '{"type": "run", "pair": 0}\n'
                'not json at all\n'
                '{"type": "run", "pair": 1}\n'
                '{"type": "run", "pair": 2')  # torn while mid-write
        self.assertEqual([r["pair"] for r in parse_jsonl(text)], [0, 1])


class SetupCommandTest(unittest.TestCase):
    def test_launches_detached_runner_with_config(self):
        cmd = setup_command("run-1", {"run_id": "run-1", "pairs": 2})
        self.assertIn("nohup python3", cmd)
        self.assertIn("BB_LAUNCHED", cmd)
        # The synced checkout is the runner's clone source; it must be passed
        # explicitly (the runner itself is launched from $HOME).
        self.assertIn("BB_SYNC=$PWD", cmd)
        self.assertIn('"$BB_SYNC"', cmd)
        self.assertIn('"run_id": "run-1"', cmd)
        self.assertIn("runner.py", cmd)

    def test_sync_captured_before_cd_home(self):
        cmd = setup_command("run-1", {"run_id": "run-1"})
        # Capture happens while still in the synced checkout, before the
        # cd $HOME that used to make SYNC=/home/runner.
        self.assertLess(cmd.index("BB_SYNC=$PWD"), cmd.index("cd $HOME"))
        self.assertIn("$HOME/_work/horizon/horizon", cmd)  # explicit fallback

    def test_explicit_sync_dir_threaded_literally(self):
        cmd = setup_command("run-1", {"run_id": "run-1"},
                            sync_dir="/home/runner/_work/horizon/horizon")
        self.assertIn("BB_SYNC=/home/runner/_work/horizon/horizon", cmd)
        self.assertNotIn("BB_SYNC=$PWD", cmd)
        self.assertLess(cmd.index("BB_SYNC="), cmd.index("cd $HOME"))


    @unittest.skipUnless(shutil.which("bash") and shutil.which("setsid"), "runs the box's own shell line")
    def test_launch_is_only_confirmed_after_every_step(self):
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            (home / "bin").mkdir()
            python = home / "bin/python3"
            starts = '#!/bin/sh\necho "$@" > "$HOME/started" && touch "${1%/*}/started"\n'
            python.write_text(starts)
            python.chmod(0o755)

            def launch():
                return subprocess.run([shutil.which("bash"), "-c", setup_command("run-1", {"run_id": "run-1"})],
                                      cwd=home, env={**os.environ, "HOME": folder,
                                                     "PATH": f"{home / 'bin'}{os.pathsep}{os.environ['PATH']}"},
                                      capture_output=True, text=True, timeout=30)

            (home / "bb").write_text("in the way")
            refused = launch()
            self.assertNotIn("BB_LAUNCHED", refused.stdout)
            self.assertNotEqual(refused.returncode, 0)
            (home / "bb").unlink()
            (home / "bb/run-1/config.json").mkdir(parents=True)  # the second file can't be written either
            self.assertNotIn("BB_LAUNCHED", launch().stdout)
            self.assertFalse((home / "started").exists())
            (home / "bb/run-1/config.json").rmdir()
            # No output to open, or a runner that ends before it says anything: refused at once, not after the wait.
            (home / "bb/run-1/runner.log").mkdir()
            for script in (starts, "#!/bin/sh\necho broken >&2\nexit 1\n"):
                python.write_text(script)
                begun = time.monotonic()
                refused = launch()
                self.assertLess(time.monotonic() - begun, build_bench.LAUNCH_WAIT / 2)
                self.assertNotIn("BB_LAUNCHED", refused.stdout)
                self.assertNotEqual(refused.returncode, 0)
                self.assertIn("the runner did not start", refused.stderr)
                self.assertFalse((home / "started").exists())
                if (home / "bb/run-1/runner.log").is_dir():
                    (home / "bb/run-1/runner.log").rmdir()
            self.assertIn("broken", refused.stderr)
            # One that hangs before it says so is given up on after the wait, and stopped.
            python.write_text('#!/bin/sh\necho $$ > "$HOME/pid"\nexec sleep 60\n')
            with mock.patch.object(build_bench, "LAUNCH_WAIT", 1):
                self.assertNotIn("BB_LAUNCHED", launch().stdout)
            with self.assertRaises(ProcessLookupError):
                for _ in range(100):
                    os.kill(int((home / "pid").read_text()), 0)
                    time.sleep(0.05)
            python.write_text(starts)
            self.assertEqual(launch().stdout.strip(), "BB_LAUNCHED")
            self.assertIn("runner.py", (home / "started").read_text())
            self.assertEqual((home / "bb/run-1/runner.py").read_text(), RUNNER_SRC.rstrip() + "\n")
            self.assertEqual(json.loads((home / "bb/run-1/config.json").read_text()), {"run_id": "run-1"})


    @unittest.skipUnless(shutil.which("bash") and shutil.which("setsid"), "runs the box's own shell line")
    def test_the_real_runner_confirms_its_own_start(self):
        with tempfile.TemporaryDirectory() as folder:
            launched = subprocess.run([shutil.which("bash"), "-c", setup_command("run-1", {"run_id": "run-1"})],
                                      cwd=folder, env={**os.environ, "HOME": folder}, capture_output=True, text=True,
                                      timeout=60)
            self.assertEqual(launched.stdout.strip(), "BB_LAUNCHED", launched.stderr)
            # There is no checkout here, so it ends by itself; the folder goes only after that.
            deadline = time.monotonic() + 20
            while not (Path(folder) / "bb/run-1/done").exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertIn("runner started", (Path(folder) / "bb/run-1/runner.log").read_text())
            self.assertIn("not the synced checkout", (Path(folder) / "bb/run-1/results.jsonl").read_text())


class RunnerBehaviourTest(unittest.TestCase):
    """Execute RUNNER_SRC (faked cargo/valgrind, fixture repo) and assert
    on its JSONL records and the trees it leaves behind."""

    @staticmethod
    def _git(repo, *args):
        subprocess.run(["git", "-C", str(repo), *args], check=True,
                       capture_output=True, text=True)

    @classmethod
    def _commit_all(cls, repo, message):
        cls._git(repo, "add", "-A")
        cls._git(repo, "-c", "user.name=Test", "-c",
                 "user.email=test@example.com", "commit", "-qm", message)
        return subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "HEAD^{commit}"],
            check=True, capture_output=True, text=True).stdout.strip()

    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory()
        cls.root = Path(cls._tmp.name)
        cls.sync = cls.root / "sync"
        cls.sync.mkdir()
        (cls.sync / "Cargo.toml").write_text('[package]\nname = "x"\n')
        (cls.sync / "file.txt").write_text("base\n")
        cls._git(cls.sync, "init", "-q")
        cls.base_sha = cls._commit_all(cls.sync, "base")
        (cls.sync / "file.txt").write_text("branch\n")
        cls.branch_sha = cls._commit_all(cls.sync, "branch")
        # Dirty edits the rsynced copies carry into both destinations.
        (cls.sync / "file.txt").write_text("dirty\n")
        (cls.sync / "untracked.txt").write_text("untracked\n")

    @classmethod
    def tearDownClass(cls):
        cls._tmp.cleanup()

    def _run_runner(self, name, sync=None, extra_env=None, **cfg_overrides):
        home = self.root / f"home-{name}"
        home.mkdir(parents=True)
        cfg = {
            "run_id": f"run-{name}", "pairs": 1, "cold": False,
            "timings": False, "bin": None, "valgrind_small": False,
            "base_sha": self.base_sha, "branch_sha": self.branch_sha,
            "overlay_dirty": False, "branch_from_synced": False,
            "clean_argv": [sys.executable, "-c", "pass"],
            "cargo_argv": [sys.executable, "-c", "pass"],
            "valgrind_cargo_argv": [sys.executable, "-c", "pass"],
        }
        cfg.update(cfg_overrides)
        cfg_path = self.root / f"cfg-{name}.json"
        cfg_path.write_text(json.dumps(cfg))
        env = dict(os.environ)
        env["HOME"] = str(home)
        env.update(extra_env or {})
        subprocess.run([sys.executable, "-c", RUNNER_SRC, str(cfg_path),
                        str(sync or self.sync)],
                       env=env, check=True, capture_output=True,
                       text=True, timeout=180)
        results = home / "bb" / cfg["run_id"] / "results.jsonl"
        self.assertTrue(results.is_file(), f"runner wrote no records for {name}")
        return home, parse_jsonl(results.read_text())

    @staticmethod
    def _errors(records):
        return [r for r in records if r.get("type") == "error"]

    def _require_runner_disk_headroom(self):
        # The runner refuses to start with <15GB free (what a real bench
        # box needs); these fixture executions run on the same filesystem,
        # so skip where that headroom is absent instead of failing on it.
        # The sync-dir refusal test needs no headroom: it fires first.
        if shutil.disk_usage(self.root).free < 15e9:
            self.skipTest("less than 15GB free; runner would refuse to start")

    def test_runner_refuses_unchecked_sync_dir(self):
        empty = self.root / "not-a-checkout"
        empty.mkdir()
        home, records = self._run_runner("refuse", sync=empty)
        errors = self._errors(records)
        self.assertEqual(len(errors), 1)
        self.assertEqual(errors[0].get("error_kind"), "runner-error")
        self.assertFalse((home / "wt-base").exists())
        self.assertFalse((home / "wt-branch").exists())

    def test_runner_resets_copies_to_commits_and_cleans_untracked(self):
        self._require_runner_disk_headroom()
        # A plain checkout would preserve the dirty synced edits in both
        # copies; the base build must see only committed base content and
        # the branch build only committed branch content (no overlay here).
        home, records = self._run_runner("reset")
        self.assertEqual(self._errors(records), [])
        self.assertEqual((home / "wt-base" / "file.txt").read_text(), "base\n")
        self.assertFalse((home / "wt-base" / "untracked.txt").exists())
        self.assertEqual((home / "wt-branch" / "file.txt").read_text(), "branch\n")
        self.assertFalse((home / "wt-branch" / "untracked.txt").exists())

    @unittest.skipUnless(shutil.which("rsync"), "rsync required for dirty overlay")
    def test_runner_applies_dirty_overlay_to_branch_only(self):
        self._require_runner_disk_headroom()
        home, records = self._run_runner("overlay", overlay_dirty=True)
        self.assertEqual(self._errors(records), [])
        self.assertEqual((home / "wt-base" / "file.txt").read_text(), "base\n")
        self.assertFalse((home / "wt-base" / "untracked.txt").exists())
        self.assertEqual((home / "wt-branch" / "file.txt").read_text(), "dirty\n")
        self.assertEqual((home / "wt-branch" / "untracked.txt").read_text(),
                         "untracked\n")

    @unittest.skipUnless(shutil.which("rsync"),
                         "synced-tree fallback requires the rsync copy path")
    def test_runner_builds_synced_tree_for_unpushed_branch_sha(self):
        self._require_runner_disk_headroom()
        # The branch SHA exists nowhere on the box (unpushed HEAD); with
        # branch_from_synced the synced copy's content is built as-is.
        bogus = "0" * 40
        home, records = self._run_runner(
            "unpushed", branch_sha=bogus, branch_from_synced=True)
        self.assertEqual(self._errors(records), [])
        self.assertEqual((home / "wt-branch" / "file.txt").read_text(), "dirty\n")
        self.assertTrue(any(r.get("type") == "run" for r in records))
        # Without the flag the same SHA must fail loudly, before any run.
        _, strict = self._run_runner("unpushed-strict", branch_sha=bogus)
        self.assertEqual(len(self._errors(strict)), 1)
        self.assertFalse(any(r.get("type") == "run" for r in strict))

    def test_a_failed_cargo_clean_stops_the_bench(self):
        self._require_runner_disk_headroom()
        _, records = self._run_runner("clean-fails", clean_argv=[sys.executable, "-c", "print('locked'); exit(3)"])
        errors = self._errors(records)
        self.assertEqual([error["error_kind"] for error in errors], ["runner-error"])
        self.assertIn("cargo clean of base before warmup failed: locked", errors[0]["error"])
        self.assertFalse(any(r.get("type") == "run" for r in records))

    def test_branch_from_synced_tree_only_for_unpushed_head(self):
        repo = self.root / "mini"
        repo.mkdir()
        (repo / "Cargo.toml").write_text('[package]\nname = "x"\n')
        self._git(repo, "init", "-q")
        sha = self._commit_all(repo, "only commit")
        # HEAD is that commit and no remote-tracking ref contains it.
        self.assertTrue(branch_from_synced_tree(repo, sha))
        # A different (bogus) branch SHA is not HEAD: never synced-tree.
        self.assertFalse(branch_from_synced_tree(repo, "0" * 40))
        # Once a remote-tracking ref contains HEAD, it is pushed.
        self._git(repo, "update-ref", "refs/remotes/origin/main", sha)
        self.assertFalse(branch_from_synced_tree(repo, sha))

    def test_cold_mode_wipes_both_targets_before_every_pair(self):
        self._require_runner_disk_headroom()
        # --cold must wipe BOTH sides' target dirs at the start of every
        # pair (not just pair 0): the fake cargo records whether a sentinel
        # from an earlier run survives into each timed run.
        cargo_log = self.root / "cold-cargo.log"
        clean_log = self.root / "cold-clean.log"
        marker_code = textwrap.dedent("""\
            import os
            from pathlib import Path
            target = Path(os.environ["CARGO_TARGET_DIR"])
            target.mkdir(parents=True, exist_ok=True)
            sentinel = target / "sentinel"
            with open(os.environ["BB_CARGO_LOG"], "a") as fh:
                fh.write(("present" if sentinel.exists() else "absent") + chr(10))
            sentinel.write_text("x")
            """)
        clean_code = (
            "import os; "
            "open(os.environ['BB_CLEAN_LOG'], 'a').write('clean' + chr(10))"
        )
        _, records = self._run_runner(
            "cold", cold=True, pairs=2,
            cargo_argv=[sys.executable, "-c", marker_code],
            clean_argv=[sys.executable, "-c", clean_code],
            extra_env={"BB_CARGO_LOG": str(cargo_log),
                       "BB_CLEAN_LOG": str(clean_log)})
        self.assertEqual(self._errors(records), [])
        # 2 pairs x 2 sides, each timed run cold -- including pair 1.
        self.assertEqual(cargo_log.read_text().splitlines(), ["absent"] * 4)
        # Cold timed runs skip the per-run cargo clean entirely.
        self.assertFalse(clean_log.exists())

    def test_valgrind_runner_traces_compiler_children(self):
        self._require_runner_disk_headroom()
        # The fake valgrind records the argv it is invoked with; cargo runs
        # rustc as a child process, so the trace must follow exec'd children.
        fakebin = self.root / "fakebin"
        fakebin.mkdir()
        valgrind_log = self.root / "valgrind.log"
        fake = fakebin / "valgrind"
        fake.write_text(textwrap.dedent(f"""\
            #!{sys.executable}
            import json
            import os
            import sys
            from pathlib import Path
            with open(os.environ["BB_VALGRIND_LOG"], "a") as fh:
                fh.write(json.dumps(sys.argv[1:]) + chr(10))
            for arg in sys.argv[1:]:
                if arg.startswith("--callgrind-out-file="):
                    out = arg.split("=", 1)[1].replace(".%p", ".123")
                    Path(out).write_text(
                        "events: Ir" + chr(10) + "summary: 42" + chr(10))
            """))
        fake.chmod(0o755)
        env = {"BB_VALGRIND_LOG": str(valgrind_log),
               "PATH": f"{fakebin}:{os.environ['PATH']}"}
        _, records = self._run_runner("valgrind", valgrind_small=True,
                                      extra_env=env)
        self.assertEqual(self._errors(records), [])
        calls = [json.loads(line)
                 for line in valgrind_log.read_text().splitlines()]
        self.assertEqual(len(calls), 2)  # one per side
        for argv in calls:
            self.assertIn("--trace-children=yes", argv)
            self.assertIn("--tool=callgrind", argv)
        ir = {r["side"]: r["ir_total"] for r in records
              if r.get("type") == "valgrind"}
        self.assertEqual(ir, {"base": 42, "branch": 42})


class BoxHelperFailureTest(unittest.TestCase):
    def test_download_and_stop_failures_return_false_not_raise(self):
        # finish() writes the report only after these calls; a raised
        # TimeoutExpired must degrade to False so the report is persisted.
        with mock.patch.object(build_bench.subprocess, "run",
                               side_effect=subprocess.TimeoutExpired("blacksmith", 300)):
            self.assertFalse(download(build_bench.Path("."), "tbx_x", "remote", build_bench.Path("local")))
            self.assertFalse(stop_box(build_bench.Path("."), "tbx_x"))


if __name__ == "__main__":
    unittest.main()
