import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tests.environment import patched_environment
from tools import port_harness as harness

JAVAC = """/x/mods/horizon/src/test/java/dev/horizonlab/parity/ParityData.java:45: error: cannot find symbol
  symbol:   variable WORLD
  location: class RegistryLayer
1 error
"""


def state(**statuses):
    return {"harnesses": {name.replace("_1", "#1"): {"status": status} for name, status in statuses.items()}}


class ClassifyTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.logs = Path(self.directory.name)
        (self.logs / "food.log").write_text(JAVAC)
        (self.logs / "food_extra.log").write_text("not food's log")
        (self.logs / "light.log").write_text("first difference at (3, 64, 2)")

    def tearDown(self):
        self.directory.cleanup()

    def test_pass_oracle_fail_and_new(self):
        now = state(food="fail", light="fail", mob_ai="fail", move="pass", move_1="fail")
        baseline = state(food="pass", light="pass", mob_ai="fail", move="pass")
        found = harness.classify(now, self.logs, baseline)
        self.assertEqual(found["food"], {"status": "oracle", "baseline": "pass", "new": True, "compile_errors": [
            "ParityData.java:45: cannot find symbol: variable WORLD (class RegistryLayer)"]})
        self.assertEqual(found["light"], {"status": "fail", "baseline": "pass", "new": True})
        self.assertEqual(found["mob_ai"], {"status": "fail", "baseline": "fail", "new": False})
        self.assertEqual(found["move"]["status"], "fail")  # one shard failed
        self.assertEqual(harness.summary(found), {"pass": 0, "oracle": 1, "fail": 3, "new": 3, "known": 1})

    def test_without_a_baseline_every_failure_is_new(self):
        found = harness.classify(state(light="fail", food="pass"), self.logs)
        self.assertTrue(found["light"]["new"])
        self.assertFalse(found["food"]["new"])

    def test_named_harnesses_only(self):
        self.assertEqual(list(harness.classify(state(light="fail", food="pass"), self.logs, names=["food"])), ["food"])

    def test_named_shards_use_their_own_baselines_and_logs(self):
        now = {"harnesses": {"datafix#1": {"status": "pass"}, "datafix#2": {"status": "fail"},
                             "food": {"status": "pass"}}}
        baseline = {"harnesses": {"datafix#1": {"status": "fail"}, "datafix#2": {"status": "pass"},
                                  "food": {"status": "pass"}}}
        (self.logs / "datafix#1.log").write_text(JAVAC)
        (self.logs / "datafix#2.log").write_text("first mismatch")
        failed = {"status": "fail", "baseline": "pass", "new": True}
        passed = {"status": "pass", "baseline": "fail", "new": False}
        self.assertEqual(harness.classify(now, self.logs, baseline, ["datafix#2"]), {"datafix#2": failed})
        self.assertEqual(harness.classify(now, self.logs, baseline, ["datafix#1"]), {"datafix#1": passed})
        selected = harness.classify(now, self.logs, baseline, ["datafix#1", "datafix#2", "food"])
        self.assertEqual(selected, {"datafix#1": passed, "datafix#2": failed,
                                    "food": {"status": "pass", "baseline": "pass", "new": False}})
        self.assertEqual(harness.summary(selected), {"pass": 2, "oracle": 0, "fail": 1, "new": 1, "known": 0})
        # The base alias still aggregates all shards, even when requested alongside one of them.
        base = harness.classify(now, self.logs, baseline, ["datafix"])
        self.assertEqual(base["datafix"]["status"], "oracle")
        self.assertEqual(base["datafix"]["baseline"], "fail")
        self.assertEqual(harness.classify(now, self.logs, baseline, ["datafix", "datafix#2"]), base)
        self.assertEqual(harness.classify(now, self.logs, baseline), {**base, "food": selected["food"]})
        # A compilation error in the selected shard is still an oracle failure.
        (self.logs / "datafix#2.log").write_text(JAVAC)
        oracle = harness.classify(now, self.logs, baseline, ["datafix#2"])["datafix#2"]
        self.assertEqual(oracle["status"], "oracle")
        self.assertTrue(oracle["new"])

    def test_logs_of_one_harness(self):
        (self.logs / "food#2.log").write_text("")
        self.assertEqual([p.name for p in harness.harness_logs(self.logs, "food")], ["food#2.log", "food.log"])



class RunTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.runner = self.root / ".local/parity-runner"
        self.runner.mkdir(parents=True)
        self.state = self.runner / "state.json"
        self.marker = self.runner / "last-run.json"
        self.log = self.root / ".local/port-regen/parity.log"
        self.state.write_text(json.dumps(state(alpha="pass", beta="pass")))
        self.marker.write_text(json.dumps({"run": "old-run", "failed": []}))
        (self.root / "tools").mkdir()
        (self.root / "tools/parity.py").write_text("""
import json
import os
from pathlib import Path
import sys

runner = Path(".local/parity-runner")
mode = Path("mode").read_text()
print("fixture mode: " + mode)
if mode == "early":
    sys.exit(2)
status = "fail" if mode in ("partial", "failure", "known") else "pass"
data = json.loads((runner / "state.json").read_text())
data["harnesses"]["alpha"]["status"] = status
(runner / "state.json").write_text(json.dumps(data))
if mode == "partial":
    sys.exit(2)
marker = runner / "last-run.json"
finished = {"run": os.environ.get("PARITY_RUN_ID"),
            "failed": ["alpha"] if status == "fail" else []}
if mode == "absent":
    marker.unlink()
elif mode == "malformed":
    marker.write_text("{bad")
elif mode == "shape":
    marker.write_text("[]")
elif mode == "bad-failed":
    marker.write_text(json.dumps(dict(finished, failed="alpha")))
elif mode == "missing-failed":
    marker.write_text(json.dumps({"run": finished["run"]}))
elif mode == "stale":
    pass
else:
    marker.write_text(json.dumps(finished))
sys.exit({"failure": 1, "contradictory": 1, "runner-error": 2}.get(mode, 0))
""")
        subprocess.run(["git", "init", "-q", str(self.root)], check=True)
        subprocess.run(["git", "-C", str(self.root), "-c", "user.name=Fixture",
                        "-c", "user.email=fixture@example.invalid", "commit", "-q", "--allow-empty",
                        "-m", "fixture"], check=True)
        (self.root / "research-lock.json").write_text(json.dumps({"minecraft": {"version": "test"}}))

    def run_candidate(self, mode, **kwargs):
        (self.root / "mode").write_text(mode)
        with patch.object(harness, "prepare_resources", return_value={"status": "ok"}):
            return harness.harnesses("test", self.root, self.root, **kwargs)

    def test_incomplete_or_invalid_runner_never_classifies_stale_state(self):
        for mode in ("early", "partial", "absent", "malformed", "shape", "bad-failed",
                     "missing-failed", "stale", "contradictory", "runner-error"):
            with self.subTest(mode=mode):
                self.marker.write_text(json.dumps({"run": "old-run", "failed": []}))
                with patched_environment({"PARITY_RUN_ID": "old-run"}):
                    with self.assertRaisesRegex(SystemExit, "parity.log"):
                        self.run_candidate(mode)
                self.assertIn("fixture mode: " + mode, self.log.read_text())

    def test_completed_runner_pass_failure_and_known_failure(self):
        previous_id = "old-run"
        for mode, status in (("pass", "pass"), ("failure", "fail"), ("known", "fail")):
            with self.subTest(mode=mode):
                with patched_environment({"PARITY_RUN_ID": previous_id}):
                    result = self.run_candidate(mode, names=["alpha"])
                self.assertEqual(list(result["harnesses"]), ["alpha"])
                self.assertEqual(result["harnesses"]["alpha"]["status"], status)
                run_id = json.loads(self.marker.read_text())["run"]
                self.assertTrue(run_id)
                self.assertNotEqual(run_id, previous_id)
                previous_id = run_id

    def test_candidate_alias_reports_driver_failure_even_on_reclassification(self):
        (self.root / "tools/test_phase_parity.py").write_text('PARITY_ALIAS = "alpha"\n')
        result = self.run_candidate("failure", names=["phase"])
        repeated = harness.harnesses("test", self.root, self.root, previous=result, names=["phase"])
        for report in (result, repeated):
            self.assertEqual(report["harnesses"], {"alpha": {"status": "fail", "baseline": None, "new": True}})
            self.assertEqual(report["summary"]["new"], 1)

    def test_no_run_can_explicitly_reclassify_old_state(self):
        with patch.object(harness, "run_harnesses") as run, patch.object(harness, "prepare_resources") as prepare:
            result = harness.harnesses("test", self.root, self.root, previous={
                "prepare": {"status": "ok"}, "harnesses": {"beta": {"status": "pass"}}})
        run.assert_not_called()
        prepare.assert_not_called()
        self.assertEqual(list(result["harnesses"]), ["beta"])
        self.assertEqual(result["harnesses"]["beta"]["status"], "pass")


    def test_no_run_retains_named_shard_and_keeps_only_its_log(self):
        self.state.write_text(json.dumps({"harnesses": {
            "datafix#1": {"status": "fail"}, "datafix#2": {"status": "fail"}}}))
        base = self.root / "baseline.json"
        base.write_text(json.dumps({"harnesses": {
            "datafix#1": {"status": "fail"}, "datafix#2": {"status": "pass"}}}))
        logs = self.runner / "logs"
        logs.mkdir()
        (logs / "datafix#1.log").write_text(JAVAC)
        (logs / "datafix#2.log").write_text("comparison failed")
        previous = {"prepare": {"status": "ok"}, "harnesses": {"datafix#2": {"status": "fail"}}}
        with patch.object(harness, "run_harnesses") as run, patch.object(harness, "prepare_resources") as prepare:
            result = harness.harnesses("test", self.root, self.root, baseline=base, previous=previous)
        run.assert_not_called()
        prepare.assert_not_called()
        self.assertEqual(result["harnesses"], {"datafix#2": {"status": "fail", "baseline": "pass", "new": True}})
        destination = self.root / "saved-logs"
        harness.keep_logs(result, destination)
        self.assertEqual([path.name for path in destination.iterdir()], ["datafix#2.log"])
        self.assertEqual((destination / "datafix#2.log").read_text(), "comparison failed")


