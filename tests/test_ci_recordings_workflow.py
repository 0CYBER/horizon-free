"""recordings.yml: the vanilla data's secrets meet no code of the tested commit, and nothing of the data leaves in the clear."""
import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parents[1] / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml  # noqa: E402

WORKFLOWS = Path(__file__).parents[1] / ".github/workflows"
SECRET = re.compile(r"secrets\.\w+")
KEY, PASSPHRASE = "secrets.VANILLA_DATA_DEPLOY_KEY", "secrets.VANILLA_DATA_PASSPHRASE_26_4_1"


def load(name):
    return yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))


def named(workflow, job, name):
    return next(step for step in workflow["jobs"][job]["steps"] if step.get("name") == name)


class RecordingsWorkflowTests(unittest.TestCase):
    def setUp(self):
        self.workflow, self.hosted = load("recordings.yml"), load("parity-hosted.yml")

    def test_each_secret_reaches_only_its_steps(self):
        holders = {(job, step.get("name")): set(SECRET.findall(yaml.safe_dump(step)))
                   for job, body in self.workflow["jobs"].items() for step in body["steps"]}
        self.assertEqual({at: found for at, found in holders.items() if found}, {
            ("plan", "Access to the vanilla data"): {KEY, PASSPHRASE},  # only whether they are set
            ("resources", "Fetch the vanilla data"): {KEY, PASSPHRASE},
            ("resources", "A key pair for this run, its private half sealed"): {PASSPHRASE},
            ("play", "Unseal the resources"): {PASSPHRASE},
            ("publish", "Into the release of horizon-recordings"): {"secrets.RECORDINGS_TOKEN"},
            ("publish", "The pull request that names them"): {"secrets.RECORDINGS_TOKEN"},
        })
        for job, body in self.workflow["jobs"].items():
            self.assertNotRegex(yaml.safe_dump({key: value for key, value in body.items() if key != "steps"}), SECRET, job)

    def test_the_data_is_fetched_as_hosted_parity_does(self):
        for name in ("Folders for the data, outside the checkout", "Fetch the vanilla data"):
            self.assertEqual(named(self.workflow, "resources", name), named(self.hosted, "run", name), name)
        self.assertEqual(self.workflow["env"]["DATASET"], self.hosted["jobs"]["run"]["env"]["DATASET"])

    def test_nothing_of_the_commit_is_there_before_the_data(self):
        for job, name in (("resources", "Fetch the vanilla data"), ("resources", "A key pair for this run, its private half sealed"),
                          ("play", "Unseal the resources")):
            steps = self.workflow["jobs"][job]["steps"]
            before = steps[:steps.index(named(self.workflow, job, name))]
            self.assertFalse([step for step in before if "actions/checkout@" in step.get("uses", "")], job)
            for step in before:
                if step.get("name") == "Fetch the vanilla data":  # hosted parity's, compared above
                    continue
                self.assertNotRegex(step.get("run", ""), r"python3?\b|cargo\b|bash \S|\./", (job, step.get("name")))

    def test_only_main_publishes_and_no_pull_request_starts_it(self):
        self.assertEqual(self.workflow["jobs"]["publish"]["if"], "github.ref == 'refs/heads/main'")
        self.assertEqual(set(self.workflow[True]), {"workflow_dispatch", "schedule", "push"})
        self.assertEqual(self.workflow[True]["push"], {"branches": ["dry-run/recordings-*"]})

    def test_only_sealed_resources_and_recordings_leave_the_jobs_with_the_data(self):
        uploads = {(job, step["with"]["path"]) for job in ("resources", "play") for step in self.workflow["jobs"][job]["steps"]
                   if "actions/upload-artifact@" in step.get("uses", "")}
        self.assertEqual(uploads, {("resources", "${{ runner.temp }}/sealed-resources/"), ("play", "packed/")})
        self.assertNotIn("actions/cache", (WORKFLOWS / "recordings.yml").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
