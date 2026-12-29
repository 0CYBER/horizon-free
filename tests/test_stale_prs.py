import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from datetime import datetime, timedelta, timezone

from tools.ci import stale_prs as sp
from tests.environment import patched_environment, workflow_bash

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml

NOW = datetime(2026, 11, 21, 12, 0, tzinfo=timezone.utc)
DAYS = {sp.CONFLICT: 4, sp.CHANGES: 7, sp.DRAFT: 7, "grace": 3}
HEAD = "a" * 40
OTHER = "b" * 40


def ago(days: float) -> str:
    return (NOW - timedelta(days=days)).strftime("%Y-%m-%dT%H:%M:%SZ")


def comment(at, login="someone", bot=False, body=""):
    return {"createdAt": at, "author": {"login": login, "__typename": "Bot" if bot else "User"}, "body": body}


def notice(at, reasons=(sp.CONFLICT,), head=HEAD, login=sp.BOT):
    return comment(at, login=login, bot=True, body=sp.notice_text("o/r", set(reasons), head, DAYS))


def pr(n=1, *, mergeable="CONFLICTING", idle=10, draft=False, base="main", queue=False, labels=(), review=None,
       comments=(), head=HEAD, state="OPEN", label_at=None, label_by=sp.BOT, pushed=None, suite_updated=None,
       requested=(), threads=(), has_prev_comments=False):
    """An open pull request whose last commit is `idle` days old, pushed then unless `pushed` days ago; `review` is
    (days ago, commit it looked at); `requested` the logins asked to review; `threads` review-thread replies. A
    `stale` label was added by `label_by` at `label_at`, by default a second after the newest marker."""
    reviews = []
    if review:
        reviews.append({"state": "CHANGES_REQUESTED", "submittedAt": ago(review[0]), "commit": {"oid": review[1]},
                        "author": {"login": "reviewer", "__typename": "User"}})
    suite = {"createdAt": ago(idle if pushed is None else pushed)}
    if suite_updated is not None:
        suite["updatedAt"] = ago(suite_updated)
    return {"number": n, "state": state, "isDraft": draft, "mergeable": mergeable, "baseRefName": base,
            "reviewDecision": "CHANGES_REQUESTED" if review else None, "headRefOid": head, "createdAt": ago(60),
            "authorAssociation": "CONTRIBUTOR", "author": {"login": "author"}, "headRefName": "topic",
            "headRepository": {"nameWithOwner": "fork/r"},
            "reviewRequests": {"nodes": [{"requestedReviewer": {"login": login}} for login in requested]},
            "commits": {"nodes": [{"commit": {"pushedDate": ago(idle if pushed is None else pushed),
                                              "checkSuites": {"nodes": [suite]}}}]},
            "reviewThreads": {"nodes": [{"comments": {"nodes": [reply]}} for reply in threads]},
            "mergeQueueEntry": {"id": "q"} if queue else None,
            "labels": {"nodes": [{"name": name} for name in labels]},
            "latestOpinionatedReviews": {"nodes": reviews},
            "timelineItems": {"nodes": [{"__typename": "PullRequestCommit", "commit": {"committedDate": ago(idle)}}]},
            "comments": {"pageInfo": {"hasPreviousPage": has_prev_comments}, "nodes": list(comments)},
            "labelEvents": {"nodes": [{"createdAt": label_at or label_time(comments), "actor": {"login": label_by},
                                       "label": {"name": "stale"}}] if "stale" in labels else []}}


def label_time(comments):
    markers = [c["createdAt"] for c in comments if sp.MARKER.search(c.get("body") or "")]
    if not markers:
        return ago(5)
    return (sp.when(max(markers)) + timedelta(seconds=1)).strftime("%Y-%m-%dT%H:%M:%SZ")


def decide(p):
    return sp.decide(p, NOW, DAYS)


