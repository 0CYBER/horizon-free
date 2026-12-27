import errno
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools.ci import nightly_set as ns
from tests.environment import patched_environment

ROOT = Path(__file__).resolve().parents[1]
NOW = "2026-10-28T12:00:00+00:00"
PATTERNS = ns.guarded_patterns((ROOT / ".github/CODEOWNERS").read_text())
# Fixture accounts: the decision is by numeric ID, so each test login has one. Ludovic's real ID may not be filled in
# yet (tools/ci/resolve_reviewer_ids.py), so tests use their own unless it is.
LUDOVIC_ID = ns.OWNER_ID or 1
ns.OWNER_ID = LUDOVIC_ID
IDS = {"ludovic111": LUDOVIC_ID, "kacpherek": 101, "rdbtcvs": 102, "levzzz5154": 104}


def actor(login):
    return ns.Actor(login, IDS.get(login.lower(), 9999))


def listing(*lines):
    """A reviewers file: `kacpherek` becomes `101 kacpherek`; other lines stay as written."""
    return ns.read_reviewers("".join((f"{IDS[l.lower()]} {l}" if l.lower() in IDS else l) + "\n" for l in lines))


def pr(n, head="h", state="open", files=("crates/horizon-world/src/lib.rs",), base="main"):
    return ns.PullRequest(n, state, f"{head}{n}", f"Fix {n}", f"dev{n}", base, list(files))


def lookup(*prs):
    known = {p.number: p for p in prs}
    return lambda n: known.get(n)


def run(state, text, login="kacpherek", *prs):
    return ns.apply(state, ns.parse(text), actor(login), NOW, lookup(*prs), PATTERNS)


