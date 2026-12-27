#!/usr/bin/env python3
"""Turns the nightly audit's results into GitHub issues (.github/workflows/nightly.yml).

    python3 tools/ci/parity_issues.py --since 2026-10-15T03:00:00 [--dry-run]

Reads tools/parity.py's state (.local/parity-runner/state.json) and compares it with the previous audit
(.local/parity-runner/audit.json). A failing shard counts immediately. A pass requires every shard to have passed
since --since.

- a harness that fails now and passed in the previous audit, or was in none before (one merged while its pull
  request's parity job failed or was skipped: nine by 2026-11-10, #15158, which no audit reported), gets one open
  issue labelled parity-regression, titled "Parity regression: <harness>" (an open one is commented on instead of
  opening another);
- a harness with an open issue that still fails gets a comment on it;
- a harness with an open issue that passes again gets its issue closed.

When more than MASS_FAILURE harnesses newly fail at once (a commit that does not build, a broken runner), they get
one issue titled "Nightly audit: N harnesses newly fail" instead of one each (2026-11-06: a main commit that did not
compile opened 421), and their previous results are kept so the next audit compares them again. When an audit has no
mass failure, every open "Nightly audit: " issue is closed: two duplicates were open at once (#17343 and #17794, for
the same 57 harnesses), so the audit closes all of them instead of leaving one to be closed by hand. Only an audit that
ran to the end (--complete), has a result for every harness this machine runs and has a previous audit to compare with
closes them: a first audit opens nothing, a cancelled or timed-out one did not run the harnesses that still fail, and
one that broke before its first harness saw nothing.

The first audit only records the results. Needs the gh CLI; --dry-run prints what it would do.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

if __package__:
    from .. import parity
else:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    import parity

ROOT = Path(__file__).resolve().parents[2]
STATE = ROOT / ".local" / "parity-runner" / "state.json"
AUDIT = ROOT / ".local" / "parity-runner" / "audit.json"
LOGS = ROOT / ".local" / "parity-runner" / "logs"
LABEL = "parity-regression"
TITLE = "Parity regression: "
MASS_TITLE = "Nightly audit: "
MASS_FAILURE = 20


def observed_records(state, since):
    """The current audit's observed results, not reused shared passes or earlier runs."""
    return {name: record for name, record in state.get("harnesses", {}).items()
            if record.get("finished", "") >= since and not record.get("shared")}


def results(state, since, entries):
    """Report observed failures and complete passes for the configured harness entries."""
    expected = {}
    for name in entries:
        expected.setdefault(parity.base_name(name), []).append(name)
    finished = {name: record["status"] for name, record in observed_records(state, since).items()}
    found = {}
    for harness, names in expected.items():
        if any(name in finished and finished[name] != "pass" for name in names):
            found[harness] = "fail"
        elif all(finished.get(name) == "pass" for name in names):
            found[harness] = "pass"
    return found


def plan(now, previous, open_issues):
    """The actions to take: (kind, harness) with kind open, comment or close. open_issues: {harness: number}."""
    actions = []
    for harness, status in sorted(now.items()):
        if status == "fail" and harness in open_issues:
            actions.append(("comment", harness))
        elif status == "fail" and previous.get(harness, "pass") == "pass":
            actions.append(("open", harness))
        elif status == "pass" and harness in open_issues:
            actions.append(("close", harness))
    return actions


def mass_failure(actions):
    """The harnesses to report in one issue instead of one each, or [] when the audit looks normal."""
    opened = [harness for kind, harness in actions if kind == "open"]
    return opened if len(opened) > MASS_FAILURE else []


def mass_issues(listed):
    """Every open mass-failure issue's number. listed: open issues with the label."""
    return [issue["number"] for issue in listed if issue["title"].startswith(MASS_TITLE)]


def mass_issue(listed):
    """The open mass-failure issue to add a night's mass failure to, or None. listed: open issues with the label."""
    return min(mass_issues(listed), default=None)


def audited_harnesses(entries):
    """The harnesses `parity.py --all` runs on this machine: all of them but those its host's configuration skips."""
    return {parity.base_name(name) for name in entries} - set(parity.platform_skips(parity.host_config()))


def should_close_mass(previous, complete, now, expected):
    """Whether an audit without a mass failure shows the mass failure is over: it compared against a previous audit
    and every harness ran (a first audit opens nothing; a cancelled or timed-out one skipped harnesses). The exit code
    behind --complete is also written when parity.py stops before any harness, so each one in expected needs a result."""
    return previous is not None and complete and bool(expected) and expected <= now.keys()


def close_mass_issues(listed, commit, run, call=None, dry_run=False):
    """Close all open mass-failure issues: with no mass failure this audit, they are all stale (#17343/#17794)."""
    call = call or gh
    closed = mass_issues(listed)
    for number in closed:
        call("issue", "close", str(number), "--comment",
             f"No mass failure in the audit of `{commit[:12]}` ({run}).", dry_run=dry_run)
    return closed


def first_errors(lines=40):
    """The first compiler errors in the audit's logs: the likely reason for a mass failure."""
    found = []
    for path in sorted(LOGS.glob("*.log")):
        text = path.read_text(errors="replace").splitlines()
        for index, line in enumerate(text):
            if line.lstrip().startswith("error[") or line.lstrip().startswith("error: "):
                found = text[index:index + lines]
                break
        if found:
            break
    return "\n".join(found)


