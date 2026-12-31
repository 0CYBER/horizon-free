import io
import json
import subprocess
import sys
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest import mock

from tools.ci import claim_command as cc
from tools.ci import nightly_set as ns

ROOT = Path(__file__).resolve().parents[1]
NOW = datetime(2026, 10, 29, 12, tzinfo=timezone.utc)
IDS = {"member": 100, "kacpherek": 101, "rdbtcvs": 102, "levzzz5154": 104}


def actor(login):
    return ns.Actor(login, IDS.get(login.lower(), 9999))


def listing(*lines):
    """A reviewers file: `kacpherek` becomes `101 kacpherek`; other lines stay as written."""
    return ns.read_reviewers("".join((f"{IDS[l.lower()]} {l}" if l.lower() in IDS else l) + "\n" for l in lines))


LIST = listing("kacpherek", "rdbtCVS")


def thread(state="open", holders=(), pr=False, locked=False, author="filer", age=timedelta(days=1), bot=False):
    t = {"state": state, "assignees": [{"login": h} for h in holders], "locked": locked,
         "user": {"login": author, "type": "Bot" if bot else "User"},
         "created_at": (NOW - age).strftime("%Y-%m-%dT%H:%M:%SZ")}
    if pr:
        t["pull_request"] = {"merged_at": None}
    return t


class Fake:
    def __init__(self, threads=None, claims=0, assignable=True):
        self.threads = {5: thread()} if threads is None else threads
        self.claims, self.assignable, self.calls = claims, assignable, []

    def issue(self, n):
        return self.threads.get(n)

    def assign(self, n, login):
        self.calls.append(("assign", n, login))
        return cc.assignees(self.threads[n]) + ([login] if self.assignable else [])

    def unassign(self, n, login):
        self.calls.append(("unassign", n, login))

    def open_claims(self, login):
        return self.claims

    def comment(self, n, text):
        self.calls.append(("comment", n, text))


def do(text, api=None, login="newcomer", reviewers=LIST, n=5):
    api = api or Fake()
    with mock.patch.object(cc.ns, "COUNCIL_IDS", frozenset({IDS["member"]})):
        return cc.run(api, cc.parse(text), actor(login), n, reviewers, NOW), api


class ParseTests(unittest.TestCase):
    def test_commands(self):
        self.assertEqual(cc.parse("/claim"), cc.Command("claim"))
        self.assertEqual(cc.parse("  /CLAIM  \nI'll take it"), cc.Command("claim"))
        self.assertEqual(cc.parse("/unclaim"), cc.Command("unclaim"))
        self.assertEqual(cc.parse("/unclaim @Some-One"), cc.Command("unclaim", "Some-One"))
        self.assertEqual(cc.parse("/unclaim some-one"), cc.Command("unclaim", "some-one"))
        # An agent's comment starts with "🤖 Agent:" (CLAUDE.md); its command follows.
        self.assertEqual(cc.parse("🤖 Agent: /claim"), cc.Command("claim"))
        self.assertEqual(cc.parse("🤖 Agent: /unclaim @Some-One"), cc.Command("unclaim", "Some-One"))

    def test_not_commands(self):
        for text in ("", "claim", "/claimed", "/claims", "thanks\n/claim", "/close", "/unclaimed"):
            self.assertIsNone(cc.parse(text), text)

    def test_malformed(self):
        for text in ("/claim this one", "/claim @other", "/unclaim @a b", "/unclaim @-bad", "/unclaim <x>"):
            with self.assertRaises(cc.Refused, msg=text):
                cc.parse(text)