class CommandTests(unittest.TestCase):
    """command(), as nightly-command.yml runs it: the comment in the environment, the answer posted back."""

    def run_command(self, body, author=ns.OWNER, state=None, prs=(), builds=(), dispatch=None, records=(),
                    repo="horizon-rust/horizon", push=None):
        """`state` is what the branch holds, changed in place by a push; `records` the requests in builds.jsonl."""
        answers = []
        state = {"prs": [], "blocked": []} if state is None else state

        def write(new, *_):
            state.clear()
            state.update(new)
            return "sha"

        self.runs = getattr(self, "runs", 0) + 1
        lines = "".join(json.dumps({"request": request}) + "\n" for request in records)
        env = {"GITHUB_REPOSITORY": repo, "GITHUB_RUN_ID": str(self.runs), "GITHUB_RUN_ATTEMPT": "1",
               "ISSUE": "1", "AUTHOR": author,
               "AUTHOR_ID": str(IDS.get(author.lower(), 9999)), "BODY": body, "COMMENT_URL": "", "GH_TOKEN": "token"}
        with patched_environment(env), \
                mock.patch.object(ns, "load_state", lambda *_: (json.loads(json.dumps(state)), lines, None)), \
                mock.patch.object(ns, "write_state", write), \
                mock.patch.object(ns, "push", push or (lambda *_: True)), \
                mock.patch.object(ns.time, "sleep"), \
                mock.patch.object(ns, "builds_today", return_value=list(builds)), \
                mock.patch.object(ns, "dispatch", dispatch or (lambda *_: "https://run")), \
                mock.patch.object(ns, "lookup", return_value=lookup(*prs)), \
                mock.patch.object(ns, "answer", lambda repo, issue, text: answers.append(text)):
            try:
                ns.command()
            except SystemExit as stopped:
                self.assertEqual(stopped.code, 1)
                answers.append("failed")
        return answers

    def test_status_reaches_an_answer(self):
        # Until 2026-11-05 command() passed apply() a seventh argument it no longer takes, so every /nightly,
        # status included, ended in TypeError and nobody got an answer.
        answers = self.run_command("/nightly status")
        self.assertEqual(len(answers), 1)
        self.assertEqual(answers, ["The set is empty: the Nightly is main alone."])

    def test_dry_runs_count_toward_the_days_cap(self):
        state = {"prs": [], "blocked": [],
                 "requests": [{"at": "2026-10-01T00:00:00+00:00", "request": "1-0-1", "dry_run": True}]}
        builds = [f"nightly/build-today-{n}" for n in range(10)]  # two short of the 12 a day takes
        fork = {"state": state, "prs": [pr(1)], "builds": builds, "repo": "someone/horizon"}
        for _ in range(2):
            self.assertIn("Building: ", self.run_command("/nightly dry-run 1", **fork)[0])
        self.assertEqual((state["prs"], len(state["requests"])), ([], 2))  # the set stays, yesterday's are gone
        for text in ("/nightly dry-run 1", "/nightly add 1"):
            answer, = self.run_command(text, **fork)
            self.assertIn("12 Nightly builds today already", answer)
        self.assertEqual((state["prs"], len(state["requests"])), ([], 2))
        self.assertEqual(len(self.run_command("/nightly status", state=state, builds=builds)), 1)

    def test_a_dry_run_that_can_not_build_takes_no_place(self):
        state = {"prs": [], "blocked": []}
        answer, = self.run_command("/nightly dry-run 1", state=state, prs=[pr(1)],
                                   dispatch=mock.Mock(side_effect=AssertionError("built")))
        self.assertIn("can't be built", answer)
        self.assertEqual(state, {"prs": [], "blocked": []})

    def test_a_real_build_counts_until_its_branch_does(self):
        state = {"prs": [], "blocked": []}
        builds = [f"nightly/build-today-{n}" for n in range(11)]
        self.assertIn("Building: ", self.run_command("/nightly 1", state=state, prs=[pr(1)], builds=builds)[0])
        first = state["requests"][0]["request"]
        self.assertIn("12 Nightly builds", self.run_command("/nightly 1", state=state, prs=[pr(1)], builds=builds)[0])
        # Its branch is there and builds.jsonl names it: one place, not two.
        self.assertIn("Building: ", self.run_command("/nightly 1", state=state, prs=[pr(1)], builds=builds,
                                                     records=[first])[0])
        self.assertEqual(len(state["requests"]), 1)
        # One that never started lets its place go.
        state["requests"][0]["at"] = "2026-10-01T00:00:00+00:00"
        self.assertIn("Building: ", self.run_command("/nightly 1", state=state, prs=[pr(1)], builds=builds)[0])

    def test_a_command_that_waited_past_midnight_keeps_the_new_days_requests(self):
        def at(day, time):
            return ns.dt.datetime.fromisoformat(f"2026-12-{day}T{time}+00:00")

        state = {"prs": [], "blocked": []}
        other = {"at": at(28, "00:00:00").isoformat(), "request": "1-other-1", "dry_run": True}
        clock = mock.Mock(wraps=ns.dt.datetime)
        clock.now.return_value = at(27, "23:59:59")

        def push(*_):
            if "requests" in state and other in state["requests"]:
                return True
            # Another command got there first, and it is the next day by then. write_state has already put this try's
            # state in place, so put back what the branch holds.
            state.clear()
            state.update({"prs": [], "blocked": [], "requests": [other]})
            clock.now.return_value = at(28, "00:00:02")
            return False

        with mock.patch.object(ns.dt, "datetime", clock):
            answer, = self.run_command("/nightly dry-run 1", state=state, prs=[pr(1)], push=push, repo="someone/horizon")
        self.assertIn("Building: ", answer)
        self.assertEqual([r["at"] for r in state["requests"]],
                         [other["at"], at(28, "00:00:02").isoformat()])

    def test_a_build_that_does_not_start_is_answered_with_what_starts_it(self):
        def dispatch(*_):
            raise RuntimeError("gh workflow run: HTTP 502 @everyone")

        state = {"prs": [ns.entry(pr(1), "a", NOW), ns.entry(pr(2), "a", NOW)], "blocked": []}
        answer, failed = self.run_command("/nightly remove 1", state=state, dispatch=dispatch)
        self.assertEqual([e["number"] for e in state["prs"]], [2])
        self.assertIn("The build didn't start", answer)
        self.assertIn("`/nightly 2` asks for the same set again, at its newest heads", answer)
        self.assertNotIn("@everyone", answer)
        self.assertEqual(failed, "failed")  # and the workflow's run is red
        answer, _ = self.run_command("/nightly remove 2", state=state, dispatch=dispatch)
        self.assertIn("`/nightly clear` asks for the same set again.", answer)
        state = {"prs": [], "blocked": []}
        answer, _ = self.run_command("/nightly dry-run 1", state=state, prs=[pr(1)], dispatch=dispatch,
                                     repo="someone/horizon")
        self.assertIn("It counts toward the day's 12 builds all the same", answer)
        self.assertIn("`/nightly dry-run 1` tries again", answer)
        self.assertEqual(len(state["requests"]), 1)

    def test_past_the_days_builds_the_council_can_still_empty_the_set(self):
        held = {"prs": [ns.entry(pr(1), "kacpherek", NOW), ns.entry(pr(2), "kacpherek", NOW)], "blocked": []}
        for body, author, left in (("/nightly clear", "ludovic111", []), ("/nightly remove 1", "ludovic111", [2]),
                                   ("/nightly clear", "kacpherek", None), ("/nightly add 3", "ludovic111", None),
                                   ("/nightly dry-run 1", "ludovic111", None)):
            with self.subTest(body=body, author=author), \
                    mock.patch.object(ns, "read_reviewers", return_value=listing("kacpherek")), \
                    mock.patch.object(ns, "update_state") as update:
                saved = []
                update.side_effect = lambda change, token: saved.append(change(held, "")[0])
                answers = self.run_command(body, author, builds=["b"] * ns.MAX_BUILDS_PER_DAY,
                                           dispatch=mock.Mock(side_effect=AssertionError("built")),
                                           repo="someone/horizon")
                self.assertEqual([[e["number"] for e in state["prs"]] for state in saved], [] if left is None else [left])
                self.assertEqual(len(answers), 1)
                self.assertIn("12 Nightly builds today already", answers[0])
                self.assertEqual(left is not None, "Saved, but no build started" in answers[0])


