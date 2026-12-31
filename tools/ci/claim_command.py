#!/usr/bin/env python3
"""Anyone claims an issue before working on it (CONTRIBUTING.md "Claim before you start").

    claim_command.py command               one comment (claim-command.yml): assigns or unassigns, answers in the thread
    claim_command.py release [--dry-run]   the daily run: releases the claims older than 5 days with no open pull request

A comment on an issue, on its first line:

    /claim             assigns the commenter (GitHub lets an issue's commenters be assigned, no role needed)
    /unclaim           unassigns the commenter
    /unclaim @login    the council and the trusted reviewers (.github/trusted-reviewers.txt) release another's claim

An assigned issue is taken, and so is one claimed on Discord (Kira's `in progress` label). Trackers and proposals
(labels `tracker`, `proposal`, `not claimable`, set by maintainers) are never claimed whole. Refused with a one-line
answer: a pull request (claim the issue it fixes), a closed or locked issue, an issue someone else holds, more than
8 open claims at once, not counting issues the claimant's own open pull request already fixes (the council and the trusted reviewers have
no limit). For the first hour after an issue is filed only its author can `/claim` it (the council and the trusted reviewers
included; an issue filed by a bot has no such hour). A success answers with a 👍 on the comment; the assignment shows in the thread.
A claim made here is released after 5 days unless an open pull request links the issue (`Fixes #N`, a mention, or the
sidebar's link); assignments made by hand are never released. No code of any pull request is read or run: only the
comment's text, its author and the API's answers, which reach this script as env vars.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import nightly_set as ns  # noqa: E402  (the same trusted reviewers and council)

PREFIX = "🤖 Claims: "
MAX_CLAIMS = 8
STALE = timedelta(days=5)
# ASSIGNED_ISSUES asks GitHub for `timelineItems(last: 100, ...)`; a saturated window is not evidence
# that no older open pull request links the issue.
TIMELINE_WINDOW = 100
AUTHOR_GRACE = timedelta(hours=1)  # an issue's author alone may claim it for this long after filing it
LOGIN = re.compile(r"^@?([A-Za-z0-9](?:[A-Za-z0-9-]{0,38}))$")
USAGE = "Use `/claim` or `/unclaim` (the trusted reviewers: `/unclaim @login`)."
# The login GitHub shows for this workflow's token: `github-actions[bot]` in REST, `github-actions` in GraphQL.
BOT_LOGINS = ("github-actions", "github-actions[bot]")
# Kira's Discord `/claim` marks an issue with this label (horizon-rust/kira, WORK.label): it is taken too.
KIRA_LABEL = "in progress"
# Issues nobody claims whole (ari, 2026-11-02): a tracker lists other issues, a proposal waits for a decision.
UNCLAIMABLE = ("tracker", "proposal", "not claimable")


class Refused(Exception):
    """A command that changes nothing; its text is the answer."""


@dataclass
class Command:
    verb: str  # claim, unclaim
    who: str | None = None  # unclaim @login


def safe(text: str) -> str:
    """Text of a comment, fit to quote back: no markdown, no mentions."""
    return re.sub(r"[^\w#:. -]", "", text)[:60].strip() or "?"


def parse(body: str) -> Command | None:
    """The command on a comment's first line; None when it isn't one. Raises Refused when it is one, but wrong."""
    line = next((line.strip() for line in body.splitlines() if line.strip()), "")
    # Agents start every comment with "🤖 Agent:" (CLAUDE.md), so their `/claim` follows it.
    line = re.sub(r"^🤖\s*Agent:\s*", "", line)
    m = re.match(r"^/(\w+)(?:\s+(.*))?$", line)
    if not m or m.group(1).lower() not in ("claim", "unclaim"):
        return None
    verb, rest = m.group(1).lower(), (m.group(2) or "").strip()
    if not rest:
        return Command(verb)
    who = LOGIN.match(rest)
    if verb == "claim" or not who:
        raise Refused(f"`{safe(rest)}` isn't understood here. {USAGE}")
    return Command(verb, who.group(1))


def is_team(actor: ns.Actor, reviewers: ns.Reviewers) -> bool:
    """A council member, or a listed reviewer while the list isn't paused. By numeric ID, never by login."""
    return ns.on_council(actor.id) or (reviewers.listed(actor.id) and not reviewers.paused)


def assignees(issue: dict) -> list[str]:
    return [a["login"] for a in issue.get("assignees") or []]


