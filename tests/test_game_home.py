"""A tool or harness that starts the game must not write into a real player's folders.

The game logs into HORIZON_HOME and falls back to the player's own game folder when it is unset, so every
spawn goes through lab.game_env, which sets fresh scratch folders. This test fails for a script in tools/
that starts the game (or horizon-ctl, the launcher or the dedicated server) without it."""

import ast
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from tools import lab
from tests.environment import patched_environment

TOOLS = Path(lab.ROOT) / "tools"

# Strings that mean "this script starts the game": a binary a harness runs, or the audio switch every game run sets.
SPAWN_MARKERS = {
    "HORIZON_NO_AUDIO", "horizon-ctl", "horizon-ctl.exe", "horizon-server", "horizon-server.exe",
    "horizon-client.exe", "release/horizon-client", "fast/horizon-client", "debug/horizon-client",
}

# Scripts that mention those strings without starting a game themselves, and why.
EXEMPT = {
    "lab.py": "defines game_env",
    "parity.py": "runs the harnesses and gives each its own HORIZON_HOME",
    "vanilla_coverage.py": "runs the harnesses and gives each its own HORIZON_HOME",
    "package_native_client.py": "packs the binaries into an archive",
    "build_release.py": "builds and packs the release",
    "release_train.py": "release bookkeeping",
    "rust_changes.py": "names Rust test inputs for CI selection, starts no game",
    "pr_ready.py": "runs cargo checks and parity.py",
    "fast_bins.py": "names the packages and binaries harnesses build, starts no game",
    "test_scope.py": "names the crates a pull request's tests cover, starts no game",
    "test_build_bench.py": "checks Cargo argument construction only, starts no game",
    "test_friends_integration_parity.py": "builds binaries; test_friends.Game isolates every game through integration_env",
    "test_management_protocol_parity.py": "starts both servers through server_bench.Server, which uses lab.game_env",
    "test_item_use_order_parity.py": "starts servers through test_server_knockback_parity.run_side; its Server uses game_environment",
    "test_bed_explosion_parity.py": "starts servers through test_server_knockback_parity.run_side; its Server uses game_environment",
    "port_harness.py": "ports Java code, starts no game",
    "native_dylib_probe.py": "builds the game's executable to read its imports; runs only probe fixtures, never the game",
    "profile_client_e2e.py": "starts its games through agent_control_e2e.scratch, which uses game_env",
}


def constants(tree):
    """Every string in a script that is a whole literal or a keyword name (docstrings are longer text)."""
    for node in ast.walk(tree):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            yield node.value
        elif isinstance(node, ast.keyword) and node.arg:
            yield node.arg


def uses_game_env(tree):
    """The script calls lab.game_env, or starts its servers through test_dedicated_server_parity.Server, which does."""
    return any(isinstance(node, ast.Attribute) and node.attr == "game_env"
               or isinstance(node, ast.Name) and node.id == "game_env"
               or isinstance(node, ast.ImportFrom) and (node.module or "").endswith("test_dedicated_server_parity")
               for node in ast.walk(tree))


def sets_audio_by_hand(tree):
    return "HORIZON_NO_AUDIO" in set(constants(tree))


