"""daily-tests.yml runs on main of this repository only and handles the vanilla data by parity-hosted.yml's rules: the
step that holds a secret is that file's, line for line, before anything the run built is on the runner."""
import json
import os
import re
import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

from tests.environment import patched_environment, workflow_bash
from tools.ci import daily_each

ROOT = Path(__file__).resolve().parents[1]
# Use the same offline parser as the repository guard, not a runner package.
sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml

DAILY = ROOT / ".github/workflows/daily-tests.yml"
HOSTED = ROOT / ".github/workflows/parity-hosted.yml"
SECRET = re.compile(r"secrets\.[A-Z0-9_]+")
MAIN_ONLY = "github.ref == 'refs/heads/main' && github.repository == 'horizon-rust/horizon'"


class DailyTestsWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = DAILY.read_text(encoding="utf-8")
        cls.daily = yaml.safe_load(cls.text)
        cls.hosted = yaml.safe_load(HOSTED.read_text(encoding="utf-8"))
        cls.jobs = cls.daily["jobs"]

    def named(self, workflow, job, name):
        [found] = [step for step in workflow["jobs"][job]["steps"] if step.get("name") == name]
        return found

    def test_only_the_schedule_and_a_hand_start_on_main_reach_a_job(self):
        # PyYAML reads the key `on` as True.
        self.assertEqual(sorted(self.daily[True]), ["schedule", "workflow_dispatch"])
        for job in ("test", "summary"):
            self.assertIn(MAIN_ONLY, self.jobs[job]["if"], job)
        for job in ("build", "test", "summary"):
            self.assertIn("plan", [self.jobs[job]["needs"]] if job == "build" else self.jobs[job]["needs"])
            self.assertIn("needs.plan.outputs.go == 'true'", self.jobs[job]["if"], job)
        guard = self.jobs["plan"]["steps"][0]["run"]
        good = {"EVENT": "schedule", "GITHUB_REPOSITORY": "horizon-rust/horizon", "GITHUB_REF": "refs/heads/main"}
        for change, code in (({}, 0), ({"EVENT": "workflow_dispatch"}, 0), ({"EVENT": "pull_request"}, 1),
                             ({"GITHUB_REF": "refs/heads/other"}, 1), ({"GITHUB_REF": "refs/tags/main"}, 1),
                             ({"GITHUB_REPOSITORY": "someone/horizon"}, 1)):
            done = subprocess.run([workflow_bash(), "-e", "-c", guard], env={**os.environ, **good, **change},
                                  capture_output=True)
            self.assertEqual(done.returncode, code, change)

    def test_the_token_writes_issues_in_the_summary_only(self):
        self.assertEqual(self.daily["permissions"], {"contents": "read"})
        self.assertEqual({name: job["permissions"] for name, job in self.jobs.items() if "permissions" in job},
                         {"summary": {"contents": "read", "issues": "write"}})

    def test_the_one_step_with_a_secret_is_hosted_paritys(self):
        name = "Fetch the vanilla data"
        ours, theirs = self.named(self.daily, "test", name), self.named(self.hosted, "run", name)
        self.assertEqual(ours["env"].pop("TRUSTED_SHA"), "${{ github.sha }}")  # main's: the run is on main
        theirs = {**theirs, "env": {key: value for key, value in theirs["env"].items() if key != "TRUSTED_SHA"}}
        self.assertEqual(ours, theirs)
        folders = "Folders for the data, outside the checkout"
        self.assertEqual(self.named(self.daily, "test", folders), self.named(self.hosted, "run", folders))
        self.assertEqual(len(SECRET.findall(self.text)), 2)
        self.assertEqual(len(SECRET.findall(yaml.safe_dump(ours))), 2)
        version = json.loads((ROOT / "research-lock.json").read_text(encoding="utf-8"))["minecraft"]["version"]
        self.assertEqual(self.jobs["test"]["env"]["DATASET"], f"{version}-linux-x64")

    def test_before_the_secret_the_runner_has_only_pinned_actions_work(self):
        steps = self.jobs["test"]["steps"]
        [secret] = [i for i, step in enumerate(steps) if SECRET.search(yaml.safe_dump(step))]
        self.assertEqual([step["uses"].split("@")[0] for step in steps[:secret] if "uses" in step], ["actions/setup-java"])
        for step in steps[:secret]:
            self.assertNotRegex(step.get("run", ""), r"python3?\b|cargo\b|bash \S|\./", step.get("name"))

    def test_only_the_daily_run_builds_the_daily_tests(self):
        # crates/horizon-test-macros: with the variable, a build has only stand-ins for the daily tests, which fail when run.
        workflows = ROOT / ".github/workflows"
        name = "HORIZON_SKIP_DAILY_TESTS"
        verify = yaml.safe_load((workflows / "ci.yml").read_text(encoding="utf-8"))["jobs"]["verify-test"]
        self.assertEqual(verify["env"][name], "1")
        # A testbox runs any command, those that need the daily tests too. Not even a comment there names the variable.
        self.assertNotIn(name, (workflows / "testbox.yml").read_text(encoding="utf-8"))
        self.assertNotIn(name, self.text)
        with patched_environment({name: "1"}), \
                mock.patch.object(daily_each.subprocess, "run") as run:
            run.return_value.returncode = 1
            daily_each.build("horizon-client", "unused")
        self.assertNotEqual(run.call_args.kwargs["env"][name], "1")

    def test_cargo_builds_only_where_there_is_no_data_and_nothing_is_cached(self):
        self.assertNotRegex(yaml.safe_dump(self.jobs["build"]), r"VANILLA|vanilla-data|github\.token|download-artifact")
        for job in ("plan", "test", "summary"):
            for step in self.jobs[job]["steps"]:
                self.assertNotRegex(step.get("run", ""), r"\bcargo\b", (job, step.get("name")))
        self.assertNotRegex(self.text, r"actions/cache|stickydisk")
        self.assertEqual({job["cache-mode"] for job in self.jobs.values()} | {self.daily["cache-mode"]}, {"none"})

    def test_only_the_report_leaves_a_runner_with_the_data(self):
        uploads = [step["with"]["path"] for step in self.jobs["test"]["steps"] if "upload-artifact" in step.get("uses", "")]
        self.assertEqual(uploads, ["${{ runner.temp }}/report/horizon-client-${{ matrix.leg }}.json"])

    def test_every_leg_runs_and_the_summary_waits_for_all(self):
        legs = self.jobs["test"]["strategy"]["matrix"]["leg"]
        self.assertEqual(legs, list(range(1, len(legs) + 1)))
        self.assertIn(f'"horizon-client#${{LEG}}of{len(legs)}"', self.named(self.daily, "test", "The tests")["run"])
        self.assertIn(f"--legs {len(legs)} ", self.jobs["summary"]["steps"][-1]["run"])


if __name__ == "__main__":
    unittest.main()