class NoReviewNeededTests(unittest.TestCase):
    """Ludovic, 2026-10-30, at the Team's request: a Nightly takes any open pull request to main, reviewed or not."""

    def test_an_unreviewed_pull_request_is_accepted(self):
        for text in ("/nightly add 1", "/nightly 1", "/nightly dry-run 1"):
            result = run({}, text, "kacpherek", pr(1))
            self.assertTrue(result.build, text)
        self.assertEqual(run({}, "/nightly add 1", "kacpherek", pr(1)).state["prs"][0]["head"], "h1")

    def test_a_guarded_file_is_still_refused(self):
        for text in ("/nightly add 1", "/nightly dry-run 1"):
            with self.assertRaisesRegex(ns.Refused, "only the council merges"):
                run({}, text, "kacpherek", pr(1, files=["crates/horizon-world/src/lib.rs", ".github/CODEOWNERS"]))

    def test_the_other_guards_stay(self):
        with self.assertRaisesRegex(ns.Refused, "not main"):
            run({}, "/nightly add 1", "kacpherek", pr(1, base="release"))
        with self.assertRaisesRegex(ns.Refused, "is closed"):
            run({}, "/nightly add 1", "kacpherek", pr(1, state="closed"))
        with self.assertRaises(ns.Refused):  # who may ask is checked before the set changes (command())
            ns.authorize(actor("someone"), listing("kacpherek"))
        with self.assertRaises(ns.Refused):
            ns.authorize(actor("kacpherek"), listing("kacpherek", "paused"))


class ParseTests(unittest.TestCase):
    def test_commands(self):
        self.assertEqual(ns.parse("/nightly 2640 #2642, 2640"), ns.Command("set", [2640, 2642]))
        self.assertEqual(ns.parse("/nightly add 2650"), ns.Command("add", [2650]))
        self.assertEqual(ns.parse("/Nightly REMOVE 2640"), ns.Command("remove", [2640]))
        self.assertEqual(ns.parse("/nightly clear"), ns.Command("clear", []))
        self.assertEqual(ns.parse("/nightly status"), ns.Command("status", []))
        self.assertEqual(ns.parse("/nightly"), ns.Command("status", []))
        self.assertEqual(ns.parse("/nightly dry-run 1 2"), ns.Command("dry-run", [1, 2]))
        self.assertEqual(ns.parse("\n  /nightly 7\nthanks!"), ns.Command("set", [7]))

    def test_other_comments_are_not_commands(self):
        for body in ("", "LGTM", "please /nightly 2640", "/nightlyx 1", "> /nightly 1"):
            self.assertIsNone(ns.parse(body), body)

    def test_wrong_commands_are_answered(self):
        for body in ("/nightly please", "/nightly add", "/nightly clear 5", "/nightly 1 `rm -rf`",
                     "/nightly " + " ".join(str(n) for n in range(1, 32))):
            with self.assertRaises(ns.Refused, msg=body):
                ns.parse(body)

    def test_answers_never_quote_markdown_or_mentions(self):
        with self.assertRaises(ns.Refused) as e:
            ns.parse("/nightly @ludovic111`x`")
        self.assertNotIn("@", str(e.exception).split("isn't")[0])
        self.assertNotIn("`x`", str(e.exception))