class AssetTests(unittest.TestCase):
    def test_javac_errors_from_the_log_horizon_prepare_names(self):
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "export.log"
            log.write_text("Oracle.java:33: error: cannot find symbol\n")
            output = f"error: javac failed (exit status: 1) while exporting block states; see {log}\n"
            self.assertIn("Oracle.java:33: error", harness.named_logs(output))
            self.assertEqual(harness.named_logs("error: see /nonexistent/x.log"), "")

    def test_the_reports_link_goes_before_horizon_prepare(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, store = Path(tmp) / "candidate", Path(tmp) / "store-reports"
            (store / "minecraft").mkdir(parents=True)
            reports = root / ".local" / "datagen" / "out" / "reports"
            reports.parent.mkdir(parents=True)
            try:
                reports.symlink_to(store)
            except OSError as e:
                self.skipTest(f"this host cannot create symlinks: {e}")
            harness.own_reports(root)
            self.assertFalse(reports.exists() or reports.is_symlink())
            self.assertTrue((store / "minecraft").is_dir())
            reports.mkdir()  # its own reports, from an earlier horizon-prepare, stay
            harness.own_reports(root)
            self.assertTrue(reports.is_dir())

    def test_sounds_and_panorama_only(self):
        self.assertTrue(harness.wanted_asset("minecraft/sounds.json"))
        self.assertTrue(harness.wanted_asset("minecraft/sounds/mob/cow/say1.ogg"))
        self.assertTrue(harness.wanted_asset("minecraft/textures/gui/title/background/panorama_overlay.png"))
        self.assertFalse(harness.wanted_asset("minecraft/lang/fr_fr.json"))


if __name__ == "__main__":
    unittest.main()