class ClaimTests(unittest.TestCase):
    def test_claim_a_free_issue(self):
        text, api = do("/claim")
        self.assertIsNone(text)  # the 👍 says it
        self.assertEqual(api.calls, [("assign", 5, "newcomer")])

    def test_taken(self):
        with self.assertRaisesRegex(cc.Refused, "@other already claimed"):
            do("/claim", Fake({5: thread(holders=("other",))}))

    def test_claimed_on_discord(self):
        t = thread()
        t["labels"] = [{"name": "In progress"}]
        api = Fake({5: t})
        with self.assertRaisesRegex(cc.Refused, "on Discord"):
            do("/claim", api)
        self.assertEqual(api.calls, [])

    def test_trackers_and_proposals_are_not_claimed(self):
        for name in ("Tracker", "proposal", "not claimable"):
            t = thread()
            t["labels"] = [{"name": "bug"}, {"name": name}]
            api = Fake({5: t})
            with self.assertRaisesRegex(cc.Refused, "isn't claimed as a whole"):
                do("/claim", api)
            self.assertEqual(api.calls, [], name)

    def test_design_claim_needs_a_live_independent_approval_even_with_a_label(self):
        import design_gate as gate
        issue = dict(thread(), number=5, user={"id": 8, "login": "filer"}, title="mod API: read tiles",
                     body="\n".join(f"### {q}\nSample" for q in gate.QUESTIONS), labels=[{"name": "design-approved"}])
        api = Fake({5: issue})
        api.repo = "example/repo"
        reviewer = IDS["kacpherek"]
        decision = gate.issue_decision(issue, [], {reviewer})
        reply = {"body": f"/design approve {decision.token}", "user": {"id": reviewer, "type": "User"},
                 "created_at": "t0", "updated_at": "t0"}
        with mock.patch.object(gate, "Github") as github:
            github.return_value.reviewers = {reviewer}
            github.return_value.comments.return_value = []
            with self.assertRaisesRegex(cc.Refused, "Design approval"):
                do("/claim", api)
            github.return_value.comments.return_value = [reply]
            with self.assertRaisesRegex(cc.Refused, "Design approval"):
                do("/claim", api, login="kacpherek")
            self.assertEqual(api.calls, [])
            do("/claim", api)
            self.assertEqual(api.calls, [("assign", 5, "newcomer")])

    def test_corrected_issue_can_be_claimed_unless_a_reviewer_held_it(self):
        import design_gate as gate
        issue = dict(thread(), number=5, user={"id": 8, "login": "filer"}, title="bug: read tiles",
                     labels=[{"name": "needs-design"}])
        api = Fake({5: issue})
        api.repo = "example/repo"
        with mock.patch.object(gate, "Github") as github:
            github.return_value.reviewers = {101}
            github.return_value.comments.return_value = [
                {"body": "/design hold", "user": {"id": 101, "type": "User"}, "created_at": "t0", "updated_at": "t0"}]
            with self.assertRaisesRegex(cc.Refused, "Design approval"):
                do("/claim", api)
            github.return_value.comments.return_value = []
            do("/claim", api)
            self.assertEqual(api.calls, [("assign", 5, "newcomer")])

    def test_already_yours(self):
        with self.assertRaisesRegex(cc.Refused, "already hold"):
            do("/claim", Fake({5: thread(holders=("NewComer",))}))

    def test_not_claimable(self):
        for t in (thread(pr=True), thread(state="closed"), thread(locked=True)):
            api = Fake({5: t})
            with self.assertRaises(cc.Refused):
                do("/claim", api)
            self.assertEqual(api.calls, [])
        with self.assertRaisesRegex(cc.Refused, "no such"):
            do("/claim", Fake({}))

    def test_five_claims_at_most(self):
        api = Fake(claims=cc.MAX_CLAIMS)
        with self.assertRaisesRegex(cc.Refused, "8 open issues"):
            do("/claim", api)
        self.assertEqual(api.calls, [])
        do("/claim", Fake(claims=cc.MAX_CLAIMS - 1))

    def test_only_the_claimants_own_pull_request_lifts_an_issue_off_the_limit(self):
        def closing(*authors, more=False):
            return {"pageInfo": {"hasNextPage": more, "endCursor": "k" if more else None},
                    "nodes": [{"author": {"login": a} if a else None} for a in authors]}

        def node(number, *authors, more=False):
            return {"number": number, "closedByPullRequestsReferences": closing(*authors, more=more)}

        # The claimant's pull request is the eleventh on issue 5: it is on the connection's second page.
        nodes = [node(1), node(2, "someone-else"), node(3, "Newcomer"), node(4, "someone-else", "newcomer"),
                 node(5, *["someone-else"] * 10, more=True), node(6, None)]
        pages = [{"pageInfo": {"hasNextPage": True, "endCursor": "c"}, "nodes": nodes[:2]},
                 {"pageInfo": {"hasNextPage": False, "endCursor": None}, "nodes": nodes[2:]}]
        asked = []

        def gh(*args, **kwargs):
            asked.append(args)
            if any(a == "number=5" for a in args):
                return json.dumps({"data": {"repository": {"issue": {
                    "closedByPullRequestsReferences": closing("newcomer")}}}})
            return json.dumps({"data": {"repository": {"issues": pages[sum("login=newcomer" in a for a in asked) - 1]}}})

        with mock.patch.object(cc, "gh", gh):
            # Not linked, linked by another account, a deleted account: counted. Linked by the claimant, on the
            # first page or a later one: not.
            self.assertEqual(cc.Api("o/r").open_claims("newcomer"), 3)
        self.assertEqual(len(asked), 3)

    def test_team_has_no_limit_unless_paused(self):
        do("/claim", Fake(claims=50), login="member")
        do("/claim", Fake(claims=50), login="RdbtCVS")
        with self.assertRaises(cc.Refused):
            do("/claim", Fake(claims=50), login="rdbtCVS", reviewers=listing("rdbtCVS", "paused"))

    def test_github_dropped_the_assignee(self):
        with self.assertRaisesRegex(cc.Refused, "didn't assign"):
            do("/claim", Fake(assignable=False))