class AllowTests(unittest.TestCase):
    LIST = "# trusted\n101 kacpherek   # added by Ludovic\n102 rdbtCVS\n\nnot a login!\n"

    def test_listed_reviewers_and_ludovic(self):
        reviewers = ns.read_reviewers(self.LIST)
        ns.authorize(actor("kacpherek"), reviewers)
        ns.authorize(actor("RDBTcvs"), reviewers)
        ns.authorize(actor("ludovic111"), reviewers)
        for login in ("levzzz5154", "someone", "not"):
            with self.assertRaises(ns.Refused):
                ns.authorize(actor(login), reviewers)

    def test_the_id_decides_not_the_login(self):
        reviewers = ns.read_reviewers(self.LIST)
        # Someone who claimed a listed login after a rename: same name, another account.
        with self.assertRaises(ns.Refused):
            ns.authorize(ns.Actor("kacpherek", 555), reviewers)
        with self.assertRaises(ns.Refused):
            ns.authorize(ns.Actor("ludovic111", 556), reviewers)
        # The listed account under a new name keeps its access.
        ns.authorize(ns.Actor("kacper-renamed", 101), reviewers)
        ns.authorize(ns.Actor("new-name", LUDOVIC_ID), reviewers)

    def test_old_format_lines_grant_nothing(self):
        reviewers = ns.read_reviewers("kacpherek\n101\n101 kacpherek extra\n0 zero\n")
        self.assertEqual(reviewers.members, {})
        self.assertEqual(len(reviewers.skipped), 4)
        with self.assertRaises(ns.Refused):
            ns.authorize(actor("kacpherek"), reviewers)

    def test_no_owner_id_and_no_council_means_no_owner(self):
        saved = ns.OWNER_ID, ns.COUNCIL_IDS
        try:
            ns.OWNER_ID, ns.COUNCIL_IDS = None, frozenset()
            self.assertFalse(ns.is_owner(ns.Actor("ludovic111", LUDOVIC_ID)))
            self.assertFalse(ns.is_owner_id(None))
        finally:
            ns.OWNER_ID, ns.COUNCIL_IDS = saved

    def test_every_council_member_holds_the_owner_powers(self):
        council = ns.read_council("# the council\n54669067 kacpherek  # a note\nnot-an-id someone\nrdbtCVS\n12 a b\n")
        self.assertEqual(council, frozenset({54669067}), "only `<id> <login>` lines count")
        saved = ns.COUNCIL_IDS
        try:
            ns.COUNCIL_IDS = council
            member = ns.Actor("kacpherek", 54669067)
            self.assertTrue(ns.is_owner(member))
            paused = ns.read_reviewers("paused\n")
            ns.authorize(member, paused)  # a council member isn't stopped by the reviewers' pause
            with self.assertRaises(ns.Refused):
                ns.authorize(ns.Actor("kacpherek-imposter", 54669068), paused)
        finally:
            ns.COUNCIL_IDS = saved

    def test_the_council_file_on_main_reads_whole(self):
        text = (ROOT / ns.COUNCIL).read_text()
        lines = [line for line in text.splitlines() if line.split("#", 1)[0].strip()]
        self.assertEqual(len(ns.read_council(text)), len(lines), "every member line is `<id> <login>`")
        self.assertEqual(ns.COUNCIL_IDS, ns.read_council(text))

    def test_the_commands_workflows_fetch_the_council_file(self):
        # They check out main sparsely: a file left out of the list reads as missing, and the council loses its powers.
        for name in ("nightly-command", "triage-command", "claim-command"):
            text = (ROOT / ".github" / "workflows" / f"{name}.yml").read_text()
            checkout = text[text.index("sparse-checkout: |"):text.index("sparse-checkout-cone-mode")]
            self.assertIn(ns.COUNCIL, checkout, name)

    def test_paused_stops_reviewers_not_ludovic(self):
        reviewers = ns.read_reviewers(self.LIST + "paused  # Ludovic, 2026-10-29\n")
        self.assertTrue(reviewers.paused)
        with self.assertRaises(ns.Refused):
            ns.authorize(actor("kacpherek"), reviewers)
        ns.authorize(actor("ludovic111"), reviewers)

    def test_the_author_id_comes_from_the_workflow(self):
        self.assertEqual(ns.actor_from_env({"AUTHOR": "kacpherek", "AUTHOR_ID": "101"}), ns.Actor("kacpherek", 101))
        for env in ({"AUTHOR": "kacpherek"}, {"AUTHOR": "kacpherek", "AUTHOR_ID": ""},
                    {"AUTHOR": "kacpherek", "AUTHOR_ID": "kacpherek"}, {"AUTHOR": "x", "AUTHOR_ID": "-1"}):
            with self.assertRaises(ns.Refused):
                ns.actor_from_env(env)

    def test_the_repos_list_names_its_reviewers_by_id(self):
        """Fails until tools/ci/resolve_reviewer_ids.py has filled in the IDs: until then no reviewer has access."""
        reviewers = ns.read_reviewers((ROOT / ns.REVIEWERS).read_text())
        self.assertEqual(reviewers.skipped, [])
        self.assertEqual(reviewers.logins, {"kacpherek", "rdbtcvs", "online5277", "levzzz5154"})
        self.assertFalse(reviewers.paused)
        source = (ROOT / "tools/ci/nightly_set.py").read_text()
        self.assertRegex(source, r"(?m)^OWNER_ID: int \| None = [1-9][0-9]*$")


class WorkflowIdTests(unittest.TestCase):
    def test_every_command_workflow_passes_the_authors_id(self):
        for name in ("nightly-command.yml", "triage-command.yml", "claim-command.yml", "merge-command.yml"):
            text = (ROOT / ".github/workflows" / name).read_text()
            self.assertIn("AUTHOR_ID: ${{ github.event.comment.user.id }}", text, name)