def grace_refusal(issue: dict, login: str, now: datetime) -> str | None:
    """Why only the author may claim this issue yet (None when `login` may). Issues filed by bots have no window."""
    author = issue.get("user") or {}
    name = str(author.get("login") or "")
    if not name or author.get("type") == "Bot" or name.endswith("[bot]") or not issue.get("created_at"):
        return None
    created = datetime.fromisoformat(issue["created_at"].replace("Z", "+00:00"))
    if now - created >= AUTHOR_GRACE or name.lower() == login.lower():
        return None
    mins = max(0, int((now - created).total_seconds() // 60))
    ago = "less than a minute" if mins == 0 else f"{mins} minute{'s' if mins != 1 else ''}"
    until = (created + AUTHOR_GRACE).astimezone(timezone.utc).strftime("%H:%M")
    return f"@{name} filed this issue {ago} ago: they have the first hour to claim it (until {until} UTC)."


def target_refusal(issue: dict) -> str | None:
    """Why this thread can't be claimed or released (None when it can). `issue` is GitHub's issue object."""
    if "pull_request" in issue:
        return "Pull requests aren't claimed: claim the issue this one fixes, or open one first."
    if issue.get("locked"):
        return "This issue is locked."
    if issue.get("state") == "closed":
        return "This issue is closed."
    return None


# --- GitHub ------------------------------------------------------------------------------------------------------


def gh(*args: str, check: bool = True, stdin: str | None = None) -> str:
    r = subprocess.run(["gh", *args], capture_output=True, text=True, input=stdin)
    if check and r.returncode != 0:
        raise RuntimeError(f"gh {args[0]} {args[1] if len(args) > 1 else ''}: {r.stderr.strip()[:300]}")
    return r.stdout.strip() if r.returncode == 0 else ""


# The same eligibility fields for the initial listing and the fresh read before releasing a claim.
CLAIM_ELIGIBILITY = """
fragment ClaimEligibility on Issue {
  number
  state
  assignees(first: 10) { nodes { login } }
  closedByPullRequestsReferences(first: 10, includeClosedPrs: false) { nodes { number } }
  timelineItems(last: 100, itemTypes: [ASSIGNED_EVENT, CROSS_REFERENCED_EVENT]) {
    nodes {
      __typename
      ... on AssignedEvent { createdAt actor { login } assignee { ... on User { login } } }
      ... on CrossReferencedEvent { source { ... on PullRequest { number state } } }
    }
  }
}"""

ASSIGNED_ISSUES = """
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    issues(first: 50, states: OPEN, filterBy: {assignee: "*"}, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes { ...ClaimEligibility }
    }
  }
}""" + CLAIM_ELIGIBILITY

ASSIGNED_ISSUE = """
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    issue(number: $number) { ...ClaimEligibility }
  }
}""" + CLAIM_ELIGIBILITY


CLAIMED_ISSUES = """
query($owner: String!, $name: String!, $login: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    issues(first: 100, states: OPEN, filterBy: {assignee: $login}, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number
        closedByPullRequestsReferences(first: 10, includeClosedPrs: false) {
          pageInfo { hasNextPage endCursor }
          nodes { author { login } }
        }
      }
    }
  }
}"""

# The rest of one issue's closing pull requests, when the first ten are not all of them.
CLOSING_PRS = """
query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    issue(number: $number) {
      closedByPullRequestsReferences(first: 50, includeClosedPrs: false, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes { author { login } }
      }
    }
  }
}"""


def authored_by(connection: dict, login: str) -> bool:
    """Whether one of the connection's pull requests is `login`'s (a deleted account has no author)."""
    return any((pr.get("author") or {}).get("login", "").lower() == login.lower() for pr in connection["nodes"])


class Api:
    """The few GitHub calls this needs; tests replace it."""

    def __init__(self, repo: str):
        self.repo = repo

    def issue(self, n: int) -> dict | None:
        raw = gh("api", f"repos/{self.repo}/issues/{n}", check=False)
        return json.loads(raw) if raw else None

    def assign(self, n: int, login: str) -> list[str]:
        """Assigns `login`; returns the assignees GitHub kept (it silently drops someone it can't assign)."""
        raw = gh("api", f"repos/{self.repo}/issues/{n}/assignees", "-f", f"assignees[]={login}")
        return assignees(json.loads(raw))

    def unassign(self, n: int, login: str) -> None:
        gh("api", "-X", "DELETE", f"repos/{self.repo}/issues/{n}/assignees", "-f", f"assignees[]={login}")

    def open_claims(self, login: str) -> int:
        # An issue the claimant's own open pull request fixes (closing keyword or sidebar link) is done on their
        # side: it no longer counts, since a review can take days (rdbtCVS, 2026-10-30). Someone else's pull
        # request linking it does not lift the claimant's limit, so it is read from the issue, not searched.
        owner, name = self.repo.split("/")
        held, cursor = 0, None
        while True:
            args = ["api", "graphql", "-f", f"owner={owner}", "-f", f"name={name}", "-f", f"login={login}",
                    "-f", f"query={CLAIMED_ISSUES}"]
            if cursor:
                args += ["-f", f"cursor={cursor}"]
            page = json.loads(gh(*args))["data"]["repository"]["issues"]
            held += sum(not self.fixed_by(node, login) for node in page["nodes"])
            if not page["pageInfo"]["hasNextPage"]:
                return held
            cursor = page["pageInfo"]["endCursor"]

    def fixed_by(self, issue: dict, login: str) -> bool:
        """Whether an open pull request of `login` fixes the issue (a node of CLAIMED_ISSUES), reading on
        through the closing pull requests while the claimant's is not among those seen."""
        owner, name = self.repo.split("/")
        connection = issue["closedByPullRequestsReferences"]
        while True:
            if authored_by(connection, login):
                return True
            if not connection["pageInfo"]["hasNextPage"]:
                return False
            raw = gh("api", "graphql", "-f", f"owner={owner}", "-f", f"name={name}", "-F", f"number={issue['number']}",
                     "-f", f"cursor={connection['pageInfo']['endCursor']}", "-f", f"query={CLOSING_PRS}")
            connection = json.loads(raw)["data"]["repository"]["issue"]["closedByPullRequestsReferences"]

    def react(self, comment_id: int) -> None:
        try:
            gh("api", f"repos/{self.repo}/issues/comments/{comment_id}/reactions", "-f", "content=+1")
        except RuntimeError as error:
            if not str(error).endswith("(HTTP 404)"):
                raise
            print(f"Claim command completed. Comment {comment_id} was unavailable for confirmation (HTTP 404).",
                  file=sys.stderr)

    def comment(self, n: int, text: str) -> None:
        gh("api", f"repos/{self.repo}/issues/{n}/comments", "-f", f"body={text}")

    def assigned_issues(self) -> list[dict]:
        owner, name = self.repo.split("/")
        out, cursor = [], None
        while True:
            args = ["api", "graphql", "-f", f"owner={owner}", "-f", f"name={name}", "-f", f"query={ASSIGNED_ISSUES}"]
            if cursor:
                args += ["-f", f"cursor={cursor}"]
            page = json.loads(gh(*args))["data"]["repository"]["issues"]
            out += page["nodes"]
            if not page["pageInfo"]["hasNextPage"]:
                return out
            cursor = page["pageInfo"]["endCursor"]

    def assigned_issue(self, n: int) -> dict | None:
        owner, name = self.repo.split("/")
        raw = gh("api", "graphql", "-f", f"owner={owner}", "-f", f"name={name}", "-F", f"number={n}",
                 "-f", f"query={ASSIGNED_ISSUE}")
        return json.loads(raw)["data"]["repository"]["issue"]


def run(api, cmd: Command, actor: ns.Actor, number: int, reviewers: ns.Reviewers, now: datetime) -> str | None:
    """Does the command; returns the comment to post, or None when a 👍 says it. Raises Refused for a refusal.
    Claims are GitHub assignees, so they are held by login; who may act for others is decided by ID."""
    login = actor.login
    issue = api.issue(number)
    if issue is None:
        raise Refused("There is no such issue.")
    if (why := target_refusal(issue)):
        raise Refused(why)
    holders = assignees(issue)
    held = {h.lower() for h in holders}
    if cmd.verb == "claim":
        if login.lower() in held:
            raise Refused("You already hold this issue.")
        if holders:
            names = ", ".join(f"@{h}" for h in holders)
            raise Refused(f"{names} already claimed this issue: pick another, or ask them here.")
        labels = {str(l.get("name", "")).lower() for l in issue.get("labels") or []}
        if (kind := next((u for u in UNCLAIMABLE if u in labels), None)):
            raise Refused(f"this issue is labelled `{kind}`, so it isn't claimed as a whole: claim one of the issues "
                          "it lists, or open one for the part you take.")
        import design_gate
        if design_gate.proposal(issue) or issue.get("comments") or labels & design_gate.LABELS.keys():
            if why := design_gate.claim_refusal(api.repo, issue, actor.id):
                raise Refused(why)
        if KIRA_LABEL in labels:
            raise Refused(f"someone claimed this issue on Discord (Kira's `{KIRA_LABEL}` label): pick another, or ask "
                          "in the thread.")
        if (why := grace_refusal(issue, login, now)):
            raise Refused(why)
        if not is_team(actor, reviewers) and api.open_claims(login) >= MAX_CLAIMS:
            raise Refused(f"You hold {MAX_CLAIMS} open issues: finish or `/unclaim` one first.")
        if login.lower() not in {a.lower() for a in api.assign(number, login)}:
            raise Refused("GitHub didn't assign you; nothing changed.")
        return None
    who = cmd.who or login
    if who.lower() != login.lower() and not is_team(actor, reviewers):
        raise Refused(f"Only the council and the trusted reviewers in `{ns.REVIEWERS}` release someone else's claim.")
    if who.lower() not in held:
        raise Refused("You don't hold this issue." if who.lower() == login.lower() else f"`{safe(who)}` doesn't hold this issue.")
    real = next(h for h in holders if h.lower() == who.lower())
    api.unassign(number, real)
    if who.lower() == login.lower():
        return None
    return f"{PREFIX}released @{real}'s claim, on behalf of @{login}. `/claim` takes it."


def command() -> int:
    body, login = os.environ["BODY"], os.environ["AUTHOR"]
    number, repo, comment_id = int(os.environ["ISSUE"]), os.environ["REPO"], int(os.environ["COMMENT_ID"])
    api: Api = Api(repo)
    try:
        cmd = parse(body)
        if cmd is None:
            return 0
        try:
            actor = ns.actor_from_env()
        except ns.Refused as e:
            raise Refused(str(e)) from e
        reviewers = ns.read_reviewers(Path(ns.REVIEWERS).read_text())
        text = run(api, cmd, actor, number, reviewers, datetime.now(timezone.utc))
    except Refused as e:
        text = f"{PREFIX}refused, {e} (asked by @{safe(login)})"
    except RuntimeError as e:
        print(e, file=sys.stderr)
        text = f"{PREFIX}GitHub refused that, nothing more was done (asked by @{safe(login)})."
    if text is None:
        api.react(comment_id)
    else:
        api.comment(number, text)
    return 0


# --- The daily release --------------------------------------------------------------------------------------------


def stale_claims(issue: dict, now: datetime) -> list[str]:
    """The assignees of one issue (GraphQL node) whose claim this workflow made over 5 days ago, when no open pull
    request links the issue."""
    events = issue["timelineItems"]["nodes"]
    if len(events) >= TIMELINE_WINDOW:
        # ASSIGNED_ISSUES asks for `timelineItems(last: 100)`: a full window can hide an older open PR
        # that links this issue. Failing closed keeps the claim rather than unassigning a contributor
        # who is in fact covered by a pull request we can no longer see.
        return []
    if issue["closedByPullRequestsReferences"]["nodes"] or any(
            e["__typename"] == "CrossReferencedEvent" and (e.get("source") or {}).get("state") == "OPEN"
            for e in events):
        return []
    last: dict[str, dict] = {}  # each assignee's newest assignment
    for e in events:
        if e["__typename"] == "AssignedEvent" and (e.get("assignee") or {}).get("login"):
            last[e["assignee"]["login"].lower()] = e
    out = []
    for node in issue["assignees"]["nodes"]:
        e = last.get(node["login"].lower())
        if not e or (e.get("actor") or {}).get("login") not in BOT_LOGINS:
            continue  # assigned by a person (or before the window GitHub returns): never released
        when = datetime.fromisoformat(e["createdAt"].replace("Z", "+00:00"))
        if now - when > STALE:
            out.append(node["login"])
    return out


def release(api, now: datetime, dry_run: bool) -> list[tuple[int, str]]:
    done = []
    for issue in api.assigned_issues():
        for login in stale_claims(issue, now):
            n = issue["number"]
            if not dry_run:
                # The listing can be old: a person may have linked a PR or reassigned the issue
                # since then. Recheck each original candidate, not any new candidate in the fresh read.
                current = api.assigned_issue(n)
                if (current is None or current.get("state") != "OPEN"
                        or login.lower() not in {who.lower() for who in stale_claims(current, now)}):
                    continue
            done.append((n, login))
            if dry_run:
                continue
            api.unassign(n, login)
            api.comment(n,
                        f"{PREFIX}released @{login}'s claim: {STALE.days} days without an open pull request that links "
                        f"this issue. `/claim` again when you pick it back up (a draft pull request with "
                        f"`Fixes #{issue['number']}` keeps the claim).")
    return done


if __name__ == "__main__":
    if sys.argv[1:] == ["command"]:
        sys.exit(command())
    if sys.argv[1:2] == ["release"] and sys.argv[2:] in ([], ["--dry-run"]):
        dry = sys.argv[2:] == ["--dry-run"]
        for n, who in release(Api(os.environ["REPO"]), datetime.now(timezone.utc), dry):
            print(f"{'would release' if dry else 'released'} #{n} @{who}")
        sys.exit(0)
    sys.exit(__doc__)