class ReactionTests(unittest.TestCase):
    def test_a_missing_comment_warns_without_failing_confirmation(self):
        missing = subprocess.CompletedProcess([], 1, stderr="gh: Not Found (HTTP 404)")
        with mock.patch.object(cc.subprocess, "run", return_value=missing), \
                mock.patch("sys.stderr", new_callable=io.StringIO) as warning:
            cc.Api("fixture/repo").react(123)
        self.assertIn("HTTP 404", warning.getvalue())

    def test_other_reaction_errors_still_fail(self):
        for message in ("gh: Forbidden (HTTP 403)", "gh: Service Unavailable (HTTP 503)"):
            failure = subprocess.CompletedProcess([], 1, stderr=message)
            with self.subTest(message=message), mock.patch.object(cc.subprocess, "run", return_value=failure):
                with self.assertRaises(RuntimeError) as error:
                    cc.Api("fixture/repo").react(123)
            self.assertIn(message, str(error.exception))


class GraceTests(unittest.TestCase):
    def test_non_author_is_refused_inside_the_window(self):
        api = Fake({5: thread(age=timedelta(minutes=2))})
        with self.assertRaises(cc.Refused):
            do("/claim", api)
        with self.assertRaises(cc.Refused):
            do("/claim", Fake({5: thread(age=timedelta(minutes=59))}), login="member")
        self.assertEqual(api.calls, [])

    def test_refusal_text(self):
        with self.assertRaises(cc.Refused) as e:
            do("/claim", Fake({5: thread(age=timedelta(minutes=2))}))
        self.assertEqual(str(e.exception), "@filer filed this issue 2 minutes ago: they have the first hour to claim it "
                                           "(until 12:58 UTC).")

    def test_author_claims_inside_the_window(self):
        text, api = do("/claim", Fake({5: thread(age=timedelta(minutes=2))}), login="Filer")
        self.assertIsNone(text)
        self.assertEqual(api.calls, [("assign", 5, "Filer")])

    def test_anyone_claims_after_the_window(self):
        do("/claim", Fake({5: thread(age=cc.AUTHOR_GRACE)}))

    def test_bot_filed_issues_have_no_window(self):
        do("/claim", Fake({5: thread(age=timedelta(seconds=5), bot=True)}))
        do("/claim", Fake({5: thread(age=timedelta(seconds=5), author="kira-horizon[bot]")}))


class UnclaimTests(unittest.TestCase):
    def test_own(self):
        text, api = do("/unclaim", Fake({5: thread(holders=("NewComer",))}))
        self.assertIsNone(text)
        self.assertEqual(api.calls, [("unassign", 5, "NewComer")])

    def test_not_held(self):
        with self.assertRaisesRegex(cc.Refused, "don't hold"):
            do("/unclaim", Fake({5: thread(holders=("other",))}))

    def test_someone_elses_needs_the_team(self):
        api = Fake({5: thread(holders=("Other",))})
        with self.assertRaisesRegex(cc.Refused, "trusted reviewers"):
            do("/unclaim @other", api)
        self.assertEqual(api.calls, [])
        text, api = do("/unclaim @other", Fake({5: thread(holders=("Other",))}), login="kacpherek")
        self.assertIn("released @Other's claim, on behalf of @kacpherek", text)
        self.assertEqual(api.calls, [("unassign", 5, "Other")])

    def test_someone_who_holds_nothing(self):
        with self.assertRaisesRegex(cc.Refused, "`ghost` doesn't hold"):
            do("/unclaim @ghost", login="member")


def node(number=7, holders=("dev",), events=(), closing=(), state="OPEN"):
    return {"number": number, "state": state, "assignees": {"nodes": [{"login": h} for h in holders]},
            "closedByPullRequestsReferences": {"nodes": [{"number": c} for c in closing]},
            "timelineItems": {"nodes": list(events)}}


def assigned(login, days_ago, actor="github-actions"):
    when = (NOW - timedelta(days=days_ago)).strftime("%Y-%m-%dT%H:%M:%SZ")
    return {"__typename": "AssignedEvent", "createdAt": when, "actor": {"login": actor}, "assignee": {"login": login}}