def log_tail(failed_entries, lines=60):
    """Bound the report across the exact failed entries, preferring first-run failure witnesses."""
    primary, retries = [], []
    for name, record in sorted(failed_entries.items()):
        log = LOGS / (name + ".log")
        first = LOGS / (name + ".first-run.log")
        if record.get("retried") and first.exists():
            primary.append(first)
            if record.get("retry_status") == "fail" and log.exists():
                retries.append(log)
        elif log.exists():
            primary.append(log)
    # Give each failed entry some space before a second failed retry or a long shard can displace it.
    if lines <= 0:
        return ""
    logs = (primary + retries)[:max(1, lines // 2)]
    if not logs:
        return ""
    budget, extra = divmod(lines, len(logs))
    output = []
    for index, path in enumerate(logs):
        limit = budget + (index < extra)
        tail = path.read_text(errors="replace").splitlines()
        if limit == 1:
            output.append(f"{path.name}: {tail[-1] if tail else ''}")
        else:
            output.append(f"{path.name}:")
            output.extend(tail[-(limit - 1):])
    return "\n".join(output)


def gh(*arguments, dry_run=False):
    if dry_run:
        print("would run: gh " + " ".join(arguments[:4]) + " ...")
        return ""
    return subprocess.run(["gh", *arguments], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--since", required=True, help="the audit's start (the state's local time format)")
    parser.add_argument("--complete", action="store_true",
                        help="the audit ran every harness (not cancelled or timed out): only then are mass issues closed")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    state, entries = json.loads(STATE.read_text()), parity.harnesses()
    now = results(state, args.since, entries)
    observed = observed_records(state, args.since)
    failed = {}
    for name in entries:
        if name in observed and observed[name]["status"] != "pass":
            failed.setdefault(parity.base_name(name), {})[name] = observed[name]
    previous = json.loads(AUDIT.read_text()) if AUDIT.exists() else None
    listed = json.loads(gh("issue", "list", "--label", LABEL, "--state", "open", "--limit", "1000",
                           "--json", "number,title") or "[]")
    open_issues = {issue["title"][len(TITLE):]: issue["number"] for issue in listed if issue["title"].startswith(TITLE)}
    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True).stdout.strip()
    run = f"{os.environ.get('GITHUB_SERVER_URL', 'https://github.com')}/{os.environ.get('GITHUB_REPOSITORY', '')}" \
          f"/actions/runs/{os.environ.get('GITHUB_RUN_ID', '')}"
    failing = sorted(harness for harness, status in now.items() if status == "fail")
    print(f"{len(now)} harnesses ran: {len(now) - len(failing)} passed, {len(failing)} failed"
          + (f" ({', '.join(failing)})" if failing else ""))
    if previous is None:
        print("First audit: results recorded, no issues opened.")
        actions = plan(now, now, open_issues)
    else:
        actions = plan(now, previous, open_issues)
    mass = mass_failure(actions)
    if mass:
        actions = [action for action in actions if action[0] != "open"]
        listing = (f"{', '.join(f'`{harness}`' for harness in mass)}\n\n"
                   f"<details><summary>First compiler error in the logs</summary>\n\n```\n{first_errors()}\n```\n"
                   f"</details>\n")
        # Their results aren't recorded (below), so a mass failure that lasts comes back every night: it goes on the
        # open issue instead of a new one each night (#17343, then #17794 for the same 57).
        umbrella = mass_issue(listed)
        if umbrella:
            print(f"comment: #{umbrella}, {len(mass)} harnesses that newly fail at once")
            gh("issue", "comment", str(umbrella), "--body", f"The audit of `{commit[:12]}` ({run}) finds "
               f"{len(mass)} harnesses failing that passed in the last recorded audit, or are new: the same mass "
               f"failure or another one.\n\n{listing}",
               dry_run=args.dry_run)
        else:
            print(f"open: one issue for {len(mass)} harnesses that newly fail at once")
            gh("issue", "create", "--label", LABEL, "--title", f"{MASS_TITLE}{len(mass)} harnesses newly fail",
               "--body", f"{len(mass)} harnesses passed in the previous nightly audit, or are new, and fail in the "
               f"audit of `{commit[:12]}` ({run}): usually a commit that does not build or a broken runner, so they "
               f"get this one issue instead of one each.\n\n{listing}", dry_run=args.dry_run)
    elif should_close_mass(previous, args.complete, now, audited_harnesses(entries)):
        # No mass failure in a finished audit: every open mass issue is stale, so close them all (two duplicates can be
        # open at once, and closing only the lowest-numbered one would leave the other for a human).
        for number in close_mass_issues(listed, commit, run, dry_run=args.dry_run):
            print(f"close: #{number}, the mass failure is over")
    for kind, harness in actions:
        details = (f"Nightly audit of `{commit[:12]}` ({run}).\n\n"
                   f"Reproduce: `python3 tools/parity.py {harness}`\n\n<details><summary>End of the log</summary>\n\n"
                   f"```\n{log_tail(failed.get(harness, {}))}\n```\n</details>\n")
        print(f"{kind}: {harness}")
        if kind == "open":
            gh("issue", "create", "--label", LABEL, "--title", TITLE + harness, "--body",
               (f"`{harness}` passed in the previous nightly audit and fails now.\n\n" if harness in (previous or {})
                else f"`{harness}` fails, and no earlier nightly audit has a result for it.\n\n") + details,
               dry_run=args.dry_run)
        elif kind == "comment":
            gh("issue", "comment", str(open_issues[harness]), "--body", "Still failing.\n\n" + details, dry_run=args.dry_run)
        else:
            gh("issue", "close", str(open_issues[harness]), "--comment",
               f"Passes again in the nightly audit of `{commit[:12]}` ({run}).", dry_run=args.dry_run)
    if not args.dry_run:
        merged = dict(previous or {})
        merged.update({harness: status for harness, status in now.items() if harness not in mass})
        AUDIT.write_text(json.dumps(merged, indent=1, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
