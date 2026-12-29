"""tools/parity_gate.py: a commit is green only by hosted parity's own full run of main at it, whole and passed."""
import contextlib
import copy
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import urllib.parse
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from tests.environment import patched_environment
from tools import parity, parity_gate as gate, release_train as train

SHA, OTHER = "a" * 40, "b" * 40
REPOSITORY = 11


def zipped(record, name="verdict.json"):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as archive:
        archive.writestr(name, json.dumps(record))
    return data.getvalue()


class World:
    """GitHub's answers about one green full run of main; a test changes what it needs."""

    def __init__(self):
        self.run = {"id": 70, "run_attempt": 1, "path": gate.WORKFLOW, "event": "push", "head_branch": "main",
                    "head_sha": SHA, "status": "completed", "conclusion": "success", "repository": {"id": REPOSITORY},
                    "head_repository": {"id": REPOSITORY},
                    "created_at": "2026-12-23T10:00:00Z", "run_started_at": "2026-12-23T10:00:00Z", "updated_at": "2026-12-23T11:00:00Z"}
        self.runs = [self.run]
        self.jobs = [{"name": name, "conclusion": "success"} for name in (
            "hosted parity spacing", "hosted parity plan", "hosted parity 1/2 (game)", "hosted parity 2/2 (world)",
            "hosted parity verdict")]
        self.record = {"run": "70", "attempt": "1", "event": "push", "ref": "refs/heads/main", "commit": SHA,
                       "merged_into_main": None, "selection": "full", "passed": True, "planned": 4,
                       "harnesses": ["food", "light", "sculk", "music"], "harnesses_passed": 3,
                       "failed": [], "did_not_finish": [], "known_failing_failed": ["sculk"], "passed_on_rerun": [],
                       "left_out": {"lan_integration": "named only: long"}}
        self.artifacts = [{"id": 900, "name": gate.VERDICT, "expired": False, "workflow_run": {"id": 70}}]
        self.main, self.published, self.started = [SHA], OTHER, []
        self.tree = {"food", "light", "sculk", "music", "lan_integration"}
        self.parity_main, self.checks, self.attempt = [], [], 1
        self.newer_jobs = []  # of a run 71 a test adds

    def job(self, name):
        return next(job for job in self.jobs if job["name"] == name)

    def api(self, path):
        if path == "":
            return {"id": REPOSITORY}
        if path.startswith("actions/workflows/parity-hosted.yml/runs"):
            query = dict(urllib.parse.parse_qsl(path.split("?", 1)[1]))
            found = [run for run in self.runs if run["event"] == query["event"] and run["head_branch"] == query["branch"]
                     and query.get("head_sha") in (None, run["head_sha"])
                     and query.get("status") in (None, run["status"], run["conclusion"])]
            first = 100 * (int(query["page"]) - 1)
            return {"workflow_runs": copy.deepcopy(found[first:first + 100])}
        if path == "commits/refs/tags/nightly":
            if self.published is None:
                raise SystemExit("gh api: HTTP 502")
            return {"sha": self.published}
        if path == "git/ref/heads/main":
            return {"object": {"sha": self.main[0]}}
        if path.startswith("actions/runs/70/jobs"):
            return {"total_count": len(self.jobs), "jobs": copy.deepcopy(self.jobs)}
        if path.startswith("actions/workflows/ci.yml/runs?branch=main&event=push&head_sha="):
            return {"workflow_runs": [{"id": 500, "conclusion": ended, "run_attempt": self.attempt}
                                      for head, ended in self.checks if path.endswith(head)]}
        if path.startswith("actions/runs/71/jobs"):
            return {"total_count": len(self.newer_jobs), "jobs": copy.deepcopy(self.newer_jobs)}
        if "/artifacts?" in path:
            return {"artifacts": copy.deepcopy(self.artifacts) if path.startswith("actions/runs/70/") else []}
        raise AssertionError(path)

    def gh_json(self, *arguments):
        sha = arguments[arguments.index("--commit") + 1] if "--commit" in arguments else None
        self_event = arguments[arguments.index("--event") + 1]
        return [{"headSha": head, "status": "completed", "conclusion": ended}
                for head, event, ended in self.parity_main if sha in (None, head) and event == self_event
                and ("--status" not in arguments or ended == "success")]

    def command(self, *arguments):
        if arguments[:2] == ("git", "rev-list"):
            return "\n".join(self.main)
        if arguments[:3] in (("gh", "workflow", "run"), ("gh", "run", "rerun")):
            self.started.append(arguments)
            return ""
        raise AssertionError(arguments)

    @contextlib.contextmanager
    def answers(self):
        with mock.patch.object(gate, "api", self.api), mock.patch.object(train, "gh_json", self.gh_json), \
                mock.patch.object(gate, "download", lambda artifact: zipped(self.record)), \
                mock.patch.object(gate, "tree_harnesses", lambda sha: self.tree), \
                mock.patch.object(train, "run", self.command), \
                patched_environment(GITHUB_ACTIONS="", GITHUB_STEP_SUMMARY=""):
            yield