class RefusalTests(unittest.TestCase):
    def test_what_codeowners_guards_is_refused(self):
        for path in (".github/workflows/x.yml", "tools/ci/nightly.py", "crates/horizon-release-sign/src/lib.rs",
                     "crates/horizon-server/src/update.rs", "launcher/src/backend.rs", "launcher/links.json",
                     "launcher/src/dist.rs", "tools/release_train.py"):
            self.assertTrue(ns.guarded(path, PATTERNS), path)
        for path in ("crates/horizon-client/src/game.rs", "launcher/src/main.rs", "tools/ci.py", "docs/x.md",
                     "crates/horizon-server/src/main.rs"):
            self.assertFalse(ns.guarded(path, PATTERNS), path)
        self.assertTrue(ns.guarded("tools/ci/x.py", ns.guarded_patterns("")))  # even without CODEOWNERS

    def test_another_case_of_a_guarded_path_is_guarded(self):
        for path in ("tools/CI/nightly_set.py", ".GITHUB/workflows/ci.yml", "crates/Horizon-Release-Sign/src/lib.rs",
                     "launcher/SRC/backend.rs"):
            self.assertTrue(ns.guarded(path, PATTERNS), path)
            self.assertTrue(ns.guarded(path, ns.guarded_patterns("")), path)
        for path, rule in (("PACKAGES/a/x.rs", "/packages/**/*.RS"), ("nested/Logs/today.txt", "**/logs"),
                           ("docs/Notes/a.md", "docs/notes")):
            self.assertTrue(ns.guarded(path, ns.guarded_patterns(f"{rule} @council\n")), path)
        self.assertFalse(ns.guarded("Tools/CI.py", PATTERNS))

    def test_the_sdk_and_self_update_code_and_the_build_setup_are_guarded(self):
        # Siblings of the single files CODEOWNERS named first: they verify SDKs, install the launcher's own
        # update, resolve what is downloaded, or set how the release archives are built.
        for path in ("launcher/src/backend/release_selection.rs", "launcher/src/update_handoff.rs",
                     "launcher/src/native_mods/sdk_cache.rs", "crates/cargo-horizon-mod/src/sdk_fetch.rs",
                     "xtask/src/main.rs", ".cargo/config.toml"):
            self.assertTrue(ns.guarded(path, ns.guarded_patterns("")), path)  # even if CODEOWNERS lost it
            # The real CODEOWNERS names the council for it: read here, apart from the fallback list.
            owned = [line.split() for line in (ROOT / ".github/CODEOWNERS").read_text().splitlines()
                     if line.strip() and not line.lstrip().startswith("#")]
            self.assertTrue(any(owners[1:] == ["@horizon-rust/council"] and (
                path == owners[0].lstrip("/") or (owners[0].endswith("/") and path.startswith(owners[0].lstrip("/"))))
                for owners in owned), f"CODEOWNERS gives {path} no council rule")
        for path in ("launcher/src/backend/settings.rs", "launcher/src/nightly.rs"):
            self.assertFalse(ns.guarded(path, PATTERNS), path)

    def test_wildcard_and_slashless_directory_patterns_guard_descendants(self):
        patterns = ns.guarded_patterns('/packages/** @council\n/council-only @council\n/scripts/*.py @council\n')
        self.assertTrue(ns.guarded('packages/x/y.rs', patterns))
        self.assertTrue(ns.guarded('council-only/notes/x.md', patterns))
        self.assertTrue(ns.guarded('scripts/task.py', patterns))
        self.assertFalse(ns.guarded('scripts/task.txt', patterns))
        self.assertFalse(ns.guarded('scripts/task.py\n', patterns))
        self.assertFalse(ns.guarded('packages-dev/x.rs', patterns))
        self.assertFalse(ns.guarded('council-only-other/x.md', patterns))

    def test_wildcard_folder_patterns_guard_every_file_under_them(self):
        patterns = ns.guarded_patterns('/packages/*/ @council\n/packages/**/x.rs @council\n')
        self.assertTrue(ns.guarded('packages/x/a.rs', patterns))
        self.assertTrue(ns.guarded('packages/x.rs', patterns))  # **/ matches zero folders
        self.assertTrue(ns.guarded('packages/a/b/x.rs', patterns))
        self.assertTrue(ns.guarded('packages/line\nname/x.rs', patterns))
        self.assertFalse(ns.guarded('other/x/a.rs', patterns))  # negative control
        self.assertFalse(ns.guarded('other/x/y/a.rs', patterns))  # the folder must be under packages/

    def test_terminal_star_differs_from_an_explicit_directory_rule(self):
        patterns = ns.guarded_patterns('docs/* @council\n')
        self.assertTrue(ns.guarded('docs/getting-started.md', patterns))
        self.assertFalse(ns.guarded('docs/build-app/troubleshooting.md', patterns))
        self.assertTrue(ns.guarded('docs/build-app/troubleshooting.md',
                                   ns.guarded_patterns('docs/*/ @council\n')))
        self.assertTrue(ns.guarded('nested/logs/today.txt',
                                   ns.guarded_patterns('**/logs @council\n')))
        self.assertTrue(ns.guarded('nested/line\nname/logs/today.txt',
                                   ns.guarded_patterns('**/logs @council\n')))

    def test_unrooted_codeowners_rules_guard_at_their_path_scope(self):
        cases = (
            ('owned', ('owned', 'owned/a.txt', 'nested/owned/a.txt'),
             ('owned-other/a.txt', 'nested/owned-other/a.txt')),
            ('owned/', ('owned/a.txt', 'nested/owned/a.txt'),
             ('owned', 'owned-other/a.txt')),
            ('*.rs', ('a.rs', 'nested/a.rs', 'nested/a.rs/notes.txt'),
             ('a.rs.bak', 'nested/a.txt')),
            ('packages/*/', ('packages/a/x.txt', 'packages/a/nested/x.txt'),
             ('nested/packages/a/x.txt', 'packages-other/a/x.txt')),
            ('shared/owned', ('shared/owned', 'shared/owned/a.txt'),
             ('nested/shared/owned/a.txt', 'shared/owned-other/a.txt')),
            ('/owned', ('owned', 'owned/a.txt'),
             ('nested/owned/a.txt', 'owned-other/a.txt')),
        )
        for rule, guarded, unguarded in cases:
            with self.subTest(rule=rule):
                patterns = ns.guarded_patterns(f'# ignored @council\n\n  {rule} @council\n')
                for path in guarded:
                    self.assertTrue(ns.guarded(path, patterns), path)
                for path in unguarded:
                    self.assertFalse(ns.guarded(path, patterns), path)
                self.assertFalse(ns.guarded('#/notes.txt', patterns))

    def test_lookup_preserves_paginated_and_renamed_paths_for_the_guard(self):
        pages = [[{"filename": "unowned/readme.txt", "previous_filename": "packages/line\nname.rs"}],
                 [{"filename": "packages/café.rs"}, {"filename": "unowned/café.rs"}]]
        paths = ["unowned/readme.txt", "packages/line\nname.rs", "packages/café.rs", "unowned/café.rs"]

        def gh(*args, **kwargs):
            if args[1] == "repos/owner/repo/pulls/123":
                return json.dumps({"state": "open", "head": {"sha": "a" * 40}, "title": "paths",
                                   "user": {"login": "dev"}, "base": {"ref": "main"}, "changed_files": 3})
            return "\n".join(paths) if "--jq" in args else json.dumps(pages)

        with mock.patch.object(ns, "gh", gh):
            candidate = ns.lookup("owner/repo")(123)
        self.assertEqual(candidate.files, paths)
        patterns = ns.guarded_patterns("/packages/*.rs @council\n")
        self.assertIn("only the council merges", ns.check(candidate, 123, patterns))
        self.assertIsNone(ns.check(pr(124, files=["unowned/café.rs"]), 124, patterns))


    def test_a_listing_cut_at_the_cap_is_refused(self):
        # GitHub lists at most 3000 files; a guarded file past that would be unseen, so the pick fails closed.
        items = [{"filename": f"unowned/f{i}.txt"} for i in range(ns.LISTING_CAP)]

        def gh_for(changed):
            def gh(*args, **kwargs):
                if args[1] == "repos/owner/repo/pulls/123":
                    return json.dumps({"state": "open", "head": {"sha": "a" * 40}, "title": "big",
                                       "user": {"login": "dev"}, "base": {"ref": "main"},
                                       "changed_files": changed})
                return json.dumps([items])
            return gh

        for changed in (ns.LISTING_CAP + 40, ns.LISTING_CAP):
            with mock.patch.object(ns, "gh", gh_for(changed)):
                candidate = ns.lookup("owner/repo")(123)
            self.assertIn("can't be checked", ns.check(candidate, 123, PATTERNS), changed)
        items[:] = items[:5]
        # Below the cap too: five listed of six changed is an incomplete listing, whatever the cap.
        with mock.patch.object(ns, "gh", gh_for(6)):
            self.assertIn("can't be checked", ns.check(ns.lookup("owner/repo")(123), 123, PATTERNS))
        with mock.patch.object(ns, "gh", gh_for(5)):
            self.assertIsNone(ns.check(ns.lookup("owner/repo")(123), 123, PATTERNS))

    def test_a_set_with_a_refused_pull_request_changes_nothing(self):
        state = {"prs": []}
        bad = [pr(2, files=["tools/ci/nightly.py"]), pr(3, state="closed"), pr(4, state="merged"), pr(5, base="x")]
        for p in bad:
            with self.assertRaises(ns.Refused):
                run(state, f"/nightly 1 {p.number}", "kacpherek", pr(1), p)
        with self.assertRaises(ns.Refused):
            run(state, "/nightly 1 9", "kacpherek", pr(1))  # 9 doesn't exist

    def test_at_most_thirty(self):
        state = {"prs": [ns.entry(pr(n), "a", NOW) for n in range(1, 31)]}
        with self.assertRaises(ns.Refused):
            run(state, "/nightly add 31", "kacpherek", pr(31))


