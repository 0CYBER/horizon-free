#!/usr/bin/env python3
"""The daily tests' one issue, "Daily tests" (.github/workflows/daily-tests.yml).

    daily_summary.py [--dry-run] --commit SHA --run-url URL --package PACKAGE --legs N REPORTS

Reads the reports the legs wrote (tools/ci/daily_each.py), one JSON file per leg somewhere below REPORTS, and keeps
one issue in step with them: opened, or opened again, when something is red; its text rewritten by every red run;
closed when every test has a result and nothing is red. Which tests those are comes from the rows of
tools/ci/ignored-tests/ in this checkout, leg by leg, not from what the legs say about themselves. A comment only
when a test newly fails, or when the failing set changes and its previous identities could not all be retained, so its
followers hear of news, not of every night. Incomplete runs show their own results but do not replace the last complete
failure set or announce its changes.

What it writes is test names, panic locations (`path:line:column`), policy files and numbers. A report that names a
test its leg has no row for is not used at all; any other value that hasn't its shape is left out. The issue is found by its title and its
author, the workflow's own account, so nobody else's issue of that title is ever touched.
Needs `issues: write`, and GH_TOKEN for `gh`. The exit status is 1 when anything is red or missing, after the issue
is written: a run without all its results is never a green one.
"""

import argparse
import datetime as dt
import hashlib
import json
import re
import subprocess
import sys
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.ci import daily_each  # noqa: E402

TITLE = "Daily tests"
AUTHOR = "github-actions[bot]"
PANIC = re.compile(r"(?:crates|launcher)/[A-Za-z0-9_./-]{1,250}\.rs:\d{1,7}:\d{1,5}")
POLICY = re.compile(r"tools/ci/ignored-tests/[A-Za-z0-9_.-]{1,120}\.txt")
SHARD = re.compile(r"[a-z0-9-]{1,60}#\d{1,3}of\d{1,3}")
ENDED = re.compile(r"timed out|signal \d{1,3}")
# A row of the issue's own table, to carry over when a test was first seen failing.
FIRST_SEEN = re.compile(r"\d{4}-\d\d-\d\d `[0-9a-f]{9}`")
UNKNOWN_DATE = "not retained"
SEEN = re.compile(r"^\| `([\w:]+)` \| .* \| (" + FIRST_SEEN.pattern + "|" + UNKNOWN_DATE + r") \|$", re.M | re.ASCII)
ROWS = 200
BODY_BYTES = 65536  # an issue holds 65,536 characters; bytes are a conservative bound
STATE_BYTES = 16 * 1024
PENDING_BYTES = 8 * 1024
PENDING_PREFIX = "<!-- daily-pending-notification "
PENDING_STATE = re.compile(r"<!-- daily-pending-notification ([0-9a-f]{32}) (.*) -->")
FAILURE_STATE = re.compile(r"^<!-- daily-failures ([0-9a-f]{64}) (.*) -->$", re.M)
HISTORY_STATE = re.compile(r"^<!-- daily-history ([0-9a-f]{64}|none) (.*) -->$", re.M)
FAILURE_COUNT = re.compile(r"^\d+ tests passed, (\d+) failed, \d+ known failures\.$", re.M)


def shaped(shape, value):
    return value if isinstance(value, str) and shape.fullmatch(value) else None


def count(value):
    return value if isinstance(value, int) and not isinstance(value, bool) and value >= 0 else 0


def entries(report, key):
    found = report.get(key)
    return [item for item in found if isinstance(item, dict)] if isinstance(found, list) else []


def expected_legs(package, legs):
    """{shard: the names of its tests}, from the rows."""
    return {f"{package}#{number}of{legs}": set(daily_each.selection(package, number, legs)[0])
            for number in range(1, legs + 1)}


def expected_skips(package, legs):
    """{shard: {test: row}} of the tests each leg names as skipped, from the rows."""
    return {f"{package}#{number}of{legs}": daily_each.skipped(package, number, legs) for number in range(1, legs + 1)}