def mentioned(state):
    return {"__typename": "CrossReferencedEvent", "source": {"number": 9, "state": state}}


class ReleaseTests(unittest.TestCase):
    def test_stale_claim_released(self):
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 6)]), NOW), ["dev"])

    def test_fresh_claim_kept(self):
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 4)]), NOW), [])

    def test_newest_assignment_counts(self):
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 9), assigned("dev", 1)]), NOW), [])

    def test_hand_assignments_kept(self):
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 30, actor="kacpherek")]), NOW), [])
        self.assertEqual(cc.stale_claims(node(events=[]), NOW), [])

    def test_an_open_pull_request_keeps_it(self):
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 9), mentioned("OPEN")]), NOW), [])
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 9)], closing=(9,)), NOW), [])
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 9), mentioned("CLOSED")]), NOW), ["dev"])
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 9), {"__typename": "CrossReferencedEvent",
                                                                          "source": {}}]), NOW), ["dev"])

    def test_a_saturated_timeline_window_keeps_the_claim(self):
        # With `last: 100`, an open PR link older than the newest 100 events is invisible. Keep the claim
        # rather than unassigning a contributor whose protection we cannot see.
        full = [assigned("other", 1) for _ in range(cc.TIMELINE_WINDOW)]
        self.assertEqual(cc.stale_claims(node(events=[assigned("dev", 6), *full]), NOW), [])

    def test_release_unassigns_and_says_why(self):
        class Api(Fake):
            def assigned_issues(self):
                return [node(7, ("a", "b"), [assigned("a", 6), assigned("b", 2)]), node(8, ("c",), [assigned("c", 8)])]

            def assigned_issue(self, n):
                return next(issue for issue in self.assigned_issues() if issue["number"] == n)

        api = Api()
        self.assertEqual(cc.release(api, NOW, dry_run=True), [(7, "a"), (8, "c")])
        self.assertEqual(api.calls, [])
        cc.release(api, NOW, dry_run=False)
        self.assertEqual([c[:3] for c in api.calls if c[0] == "unassign"], [("unassign", 7, "a"), ("unassign", 8, "c")])
        comments = [c[2] for c in api.calls if c[0] == "comment"]
        self.assertEqual(len(comments), 2)
        self.assertTrue(comments[0].startswith(cc.PREFIX + "released @a's claim: 5 days"))

    def test_release_rechecks_live_protection_before_mutating(self):
        snapshot = node(events=[assigned("dev", 6)])
        saturated = [assigned("dev", 6), *[mentioned("CLOSED") for _ in range(cc.TIMELINE_WINDOW - 1)]]
        cases = (
            ("new closing pull request", node(events=[assigned("dev", 6)], closing=(9,)), []),
            ("new open mention", node(events=[assigned("dev", 6), mentioned("OPEN")]), []),
            ("fresh bot assignment", node(events=[assigned("dev", 6), assigned("dev", 1)]), []),
            ("manual reassignment", node(events=[assigned("dev", 6), assigned("dev", 1, actor="maintainer")]), []),
            ("no longer assigned", node(holders=(), events=[assigned("dev", 6)]), []),
            ("closed issue", node(events=[assigned("dev", 6)], state="CLOSED"), []),
            ("missing issue", None, []),
            ("saturated timeline", node(events=saturated), []),
            ("unchanged stale claim", snapshot, [(7, "dev")]),
        )
        for name, live, expected in cases:
            with self.subTest(case=name):
                class Api(Fake):
                    def __init__(self):
                        super().__init__()
                        self.refreshes = []

                    def assigned_issues(self):
                        return [snapshot]

                    def assigned_issue(self, n):
                        self.refreshes.append(n)
                        return live

                api = Api()
                # Dry-run only reports the listing snapshot, without mutations or extra reads.
                self.assertEqual(cc.release(api, NOW, dry_run=True), [(7, "dev")])
                self.assertEqual(api.calls, [])
                self.assertEqual(api.refreshes, [])
                self.assertEqual(cc.release(api, NOW, dry_run=False), expected)
                self.assertEqual(api.refreshes, [7])
                self.assertEqual([(n, login) for action, n, login in api.calls if action == "unassign"], expected)
                self.assertEqual([n for action, n, _ in api.calls if action == "comment"], [n for n, _ in expected])

    def test_each_initial_candidate_is_refreshed_separately(self):
        snapshot = node(holders=("a", "b", "c"), events=[assigned("a", 6), assigned("b", 6), assigned("c", 1)])
        live = node(holders=("b", "c"), events=[assigned("b", 6), assigned("c", 1),
                                                  assigned("b", 0, actor="maintainer")])

        class Api(Fake):
            def __init__(self):
                super().__init__()
                self.refreshes = []

            def assigned_issues(self):
                return [snapshot]

            def assigned_issue(self, n):
                self.refreshes.append(n)
                return snapshot if len(self.refreshes) == 1 else live

        api = Api()
        self.assertEqual(cc.release(api, NOW, dry_run=False), [(7, "a")])
        self.assertEqual(api.refreshes, [7, 7])
        self.assertEqual([(n, login) for action, n, login in api.calls if action == "unassign"], [(7, "a")])

    def test_initial_listing_still_reads_all_pages(self):
        first = node(7, events=[assigned("dev", 6)])
        second = node(8, events=[assigned("dev", 7)])
        cursors = []

        def fake_gh(*args):
            fields = dict(arg.split("=", 1) for arg in args if "=" in arg)
            self.assertEqual(fields["owner"], "o")
            self.assertEqual(fields["name"], "r")
            self.assertRegex(fields["query"], r"issues\s*\([^)]*states:\s*OPEN")
            self.assertRegex(fields["query"], r"after:\s*\$cursor")
            cursor = fields.get("cursor")
            cursors.append(cursor)
            if cursor is None:
                page = {"nodes": [first], "pageInfo": {"hasNextPage": True, "endCursor": "next"}}
            else:
                self.assertEqual(cursor, "next")
                page = {"nodes": [second], "pageInfo": {"hasNextPage": False, "endCursor": None}}
            return json.dumps({"data": {"repository": {"issues": page}}})

        with mock.patch.object(cc, "gh", side_effect=fake_gh):
            self.assertEqual(cc.Api("o/r").assigned_issues(), [first, second])
        self.assertEqual(cursors, [None, "next"])

    def test_refresh_query_returns_live_issue_and_all_eligibility_fields(self):
        live = node(events=[assigned("dev", 6)], closing=(9,))
        self.assertTrue(callable(getattr(cc.Api, "assigned_issue", None)))

        def fake_gh(*args):
            fields = dict(arg.split("=", 1) for arg in args if "=" in arg)
            self.assertEqual(fields["owner"], "o")
            self.assertEqual(fields["name"], "r")
            query = fields["query"]
            self.assertRegex(query, r"issue\s*\(\s*number:\s*\$number\s*\)")
            self.assertRegex(query, r"\bstate\b")
            self.assertRegex(query, r"assignees\s*\([^)]*first:\s*10")
            self.assertRegex(query, r"closedByPullRequestsReferences\s*\([^)]*includeClosedPrs:\s*false")
            self.assertRegex(query, r"timelineItems\s*\([^)]*last:\s*100")
            self.assertIn("ASSIGNED_EVENT", query)
            self.assertIn("CROSS_REFERENCED_EVENT", query)
            self.assertRegex(query, r"actor\s*\{\s*login\s*\}")
            self.assertIn("createdAt", query)
            return json.dumps({"data": {"repository": {"issue": live if fields["number"] == "7" else None}}})

        with mock.patch.object(cc, "gh", side_effect=fake_gh):
            self.assertEqual(cc.Api("o/r").assigned_issue(7), live)
            self.assertIsNone(cc.Api("o/r").assigned_issue(8))