class ParityGateTests(unittest.TestCase):
    def problem(self, change=lambda world: None):
        world = World()
        change(world)
        with world.answers():
            return gate.hosted(SHA)[0]

    def test_a_whole_passed_full_run_of_main_is_green(self):
        self.assertIsNone(self.problem())

        def by_hand(world):
            world.run["event"] = world.record["event"] = "workflow_dispatch"
        self.assertIsNone(self.problem(by_hand))

    def test_only_this_workflows_run_of_main_in_this_repository_at_this_commit_counts(self):
        for key, value in (("path", ".github/workflows/other.yml"), ("event", "pull_request"),
                           ("event", "pull_request_target"), ("head_branch", "feature"), ("head_branch", "Main"),
                           ("head_sha", OTHER), ("head_repository", {"id": 12}), ("head_repository", None),
                           ("repository", {"id": 12})):
            with self.subTest(key=key, value=value):
                self.assertIn("no finished full run", self.problem(lambda world: world.run.update({key: value})))
        with World().answers():
            self.assertIsNotNone(gate.hosted("main")[0])
            self.assertIsNotNone(gate.hosted(SHA[:9])[0])

    def test_a_run_that_did_not_end_green_is_not(self):
        for key, value in (("status", "in_progress"), ("conclusion", "failure"), ("conclusion", "cancelled"),
                           ("conclusion", "timed_out"), ("conclusion", None)):
            with self.subTest(key=key, value=value):
                self.assertIsNotNone(self.problem(lambda world: world.run.update({key: value})))

    def test_every_job_must_be_there_once_and_have_passed(self):
        names = [job["name"] for job in World().jobs if job["name"] != "hosted parity spacing"]
        for name in names:
            with self.subTest(missing=name):
                self.assertIsNotNone(self.problem(lambda world: world.jobs.remove(world.job(name))))
            for ended in ("failure", "cancelled", "skipped", None):
                with self.subTest(name=name, ended=ended):
                    self.assertIsNotNone(self.problem(lambda world: world.job(name).update(conclusion=ended)))
            with self.subTest(twice=name):
                self.assertIsNotNone(self.problem(lambda world: world.jobs.append(dict(world.job(name)))))

    def test_the_verdict_must_be_this_runs_whole_and_of_this_commit_alone(self):
        for change in ({"run": "71"}, {"attempt": "2"}, {"commit": OTHER}, {"event": "workflow_dispatch"},
                       {"ref": "refs/heads/feature"}, {"merged_into_main": OTHER}, {"passed": False}, {"passed": 1},
                       {"failed": ["food"]}, {"failed": None}, {"did_not_finish": ["food"]}, {"did_not_finish": None},
                       {"harnesses": ["food", "food", "sculk", "music"]}, {"harnesses": None}, {"planned": 5},
                       {"harnesses_passed": 2}, {"selection": "other"},
                       {"left_out": {"lan_integration": "needs the vanilla sounds"}}, {"left_out": None}):
            with self.subTest(change=change):
                self.assertIsNotNone(self.problem(lambda world: world.record.update(change)))
        for key in World().record.keys() - {"passed_on_rerun"}:
            with self.subTest(without=key):
                self.assertIsNotNone(self.problem(lambda world: world.record.pop(key)))

    def test_a_harness_the_run_never_planned_is_not_passed_over(self):
        self.assertIn("never planned: new_one", self.problem(lambda world: world.tree.add("new_one")))

    def test_only_an_artifact_of_that_run_is_its_verdict(self):
        for change in ({"name": "parity-hosted-verdict-2"}, {"expired": True}, {"workflow_run": {"id": 71}},
                       {"workflow_run": None}):
            with self.subTest(change=change):
                self.assertIsNotNone(self.problem(lambda world: world.artifacts[0].update(change)))

    def test_a_run_that_says_nothing_about_the_commit_hides_none_before_it(self):
        # A push run the spacing job ended is green with no verdict; a run of harnesses by name says little.
        world = World()
        world.runs = [{**world.run, "id": 71}, world.run]
        records = {71: None, 70: world.record}
        with world.answers(), mock.patch.object(gate, "verdict", lambda run: records[run["id"]]):
            self.assertIsNone(gate.hosted(SHA)[0])
            records[71] = {"selection": "subset"}
            self.assertIsNone(gate.hosted(SHA)[0])
            records[70] = None
            self.assertIsNotNone(gate.hosted(SHA)[0])

    def test_the_newest_full_run_at_the_commit_decides(self):
        world = World()
        world.runs = [world.run, {**world.run, "id": 71, "conclusion": "failure"}]
        with world.answers():
            self.assertIn("run 71 ended failure", gate.hosted(SHA)[0])

    def test_an_answer_that_cannot_be_read_is_not_green(self):
        def fails(*_):
            raise SystemExit("gh failed")
        for name, answer in (("api", fails), ("api", lambda path: {}), ("api", lambda path: []),
                             ("download", lambda artifact: b"not a zip"), ("download", lambda artifact: zipped([])),
                             ("download", lambda artifact: zipped({}, "../verdict.json")),
                             ("tree_harnesses", lambda sha: fails())):
            with self.subTest(name=name), World().answers(), mock.patch.object(gate, name, answer):
                self.assertIsNotNone(gate.hosted(SHA)[0])

    def test_what_passed_only_when_run_again_is_named_where_the_commit_is_taken(self):
        world = World()
        world.record["passed_on_rerun"] = ["world_reopen", "<b>x</b>"]
        with tempfile.TemporaryDirectory() as folder, world.answers():
            summary = Path(folder) / "summary"
            for take in (lambda: gate.passed(SHA), gate.newest_green):
                summary.write_text("")
                with patched_environment(GITHUB_STEP_SUMMARY=str(summary)), \
                        contextlib.redirect_stderr(io.StringIO()) as said:
                    self.assertTrue(take())
                for text in (said.getvalue(), summary.read_text()):
                    self.assertIn("passed only when run again", text)
                    self.assertIn("world_reopen", text)
                    self.assertNotIn("<b>", text)

    def test_parity_mains_runs_count_only_for_a_push(self):
        # The gate before 2026-12; since then its nightly runs are a second look, never proof.
        world = World()
        world.runs = []
        with world.answers(), contextlib.redirect_stderr(io.StringIO()):
            for event, ended, green in (("push", "success", True), ("schedule", "success", False),
                                        ("workflow_dispatch", "success", False), ("push", "failure", False)):
                with self.subTest(event=event, ended=ended):
                    world.parity_main = [(SHA, event, ended)]
                    self.assertEqual(gate.passed(SHA), green)
                    self.assertEqual(gate.newest_green(), SHA if green else None)

    def test_the_newest_green_commit_passes_the_callers_check_too(self):
        with World().answers():
            self.assertEqual(gate.newest_green(), SHA)
            self.assertIsNone(gate.newest_green(also=lambda sha: False))

    def test_no_other_runs_can_crowd_a_green_one_out(self):
        # A fork's pull request from a branch called main makes runs, and artifacts, of any name and number.
        world = World()
        world.runs = [{**world.run, "id": 1000 + index, "event": "pull_request", "head_repository": {"id": 12}}
                      for index in range(700)] + [world.run]
        with world.answers():
            self.assertEqual(gate.newest_green(), SHA)
            self.assertIsNone(gate.hosted(SHA)[0])

    def test_the_newest_green_commit_is_by_its_place_on_main_not_by_when_its_run_ended(self):
        first, second, third = (letter * 40 for letter in "123")
        world = World()
        world.main = [third, second, first]
        # The oldest commit's run is the newest.
        world.runs = [{**world.run, "head_sha": sha, "id": number} for sha, number in ((first, 90), (second, 80))]
        green = {first, second}
        with world.answers(), mock.patch.object(gate, "hosted", lambda sha: (None if sha in green else "red", {})):
            self.assertEqual(gate.newest_green(), second)
            green.discard(second)
            self.assertEqual(gate.newest_green(), first)
            world.published = second
            self.assertIsNone(gate.newest_green(), "never one older than the published Nightly's")
            world.published = OTHER
            world.main.remove(first)
            self.assertIsNone(gate.newest_green(), "a commit main doesn't hold")

    def test_without_the_published_nightlys_commit_none_is_chosen(self):
        world = World()
        world.published = None
        with world.answers(), self.assertRaises(SystemExit):
            gate.newest_green()

    def test_a_short_rerun_of_one_job_still_proposes_its_commit(self):
        world = World()
        world.run.update(run_attempt=2, run_started_at="2026-12-23T10:57:00Z")
        world.record["attempt"] = "2"
        with world.answers():
            self.assertEqual(gate.newest_green(), SHA)

    def test_a_commit_whose_full_run_is_going_on_can_be_built_on_but_is_not_green(self):
        def going(shards, **run):
            world = World()
            world.artifacts.clear()
            world.run.update({"status": "in_progress", "conclusion": None, **run})
            world.jobs = [{"name": "hosted parity plan", "conclusion": "success"}] + [
                {"name": name, "conclusion": ended} for name, ended in shards]
            return world
        first, second = "hosted parity 1/2 (game)", "hosted parity 2/2 (world)"
        for world, taken in ((going([(first, None), (second, "success")]), True),
                             (going([(first, None), (second, "failure")]), False),
                             (going([("hosted parity 1/1 (game)", None)]), False),  # a few harnesses by name
                             (going([]), False),  # the spacing job may still end it
                             (going([(first, None)], head_repository={"id": 12}), False)):
            with self.subTest(jobs=world.jobs), world.answers(), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(gate.newest_green(going=True), SHA if taken else None)
                with mock.patch.object(train, "passed_on", lambda workflow, sha: workflow == "checks"), \
                        mock.patch.object(train, "parity_gate", lambda: gate):
                    self.assertEqual(train.green_main_head(parity=True, going=True), SHA if taken else None)
                    self.assertIsNone(train.green_main_head(parity=True))
                self.assertIsNone(gate.newest_green(going=True, also=lambda sha: False))
                self.assertIsNone(gate.newest_green())
                self.assertFalse(gate.passed(SHA))

    def test_a_run_that_ends_while_the_commit_is_chosen_keeps_it(self):
        world = World()
        world.run.update(status="in_progress", conclusion=None)

        def listed_as_running(query):
            found = listing(query)
            world.run.update(status="completed", conclusion="success")
            return found
        listing = gate.runs_of_main
        with world.answers(), mock.patch.object(gate, "runs_of_main", listed_as_running):
            self.assertEqual(gate.newest_green(going=True), SHA)

    def test_waiting_ends_with_the_runs_own_verdict(self):
        def waited(ending, checks=True):
            """The answer and the number of pauses, when the run ends as `ending` makes it after the second."""
            world, ended, pauses = World(), World(), []
            ending(ended)
            world.run.update(status="in_progress", conclusion=None)
            world.jobs = [{"name": "hosted parity 1/2 (game)", "conclusion": None}]

            def pause(_):
                pauses.append(1)
                if len(pauses) == 2:
                    vars(world).update(vars(ended))
            with world.answers(), mock.patch.object(gate.time, "sleep", pause), \
                    mock.patch.object(train, "passed_on", lambda workflow, sha: workflow == "checks" and checks), \
                    contextlib.redirect_stderr(io.StringIO()):
                return gate.wait(SHA), len(pauses)
        self.assertEqual(waited(lambda world: None), (True, 2))
        self.assertFalse(waited(lambda world: world.run.update(conclusion="failure"))[0])
        self.assertFalse(waited(lambda world: world.record.update(selection="subset"))[0])
        self.assertFalse(waited(lambda world: None, checks=False)[0], "the checks ran again and failed")

    def test_waiting_outlasts_a_runs_first_failed_shard(self):
        world = World()
        newer = {**world.run, "id": 71, "status": "in_progress", "conclusion": None}
        world.runs.append(newer)
        world.newer_jobs = [{"name": "hosted parity 1/2 (game)", "conclusion": "failure"},
                            {"name": "hosted parity 2/2 (world)", "conclusion": None}]
        with world.answers(), contextlib.redirect_stderr(io.StringIO()), \
                mock.patch.object(train, "passed_on", lambda workflow, sha: workflow == "checks"), \
                mock.patch.object(gate.time, "sleep", lambda _: newer.update(status="completed", conclusion="failure")):
            self.assertFalse(gate.wait(SHA), "the older green run must not answer for one still going on")

    def test_waiting_outlasts_a_call_that_fails(self):
        for name, answer in (("under_way", False), ("download", zipped(World().record))):
            with self.subTest(call=name), World().answers(), mock.patch.object(gate.time, "sleep"), \
                    contextlib.redirect_stderr(io.StringIO()), mock.patch.object(train, "passed_on", return_value=True), \
                    mock.patch.object(gate, name, side_effect=[subprocess.CalledProcessError(1, "gh")] * 5 + [answer]):
                self.assertTrue(gate.wait(SHA))

    def test_mains_head_gets_a_full_run_when_it_has_none(self):
        def started(change=lambda world: None):
            world = World()
            change(world)
            with world.answers():
                gate.catch_up()
            return len(world.started)
        self.assertEqual(started(), 0, "it ran in full")
        self.assertEqual(started(lambda world: world.runs.clear()), 1)
        self.assertEqual(started(lambda world: world.run.update(status="queued", conclusion=None)), 0)
        self.assertEqual(started(lambda world: world.artifacts.clear()), 1, "the spacing job ended it")
        self.assertEqual(started(lambda world: world.record.update(selection="subset")), 1)
        self.assertEqual(started(lambda world: world.run.update(head_repository={"id": 12})), 1)
        self.assertEqual(started(lambda world: world.run.update(conclusion="failure")), 0, "red: not again")

    def test_checks_cancelled_at_the_newest_full_run_start_again(self):
        def started(*ended, change=lambda world: None):
            world = World()
            world.checks = [(SHA, one) for one in ended]
            change(world)
            with world.answers():
                gate.rerun_checks()
            return [arguments[3] for arguments in world.started]

        def going(shard):
            def change(world):
                world.artifacts.clear()
                world.run.update(status="in_progress", conclusion=None)
                world.jobs = [{"name": "hosted parity spacing", "status": "completed"},
                              {"name": "hosted parity 1/2 (game)", "status": shard}]
            return change

        def waits_behind(world):
            world.runs = [{**world.run, "id": 71, "head_sha": OTHER, "status": "queued", "conclusion": None}, world.run]
            world.checks.append((OTHER, "cancelled"))
        self.assertEqual(started("cancelled"), ["500"])
        self.assertEqual(started("cancelled", change=going("in_progress")), ["500"], "a full run going on")
        self.assertEqual(started("cancelled", change=going("queued")), [], "no harness yet")
        self.assertEqual(started("cancelled", change=waits_behind), ["500"], "the full run's, not the waiting push's")
        for attempt, ids in ((2, ["500"]), (3, [])):
            self.assertEqual(started("cancelled", change=lambda world: setattr(world, "attempt", attempt)), ids)
        for ended in ("success", "failure", None):
            with self.subTest(ended=ended):
                self.assertEqual(started(ended), [])
                self.assertEqual(started("cancelled", ended), [])
        self.assertEqual(started("cancelled", change=lambda world: world.run.update(conclusion="failure")), [])
        self.assertEqual(started("cancelled", change=lambda world: world.artifacts.clear()), [], "a spaced push")
        self.assertEqual(started("cancelled", change=lambda world: world.run.update(head_repository={"id": 12})), [])

    def test_the_commits_harnesses_are_read_as_tools_parity_py_finds_them(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "tools").mkdir()
            for name, text in (("food", ""), ("snack", 'PARITY_ALIAS = "food"\n'), ("spawn", "PARITY_SHARDS = 3\n"), ("proof", 'PARITY_MANUAL = "by hand"\n'),
                               ("shard_words", "# PARITY_SHARDS = 9\n"),
                               ("doc_words", '"""\nPARITY_MANUAL = "an example"\n"""\n'), ("not_manual", 'PARITY_MANUAL = ""\n'),
                               ("with-hyphen", ""), ("digits", "PARITY_SHARDS = 1_0\n"),
                               ("café", "PARITY_SHARDS = 2\n")):
                (root / f"tools/test_{name}_parity.py").write_text(text)
            for command in (["init", "-q"], ["add", "."], ["-c", "user.name=x", "-c", "user.email=x@localhost",
                                                           "commit", "-qm", "x", "--no-verify"]):
                subprocess.run(["git", *command], cwd=root, check=True)
            head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=root, check=True, capture_output=True,
                                  text=True).stdout.strip()
            with mock.patch.object(train, "ROOT", root):
                found = gate.tree_harnesses(head)
                self.assertEqual(found, {
                    "food", "spawn#1", "spawn#2", "spawn#3", "shard_words", "doc_words", "not_manual", "with-hyphen",
                    "café#1", "café#2", *(f"digits#{index}" for index in range(1, 11))})
            with mock.patch.object(parity, "ROOT", root), mock.patch.multiple(parity, ALIASES={}, MANUAL={}, SHARDS={}, TIERS={}):
                self.assertEqual(found, set(parity.harnesses()))

    def test_a_setting_that_cannot_be_read_is_not_green(self):
        for text in ('PARITY_ALIAS = "missing"\n', "PARITY_SHARDS = count()\n", "PARITY_SHARDS = (\n", 'PARITY_SHARDS = "4"\n'):
            with self.subTest(text=text), \
                    mock.patch.object(gate.subprocess, "run", return_value=mock.Mock(
                        returncode=0, stdout=f"{SHA}:tools/test_food_parity.py\0")), \
                    mock.patch.object(train, "run", side_effect=["tools/test_food_parity.py\0", text]), \
                    self.assertRaises(gate.NotGreen):
                gate.tree_harnesses(SHA)

    def test_a_harness_left_out_for_its_runner_alone_is_not_gated_past(self):
        # tools/parity_plan.py's reasons: those the gate accepts are the ones no automatic run waits for.
        from tools import parity_plan
        self.assertEqual(gate.NOT_GATING, parity_plan.NOT_AUTOMATIC)
        config = parity.host_config()
        reasons = parity_plan.hosted_left_out(list(parity.harnesses()), config, known_failing=True)
        known = parity.known_failing(config)
        for name, why in reasons.items():
            if why.startswith("known failing: "):
                self.assertTrue(name in known or parity.base_name(name) in known, name)


if __name__ == "__main__":
    unittest.main()