def names_only(report, expected, skips):
    """Whether every test the report names as red or unsteady is one of `expected`, the leg's rows; a skipped one can
    only be gone."""
    unsteady = report.get("unsteady", [])
    lists = [report.get(key, []) for key in ("failed", "passes_now", "gone")]
    if not all(isinstance(found, list) for found in [unsteady, *lists]):
        return False
    named = [item.get("test") if isinstance(item, dict) else None for found in lists[:2] for item in found] + unsteady
    gone = [item.get("test") if isinstance(item, dict) else None for item in lists[2]]
    return (all(isinstance(test, str) and test in expected for test in named)
            and all(isinstance(test, str) and (test in expected or test in skips) for test in gone))


def unaccounted(report, expected, skips):
    """What is wrong with a leg's account of its tests, or None: a result for each of `expected` and no other test, and
    each of `skips` named as skipped or gone."""
    ran, skipped = report.get("ran"), report.get("skipped")
    gone = {item["test"] for item in entries(report, "gone")}
    skipped = {test for test in skipped if isinstance(test, str)} if isinstance(skipped, list) else set()
    to_skip, gone = skips.keys() - gone, gone - skips.keys()
    ran = {test for test in ran if isinstance(test, str)} if isinstance(ran, list) else set()
    if left := len(expected - ran - gone):
        return f"{left} of {len(expected)} tests have no result"
    if other := len((ran | gone) - expected):
        return f"{other} results are of tests that aren't this job's"
    if skipped != to_skip:
        return "the tests it skipped aren't the ones to skip"
    results = count(report.get("passed")) + count(report.get("known")) + sum(
        len(entries(report, key)) for key in ("failed", "passes_now"))
    if report.get("complete") is not True or results != len(ran):
        return f"it ran {len(ran)} tests and reports {results} results"
    return None


def collect(reports, expected, skips):
    """What the run says: failing tests, rows to take off, tests that needed a second try or were skipped, and what is
    missing. `expected` is expected_legs(), `skips` is expected_skips()."""
    out = {"failed": {}, "stale": {}, "unsteady": set(), "skipped": {}, "missing": [], "passed": 0, "known": 0}
    seen = set()
    for report in reports:
        shard = shaped(SHARD, report.get("shard")) if isinstance(report, dict) else None
        if shard not in expected or shard in seen:
            out["missing"].append("a report that is not one of this run's jobs, or a second one of the same job")
            continue
        seen.add(shard)
        if not names_only(report, expected[shard], skips[shard]):
            out["missing"].append(f"`{shard}`: its report is unreadable or names a test that isn't this job's")
            continue
        if wrong := unaccounted(report, expected[shard], skips[shard]):
            out["missing"].append(f"`{shard}`: {wrong}")
        gone = {item["test"] for item in entries(report, "gone")}
        out["skipped"] |= {test: row for test, row in skips[shard].items() if test not in gone}
        for item in entries(report, "failed"):
            out["failed"][item["test"]] = (shaped(PANIC, item.get("panic")), shaped(ENDED, item.get("ended")))
        for key, what in (("passes_now", "passes now"), ("gone", "no longer exists")):
            for item in entries(report, key):
                out["stale"][item["test"]] = (what, shaped(POLICY, item.get("policy")))
        out["unsteady"] |= set(report.get("unsteady", []))
        out["passed"] += count(report.get("passed"))
        out["known"] += count(report.get("known"))
    out["missing"] += [f"`{shard}` left no report: see the run" for shard in expected if shard not in seen]
    return out


def is_red(result):
    return bool(result["failed"] or result["stale"] or result["missing"])


def names_digest(names):
    return hashlib.sha256(json.dumps(sorted(names), separators=(",", ":")).encode("ascii")).hexdigest()