class WorkflowTests(unittest.TestCase):
    def test_workflow_is_safe(self):
        text = (ROOT / ".github/workflows/claim-command.yml").read_text()
        run_lines = [l.strip() for l in text.splitlines() if l.strip().startswith("run:")]
        self.assertEqual(run_lines, ["run: python3 tools/ci/claim_command.py command",
                                     "run: python3 tools/ci/claim_command.py release"])
        self.assertEqual(text.count("persist-credentials: false"), 2)
        self.assertEqual(text.count("ref: main"), 2)
        self.assertNotIn("pull_request_target", text)
        self.assertNotIn("contents: write", text)
        self.assertNotIn("pull-requests: write", text)
        for line in text.splitlines():
            if "github.event.comment" in line and "run:" in line:
                self.fail(f"comment data in a shell line: {line}")

    def test_every_command_waits_for_the_one_before_it(self):
        # A run reads the claims, then assigns. Two at once could both find an issue free, or both find room for one
        # more claim. `queue: max` keeps every waiting command; without it a third one would cancel the second.
        with mock.patch("sys.path", [str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"), *sys.path]):
            import yaml
        workflow = yaml.safe_load((ROOT / ".github/workflows/claim-command.yml").read_text())
        self.assertEqual(workflow["jobs"]["command"]["concurrency"], {"group": "claim-command", "queue": "max"})


if __name__ == "__main__":
    unittest.main()
