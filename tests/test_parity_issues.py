import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

from tools.ci import parity_issues as issues


class ParityIssuesTests(unittest.TestCase):
    def test_results_merge_shards_and_skip_earlier_runs(self):
        state = {"harnesses": {
            "food": {"status": "pass", "finished": "2026-10-15T03:10:00"},
            "datafix#1": {"status": "pass", "finished": "2026-10-15T03:20:00"},
            "datafix#2": {"status": "fail", "finished": "2026-10-15T03:21:00"},
            "light": {"status": "fail", "finished": "2026-10-14T03:30:00"},
            "copied": {"status": "pass", "finished": "2026-10-15T03:30:00", "shared": True},
        }}
        entries = ["food", "datafix#1", "datafix#2", "light", "copied"]
        self.assertEqual(issues.results(state, "2026-10-15T03:00:00", entries), {"food": "pass", "datafix": "fail"})

    def test_a_partial_pass_cannot_close_a_sharded_harness_issue(self):
        state = {"harnesses": {
            "datafix#1": {"status": "pass", "finished": "2026-10-15T03:20:00"},
            "datafix#2": {"status": "fail", "finished": "2026-10-14T03:20:00"},
        }}
        entries = ["datafix#1", "datafix#2"]
        since = "2026-10-15T03:00:00"
        previous, open_issues = {"datafix": "fail"}, {"datafix": 16500}
        self.assertEqual(issues.plan(issues.results(state, since, entries), previous, open_issues), [])

        state["harnesses"]["datafix#2"] = {"status": "pass", "finished": "2026-10-15T03:21:00"}
        self.assertEqual(issues.plan(issues.results(state, since, entries), previous, open_issues),
                         [("close", "datafix")])

    def test_plan_opens_comments_and_closes(self):
        now = {"a": "fail", "b": "fail", "c": "pass", "d": "fail", "e": "pass"}
        previous = {"a": "pass", "b": "fail", "c": "fail", "e": "pass"}
        # A harness no audit ran before (d) gets an issue as one that passed does (a): #15158's nine merged failing
        # and no audit reported them. One that keeps passing (e) gets nothing.
        self.assertEqual(issues.plan(now, previous, {"b": 7, "c": 8}),
                         [("open", "a"), ("comment", "b"), ("close", "c"), ("open", "d")])
        # The first audit only records: it compares the results with themselves.
        self.assertEqual(issues.plan(now, now, {}), [])

    def test_many_new_failures_at_once_are_one_report(self):
        many = [("open", f"h{i}") for i in range(issues.MASS_FAILURE + 1)]
        self.assertEqual(issues.mass_failure(many + [("comment", "x"), ("close", "y")]),
                         [f"h{i}" for i in range(issues.MASS_FAILURE + 1)])
        # A few real regressions still get one issue each.
        self.assertEqual(issues.mass_failure([("open", "a"), ("open", "b"), ("comment", "c")]), [])

    def test_a_lasting_mass_failure_goes_on_the_open_report(self):
        listed = [{"number": 17794, "title": "Nightly audit: 57 harnesses newly fail"},
                  {"number": 16300, "title": "Parity regression: boat_void"},
                  {"number": 17343, "title": "Nightly audit: 58 harnesses newly fail"}]
        self.assertEqual(issues.mass_issue(listed), 17343)
        self.assertIsNone(issues.mass_issue(listed[1:2]))

    def test_no_mass_failure_closes_every_open_mass_issue(self):
        listed = [{"number": 5, "title": "Parity regression: x"},
                  {"number": 9, "title": "Nightly audit: 21 harnesses newly fail"},
                  {"number": 12, "title": "Nightly audit: 57 harnesses newly fail"}]
        # Two duplicates can be open at once (#17343/#17794): both close, not just the lowest-numbered one.
        self.assertEqual(issues.mass_issues(listed), [9, 12])
        calls = []

        def call(*arguments, dry_run=False):
            calls.append(arguments)

        self.assertEqual(issues.close_mass_issues(listed, "c" * 40, "run", call=call), [9, 12])
        self.assertEqual([c[0:2] for c in calls], [("issue", "close"), ("issue", "close")])
        self.assertEqual([c[2] for c in calls], ["9", "12"])
        self.assertIn("No mass failure", calls[0][4])
        # No open mass issue: nothing is closed.
        calls.clear()
        self.assertEqual(issues.close_mass_issues(listed[:1], "c" * 40, "run", call=call), [])
        self.assertEqual(calls, [])

    def test_mass_issues_close_only_after_a_finished_audit_with_history(self):
        now, expected = {"a": "pass", "b": "fail"}, {"a", "b"}
        self.assertFalse(issues.should_close_mass(None, True, now, expected))
        self.assertFalse(issues.should_close_mass({"a": "fail"}, False, now, expected))
        self.assertTrue(issues.should_close_mass({"a": "fail"}, True, now, expected))

    def test_mass_issues_stay_open_until_every_harness_of_this_machine_has_a_result(self):
        since = "2026-10-15T03:00:00"
        passed = {"status": "pass", "finished": since}
        listed = [{"number": 777, "title": "Nightly audit: 57 harnesses newly fail"}]
        for case, records, closed in (("nothing ran", {}, 0), ("one is missing", {"food": passed}, 0),
                                      ("all but the skipped one", {"food": passed, "light": passed}, 1)):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as folder:
                state, audit = Path(folder) / "state.json", Path(folder) / "audit.json"
                state.write_text(json.dumps({"harnesses": records}))
                audit.write_text(json.dumps({"food": "pass", "light": "pass"}))
                with mock.patch.object(issues, "STATE", state), mock.patch.object(issues, "AUDIT", audit), \
                        mock.patch.object(issues.parity, "harnesses", return_value=["food", "light", "mac_only"]), \
                        mock.patch.object(issues.parity, "platform_skips", return_value={"mac_only": "needs a Mac"}), \
                        mock.patch.object(issues, "gh", side_effect=[json.dumps(listed), ""]) as gh, \
                        mock.patch.object(sys, "argv", ["parity_issues.py", "--since", since, "--complete"]), \
                        contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(issues.main(), 0)
                # Closed for real, not as a dry run.
                self.assertEqual([(*call.args[:3], call.kwargs["dry_run"]) for call in gh.call_args_list[1:]],
                                 [("issue", "close", "777", False)] * closed)

    def test_log_tail_matches_exact_harness_and_its_shards_and_retries(self):
        with tempfile.TemporaryDirectory() as folder:
            logs = Path(folder)
            for name in ("datafix.log", "datafix.first-run.log", "datafix#1.log",
                         "datafix#1.first-run.log", "datafix#2.log", "datafix_catalog.log",
                         "datafix#wrong.log", "datafix#1.extra.log", "datafix#0.log", "datafix#01.log"):
                (logs / name).write_text(name + "\n")
            with mock.patch.object(issues, "LOGS", logs):
                retry = {"retried": "known flaky", "retry_status": "fail"}
                tail = issues.log_tail({"datafix#1": retry, "datafix#2": {}})
                self.assertEqual(tail.splitlines(), [
                    "datafix#1.first-run.log:", "datafix#1.first-run.log", "datafix#2.log:", "datafix#2.log",
                    "datafix#1.log:", "datafix#1.log"])
                # Legacy unsharded names work, but an old first-run file is not a current failure witness.
                self.assertEqual(issues.log_tail({"datafix": {}}), "datafix.log:\ndatafix.log")
                self.assertEqual(issues.log_tail({"does_not_exist": {}}), "")
                # Names are literal, not a glob or regex expression.
                (logs / "fixture[1].log").write_text("exact")
                (logs / "fixture1.log").write_text("other")
                self.assertEqual(issues.log_tail({"fixture[1]": {}}), "fixture[1].log:\nexact")
                # Missing preserved witness falls back to the existing log.
                self.assertEqual(issues.log_tail({"datafix#2": retry}), "datafix#2.log:\ndatafix#2.log")
                for name in ("datafix#1.log", "datafix#2.log"):
                    (logs / name).write_text("long log\n" * 100 + name)
                tail = issues.log_tail({"datafix#1": {}, "datafix#2": {}}, lines=6)
                self.assertEqual(len(tail.splitlines()), 6)
                self.assertIn("datafix#1.log", tail.splitlines())
                self.assertIn("datafix#2.log", tail.splitlines())

    def test_nightly_issue_does_not_replace_failure_with_another_harness_log(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            logs = root / "logs"
            logs.mkdir()
            (logs / "food.log").write_text("actual failure\n")
            (logs / "food.first-run.log").write_text("first failure\n")
            (logs / "food_properties.log").write_text("unrelated pass\n" * 100)
            state, audit = root / "state.json", root / "audit.json"
            since = "2026-10-15T03:00:00"
            state.write_text(json.dumps({"harnesses": {
                "food": {"status": "fail", "finished": since, "retried": "known flaky", "retry_status": "fail"},
                "food_properties": {"status": "pass", "finished": since},
            }}))
            audit.write_text(json.dumps({"food": "pass", "food_properties": "pass"}))
            for listed, action in (([], "create"), ([{"number": 7, "title": "Parity regression: food"}], "comment")):
                with self.subTest(action=action), mock.patch.object(issues, "LOGS", logs), \
                        mock.patch.object(issues, "STATE", state), mock.patch.object(issues, "AUDIT", audit), \
                        mock.patch.object(issues.parity, "harnesses", return_value=["food", "food_properties"]), \
                        mock.patch.object(issues, "gh", side_effect=[json.dumps(listed), ""]) as gh, \
                        mock.patch.object(sys, "argv", ["parity_issues.py", "--since", since, "--complete", "--dry-run"]), \
                        contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(issues.main(), 0)
                    calls = [call for call in gh.call_args_list if call.args[:2] == ("issue", action)]
                    self.assertEqual(len(calls), 1)
                    body = calls[0].args[calls[0].args.index("--body") + 1]
                    self.assertIn("actual failure", body)
                    self.assertIn("first failure", body)
                    self.assertNotIn("unrelated pass", body)
                    self.assertTrue(calls[0].kwargs["dry_run"])

    def test_nightly_issue_preserves_failure_witness_amid_long_passing_logs(self):
        since = "2026-10-15T03:00:00"
        fail = {"status": "fail", "finished": since}
        passed = {"status": "pass", "finished": since}
        scenarios = [
            ("passing shard", "datafix", {"datafix#1": fail, "datafix#2": passed},
             {"datafix#1.log": "first shard failure\n", "datafix#2.log": "passing shard\n" * 100},
             ["first shard failure"], []),
            ("successful diagnostic retry", "food",
             {"food": dict(fail, retried="known flaky", retry_status="pass")},
             {"food.first-run.log": "original failure\n", "food.log": "successful retry\n" * 100},
             ["original failure"], []),
            ("multiple failed shards", "datafix", {"datafix#1": fail, "datafix#2": fail},
             {"datafix#1.log": "first shard line\n" * 100 + "first shard failure\n",
              "datafix#2.log": "second shard line\n" * 100 + "second shard failure\n"},
             ["first shard failure", "second shard failure"], []),
            ("stale and shared sharded logs", "datafix",
             {"datafix#1": fail, "datafix#2": dict(fail, finished="2026-10-14T03:00:00"),
              "datafix#3": dict(fail, shared=True)},
             {"datafix#1.log": "current shard failure\n", "datafix#2.log": "old shard failure\n" * 100,
              "datafix#3.log": "shared shard log\n" * 100, "datafix#4.log": "unobserved shard log\n" * 100},
             ["current shard failure"], ["old shard failure", "shared shard log", "unobserved shard log"]),
            ("isolated failure", "food", {"food": fail}, {"food.log": "isolated failure\n"},
             ["isolated failure"], []),
            ("unrelated pass", "food", {"food": fail, "food_properties": passed},
             {"food.log": "isolated failure\n", "food_properties.log": "unrelated pass\n" * 100},
             ["isolated failure"], ["unrelated pass"]),
        ]
        for name, harness, records, files, witnesses, unrelated in scenarios:
            with tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                logs = root / "logs"
                logs.mkdir()
                for filename, text in files.items():
                    (logs / filename).write_text(text)
                state, audit = root / "state.json", root / "audit.json"
                state.write_text(json.dumps({"harnesses": records}))
                audit.write_text(json.dumps({issues.parity.base_name(entry): "pass" for entry in records}))
                for listed, action in (([], "create"),
                                       ([{"number": 7, "title": "Parity regression: " + harness}], "comment")):
                    with self.subTest(case=name, action=action), mock.patch.object(issues, "LOGS", logs), \
                            mock.patch.object(issues, "STATE", state), mock.patch.object(issues, "AUDIT", audit), \
                            mock.patch.object(issues.parity, "harnesses", return_value=list(records)), \
                            mock.patch.object(issues, "gh", side_effect=[json.dumps(listed), ""]) as gh, \
                            mock.patch.object(sys, "argv", ["parity_issues.py", "--since", since, "--complete", "--dry-run"]), \
                            contextlib.redirect_stdout(io.StringIO()):
                        self.assertEqual(issues.main(), 0)
                        calls = [call for call in gh.call_args_list if call.args[:2] == ("issue", action)]
                        self.assertEqual(len(calls), 1)
                        body = calls[0].args[calls[0].args.index("--body") + 1]
                        for witness in witnesses:
                            self.assertIn(witness, body)
                        for other in unrelated:
                            self.assertNotIn(other, body)
                        self.assertTrue(calls[0].kwargs["dry_run"])


if __name__ == "__main__":
    unittest.main()
