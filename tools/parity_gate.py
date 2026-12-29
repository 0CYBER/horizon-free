#!/usr/bin/env python3
"""Whether the vanilla harnesses passed on a commit of main: what a Nightly and an SDK may be published from.

    python3 tools/parity_gate.py SHA         # exit 0 when they did, else 1, and why
    python3 tools/parity_gate.py --wait SHA  # the same once its full run going on has ended (nightly-build.yml)
    python3 tools/parity_gate.py --catch-up  # start hosted parity's full run for main's head when it has none, and
                                             # the newest full run's checks again when they were cancelled

A commit is green when hosted parity's full run (.github/workflows/parity-hosted.yml) at exactly that commit is. A commit
from before that rule (2026-12) is also green when parity-main's run of its push is. parity-main's nightly runs are a
second look at main, never proof here.

Hosted parity's run counts only when all of this holds; anything missing, unreadable or unexpected is not green:
- the runs API names it as that workflow file's, a push or hand start on main, in this repository and not a fork, at
  that commit, finished with success. The newest full run at the commit decides; a push run the spacing job ended is
  green with no verdict, and is never one;
- its jobs: the plan, each shard 1 to N once and the verdict all succeeded;
- its verdict (the artifact asked for by that run's id, so only its own jobs wrote it): this run and attempt, this
  commit, not merged with another, the full selection, nothing failed, nothing unfinished;
- every harness the commit's tree holds was planned, or is left out for a reason that leaves it out of parity-main too
  (NOT_GATING).

A harness that failed and passed when run again at the same commit counts as passed (parity-main's rule), and is named
wherever a commit is taken as green, so a real fault that shows only now and then is not lost.

Nothing is found by an artifact's, a cache's or a status's name: a pull request can make those. Every search starts from
this workflow file's runs, by the events that only main's own code can start.
"""
import datetime as dt
import io
import json
import os
import re
import subprocess
import sys
import time
import zipfile

try:
    from . import release_train as train
    from .parity_harness_settings import settings_in
except ImportError:
    import release_train as train
    from parity_harness_settings import settings_in

WORKFLOW = ".github/workflows/parity-hosted.yml"
VERDICT = "parity-hosted-verdict"
BRANCH = "main"
EVENTS = ("push", "workflow_dispatch")
SHARD = re.compile(r"hosted parity (\d+)/(\d+) \([a-z+]+\)")
JOBS = ("hosted parity plan", "hosted parity verdict")
# Why tools/parity_plan.py left a harness out, where parity-main doesn't run it or wait for it either.
NOT_GATING = ("named only: ", "deep tier: ", "known failing: ")
MAX_VERDICT = 1 << 20
# A push the spacing job ended is over in a minute or two, a full run never in ten.
FULL_RUN_MINUTES = 10
CHECKS_RERUNS = 2
WAIT_SECONDS = 60
WAIT_ANSWERS = 3
PAGES = 5  # of 100 runs an event: several days of pushes


class NotGreen(Exception):
    pass


# An API or git call that failed, or an answer of another shape: unknown is not green.
UNREADABLE = (SystemExit, subprocess.CalledProcessError, OSError, ValueError, LookupError, TypeError, AttributeError,
              zipfile.BadZipFile)


def require(condition, why):
    if not condition:
        raise NotGreen(why)


def api(path):
    return train.gh_json("api", f"repos/{train.REPO}/{path}".rstrip("/"))


def download(artifact):
    return subprocess.run(["gh", "api", f"repos/{train.REPO}/actions/artifacts/{int(artifact)}/zip"],
                          capture_output=True, check=True).stdout