@unittest.skipUnless(workflow_bash() and shutil.which("jq"), "needs bash and jq")
class CancellationTests(unittest.TestCase):
    def cancel(self, *pages, fail=False):
        workflow = yaml.safe_load((ROOT / ".github/workflows/stale-prs.yml").read_text(encoding="utf-8"))
        script = workflow["jobs"]["cancel"]["steps"][0]["run"]
        # Exercise the actual pipeline, including jq's argument parsing, without touching any GitHub runs.
        stub = r'''
        gh() {
          if [[ $1 == api ]]; then
            [[ "$*" != *"--arg"* ]] || return 1
            [[ "$FAIL" != yes ]] || return 2
            if [[ "$*" == *"status=queued"* ]]; then
              printf '%s\n' "$PAGES"
            fi
          elif [[ "$1 $2" == "run cancel" ]]; then
            printf '%s\n' "${@: -1}"
          else
            return 1
          fi
        }
        '''
        if os.name == "nt":
            stub += 'jq() { command jq -b "$@"; }\n'
        closed = [{"number": 123, "repo": "fork/r", "head": HEAD, "branch": "topic", "closed_at": ago(0)}]
        data = "\n".join(json.dumps({"workflow_runs": page}) for page in pages)
        return subprocess.run([workflow_bash(), "-e", "-c", stub + script], text=True, capture_output=True,
                              env={**os.environ, "REPO": "o/r", "CLOSED": json.dumps(closed), "PAGES": data,
                                   "FAIL": "yes" if fail else "no"}, timeout=30)

    def test_only_owned_runs_through_close_are_cancelled_once_across_pages(self):
        run = {"id": 11, "head_repository": {"full_name": "fork/r"}, "head_sha": HEAD,
               "created_at": ago(0), "pull_requests": []}
        result = self.cancel([run, dict(run, id=12, head_sha=OTHER, pull_requests=[{"number": 123}]),
                              dict(run, id=13, pull_requests=[{"number": 456}])],
                             [run, dict(run, id=14, created_at=ago(-1)), dict(run, id=15, head_sha=OTHER),
                              dict(run, id=16, head_repository={"full_name": "other/r"}), dict(run, id=17)])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertCountEqual(result.stdout.splitlines(), ["11", "12", "17"])

    def test_failed_run_listing_fails_the_job(self):
        result = self.cancel(fail=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")


class TriggerTests(unittest.TestCase):
    def test_conflicting_four_idle_days_warns(self):
        self.assertEqual(decide(pr(idle=4.1)), "warn")
        self.assertEqual(decide(pr(idle=3.9)), "skip")

    def test_only_the_authors_comment_resets_the_author_clock(self):
        # The author's own comment is activity; a maintainer's comment after a 10-day-old push is exactly the
        # PR the sweep used to miss (#19327).
        self.assertEqual(decide(pr(idle=10, comments=[comment(ago(1), login="author")])), "skip")
        self.assertEqual(decide(pr(idle=10, comments=[comment(ago(1))])), "warn")
        self.assertEqual(decide(pr(idle=10, comments=[comment(ago(1), bot=True)])), "warn")

    def test_an_author_who_answered_the_team_is_not_swept(self):
        p = pr(idle=10, comments=[comment(ago(10), login="author"), comment(ago(5)),
                                  comment(ago(1), login="author")])
        self.assertEqual(decide(p), "skip")

    def test_a_reopen_counts_as_activity(self):
        p = pr(idle=10)
        p["timelineItems"]["nodes"].append({"__typename": "ReopenedEvent", "createdAt": ago(1),
                                          "actor": {"login": "author"}})
        self.assertEqual(decide(p), "skip")
        p = pr(idle=10)
        p["timelineItems"]["nodes"].append({"__typename": "ReopenedEvent", "createdAt": ago(1),
                                          "actor": {"login": "maintainer"}})
        self.assertEqual(decide(p), "warn")

    def test_a_push_counts_from_when_it_arrived_not_when_the_commit_was_made(self):
        self.assertEqual(decide(pr(idle=10, pushed=1)), "skip")
        # A check suite's updatedAt also moves on a CI rerun: it is not the author's activity (#19327).
        self.assertEqual(decide(pr(idle=10, pushed=10, suite_updated=1)), "warn")

    def test_a_reply_in_a_review_thread_counts_as_activity(self):
        self.assertEqual(decide(pr(idle=10, threads=[{"publishedAt": ago(1),
                                                      "author": {"login": "author", "__typename": "User"}}])),
                         "skip")
        self.assertEqual(decide(pr(idle=10, threads=[{"publishedAt": ago(1),
                                                      "author": {"login": "reviewer", "__typename": "User"}}])),
                         "warn")
        self.assertEqual(decide(pr(idle=10, threads=[{"publishedAt": ago(1),
                                                      "author": {"__typename": "Bot"}}])),
                         "warn")

    def test_asked_for_another_review_waits_for_the_reviewer(self):
        self.assertEqual(decide(pr(mergeable="MERGEABLE", idle=20, review=(10, HEAD), requested=["Reviewer"])),
                         "skip")
        self.assertEqual(decide(pr(mergeable="MERGEABLE", idle=20, review=(10, HEAD), requested=["someone"])),
                         "warn")

    def test_changes_requested_seven_days_on_the_same_head_warns(self):
        self.assertEqual(decide(pr(mergeable="MERGEABLE", idle=20, review=(7.1, HEAD))), "warn")
        self.assertEqual(decide(pr(mergeable="MERGEABLE", idle=20, review=(6.9, HEAD))), "skip")

    def test_a_ci_rerun_does_not_reset_the_changes_requested_clock(self):
        self.assertEqual(decide(pr(mergeable="MERGEABLE", idle=20, review=(10, HEAD), suite_updated=1)), "warn")

    def test_a_push_after_the_review_waits_for_the_reviewer(self):
        # reviewDecision stays CHANGES_REQUESTED until the reviewer looks again: that's not on the author.
        self.assertEqual(decide(pr(mergeable="MERGEABLE", idle=20, review=(10, OTHER))), "skip")

    def test_unknown_mergeable_is_never_acted_on(self):
        self.assertEqual(decide(pr(mergeable="UNKNOWN", idle=30)), "skip")
        self.assertEqual(decide(pr(mergeable="UNKNOWN", idle=30, review=(10, HEAD))), "skip")
        labelled = pr(mergeable="UNKNOWN", labels=["stale"], comments=[notice(ago(5))])
        self.assertEqual(decide(labelled), "wait")

    def test_clean_and_approved_is_left_alone(self):
        self.assertEqual(decide(pr(mergeable="MERGEABLE", idle=30)), "skip")

    def test_exclusions(self):
        for p in (pr(base="feature"), pr(queue=True), pr(labels=["Keep-Open"]),
                  pr(labels=["proposal"]), pr(labels=["tracker"]), pr(labels=["release-now"]), pr(labels=["pinned"])):
            self.assertEqual(decide(p), "skip")


class DraftTests(unittest.TestCase):
    def test_a_draft_warns_after_seven_idle_days(self):
        self.assertEqual(decide(pr(draft=True, idle=7.1)), "warn")
        self.assertEqual(decide(pr(draft=True, idle=6.9)), "skip")
        # A clean, mergeable draft counts too: being an idle draft is the reason on its own.
        self.assertEqual(decide(pr(draft=True, mergeable="MERGEABLE", idle=7.1)), "warn")

    def test_a_draft_only_reports_the_draft_reason(self):
        # Five idle days would warn a conflicting ready pull request, but a draft gets the longer window.
        self.assertEqual(decide(pr(draft=True, idle=5)), "skip")
        self.assertEqual(sp.reasons(pr(draft=True, idle=5), NOW, DAYS), set())
        # At ten days a draft that also conflicts and has changes requested still reports only `draft`.
        p = pr(draft=True, idle=10, review=(10, HEAD))
        self.assertEqual(sp.reasons(p, NOW, DAYS), {sp.DRAFT})
        self.assertEqual(decide(p), "warn")

    def test_the_draft_clock_is_the_authors(self):
        # The same author clock as conflicts (#19327): only the author's own activity resets it.
        self.assertEqual(decide(pr(draft=True, idle=10, comments=[comment(ago(1), login="author")])), "skip")
        self.assertEqual(decide(pr(draft=True, idle=10, comments=[comment(ago(1))])), "warn")
        self.assertEqual(decide(pr(draft=True, idle=10, comments=[comment(ago(1), bot=True)])), "warn")
        self.assertEqual(decide(pr(draft=True, idle=10, pushed=1)), "skip")
        self.assertEqual(decide(pr(draft=True, idle=10, pushed=10, suite_updated=1)), "warn")
        author_thread = [{"publishedAt": ago(1), "author": {"login": "author", "__typename": "User"}}]
        reviewer_thread = [{"publishedAt": ago(1), "author": {"login": "reviewer", "__typename": "User"}}]
        self.assertEqual(decide(pr(draft=True, idle=10, threads=author_thread)), "skip")
        self.assertEqual(decide(pr(draft=True, idle=10, threads=reviewer_thread)), "warn")

    def test_a_reopen_resets_only_an_authors_draft_clock(self):
        for actor, outcome in (("author", "skip"), ("maintainer", "warn")):
            p = pr(draft=True, idle=10)
            p["timelineItems"]["nodes"].append({"__typename": "ReopenedEvent", "createdAt": ago(1),
                                                "actor": {"login": actor}})
            self.assertEqual(decide(p), outcome)

    def test_converting_to_a_draft_resets_only_an_authors_clock(self):
        # An author who converts a long-waiting ready pull request to a draft to rework it has just acted;
        # without the event in `ACTIVITY` the next sweep would mark it stale at once. The query is a
        # machine-consumed contract, so pin it here: the synthetic timeline alone would pass either way.
        self.assertIn("CONVERT_TO_DRAFT_EVENT", sp.ACTIVITY)
        self.assertIn("ConvertToDraftEvent", sp.ACTIVITY)
        for actor, outcome in (("author", "skip"), ("maintainer", "warn")):
            p = pr(draft=True, idle=10)
            p["timelineItems"]["nodes"].append({"__typename": "ConvertToDraftEvent", "createdAt": ago(1),
                                                "actor": {"login": actor}})
            self.assertEqual(decide(p), outcome)

    def test_draft_exclusions_still_apply(self):
        for p in (pr(draft=True, base="feature"), pr(draft=True, queue=True), pr(draft=True, labels=["keep-open"]),
                  pr(draft=True, labels=["proposal"]), pr(draft=True, labels=["tracker"]),
                  pr(draft=True, labels=["release-now"]), pr(draft=True, labels=["pinned"])):
            self.assertEqual(decide(p), "skip")
        # A labelled draft that gains a protected label clears, like any other excluded pull request.
        self.assertEqual(decide(pr(draft=True, labels=["stale", "keep-open"],
                                   comments=[notice(ago(5), reasons=(sp.DRAFT,))])), "clear")

    def test_unknown_draft_is_never_acted_on(self):
        self.assertEqual(decide(pr(draft=True, mergeable="UNKNOWN", idle=30)), "skip")
        labelled = pr(draft=True, mergeable="UNKNOWN", idle=30, labels=["stale"],
                      comments=[notice(ago(5), reasons=(sp.DRAFT,))])
        self.assertEqual(decide(labelled), "wait")


class NoticeTests(unittest.TestCase):
    def test_conflict_cleared_by_a_push_clears(self):
        p = pr(labels=["stale"], comments=[notice(ago(2))], head=OTHER)
        self.assertEqual(decide(p), "clear")

    def test_conflict_resolved_by_main_clears(self):
        self.assertEqual(decide(pr(mergeable="MERGEABLE", labels=["stale"], comments=[notice(ago(2))])), "clear")

    def test_a_persons_comment_after_the_notice_clears(self):
        p = pr(labels=["stale"], comments=[notice(ago(3.5)), comment(ago(1))])
        self.assertEqual(decide(p), "clear")

    def test_a_persons_review_after_the_notice_clears_and_a_bots_doesnt(self):
        for bot, outcome in ((False, "clear"), (True, "close")):
            p = pr(labels=["stale"], comments=[notice(ago(4))])
            p["timelineItems"]["nodes"].append({"__typename": "PullRequestReview", "submittedAt": ago(1),
                                                "author": {"__typename": "Bot" if bot else "User"}})
            self.assertEqual(decide(p), outcome)

    def test_an_earlier_cycles_notice_doesnt_count(self):
        # Warned, cleared, labelled again without a fresh marker: left alone as unclear.
        self.assertEqual(decide(pr(labels=["stale"], comments=[notice(ago(9))], label_at=ago(4))), "unclear")
        self.assertEqual(decide(pr(labels=["stale"], comments=[notice(ago(4))], label_by="someone")), "unclear")

    def test_triage_bot_label_without_marker_is_left_alone(self):
        # `/label stale` via triage-command.yml uses github-actions without posting our marker: never auto-closes.
        self.assertEqual(decide(pr(labels=["stale"])), "unclear")
        self.assertEqual(decide(pr(mergeable="MERGEABLE", labels=["stale"])), "unclear")
        self.assertEqual(decide(pr(mergeable="UNKNOWN", labels=["stale"])), "unclear")

    def test_an_exclusion_label_clears(self):
        self.assertEqual(decide(pr(labels=["stale", "keep-open"], comments=[notice(ago(5))])), "clear")

    def test_exclusion_does_not_clear_a_stale_label_without_our_notice(self):
        for exclusion in ({"labels": ["stale", "keep-open"]}, {"queue": True, "labels": ["stale"]},
                          {"base": "release", "labels": ["stale"]}):
            for label_by in ("maintainer", sp.BOT):
                with self.subTest(exclusion=exclusion, label_by=label_by):
                    self.assertEqual(decide(pr(**exclusion, label_by=label_by)), "unclear")

    def test_a_draft_marked_ready_clears(self):
        for actor in ("author", "maintainer"):
            p = pr(draft=True, labels=["stale"], comments=[notice(ago(2), reasons=(sp.DRAFT,))])
            p["timelineItems"]["nodes"].append({"__typename": "ReadyForReviewEvent", "createdAt": ago(1),
                                                "actor": {"login": actor}})
            p["isDraft"] = False
            self.assertEqual(decide(p), "clear")

    def test_a_ready_draft_notice_clears_whatever_it_is_now(self):
        # Even with no ready event in the window: the named `draft` reason is gone once it is ready, so the
        # label clears instead of closing on an old draft notice. The next run judges it afresh.
        for mergeable in ("MERGEABLE", "CONFLICTING"):
            p = pr(mergeable=mergeable, labels=["stale"], comments=[notice(ago(4), reasons=(sp.DRAFT,))])
            self.assertEqual(decide(p), "clear")

    def test_a_draft_clears_on_activity_after_the_notice(self):
        # A push (a new head), a person's comment and a reopen after the notice all take the label off.
        self.assertEqual(decide(pr(draft=True, labels=["stale"], head=OTHER,
                                   comments=[notice(ago(2), reasons=(sp.DRAFT,))])), "clear")
        for comments in ([comment(ago(1))], [comment(ago(1), login="author")]):
            p = pr(draft=True, labels=["stale"],
                   comments=[notice(ago(2), reasons=(sp.DRAFT,)), *comments])
            self.assertEqual(decide(p), "clear")
        p = pr(draft=True, labels=["stale"], comments=[notice(ago(2), reasons=(sp.DRAFT,))])
        p["timelineItems"]["nodes"].append({"__typename": "ReopenedEvent", "createdAt": ago(1),
                                            "actor": {"login": "maintainer"}})
        self.assertEqual(decide(p), "clear")

    def test_a_draft_closes_after_the_grace(self):
        self.assertEqual(decide(pr(draft=True, labels=["stale"],
                                   comments=[notice(ago(3.1), reasons=(sp.DRAFT,))])), "close")
        self.assertEqual(decide(pr(draft=True, labels=["stale"],
                                   comments=[notice(ago(2.9), reasons=(sp.DRAFT,))])), "wait")

    def test_the_draft_notice_names_the_reason_and_the_head(self):
        text = sp.notice_text("o/r", {sp.DRAFT}, HEAD, DAYS)
        self.assertIn("draft", text)
        self.assertIn("7 days", text)
        self.assertIn("ready for review", text)
        self.assertNotIn("conflicts", text)
        self.assertIn("closed in 3 days", text)
        self.assertEqual(sp.MARKER.search(text).groups(), ("draft", HEAD))
        self.assertIn("ready for review", sp.closing_text("o/r", DAYS))

    def test_closes_three_days_after_the_notice(self):
        self.assertEqual(decide(pr(labels=["stale"], comments=[notice(ago(3.1))])), "close")
        self.assertEqual(decide(pr(labels=["stale"], comments=[notice(ago(2.9))])), "wait")

    def test_bot_comments_after_the_notice_dont_stop_the_close(self):
        p = pr(labels=["stale"], comments=[notice(ago(4)), comment(ago(1), login="coderabbitai", bot=True)])
        self.assertEqual(decide(p), "close")

    def test_a_ci_rerun_after_the_notice_doesnt_stop_the_close(self):
        self.assertEqual(decide(pr(labels=["stale"], comments=[notice(ago(4))], suite_updated=1)), "close")

    def test_only_the_reason_named_closes(self):
        # Warned for the conflict, which went away; the review clock never had its own notice.
        p = pr(mergeable="MERGEABLE", review=(20, HEAD), labels=["stale"], comments=[notice(ago(4))])
        self.assertEqual(decide(p), "clear")
        p = pr(mergeable="MERGEABLE", review=(20, HEAD), labels=["stale"],
               comments=[notice(ago(4), reasons=(sp.CONFLICT, sp.CHANGES))])
        self.assertEqual(decide(p), "close")

    def test_a_label_a_person_added_is_left_alone(self):
        self.assertEqual(decide(pr(labels=["stale"], label_by="someone")), "unclear")
        self.assertEqual(decide(pr(labels=["stale"], label_by="someone", comments=[notice(ago(5))])), "unclear")

    def test_only_the_tokens_marker_counts(self):
        # Someone else's marker is ignored: a stale label without our own marker stays unclear, never closes.
        forged = notice(ago(5), login="mallory")
        forged["author"]["__typename"] = "User"
        self.assertEqual(decide(pr(labels=["stale"], comments=[forged], label_at=ago(5))), "unclear")
        other = notice(ago(5), login="other-bot")
        self.assertEqual(decide(pr(labels=["stale"], comments=[other], label_at=ago(5))), "unclear")

    def test_the_notice_names_the_reason_and_the_head(self):
        text = sp.notice_text("o/r", {sp.CHANGES}, HEAD, DAYS)
        self.assertIn("Changes were requested", text)
        self.assertNotIn("conflicts", text)
        self.assertIn("closed in 3 days", text)
        self.assertEqual(sp.MARKER.search(text).groups(), ("changes", HEAD))


class FakeApi:
    def __init__(self, prs, apply=True, fresh=None, fresh_after=None, labels=("stale",)):
        self.repo = "o/r"
        self.apply = apply
        self.prs = prs
        self.fresh = fresh or {}  # n -> the pull request as it reads once `fresh_after[n]` reads (default 1) are done
        self.fresh_after = fresh_after or {}
        self.reads = {}
        self._labels = set(labels)
        self.calls = []

    def labels(self):
        return self._labels

    def open_pulls(self):
        return self.prs

    def pull(self, n):
        self.reads[n] = self.reads.get(n, 0) + 1
        if self.reads[n] > self.fresh_after.get(n, 1) and n in self.fresh:
            return self.fresh[n]
        return next(p for p in self.prs if p["number"] == n)

    def label(self, n):
        self.calls.append(("label", n))

    def unlabel(self, n):
        self.calls.append(("unlabel", n))

    def comment(self, n, text):
        self.calls.append(("comment", n))

    def close(self, n):
        self.calls.append(("close", n))


def sweep(api, cap=30, waits=None, closed=None):
    return sp.sweep(api, DAYS, cap, now=NOW, wait=(waits.append if waits is not None else lambda s: None),
                    log=lambda line: None, closed=closed)


class SweepTests(unittest.TestCase):
    def mixed(self):
        return [pr(1, idle=10), pr(2, labels=["stale"], comments=[notice(ago(4))]),
                pr(3, mergeable="MERGEABLE", labels=["stale"], comments=[notice(ago(1))]), pr(4, idle=1)]

    def test_apply_acts_in_order(self):
        api = FakeApi(self.mixed())
        done = sweep(api)
        self.assertEqual({k: v for k, v in done.items() if k != "skip"}, {"clear": [3], "close": [2], "warn": [1]})
        self.assertEqual(api.calls, [("unlabel", 3), ("close", 2), ("comment", 2), ("comment", 1), ("label", 1)])

    def test_dry_run_writes_nothing(self):
        api = FakeApi(self.mixed(), apply=False)
        done = sweep(api)
        self.assertEqual(done["warn"], [1])
        self.assertEqual(api.calls, [])

    def test_the_real_api_refuses_writes_in_a_dry_run(self):
        with self.assertRaises(AssertionError):
            sp.Api("o/r", apply=False).comment(1, "x")

    def test_the_cap_holds_the_rest_for_the_next_run(self):
        api = FakeApi([pr(n, idle=10) for n in range(1, 6)])
        done = sweep(api, cap=2)
        self.assertEqual(done["warn"], [1, 2])
        self.assertEqual(done["warn next run"], [3, 4, 5])
        self.assertEqual(len(api.calls), 4)

    def test_a_close_reads_the_pull_request_again(self):
        listed = pr(2, labels=["stale"], comments=[notice(ago(4))])
        pushed = pr(2, labels=["stale"], comments=[notice(ago(4))], head=OTHER)
        api = FakeApi([listed], fresh={2: pushed})
        done = sweep(api)
        self.assertEqual(done["recheck"], [2])
        self.assertEqual(api.calls, [])

    def test_excluded_stale_labels_use_current_notice_provenance(self):
        class ListWithoutNotice(FakeApi):
            def open_pulls(self):
                # The actual list query omits comment bodies and label events.
                return [{**{k: v for k, v in p.items() if k != "labelEvents"},
                         "comments": {"nodes": [{k: v for k, v in c.items() if k != "body"}
                                                     for c in p["comments"]["nodes"]]}}
                        for p in self.prs]

        requests = [
            pr(1, labels=["stale", "keep-open"], label_by="maintainer"),
            pr(2, labels=["stale", "keep-open"]),  # /label stale, no marker
            pr(3, queue=True, labels=["stale"], label_by="maintainer"),
            pr(4, base="release", labels=["stale"], label_by="maintainer"),
            pr(5, labels=["stale"], label_by="maintainer"),
            pr(6, labels=["stale", "keep-open"], comments=[notice(ago(5))]),
            pr(7, mergeable="MERGEABLE", labels=["stale"], comments=[notice(ago(5))]),
            pr(8, labels=["stale"], comments=[notice(ago(5))]),
        ]
        api = ListWithoutNotice(requests)
        done = sweep(api)
        self.assertEqual(done["unclear"], [1, 2, 3, 4, 5])
        self.assertEqual(done["clear"], [6, 7])
        self.assertEqual(done["close"], [8])
        self.assertEqual(api.calls, [("unlabel", 6), ("unlabel", 7), ("close", 8), ("comment", 8)])

    def test_unreadable_excluded_labels_do_not_block_other_actions(self):
        class Unreadable(FakeApi):
            def pull(self, n):
                if n == 1:
                    raise RuntimeError("gh api graphql: HTTP 404")
                return super().pull(n)

        for excluded in (
            pr(1, labels=["stale", "keep-open"], comments=[notice(ago(5))]),
            pr(1, labels=["stale"], base="release", comments=[notice(ago(5))]),
            pr(1, labels=["stale"], queue=True, comments=[notice(ago(5))]),
        ):
            with self.subTest(excluded=excluded):
                api = Unreadable([
                    excluded,
                    pr(2, labels=["stale", "keep-open"], comments=[notice(ago(5))]),
                    pr(3, labels=["stale"], comments=[notice(ago(5))]),
                    pr(4),
                ])
                done = sweep(api)
                self.assertEqual(done["excluded unreadable"], [1])
                self.assertEqual(done["clear"], [2])
                self.assertEqual(done["close"], [3])
                self.assertEqual(done["warn"], [4])
                self.assertEqual(api.calls, [("unlabel", 2), ("close", 3), ("comment", 3),
                                             ("comment", 4), ("label", 4)])

    def test_an_excluded_clear_that_becomes_unreadable_is_left_untouched(self):
        class BecomesUnreadable(FakeApi):
            def pull(self, n):
                if n == 1 and n in self.reads:
                    raise RuntimeError("gh api graphql: HTTP 404")
                return super().pull(n)

        api = BecomesUnreadable([
            pr(1, labels=["stale", "keep-open"], comments=[notice(ago(5))]),
            pr(2, labels=["stale"], comments=[notice(ago(5))]),
        ])
        done = sweep(api)
        self.assertEqual(done["excluded unreadable"], [1])
        self.assertEqual(done["close"], [2])
        self.assertEqual(api.calls, [("close", 2), ("comment", 2)])

    def test_a_nonexcluded_unreadable_pull_remains_an_error(self):
        class Unreadable(FakeApi):
            def pull(self, n):
                if n == 1:
                    raise RuntimeError("gh api graphql: HTTP 404")
                return super().pull(n)

        for first in (pr(1, labels=["stale"], comments=[notice(ago(5))]), pr(1)):
            with self.subTest(first=first):
                api = Unreadable([first, pr(2)])
                with self.assertRaisesRegex(RuntimeError, "HTTP 404"):
                    sweep(api)
                self.assertEqual(api.calls, [])

    def test_a_clear_reads_the_pull_request_again(self):
        old = pr(1, mergeable="MERGEABLE", labels=["stale"], comments=[notice(ago(5))])
        for fresh in (
            pr(1, mergeable="MERGEABLE", labels=["stale"], comments=[notice(ago(5))],
               label_by="maintainer", label_at=ago(0.1)),
            pr(1, mergeable="MERGEABLE", labels=["stale"], comments=[notice(ago(5))],
               label_at=ago(0.1)),  # triage relabel, old notice no longer matches
            pr(1, labels=["stale"], comments=[notice(ago(5))]),  # no longer resolved
            pr(1, mergeable="MERGEABLE"),  # already cleared
            pr(1, mergeable="MERGEABLE", labels=["stale"], comments=[notice(ago(5))], state="CLOSED"),
        ):
            with self.subTest(fresh=fresh):
                api = FakeApi([old], fresh={1: fresh})
                self.assertEqual(sweep(api).get("recheck"), [1])
                self.assertEqual(api.calls, [])

    def test_a_warning_reads_the_pull_request_again(self):
        for fresh in (pr(1, idle=1, draft=True), pr(1, mergeable="MERGEABLE", idle=10),
                      pr(1, idle=10, labels=["keep-open"]),
                      pr(1, idle=10, comments=[comment(ago(0.1), login="author")])):
            api = FakeApi([pr(1, idle=10)], fresh={1: fresh}, fresh_after={1: 0})
            self.assertEqual(sweep(api)["recheck"], [1])
            self.assertEqual(api.calls, [])

    def test_a_draft_is_warned_and_then_closed(self):
        api = FakeApi([pr(1, draft=True, mergeable="MERGEABLE", idle=10)])
        self.assertEqual(sweep(api)["warn"], [1])
        self.assertEqual(api.calls, [("comment", 1), ("label", 1)])
        api = FakeApi([pr(2, draft=True, labels=["stale"], comments=[notice(ago(4), reasons=(sp.DRAFT,))])])
        self.assertEqual(sweep(api)["close"], [2])
        self.assertEqual(api.calls, [("close", 2), ("comment", 2)])

    def test_a_missing_label_after_notice_adds_only_the_label(self):
        # If comment succeeded and labelling failed on a prior run, next run adds only the label (no duplicate).
        api = FakeApi([pr(1, idle=10, comments=[notice(ago(1))])])
        self.assertEqual(sweep(api)["warn"], [1])
        self.assertEqual(api.calls, [("label", 1)])

    def test_truncated_comment_window_skips_warning_to_avoid_duplicates(self):
        api = FakeApi([pr(1, idle=10, has_prev_comments=True)])
        self.assertEqual(sweep(api)["recheck"], [1])
        self.assertEqual(api.calls, [])

    def test_closed_heads_are_handed_on_for_cancelling(self):
        closed = []
        sweep(FakeApi([pr(2, labels=["stale"], comments=[notice(ago(4))])]), closed=closed)
        self.assertEqual(closed, [{
            "number": 2,
            "branch": "topic",
            "repo": "fork/r",
            "head": HEAD,
            "closed_at": NOW.strftime("%Y-%m-%dT%H:%M:%SZ"),
        }])
        closed = []
        sweep(FakeApi([pr(2, labels=["stale"], comments=[notice(ago(4))])], apply=False), closed=closed)
        self.assertEqual(closed, [])

    def test_the_closed_heads_reach_the_workflow_output(self):
        def fake(api, days, cap, closed):
            closed.append({"branch": "b", "repo": "o/r"})
            raise RuntimeError("a later write failed")
        with tempfile.TemporaryDirectory() as tmp:
            out = os.path.join(tmp, "out")
            with patched_environment({"GITHUB_OUTPUT": out}), mock.patch.object(sp, "sweep", fake):
                with self.assertRaises(RuntimeError):
                    sp.main(["--apply"])
            with open(out, encoding="utf-8") as f:
                self.assertEqual(f.read(), 'closed=[{"branch": "b", "repo": "o/r"}]\n')

    def test_unknown_waits_once_and_reads_again(self):
        waits = []
        api = FakeApi([pr(1, mergeable="UNKNOWN")])
        sweep(api, waits=waits)
        self.assertEqual(waits, [sp.MERGEABLE_WAIT_S])
        waits.clear()
        # Drafts are swept now, so an unknown draft waits like any other pull request; an excluded one does not.
        sweep(FakeApi([pr(1, mergeable="UNKNOWN", draft=True)]), waits=waits)
        self.assertEqual(waits, [sp.MERGEABLE_WAIT_S])
        waits.clear()
        sweep(FakeApi([pr(1, mergeable="UNKNOWN", draft=True, labels=["keep-open"])]),
              waits=waits)
        self.assertEqual(waits, [])

    def test_the_command_line(self):
        seen = []
        with mock.patch.object(sp, "sweep", side_effect=lambda api, days, cap, closed: seen.append((api.apply, days, cap))):
            sp.main([])
            sp.main(["--dry-run", "--conflict-days", "5"])
            sp.main(["--apply", "--max-actions", "50"])
            sp.main(["--draft-days", "9"])
        self.assertEqual(seen, [(False, DAYS, 30), (False, {**DAYS, sp.CONFLICT: 5}, 30), (True, DAYS, 50),
                                (False, {**DAYS, sp.DRAFT: 9}, 30)])
        with self.assertRaises(SystemExit), mock.patch("sys.stderr"):
            sp.main(["--apply", "--dry-run"])

    def test_a_missing_label_stops_an_applied_run(self):
        with self.assertRaises(SystemExit):
            sweep(FakeApi([pr(1)], labels=()))
        sweep(FakeApi([pr(1)], apply=False, labels=()))  # a dry run doesn't need it


class ApiFailureTests(unittest.TestCase):
    TRUNCATED = "gh api graphql: unexpected end of JSON input"

    def test_truncated_list_page_retries_without_losing_items(self):
        def page(number, cursor):
            return json.dumps({"data": {"repository": {"pullRequests": {
                "nodes": [{"number": number}],
                "pageInfo": {"hasNextPage": cursor is not None, "endCursor": cursor},
            }}}})

        responses = [page(1, "next"), RuntimeError(self.TRUNCATED), page(2, None)]
        with mock.patch.object(sp, "gh", side_effect=responses) as gh, mock.patch.object(sp.time, "sleep") as wait:
            self.assertEqual(sp.Api("o/r", apply=False).open_pulls(), [{"number": 1}, {"number": 2}])
        self.assertEqual(gh.call_args_list[1], gh.call_args_list[2])
        wait.assert_called_once_with(sp.READ_RETRY_S)

    def test_failed_reads_remain_errors(self):
        for message, attempts in ((self.TRUNCATED, sp.READ_ATTEMPTS), ("gh api graphql: HTTP 403", 1)):
            with self.subTest(message=message), mock.patch.object(sp, "gh", side_effect=RuntimeError(message)) as gh, \
                    mock.patch.object(sp.time, "sleep") as wait:
                with self.assertRaises(RuntimeError):
                    sp.Api("o/r", apply=False).open_pulls()
                self.assertEqual(gh.call_count, attempts)
                self.assertEqual(wait.call_count, attempts - 1)

    def test_comment_is_not_repeated_after_an_ambiguous_response(self):
        with mock.patch.object(sp, "gh", side_effect=RuntimeError("gh api: unexpected end of JSON input")) as gh:
            with self.assertRaises(RuntimeError):
                sp.Api("o/r", apply=True).comment(1, "Fixture notice")
        self.assertEqual(gh.call_count, 1)


if __name__ == "__main__":
    unittest.main()