class GameEnvTests(unittest.TestCase):
    def test_gives_every_game_scratch_folders(self):
        with patched_environment({}, clear=False):
            for key in ("HORIZON_HOME", "HORIZON_LAUNCHER_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"):
                os.environ.pop(key, None)
            first, second = lab.game_env(), lab.game_env()
        self.assertEqual(first["HORIZON_NO_AUDIO"], "1")
        self.assertEqual(first["HORIZON_LAUNCHER_NO_SELF_UPDATE"], "1")
        for key in ("HORIZON_HOME", "HORIZON_LAUNCHER_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"):
            self.assertTrue(Path(first[key]).is_dir(), key)
            self.assertNotEqual(first[key], second[key], key)

    def test_gives_spawned_threads_a_16_mib_minimum_stack_unless_the_caller_set_one(self):
        with patched_environment({}, clear=False):
            os.environ.pop("RUST_MIN_STACK", None)
            self.assertEqual(lab.game_env()["RUST_MIN_STACK"], "16777216")
            self.assertEqual(lab.game_env({"RUST_MIN_STACK": "33554432"})["RUST_MIN_STACK"], "33554432")
            os.environ["RUST_MIN_STACK"] = "67108864"
            self.assertEqual(lab.game_env()["RUST_MIN_STACK"], "67108864")
            self.assertEqual(lab.game_env(RUST_MIN_STACK="4194304")["RUST_MIN_STACK"], "4194304")

    def test_keeps_the_callers_folders(self):
        with tempfile.TemporaryDirectory() as temp:
            env = lab.game_env({"PATH": "x", "HORIZON_HOME": "/from/base"}, HORIZON_LAUNCHER_HOME=Path(temp), A=1)
        self.assertEqual(env["HORIZON_HOME"], "/from/base")
        self.assertEqual(env["HORIZON_LAUNCHER_HOME"], temp)
        self.assertEqual((env["PATH"], env["A"]), ("x", "1"))

    def test_does_not_touch_the_process_environment(self):
        before = dict(os.environ)
        lab.game_env()
        self.assertEqual(dict(os.environ), before)


class SpawnerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Keep immutable detector results, not the corpus's large ASTs. A new
        # suite reparses every file; there is no process-global cache of edits.
        scripts = []
        for path in sorted(TOOLS.rglob("*.py")):
            if path.name in EXEMPT:
                continue
            tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
            starts_game = bool(SPAWN_MARKERS & set(constants(tree)))
            scripts.append((path, starts_game, uses_game_env(tree), sets_audio_by_hand(tree)))
        cls.scripts = tuple(scripts)

    def test_every_script_that_starts_the_game_uses_game_env(self):
        offenders = []
        for path, starts_game, game_env, _ in self.scripts:
            if starts_game and not game_env:
                offenders.append(str(path.relative_to(lab.ROOT)))
        self.assertEqual(offenders, [], "these start the game without lab.game_env (HORIZON_HOME falls back to a "
                                        "real player's folder); use it, or list the script in EXEMPT")

    def test_nobody_sets_the_audio_switch_by_hand(self):
        offenders = [str(path.relative_to(lab.ROOT)) for path, _, _, audio_by_hand in self.scripts
                     if audio_by_hand]
        self.assertEqual(offenders, [], "set it through lab.game_env, which also gives the game scratch folders")


class SpawnerDetectorTests(unittest.TestCase):
    def test_snapshot_checks_both_rules_and_refreshes_between_suites(self):
        class FixtureSpawnerTests(SpawnerTests):
            pass

        with tempfile.TemporaryDirectory(dir=lab.ROOT) as temp:
            tools = Path(temp)
            script = tools / "nested" / "spawn.py"
            script.parent.mkdir()
            # Exercise the real file scanner, not mocked detector results. Each
            # suite includes setUpClass and must see the latest file contents.
            cases = (
                ("lab.game_env(); run('horizon-ctl')", set()),
                ("run('horizon-ctl')", {"test_every_script_that_starts_the_game_uses_game_env"}),
                ("lab.game_env(); env['HORIZON_NO_AUDIO'] = '1'",
                 {"test_nobody_sets_the_audio_switch_by_hand"}),
                ("lab.game_env(); run('horizon-ctl')", set()),
            )
            # An exempt file still stays exempt, including in subdirectories.
            (script.parent / "lab.py").write_text("run('horizon-ctl')", encoding="utf-8")
            with mock.patch(__name__ + ".TOOLS", tools):
                for source, expected in cases:
                    script.write_text(source, encoding="utf-8")
                    result = unittest.TestResult()
                    unittest.defaultTestLoader.loadTestsFromTestCase(FixtureSpawnerTests).run(result)
                    self.assertEqual(result.errors, [])
                    self.assertEqual(result.testsRun, 2)
                    self.assertEqual({test._testMethodName for test, _ in result.failures}, expected)


if __name__ == "__main__":
    unittest.main()