def tree_harnesses(sha):
    """The names tools/parity.py runs at a commit, from its own files and as it reads them (harnesses() there)."""
    # -z: without it git quotes a name with a letter outside ASCII, which would match nothing here.
    listed = train.run("git", "ls-tree", "-z", "--name-only", sha, "tools/").split("\0")
    names = [match[1] for path in listed if (match := re.fullmatch(r"tools/test_(.+)_parity\.py", path))]
    # Only a script with these words can set one: the others are not read one by one.
    grep = subprocess.run(["git", "grep", "-lzE", "PARITY_(MANUAL|SHARDS|ALIAS)", sha, "--", "tools/test_*_parity.py"],
                          cwd=train.ROOT, capture_output=True, text=True)
    require(grep.returncode in (0, 1), "the commit's harnesses could not be read")
    setting = {line.partition(":")[2] for line in grep.stdout.split("\0")}
    found, aliases = set(), {}
    for name in names:
        path = f"tools/test_{name}_parity.py"
        try:
            chosen = settings_in(train.run("git", "show", f"{sha}:{path}")) if path in setting else {}
        except (SyntaxError, ValueError):
            raise NotGreen(f"the settings of {path} could not be read") from None
        if chosen.get("PARITY_ALIAS"):
            aliases[name] = chosen["PARITY_ALIAS"]
            continue
        if chosen.get("PARITY_MANUAL"):
            continue
        count = chosen.get("PARITY_SHARDS", 1)
        require(isinstance(count, int), f"the settings of {path} could not be read")
        found |= {f"{name}#{index}" for index in range(1, count + 1)} if count > 1 else {name}
    for alias, target in aliases.items():
        require(isinstance(target, str) and target in found, f"{alias} names a missing parity harness")
    return found


def ours(run, sha, repository):
    return (run.get("path") == WORKFLOW and run.get("event") in EVENTS and run.get("head_branch") == BRANCH
            and run.get("head_sha") == sha and (run.get("repository") or {}).get("id") == repository
            and (run.get("head_repository") or {}).get("id") == repository)


def runs_of_main(query, pages=PAGES):
    """This workflow file's runs on main by its own events, as GitHub filters them, newest first."""
    found = []
    for event in EVENTS:
        for page in range(1, pages + 1):
            listed = api(f"actions/workflows/parity-hosted.yml/runs?branch={BRANCH}&event={event}&{query}"
                         f"&per_page=100&page={page}")["workflow_runs"]
            found += listed
            if len(listed) < 100:
                break
    return sorted(found, key=lambda run: run["id"], reverse=True)


def verdict(run):
    """The verdict this run itself uploaded in its last attempt, or None."""
    listed = api(f"actions/runs/{run['id']}/artifacts?name={VERDICT}&per_page=100")["artifacts"]
    listed = [entry for entry in listed if entry["name"] == VERDICT and not entry["expired"]
              and (entry.get("workflow_run") or {}).get("id") == run["id"]]
    if not listed:
        return None
    with zipfile.ZipFile(io.BytesIO(download(max(listed, key=lambda entry: entry["id"])["id"]))) as archive:
        require(archive.namelist() == ["verdict.json"] and archive.infolist()[0].file_size <= MAX_VERDICT,
                "its verdict isn't one")
        record = json.loads(archive.read("verdict.json"))
    require(isinstance(record, dict), "its verdict isn't one")
    return record


def check_jobs(run):
    listed = api(f"actions/runs/{run['id']}/jobs?filter=latest&per_page=100")
    require(listed["total_count"] == len(listed["jobs"]), "not all its jobs could be read")
    ended = {}
    for job in listed["jobs"]:
        require(job["name"] not in ended, f"two jobs are called {job['name']}")
        ended[job["name"]] = job["conclusion"]
    shards = {name: match for name in ended if (match := SHARD.fullmatch(name))}
    counts = {int(match[2]) for match in shards.values()}
    require(len(counts) == 1 and sorted(int(match[1]) for match in shards.values()) == list(range(1, max(counts) + 1)),
            "a shard is missing")
    for name in (*JOBS, *shards):
        require(ended.get(name) == "success", f"its job {name} ended {ended.get(name) or 'missing'}")


def check_verdict(run, record, sha):
    for key, wanted in (("run", str(run["id"])), ("attempt", str(run["run_attempt"])), ("commit", sha),
                        ("event", run["event"]), ("ref", f"refs/heads/{BRANCH}"), ("merged_into_main", None),
                        ("selection", "full"), ("passed", True), ("failed", []), ("did_not_finish", [])):
        require(key in record and record[key] == wanted and type(record[key]) is type(wanted),
                f"its verdict's {key} is {str(record.get(key, 'missing'))[:200]}")
    harnesses, left_out = record.get("harnesses"), record.get("left_out")
    require(isinstance(harnesses, list) and isinstance(left_out, dict), "its verdict lists no harnesses")
    require(len(harnesses) == len(set(harnesses)) == record.get("planned") and harnesses, "its verdict's counts differ")
    require(len(record.get("known_failing_failed", [])) + record.get("harnesses_passed", 0) == len(harnesses),
            "not every planned harness has a result")
    skipped = sorted(name for name, why in left_out.items() if not str(why).startswith(NOT_GATING))
    require(not skipped, f"not run: {', '.join(skipped)[:300]}")
    missing = sorted(tree_harnesses(sha) - set(harnesses) - set(left_out))
    require(not missing, f"never planned: {', '.join(missing)[:300]}")