class SetTests(unittest.TestCase):
    def test_set_add_remove_clear(self):
        r = run({}, "/nightly 1 2", "kacpherek", pr(1), pr(2))
        self.assertTrue(r.build)
        self.assertEqual([e["number"] for e in r.state["prs"]], [1, 2])
        self.assertEqual(r.state["prs"][0]["asked_by"], "kacpherek")
        # add takes the newest head again and keeps its place
        r = run(r.state, "/nightly add 1 3", "rdbtCVS", pr(1, head="new"), pr(3))
        self.assertEqual([(e["number"], e["head"]) for e in r.state["prs"]], [(1, "new1"), (2, "h2"), (3, "h3")])
        r = run(r.state, "/nightly remove 2", "rdbtCVS")
        self.assertEqual([e["number"] for e in r.state["prs"]], [1, 3])
        r = run(r.state, "/nightly clear", "kacpherek")
        self.assertEqual(r.state["prs"], [])
        self.assertTrue(r.build)

    def test_status_and_dry_run_change_nothing(self):
        state = run({}, "/nightly 1", "kacpherek", pr(1)).state
        status = run(state, "/nightly status", "levzzz5154")
        self.assertIs(status.state, state)
        self.assertFalse(status.build)
        self.assertIn("#1 Fix 1", status.answer)
        dry = run(state, "/nightly dry-run 2 3", "kacpherek", pr(2), pr(3))
        self.assertIs(dry.state, state)
        self.assertEqual([e["number"] for e in dry.dry_run], [2, 3])

    def test_ludovics_remove_wins(self):
        state = run({}, "/nightly 1 2", "kacpherek", pr(1), pr(2)).state
        state = run(state, "/nightly remove 2", "ludovic111").state
        self.assertEqual(state["blocked"], [2])
        for text in ("/nightly add 2", "/nightly 1 2", "/nightly dry-run 2"):
            with self.assertRaises(ns.Refused):
                run(state, text, "kacpherek", pr(1), pr(2))
        state = run(state, "/nightly add 2", "ludovic111", pr(2)).state
        self.assertEqual(state["blocked"], [])
        self.assertEqual([e["number"] for e in run(state, "/nightly add 2", "kacpherek", pr(2)).state["prs"]], [1, 2])

    def test_titles_never_mention_anyone(self):
        p = pr(1)
        p.title = "Fix @everyone\nsecond line"
        answer = run({}, "/nightly 1", "kacpherek", p).answer
        self.assertNotIn("@everyone", answer)
        self.assertNotIn("second line\n", answer)

    def test_builds_are_numbered_per_day(self):
        self.assertEqual(ns.next_build("2026-10-28", []), "nightly/build-2026-10-28-1")
        self.assertEqual(ns.next_build("2026-10-28", ["nightly/build-2026-10-28-1", "nightly/build-2026-10-28-4"]),
                         "nightly/build-2026-10-28-5")


