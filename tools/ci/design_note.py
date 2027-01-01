"""Publish the main branch's decision as labels and one editable note. Never run PR code."""
from __future__ import annotations

import json
import os
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

if __package__:
    from . import design_gate as gate
else:
    import design_gate as gate

REVIEW = "architecture-review"
OPTIONS = {**gate.LABELS, REVIEW: ("0052cc", "Optional AI opinion from Greptile. Decides nothing")}
WIRE = "capability or wire contract"
RECENT = """
query($owner: String!, $name: String!, $label: String!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(labels: [$label], first: 100, after: $after, orderBy: {field: UPDATED_AT, direction: DESC}) {
      nodes { updatedAt }
      pageInfo { hasNextPage endCursor }
    }
  }
}
"""


def request_review(item, signals, decision, mode):
    """Keep the request label across pushes. Only its first application should trigger a review."""
    if REVIEW in gate.labels(item) or item["draft"] or item["base"]["ref"] != "main":
        return False
    targets = {"capabilities": {WIRE}, "mod-api": gate.API_SIGNALS}
    # Automatic requests are reserved for PRs with a reviewed design proposal.
    return bool(item["state"] == "open" and decision.label in ("needs-design", "design-approved") and decision.token and
                (mode == "budgeted" or set(signals).intersection(targets.get(mode, ()))))


def within_budget(repo, signals, now):
    """Count open and closed labelled PRs. Updates keep old requests in the count conservatively."""
    owner, name = repo.split("/")
    args = ("api", "graphql", "-f", f"query={RECENT}", "-f", f"owner={owner}", "-f", f"name={name}",
            "-f", f"label={REVIEW}")
    # Plus costs 3 credits. Reserve the last 40 slots for wire changes and 140 credits for repeats.
    limit = 620 if WIRE in signals else 580
    secondary = not gate.API_SIGNALS.intersection(signals)
    count = 0
    cursor = ()
    while True:
        page = json.loads(gate.ns.gh(*args, *cursor))["data"]["repository"]["pullRequests"]
        for node in page["nodes"]:
            age = now - datetime.fromisoformat(node["updatedAt"])
            if age >= timedelta(days=31):
                return True
            count += 1
            if count >= limit or (secondary and count >= 120 and age < timedelta(days=7)):
                return False
        if not page["pageInfo"]["hasNextPage"]:
            return True
        cursor = ("-f", "after=" + page["pageInfo"]["endCursor"])


def review(api, event, mode):
    # An approval, head or draft state may have changed while waiting for the shared budget.
    n = (event.get("issue") or event["pull_request"])["number"]
    decision, item, _, signals = api.evaluate(n)
    if request_review(item, signals, decision, mode):
        if within_budget(api.repo, signals, datetime.now(timezone.utc)):
            add_labels(gate.pr_labels.Api(api.repo), n, {REVIEW})
        else:
            print(f"Skipping optional review of #{n} to stay within the OSS allowance.")


def add_labels(api, n, add):
    gate.pr_labels.ensure_labels(api, {name: OPTIONS[name] for name in add})
    api.add(n, sorted(add))


def sync_labels(api, n, have, decision):
    if decision.label and decision.label not in have:
        add_labels(api, n, {decision.label})
    for label in sorted((have & gate.LABELS.keys()) - {decision.label}):
        api.remove(n, label)


def publish(api, event, mode):
    item = event.get("issue") or event["pull_request"]
    n = item["number"]
    is_pr = "pull_request" in event or "pull_request" in item
    signals, optional = [], False
    if is_pr:
        decision, item, comments, signals = api.evaluate(n)
    else:
        item, comments = api.issue(n)
        command = gate.latest(comments, api.reviewers, {item["user"]["id"]})
        decision = gate.issue_decision(item, comments, api.reviewers) if gate.proposal(item) or command else gate.Decision()
        optional = gate.optional_design(item, command)
    if item["state"] != "open":
        return
    sync_labels(gate.pr_labels.Api(api.repo), n, gate.labels(item), gate.Decision() if optional else decision)
    old = next((c for c in comments if (c.get("user") or {}).get("id") == gate.ACTIONS_ID
                and (c.get("body") or "").endswith(gate.MARK)), None)
    if not decision.label and old is None:
        return
    if is_pr and request_review(item, signals, decision, mode):
        with open(os.environ["GITHUB_OUTPUT"], "a") as out:
            print("review=true", file=out)
    info = [f"🤖 Agent: **Mod-first review** · `{decision.label}`", decision.message] if decision.label else [
        "🤖 Agent: **Mod-first review** · The change that prompted this review is gone."]
    if optional:
        info = ["🤖 Agent: **Mod-first review** · A design is only needed for new features or mod API. Other work can be "
                "claimed as it is.", decision.message]
    if signals:
        info.append("Detected " + ", ".join(signals) + ".")
    if is_pr and decision.label in ("needs-architecture", "architecture-approved"):
        info.append(f"Head `{item['head']['sha']}`. One review on this PR covers the internal change. "
                    "After approval, re-run any failed checks.")
    elif is_pr and decision.blocked:
        info.append(f"Head `{item['head']['sha'][:12]}`. After issue approval, comment `/design check` here. "
                    "After scope approval, re-run any failed checks.")
    info.append(f"[Design guide](https://github.com/{api.repo}/blob/main/{gate.GUIDE}) · "
                "Reviewers can request changes with `/design hold` or redirect with `/design mod`.")
    body = "\n\n".join(info + [gate.MARK])
    if old is None:
        gate.ns.gh("api", f"repos/{api.repo}/issues/{n}/comments", "-f", f"body={body}")
    elif old["body"] != body:
        gate.ns.gh("api", "-X", "PATCH", f"repos/{api.repo}/issues/comments/{old['id']}", "-f", f"body={body}")


if __name__ == "__main__":
    action = review if sys.argv[1:] == ["--review"] else publish
    try:
        action(gate.Github(os.environ["REPO"]), json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()),
               os.getenv("GREPTILE_ARCHITECTURE", ""))
    except gate.ns.Refused as error:
        sys.exit(str(error))