def hosted(sha):
    """What `examined` says, where an answer that can't be read is not green either."""
    try:
        return examined(sha)
    except UNREADABLE as error:
        return f"hosted parity's run could not be read ({type(error).__name__})", None


def examined(sha):
    """(None, the verdict) when hosted parity's full run at exactly this commit is green, else (why it isn't, None).
    Raises one of UNREADABLE when GitHub or git doesn't answer."""
    try:
        require(re.fullmatch(r"[0-9a-f]{40}", sha), "not a full commit SHA")
        repository = api("")["id"]
        require(isinstance(repository, int), "the repository could not be read")
        for run in runs_of_main(f"head_sha={sha}"):
            if not ours(run, sha, repository) or run["status"] != "completed":
                continue
            record = verdict(run)
            if record is None and run["conclusion"] == "success":
                continue  # the spacing job ended it, or its verdict is gone: either way no proof
            if record and record.get("selection") == "subset":
                continue  # a few harnesses by name: says nothing about the rest
            require(run["conclusion"] == "success", f"run {run['id']} ended {run['conclusion']}")
            check_verdict(run, record, sha)
            check_jobs(run)
            return None, record
        return "no finished full run of hosted parity on main at this commit", None
    except NotGreen as problem:
        return str(problem), None


def report(sha, record):
    """Name the harnesses that passed only when run again, on stderr and in the job's summary."""
    names = [name for name in record.get("passed_on_rerun") or [] if re.fullmatch(r"[\w.#-]+", str(name))]
    if not names:
        return
    line = f"Vanilla harnesses that passed only when run again at {sha[:9]}: {', '.join(names)}"
    print(f"::warning::{line}" if os.environ.get("GITHUB_ACTIONS") else line, file=sys.stderr)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            summary.write(f"**{line}**\n")


def passed(sha, ask=hosted):
    problem, record = ask(sha)
    if problem is None:
        report(sha, record)
        return True
    print(f"hosted parity at {sha[:9]}: {problem}", file=sys.stderr)
    return train.passed_on("parity-main", sha)


def minutes(run):
    """How long a finished run took: from its creation, since a rerun of one failed job is short."""
    times = [dt.datetime.fromisoformat(run[key]) for key in ("created_at", "updated_at")]
    return (times[1] - times[0]).total_seconds() / 60


def hosted_candidates():
    """The commits of main whose hosted full run may have passed: proposals, each still to be checked."""
    repository = api("")["id"]
    return {run["head_sha"] for run in runs_of_main("status=success")
            if ours(run, run["head_sha"], repository) and minutes(run) >= FULL_RUN_MINUTES}


def going_on(run, failed_too=False):
    """Whether a run of ours is a full run whose harnesses have started, with no job failed so far unless
    `failed_too`. Only its verdict says it was full, so this takes any run of several shards: what is built on it still waits for `passed`."""
    if run["status"] == "completed":
        return False
    jobs = api(f"actions/runs/{run['id']}/jobs?filter=latest&per_page=100")["jobs"]
    shards = [match for job in jobs if (match := SHARD.fullmatch(job["name"]))]
    return any(int(match[2]) > 1 for match in shards) and (
        failed_too or all(job["conclusion"] in (None, "success") for job in jobs))


def under_way(sha, failed_too=False):
    """Whether hosted parity's full run at exactly this commit is going on."""
    repository = api("")["id"]
    return any(ours(run, sha, repository) and going_on(run, failed_too) for run in runs_of_main(f"head_sha={sha}"))


def wait(sha):
    """Whether the harnesses, and still the checks, passed on a commit, once its run going on has ended. A call that
    fails is made again until it answers (the job's timeout bounds it): hours of builds wait for this."""
    refused = 0
    while True:
        try:
            if under_way(sha, failed_too=True):  # a failed shard is no verdict yet
                refused = 0
            elif passed(sha, examined) and train.passed_on("checks", sha):
                return True
            else:
                refused += 1
        except UNREADABLE as error:
            print(f"GitHub could not be asked ({type(error).__name__}): again in {WAIT_SECONDS} s", file=sys.stderr)
        if refused == WAIT_ANSWERS:
            return False
        time.sleep(WAIT_SECONDS)