def sh(repo, *args, env=None):
    return subprocess.run(["git", *args], cwd=repo, check=True, capture_output=True, text=True,
                          env={**os.environ, **(env or {})}).stdout.strip()


class AssemblyTests(unittest.TestCase):
    """A fixture repository: main and three pull requests, two of them touching the same line."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = self.tmp.name
        ident = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
                 "GIT_COMMITTER_EMAIL": "t@t", "GIT_AUTHOR_DATE": "2026-10-28T10:00:00Z",
                 "GIT_COMMITTER_DATE": "2026-10-28T10:00:00Z"}
        self.env = ident
        sh(self.repo, "init", "-q", "-b", "main")
        self.write({"a.txt": "a\n", "b.txt": "b\n", "c.txt": "c\n"})
        self.main = self.commit("main")
        self.p1 = self.branch("p1", {"a.txt": "a from p1\n"})
        self.p2 = self.branch("p2", {"b.txt": "b from p2\n", ".gitattributes": "* filter=evil\n"})
        self.p3 = self.branch("p3", {"a.txt": "a from p3\n"})
        sh(self.repo, "checkout", "-q", "main")

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, files):
        for name, text in files.items():
            Path(self.repo, name).write_text(text)

    def commit(self, message):
        sh(self.repo, "add", "-A")
        sh(self.repo, "commit", "-q", "-m", message, env=self.env)
        return sh(self.repo, "rev-parse", "HEAD")

    def branch(self, name, files):
        sh(self.repo, "checkout", "-q", "-b", name, self.main)
        self.write(files)
        return self.commit(name)

    def test_clean_merges_in_order_and_the_same_inputs_give_the_same_commit(self):
        built = ns.assemble(self.main, [(1, self.p1), (2, self.p2)], cwd=self.repo)
        self.assertEqual(sh(self.repo, "show", f"{built}:a.txt"), "a from p1")
        self.assertEqual(sh(self.repo, "show", f"{built}:b.txt"), "b from p2")
        self.assertEqual(sh(self.repo, "rev-list", "--count", f"{self.main}..{built}", "--first-parent"), "2")
        self.assertEqual(ns.assemble(self.main, [(1, self.p1), (2, self.p2)], cwd=self.repo), built)
        # nothing was checked out: the working tree is still main's
        self.assertEqual(Path(self.repo, "a.txt").read_text(), "a\n")
        self.assertFalse(Path(self.repo, ".gitattributes").exists())

    def test_two_pull_requests_that_conflict_are_named(self):
        with self.assertRaises(ns.Conflict) as e:
            ns.assemble(self.main, [(1, self.p1), (2, self.p2), (3, self.p3)], cwd=self.repo)
        self.assertEqual((e.exception.number, e.exception.other, e.exception.files), (3, 1, ["a.txt"]))
        self.assertIn("#1 and #3 conflict in `a.txt`", e.exception.text())

    def test_a_conflict_with_main_says_so(self):
        sh(self.repo, "checkout", "-q", "main")
        self.write({"a.txt": "a from main\n"})
        main = self.commit("main moves")
        with self.assertRaises(ns.Conflict) as e:
            ns.assemble(main, [(1, self.p1)], cwd=self.repo)
        self.assertIsNone(e.exception.other)
        self.assertIn("conflicts with main", e.exception.text())

    def test_changed_files_finds_guarded_paths(self):
        self.assertEqual(sorted(ns.changed_files(self.main, self.p2, cwd=self.repo)), [".gitattributes", "b.txt"])

    def test_changed_files_preserves_repository_paths_for_the_guard(self):
        # Git's display quoting and text/newline decoding must not change the paths
        # the guard sees. Include an unrelated file to control the guard's scope.
        paths = ("packages/café.rs", "packages/ space .rs", "unowned/café.rs")
        if os.name != "nt":
            paths += ("packages/tab\tname.rs", "packages/line\nname.rs", "packages/carriage\rname.rs",
                      os.fsdecode(b"packages/invalid-\xff.rs"))
        for path in paths:
            target = Path(self.repo, path)
            target.parent.mkdir(parents=True, exist_ok=True)
            try:
                target.write_text("new\n")
            except OSError as error:
                if error.errno != errno.EILSEQ:
                    raise
                self.skipTest("this file system refuses a file name that isn't UTF-8 (macOS's APFS)")
        head = self.commit("paths Git would quote")
        changed = ns.changed_files(self.main, head, cwd=self.repo)
        self.assertCountEqual(changed, paths)
        patterns = ns.guarded_patterns("/packages/*.rs @council\n")
        for path in changed:
            self.assertEqual(ns.guarded(path, patterns), path.startswith("packages/"), path)


class StateTests(unittest.TestCase):
    """The nightly-state branch on a local bare repository standing in for origin."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.origin, self.repo = Path(self.tmp.name, "origin.git"), Path(self.tmp.name, "work")
        subprocess.run(["git", "init", "-q", "--bare", str(self.origin)], check=True)
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)
        sh(self.repo, "remote", "add", "origin", str(self.origin))

    def tearDown(self):
        self.tmp.cleanup()

    def test_first_save_then_load(self):
        self.assertEqual(ns.load_state(str(self.repo)), ({}, "", None))
        ns.update_state(lambda st, b: ({"prs": [1]}, b + "{}\n", "first"), "t", cwd=str(self.repo))
        state, builds, head = ns.load_state(str(self.repo))
        self.assertEqual((state, builds), ({"prs": [1]}, "{}\n"))
        self.assertIn("first", sh(self.repo, "log", "-1", "--format=%s", head))

    def test_a_run_that_pushed_first_is_kept(self):
        ns.update_state(lambda st, b: ({"prs": [1]}, b, "one"), "t", cwd=str(self.repo))
        other = Path(self.tmp.name, "other")
        subprocess.run(["git", "init", "-q", str(other)], check=True)
        sh(other, "remote", "add", "origin", str(self.origin))
        seen = []

        def add_two(st, b):
            seen.append(list(st.get("prs", [])))
            if len(seen) == 1:  # meanwhile another run saves first
                ns.update_state(lambda s2, b2: ({"prs": s2["prs"] + [3]}, b2, "other"), "t", cwd=str(other))
            return {"prs": st["prs"] + [2]}, b, "two"
        final = ns.update_state(add_two, "t", cwd=str(self.repo))
        self.assertEqual(seen, [[1], [1, 3]])
        self.assertEqual(final["prs"], [1, 3, 2])
        self.assertEqual(ns.load_state(str(self.repo))[0]["prs"], [1, 3, 2])

    def test_builds_today_lists_the_days_branches(self):
        sh(self.repo, "commit", "-q", "--allow-empty", "-m", "x", env={
            "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"})
        head = sh(self.repo, "rev-parse", "HEAD")
        for name in ("nightly/build-2026-10-28-1", "nightly/build-2026-10-28-2", "nightly/build-2026-10-27-1"):
            self.assertTrue(ns.push(head, name, "t", cwd=str(self.repo)))
        self.assertEqual(sorted(ns.builds_today("2026-10-28", cwd=str(self.repo))),
                         ["nightly/build-2026-10-28-1", "nightly/build-2026-10-28-2"])


if __name__ == "__main__":
    unittest.main()