def failure_state(names, digest, visible, dates):
    """Bounded last-complete identities and dates that are not in the current table."""
    state = {"hidden": None, "outside": [], "dates": {}}
    if names is not None:
        state["hidden"] = sorted(set(names) - visible)
        state["outside"] = sorted(visible - set(names))

    def render():
        return f"<!-- daily-history {digest or 'none'} " + json.dumps(state, separators=(",", ":")) + " -->"

    # In a partial run, current rows can include names outside the last complete set. Store both
    # differences; if exact identities cannot fit, keep the full-set fingerprint instead.
    if line_bytes([render()]) > STATE_BYTES:
        state["hidden"], state["outside"] = None, []
    room = STATE_BYTES - line_bytes([render()])
    for name in sorted(dates.keys() - visible):
        # The empty JSON object already has its braces; each added key needs its entry and a comma.
        size = len(json.dumps({name: dates[name]}, separators=(",", ":")).encode("utf-8")) - 2
        size += bool(state["dates"])
        if size <= room:
            state["dates"][name] = dates[name]
            room -= size
    return render()


def history(old):
    """Last complete names (or None), their fingerprint (or None), retained first-seen dates, and partial flag."""
    # An issue edited through GitHub may use CRLF physical lines. The state is otherwise unchanged.
    old = old.replace("\r\n", "\n")
    visible = dict(SEEN.findall(old))
    first = {name: date for name, date in visible.items() if date != UNKNOWN_DATE}
    partial = "\n**Results incomplete:**\n" in old
    if match := HISTORY_STATE.search(old):
        digest, raw = match.groups()
        digest = None if digest == "none" else digest
        try:
            state = json.loads(raw)
        except ValueError:
            state = None
        names = None
        if isinstance(state, dict):
            hidden, outside = state.get("hidden"), state.get("outside")
            if (isinstance(hidden, list) and isinstance(outside, list)
                    and all(isinstance(name, str) for name in hidden + outside)):
                known = (set(visible) - set(outside)) | set(hidden)
                if names_digest(known) == digest:
                    names = known
            dates = state.get("dates")
            if isinstance(dates, dict):
                first = {**{name: date for name, date in dates.items()
                            if shaped(FIRST_SEEN, date)}, **first}
        return names, digest, first, partial
    # A legacy partial body described that incomplete run, not the last complete set.
    if partial:
        return None, None, first, partial
    if match := FAILURE_STATE.search(old):
        digest, raw = match.groups()
        try:
            omitted = json.loads(raw)
        except ValueError:
            omitted = None
        if isinstance(omitted, list) and all(isinstance(name, str) for name in omitted):
            names = set(visible) | set(omitted)
            if names_digest(names) == digest:
                return names, digest, first, partial
        return None, digest, first, partial
    # In a pre-state body the count tells us whether the table contained every name.
    if match := FAILURE_COUNT.search(old):
        if int(match[1]) != len(visible):
            return None, None, first, partial
    return set(visible), None, first, partial


def line_bytes(lines):
    return sum(len(line.encode("utf-8")) + 1 for line in lines)