def newest_green(also=lambda sha: True, going=False):
    """The newest commit of main the harnesses passed on, and that `also` accepts, or None. Newest by its place on
    main, whenever its run ended, and none older than the published Nightly's: when that can't be read, this fails.
    With `going`, a commit whose full run is still going on counts too: the caller waits for it before publishing."""
    # Listed first: a run that ends meanwhile is then in both lists, not in neither.
    running = {run["head_sha"] for run in runs_of_main("status=in_progress")} if going else set()
    legacy = {run["headSha"] for run in train.gh_json(
        "run", "list", "--repo", train.REPO, "--workflow", "parity-main", "--branch", BRANCH, "--event", "push",
        "--status", "success", "--limit", "20", "--json", "headSha,status,conclusion")
        if run["status"] == "completed" and run["conclusion"] == "success"}
    proposed, last = hosted_candidates() | legacy, api("commits/refs/tags/nightly")["sha"]
    for sha in train.run("git", "rev-list", "--first-parent", f"origin/{BRANCH}").split():
        if sha in proposed | running and also(sha):
            if sha in running and under_way(sha):
                return sha
            problem, record = hosted(sha)
            if problem is None:
                report(sha, record)
            if problem is None or sha in legacy:
                return sha
        if sha == last:
            break
    return None


def catch_up():
    """Start hosted parity's full run for main's head when none ran, runs or waits there: the last push of a busy hour
    is ended by the spacing job, and nothing starts a run when no push follows. The run is spaced as a push's is."""
    repository, head = api("")["id"], api(f"git/ref/heads/{BRANCH}")["object"]["sha"]
    for run in runs_of_main(f"head_sha={head}"):
        if not ours(run, head, repository):
            continue
        if run["status"] != "completed":
            return f"{head[:9]}: run {run['id']} is going on or waits"
        if (verdict(run) or {}).get("selection") == "full":
            return f"{head[:9]}: run {run['id']} ran it in full ({run['conclusion']})"
    train.run("gh", "workflow", "run", WORKFLOW.rsplit("/", 1)[1], "--repo", train.REPO, "--ref", BRANCH,
              "-f", "full=true", "-f", "spaced=true")
    return f"{head[:9]}: no full run yet, asked for one"


def harnesses_started(run):
    jobs = api(f"actions/runs/{run['id']}/jobs?filter=latest&per_page=100")["jobs"]
    return any(SHARD.fullmatch(job["name"]) and job["status"] != "queued" for job in jobs)


def rerun_checks():
    """Start the checks again at the newest commit hosted parity runs, or ran green, in full, when a later merge ended
    them while they waited (ci.yml's concurrency). A Nightly needs both on one commit, and a full run is hours apart."""
    repository, day = api("")["id"], dt.datetime.now(dt.timezone.utc) - dt.timedelta(days=1)
    for run in runs_of_main(f"created=%3E{day:%Y-%m-%d}"):
        sha = run["head_sha"]
        if not ours(run, sha, repository):
            continue
        if run["status"] != "completed":
            if not harnesses_started(run):  # it waits its turn, and the spacing job may still end it
                continue
        elif (run["conclusion"] != "success" or minutes(run) < FULL_RUN_MINUTES
              or (verdict(run) or {}).get("selection") != "full"):
            continue
        checks = api(f"actions/workflows/ci.yml/runs?branch={BRANCH}&event=push&head_sha={sha}")["workflow_runs"]
        if not checks or any(entry["conclusion"] != "cancelled" for entry in checks):
            return f"{sha[:9]}: its checks ran, run or wait"
        if checks[0]["run_attempt"] > CHECKS_RERUNS:
            return f"{sha[:9]}: its checks were cancelled again, not started a third time"
        train.run("gh", "run", "rerun", str(checks[0]["id"]), "--repo", train.REPO)
        return f"{sha[:9]}: its checks were cancelled, started again"
    return "no full run whose checks could be missing"


def main():
    waits = sys.argv[1:2] == ["--wait"]
    if len(sys.argv) != 2 + waits:
        sys.exit("usage: tools/parity_gate.py SHA | --wait SHA | --catch-up")
    if sys.argv[1] == "--catch-up":
        print(catch_up())
        print(rerun_checks())
        return 0
    green = wait(sys.argv[2]) if waits else passed(sys.argv[1])
    print("green" if green else "not green")
    return 0 if green else 1


if __name__ == "__main__":
    sys.exit(main())