def append_sections(lines, sections, reserve=0):
    """Keep each section heading and the omitted count, sharing the remaining byte budget among the rows."""
    def omitted_count(n):
        return f"\nand {n} more: see the run."

    remaining = BODY_BYTES - STATE_BYTES - reserve - line_bytes(lines) - sum(
        line_bytes(heading) + line_bytes([omitted_count(total)]) for heading, rows, total in sections)
    sizes = [line_bytes(rows) for _, rows, _ in sections]
    limits = {}
    # Small sections keep all their rows; large ones share the remaining space.
    for left, index in enumerate(sorted(range(len(sections)), key=sizes.__getitem__), 1):
        limits[index] = min(sizes[index], max(0, remaining) // (len(sections) - left + 1))
        remaining -= limits[index]
    for index, (heading, rows, total) in enumerate(sections):
        lines.extend(heading)
        used = shown = 0
        for row in rows:
            size = line_bytes([row])
            if used + size > limits[index]:
                break
            lines.append(row)
            used += size
            shown += 1
        if shown < total:
            lines.append(omitted_count(total - shown))


def body(result, commit, run_url, now, old="", reserve=0):
    """The issue's text, preserving retained first-seen dates and the last complete failure history."""
    previous, digest, first, was_partial = history(old)
    today = f"{now:%Y-%m-%d} `{commit[:9]}`"
    dates = {test: first[test] for test in result["failed"] if test in first}
    if previous is not None and not was_partial:
        dates |= {test: today for test in result["failed"].keys() - previous if test not in dates}
    lines = ["🤖 Agent: written by `tools/ci/daily_summary.py` (daily-tests workflow) after every red run; it closes "
             "itself when all is green.", "",
             f"Last run: {now:%Y-%m-%d %H:%M} UTC on `{commit[:9]}`, {run_url}", "",
             f"{result['passed']} tests passed, {len(result['failed'])} failed, {result['known']} known failures."]
    sections = []
    if result["missing"]:
        sections.append((["", "**Results incomplete:**", ""], [f"- {text}" for text in result["missing"]],
                         len(result["missing"])))
    if result["failed"]:
        rows = []
        for test, (panic, ended) in sorted(result["failed"].items())[:ROWS]:
            where = ", ".join([*([f"`{panic}`"] if panic else []), *([ended] if ended else [])]) or "not reported"
            rows.append(f"| `{test}` | {where} | {dates.get(test, UNKNOWN_DATE)} |")
        sections.append((["", "**Failing:**", "", "| Test | Where | First seen |", "| --- | --- | --- |"], rows,
                         len(result["failed"])))
    if result["stale"]:
        rows = [f"- `{test}` {what}" + (f": `{policy}`" if policy else "")
                for test, (what, policy) in sorted(result["stale"].items())[:ROWS]]
        sections.append((["", "**Rows to take off:**", ""], rows, len(result["stale"])))
    if result["unsteady"]:
        sections.append((["", "**Failed once, passed on the second try** (not counted as failing):", ""],
                         [f"- `{test}`" for test in sorted(result["unsteady"])[:20]], len(result["unsteady"])))
    for reason, why in daily_each.SKIPPED.items():
        if tests := sorted(test for test, row in result["skipped"].items() if row.reason == reason):
            sections.append((["", f"{len(tests)} skipped: {why}"], [f"- `{test}`" for test in tests], len(tests)))
    append_sections(lines, sections, reserve)
    visible = set(dict(SEEN.findall("\n".join(lines))))
    if result["missing"]:
        # An incomplete first run has no complete baseline. A legacy complete table can supply one.
        if not old:
            previous = None
        if previous is not None and digest is None:
            digest = names_digest(previous)
        lines.append(failure_state(previous, digest, visible, first | dates))
    else:
        names = set(result["failed"])
        lines.append(failure_state(names, names_digest(names), visible, dates))
    return "\n".join(lines) + "\n"


def pending_line(event, comment):
    return f"{PENDING_PREFIX}{event} " + json.dumps(comment, separators=(",", ":")) + " -->\n"


def red_comment(commit, run_url, new, changed, was_partial):
    first = f"🤖 Agent: red on `{commit[:9]}`, {run_url}\n\n"
    if new:
        for shown in range(min(len(new), 20), 0, -1):
            named = "\n".join(f"- `{test}`" for test in new[:shown])
            if shown < len(new):
                named += f"\n- and {len(new) - shown} more"
            comment = first + f"New since the last {'complete ' if was_partial else ''}run:\n\n{named}\n"
            if len(pending_line("0" * 32, comment).encode("utf-8")) <= PENDING_BYTES:
                return comment
        return first + f"{len(new)} newly failing tests; see the text above.\n"
    if changed:
        return first + "Failing test set changed; the previous list was incomplete. See the text above.\n"
    return first + "See the text above.\n"


def plan(result, issue, commit, run_url, now):
    """The planned transitions: reopen and edit commit together; a following comment uses the outbox."""
    state, old = (issue["state"], issue["body"] or "") if issue else (None, "")
    if not is_red(result):
        return [("close", f"🤖 Agent: all green on `{commit[:9]}`, {run_url}")] if state == "open" else []
    if issue is None:
        return [("create", body(result, commit, run_url, now))]
    # A closed issue's failures were all green since: its dates and names are history.
    old = old if state == "open" else ""
    actions = [("reopen",)] if state == "closed" else []
    previous, digest, _, was_partial = history(old)
    complete = not result["missing"]
    new = sorted(result["failed"].keys() - previous) if complete and previous is not None else []
    changed = complete and previous is None and digest is not None and names_digest(result["failed"]) != digest
    comment = red_comment(commit, run_url, new, changed, was_partial) if new or changed or state == "closed" else None
    reserve = len(pending_line("0" * 32, comment).encode("utf-8")) if comment else 0
    actions.append(("edit", body(result, commit, run_url, now, old, reserve=reserve)))
    if comment:
        actions.append(("comment", comment))
    return actions


def gh(method, path, body=None):
    command = ["gh", "api", "-X", method, path, *(["--input", "-"] if body is not None else [])]
    done = subprocess.run(command, input=json.dumps(body) if body is not None else None, capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"::error::GitHub refused {method} {path}: nothing more is written")
    return json.loads(done.stdout) if done.stdout.strip() else None


def find_issue(call, repo):
    """This workflow's issue: the open one, else the newest closed one, else None."""
    found = []
    for page in range(1, 11):
        batch = call("GET", f"repos/{repo}/issues?creator={AUTHOR.replace('[', '%5B').replace(']', '%5D')}"
                            f"&state=all&per_page=100&page={page}")
        found += [issue for issue in batch if issue["title"] == TITLE and "pull_request" not in issue]
        if len(batch) < 100:
            break
    return max(found, key=lambda issue: (issue["state"] == "open", issue["number"]), default=None)


def valid_notification(comment, repo):
    """Do not repost arbitrary text edited into the issue's hidden state."""
    header, separator, detail = comment.partition("\n\n")
    if not separator or not re.fullmatch(
            r"🤖 Agent: red on `[0-9a-f]{9}`, https://github\.com/" + re.escape(repo) + r"/actions/runs/[0-9]+",
            header, re.ASCII | re.I):
        return False
    return (detail in ("See the text above.\n",
                       "Failing test set changed; the previous list was incomplete. See the text above.\n")
            or re.fullmatch(r"New since the last (?:complete )?run:\n\n(?:- `[\w:]+`\n){1,20}"
                            r"(?:- and [1-9][0-9]* more\n)?", detail) is not None
            or re.fullmatch(r"[1-9][0-9]* newly failing tests; see the text above.\n", detail) is not None)


def pending_notification(text, repo):
    """Read our bounded, validated outbox record, or stop if it was damaged."""
    # Normalize physical line endings only; the JSON-encoded comment is still validated verbatim.
    text = text.replace("\r\n", "\n")
    lines = text.splitlines(keepends=True)
    records = [line for line in lines if line.startswith(PENDING_PREFIX.rstrip())]
    if not records:
        return None
    if len(records) != 1 or records[0] != lines[-1] or len(records[0].encode("utf-8")) > PENDING_BYTES:
        sys.exit("::error::Invalid pending daily-test notification; nothing more is written")
    match = PENDING_STATE.fullmatch(records[0].rstrip("\n"))
    try:
        comment = json.loads(match[2]) if match else None
    except ValueError:
        comment = None
    if not isinstance(comment, str) or not valid_notification(comment, repo):
        sys.exit("::error::Invalid pending daily-test notification; nothing more is written")
    return match[1], comment, "".join(lines[:-1])


def notification_marker(event):
    return f"<!-- daily-notification {event} -->"


def post_notification(where, event, comment, call):
    call("POST", f"{where}/comments", {"body": comment + "\n" + notification_marker(event) + "\n"})


def notification_delivered(where, event, call):
    # A POST may have landed despite a lost response. Check the bot's exact marker
    # before trying again. An incomplete/failed read is not evidence of absence.
    # The daily workflow is serialized; this still depends on GitHub returning
    # already accepted comments in its read response (POST has no idempotency key).
    marker = notification_marker(event)
    for page in range(1, 101):
        batch = call("GET", f"{where}/comments?per_page=100&page={page}")
        if not isinstance(batch, list) or len(batch) > 100:
            break
        for comment in batch:
            if (not isinstance(comment, dict) or not isinstance(comment.get("body"), str)
                    or "user" not in comment):
                sys.exit("::error::Cannot confirm daily-test comment delivery; nothing more is written")
            user = comment.get("user")
            if user is None:
                continue  # a deleted account, not the workflow bot
            if not isinstance(user, dict) or not isinstance(user.get("login"), str):
                sys.exit("::error::Cannot confirm daily-test comment delivery; nothing more is written")
            if user["login"] == AUTHOR and marker in comment["body"].splitlines():
                return True
        if len(batch) < 100:
            return False
    sys.exit("::error::Cannot confirm daily-test comment delivery; nothing more is written")


def finish_pending(issue, repo, call, dry_run=False):
    if issue is None:
        return None
    pending = pending_notification(issue["body"] or "", repo)
    if pending is None:
        return issue
    event, comment, clean = pending
    where = f"repos/{repo}/issues/{issue['number']}"
    if dry_run:
        print("== pending notification (would check comments before retry)")
    else:
        if not notification_delivered(where, event, call):
            post_notification(where, event, comment, call)
        call("PATCH", where, {"body": clean})
    return {**issue, "body": clean}


def apply(actions, issue, repo, call):
    where = f"repos/{repo}/issues" + (f"/{issue['number']}" if issue else "")
    reopen = False
    for index, (action, *text) in enumerate(actions):
        if action == "create":
            call("POST", where, {"title": TITLE, "body": text[0], "labels": ["bug"]})
        elif action == "reopen":
            # The next body starts a new incident. Commit it with the reopen, not after.
            reopen = True
        elif action == "edit":
            clean = text[0]
            payload = {"body": clean, **({"state": "open"} if reopen else {})}
            # A change notification always follows its edit in the plan.
            if index + 1 < len(actions) and actions[index + 1][0] == "comment":
                _, comment = actions[index + 1]
                event = uuid.uuid4().hex
                record = pending_line(event, comment)
                if (not valid_notification(comment, repo)
                        or len(record.encode("utf-8")) > PENDING_BYTES
                        or len((clean + record).encode("utf-8")) > BODY_BYTES):
                    sys.exit("::error::Invalid pending daily-test notification; nothing more is written")
                # Persist the outbox and the new baseline together, before the POST.
                call("PATCH", where, {**payload, "body": clean + record})
                post_notification(where, event, comment, call)
                call("PATCH", where, {"body": clean})
            else:
                call("PATCH", where, payload)
        elif action == "comment":
            continue  # the preceding edit has sent and acknowledged it
        elif action == "close":
            call("POST", f"{where}/comments", {"body": text[0]})
            call("PATCH", where, {"state": "closed", "state_reason": "completed"})


def read(folder):
    reports = []
    for path in sorted(Path(folder).rglob("*.json")):
        try:
            reports.append(json.loads(path.read_text(encoding="utf-8")))
        except (OSError, ValueError):
            reports.append(None)  # counted as no job's report: red
    return reports


def main(arguments=None, call=gh):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("reports")
    parser.add_argument("--commit", required=True)
    parser.add_argument("--run-url", required=True)
    parser.add_argument("--package", required=True)
    parser.add_argument("--legs", type=int, required=True)
    parser.add_argument("--repo", default="horizon-rust/horizon")
    parser.add_argument("--dry-run", action="store_true", help="print what it would write, change nothing")
    args = parser.parse_args(arguments)
    expected = expected_legs(args.package, args.legs)
    skips = expected_skips(args.package, args.legs)
    if any(not tests and not skips[shard] for shard, tests in expected.items()):
        sys.exit(f"::error::{args.package} has no daily tests for some of {args.legs} jobs")
    result = collect(read(args.reports), expected, skips)
    issue = finish_pending(find_issue(call, args.repo), args.repo, call, args.dry_run)
    actions = plan(result, issue, args.commit, args.run_url, dt.datetime.now(dt.timezone.utc))
    for action, *text in actions:
        print(f"== {action}", *text, sep="\n")
    if not args.dry_run:
        apply(actions, issue, args.repo, call)
    print(f"daily tests: {'red' if is_red(result) else 'green'}, {result['passed']} passed")
    print("", *daily_each.skip_lines(result["skipped"]), "", sep="\n")
    for text in result["missing"]:
        print(f"::error::results incomplete: {text}")
    return 1 if is_red(result) else 0


if __name__ == "__main__":
    sys.exit(main())
