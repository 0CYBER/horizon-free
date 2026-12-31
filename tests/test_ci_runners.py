"""Which jobs may run on our own runners (docs/ci-runners.md).

- horizon-light (playhorizon's and other small runners, which refuse a fork's pull request): main's own scripts only.
- horizon-checks (isolated runners; an approved fork's pull request ending in 0 runs there too): no secret and
  no token that writes.
- Neither takes a job that holds a secret or whose token can push, publish or start workflows: playhorizon is a
  partner's server, and a checks runner keeps what a fork's job left behind.
"""
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

if __package__:
    from .environment import bash_at_least, bash_runs, patched_environment, workflow_bash
else:
    from environment import bash_at_least, bash_runs, patched_environment, workflow_bash

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"
LIGHT = ("horizon-light", "playhorizon-light", "playhorizon-ci")
CHECKS = ("horizon-checks",)
FORK_GUARD = "github.event.pull_request.head.repo.full_name == github.repository"
# verify-scope decides on a small runner which of the launcher and Rust parts start; it goes where they go.
VERIFY_PARTS = ("verify-scope", "verify-tree", "verify-lint", "verify-server", "verify-sdk", "verify-launcher", "verify-test",
                "verify-queue-test", "verify-mod-api", "verify-extension-pair")
WINDOWS_WASM_JOB = "verify-windows-wasm-cache"
# The Linux ARM64 cross-check runs on GitHub's hosted Ubuntu, as the Windows part does.
LINUX_ARM64_JOB = "verify-linux-arm64"
ANDROID_JOB = "verify-android"
# native-clippy runs on Blacksmith Windows/macOS, so verify judges it alongside the pooled parts above.
VERIFY_NEEDS = (*VERIFY_PARTS, "verify-launcher-windows", WINDOWS_WASM_JOB, LINUX_ARM64_JOB, ANDROID_JOB, "native-clippy")
BASH = workflow_bash()


def gnu_date() -> bool:
    """Whether the spacing step's `date -u -d` reads its stamps: BSD's (macOS's) date takes no -d, and BusyBox's
    takes `@0` but not the `YYYY-MM-DDTHH:MM:SSZ` stamps the step reads. Probed in the bash the test runs it under,
    whose PATH is where the step's `date` comes from."""
    return bash_runs(BASH, "date -u -d 2000-01-01T00:00:00Z +%s")


# verify's parts: our checks runners only with SELF_HOSTED_CI=all, Blacksmith's otherwise.
ONLY_WITH_ALL = re.compile(r"^\$\{\{ vars\.SELF_HOSTED_CI == 'all' && fromJSON\('\[\"self-hosted\", \"linux\", "
                           r"\"horizon-checks\"\]'\) \|\| 'blacksmith-\d+vcpu-ubuntu-2404' \}\}$")
TRUSTED_WRITES = re.compile(r"^\s*(contents|actions|packages|id-token|deployments|attestations): write", re.M)
# actions: write can start workflows too; cancel-on-close needs it to cancel runs and runs no checkout at all.
CANCELS_RUNS = {"cancel-on-close.yml cancel"}


def jobs(text):
    """(name, block) for each job of a workflow, by indentation (two spaces under `jobs:`)."""
    body = text.split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([A-Za-z0-9_-]+):\n", body, flags=re.M)
    return list(zip(parts[1::2], parts[2::2]))


def triggers(text):
    head = text.split("\njobs:\n", 1)[0]
    on = re.search(r"^on:\n((?:[ #].*\n|\n)*)", head, re.M)
    return set(re.findall(r"^  ([a-z_]+):", on.group(1), re.M)) if on else set()


def runs_on(block):
    """The job's runs-on value, a folded (`>-`) one included."""
    lines = block.splitlines()
    for i, line in enumerate(lines):
        if line.strip().startswith("runs-on:"):
            value = line.split("runs-on:", 1)[1].strip()
            if value in (">-", ">", "|"):
                indent = len(line) - len(line.lstrip()) + 2
                # The folded lines right under it.
                folded = []
                for l in lines[i + 1:]:
                    if not l.startswith(" " * indent):
                        break
                    folded.append(l.strip())
                value = " ".join(folded)
            return value
    return ""


def job_if(block):
    """The job's if value, a folded (`>-`) one included, whitespace collapsed."""
    lines = block.splitlines()
    for i, line in enumerate(lines):
        if line.strip().startswith("if:"):
            value = line.split("if:", 1)[1].strip()
            if value in (">-", ">", "|"):
                indent = len(line) - len(line.lstrip()) + 2
                folded = []
                for l in lines[i + 1:]:
                    if not l.startswith(" " * indent):
                        break
                    folded.append(l.strip())
                value = " ".join(folded)
            return " ".join(value.split())
    return ""


def routed():
    """(where, triggers, workflow text, job block, runs-on, pools) for every job that can run on our runners."""
    for path in sorted(WORKFLOWS.glob("*.yml")):
        text = path.read_text()
        on = triggers(text)
        for name, block in jobs(text):
            value = runs_on(block)
            pools = {pool for pool, labels in (("light", LIGHT), ("checks", CHECKS))
                     if any(f'"{label}"' in value for label in labels)}
            if pools:
                yield f"{path.name} {name}", on, text, block, value, pools


class OwnRunnerTests(unittest.TestCase):
    def test_every_job_on_our_runners_can_go_back_to_github(self):
        count = 0
        for where, _, _, _, value, pools in routed():
            count += 1
            if ONLY_WITH_ALL.match(value):
                continue
            self.assertIn("vars.SELF_HOSTED_CI != 'off'", value, where)
            # Both labels select a GitHub-hosted or Blacksmith Ubuntu runner when our pools are disabled.
            self.assertRegex(value, r"\|\| '(?:ubuntu-(?:latest|24\.04)|blacksmith-\d+vcpu-ubuntu-2404)' \}\}$", where)
            if "checks" in pools:
                # SELF_HOSTED_CI=light: every checks job back to GitHub, the bots stay.
                self.assertIn("vars.SELF_HOSTED_CI != 'light'", value, where)
        self.assertGreaterEqual(count, 10)

    def test_light_runners_take_main_code_only(self):
        for where, on, _, block, _, pools in routed():
            if "light" not in pools:
                continue
            if "pull_request" in on:
                job_if = next((l for l in block.splitlines() if l.strip().startswith("if:")), "")
                self.assertIn(FORK_GUARD, job_if, f"{where}: a fork's pull request")
            if "pull_request_target" in on:
                # main's code only: every checkout is main's.
                self.assertEqual(block.count("uses: actions/checkout"), block.count("ref: main"), where)

    def test_no_secret_or_writing_token_on_our_runners(self):
        for where, _, text, block, _, pools in routed():
            self.assertNotIn("secrets.", block, where)
            self.assertNotIn("environment:", block, where)
            head = text.split("\njobs:\n", 1)[0]
            for part in (block, head):
                writes = {m.group(1) for m in TRUSTED_WRITES.finditer(part)}
                if where in CANCELS_RUNS:
                    writes -= {"actions"}
                    self.assertNotIn("actions/checkout", block, where)
                self.assertEqual(writes, set(), where)
            if "checks" in pools:
                # A checks runner keeps what a fork's job left: its jobs' tokens write nothing at all.
                self.assertNotRegex(block, r":\s*write", where)
                self.assertNotRegex(head, r":\s*write", where)

    def test_verify_parts_go_to_one_pool(self):
        ci = dict(jobs((WORKFLOWS / "ci.yml").read_text()))
        # Every part goes to our checks runners or every part to Blacksmith's (only the size differs); verify itself
        # only waits for them.
        for part in VERIFY_PARTS:
            with self.subTest(part=part):
                self.assertRegex(runs_on(ci[part]), ONLY_WITH_ALL)
        self.assertIn(f"needs: [{', '.join(VERIFY_NEEDS)}]", ci["verify"])
        # Never skipped: GitHub counts a skipped required check as passed.
        self.assertIn("if: always()", ci["verify"])

    def test_automatic_pr_parity_queues_only_with_a_game_runner(self):
        # No repository runner advertises horizon-game now (#21695): an automatic parity job (a harness change, no
        # label) would wait a day for one and fail. It queues only with SELF_HOSTED_PARITY=true; a run-parity or
        # frame-identity label (parity-scope's explicit) still queues it on purpose.
        ci = dict(jobs((WORKFLOWS / "ci.yml").read_text()))
        self.assertIn("explicit:", ci["parity-scope"])
        # The whole condition: a `||` in place of the `&&` would queue automatic parity
        # with SELF_HOSTED_PARITY unset, which no runner would pick up.
        self.assertEqual(
            job_if(ci["parity"]),
            "needs.parity-scope.outputs.run == 'true' && "
            "(vars.SELF_HOSTED_PARITY == 'true' || needs.parity-scope.outputs.explicit == 'true')",
        )
        if not BASH:
            return
        # Also pin the producer script in parity-scope: a harness-only change must emit explicit=false
        # (so it does not bypass the SELF_HOSTED_PARITY gate), while run-parity / frame-identity emit explicit=true.
        lines = ci["parity-scope"].splitlines()
        run_idx = next(i for i, l in enumerate(lines) if l.strip() == "run: |")
        indent = len(lines[run_idx]) - len(lines[run_idx].lstrip()) + 2
        script_lines = []
        for l in lines[run_idx + 1:]:
            if l.strip() and not l.startswith(" " * indent):
                break
            script_lines.append(l[indent:] if len(l) >= indent else "")
        script = "\n".join(script_lines)

        def run_scope(changed_files, labels="", self_hosted_parity=""):
            with tempfile.TemporaryDirectory() as tmp:
                out_file = Path(tmp) / "github_output"
                out_file.touch()
                stub = (
                    'git() {\n'
                    '  if [ "$1" = "merge-base" ]; then echo "base"; return 0; fi\n'
                    '  if [ "$1" = "diff" ]; then printf "%s\\n" "$TEST_CHANGED"; return 0; fi\n'
                    '  return 1\n'
                    '}\n'
                )
                env = {
                    **os.environ,
                    "BASE_SHA": "base",
                    "LABELS": labels,
                    "SELF_HOSTED_PARITY": self_hosted_parity,
                    "GITHUB_OUTPUT": str(out_file),
                    "TEST_CHANGED": changed_files,
                }
                res = subprocess.run([BASH, "-euo", "pipefail", "-c", stub + script],
                                     env=env, capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, res.stderr)
                outputs = dict(
                    line.split("=", 1) for line in out_file.read_text().splitlines() if "=" in line
                )
                return outputs, res.stdout

        # Harness-only change, no label, gate unset -> run=true, explicit=false, logs skip reason.
        out, log = run_scope("tools/test_mob_ai_parity.py")
        self.assertEqual(out, {"run": "true", "explicit": "false"})
        self.assertIn("Automatic parity is off", log)

        # Harness-only change, no label, gate enabled case-insensitively -> run=true, explicit=false, no skip log.
        out, log = run_scope("tools/differences/example.toml", self_hosted_parity="TRUE")
        self.assertEqual(out, {"run": "true", "explicit": "false"})
        self.assertNotIn("Automatic parity is off", log)

        # Deliberate labels -> explicit=true even without harness changes or SELF_HOSTED_PARITY.
        for label in ("run-parity", "frame-identity"):
            out, log = run_scope("crates/horizon-core/src/lib.rs", labels=label)
            self.assertEqual(out, {"run": "true", "explicit": "true"}, label)
            self.assertNotIn("Automatic parity is off", log, label)

        # Unrelated change, no label -> run=false, explicit=false.
        out, _ = run_scope("crates/horizon-core/src/lib.rs")
        self.assertEqual(out, {"run": "false", "explicit": "false"})

    def test_forks_reach_only_the_checks_runners(self):
        # An approved fork's pull request ending in 0 runs on horizon-checks like this repository's own (GitHub's
        # 20-job pool is not the only place it may wait). Never the light runners: every light job that a pull request
        # can start carries the fork guard (test_light_runners_take_main_code_only), and ci.yml's two runs-on
        # expressions (the other workflows keep their own guards) no longer test the head repository.
        ci = dict(jobs((WORKFLOWS / "ci.yml").read_text()))
        for name in VERIFY_PARTS:
            self.assertNotIn("head.repo", runs_on(ci[name]), name)

    def test_only_the_checks_runners_take_forks(self):
        script = (ROOT / "tools/ci/checks-runners.sh").read_text()
        self.assertIn('[ "${HORIZON_RUNNER_POOL:-}" != checks ]', script)
        self.assertIn('echo "HORIZON_RUNNER_POOL=checks"', script)
        # Only inside the branch of the runner that has the rust toolchain (the checks runner), never the light ones.
        env = script.split('echo "HORIZON_RUNNER_POOL=checks"')[0].rsplit("if [", 1)[1]
        self.assertTrue(env.startswith(' "$label" = playhorizon-ci'), env)

    def test_the_light_runners_refuse_forks_themselves(self):
        script = (ROOT / "tools/ci/checks-runners.sh").read_text()
        self.assertIn("ACTIONS_RUNNER_HOOK_JOB_STARTED=$shared/job-started.sh", script)
        self.assertIn('.pull_request.head.repo.full_name // "unknown"', script)
        self.assertIn('if [ "$head" != "${GITHUB_REPOSITORY:-}" ]', script)  # refuses unless HORIZON_RUNNER_POOL=checks

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("bash") and shutil.which("jq")
                         and not Path("/run/current-system/sw").is_dir(), "linux-runner.sh's apt path and the hook's jq")
    def test_the_game_runner_refuses_forks_itself(self):
        """linux-runner.sh install, on a machine whose system commands are stand-ins, then its hook on each event."""
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            stubs, runner = home / "stubs", home / ".actions-runners/horizon"
            stubs.mkdir()
            for name in ("systemctl", "loginctl", "dpkg-query", "sudo", "pgrep", "python3.13", "vscreen"):
                (stubs / name).write_text(f"#!/bin/sh\n{'exit 1' if name == 'pgrep' else 'exit 0'}\n")
            # The installed JDK's folder, found by name.
            (stubs / "ls").write_text("#!/bin/sh\necho /usr/lib/jvm/java-stub\n")
            for stub in stubs.iterdir():
                stub.chmod(0o755)
            (home / "shared/minecraft").mkdir(parents=True)
            runner.mkdir(parents=True)
            (runner / ".runner").write_text("{}")  # registered already: nothing is downloaded and GitHub is not asked
            env = {"HOME": str(home), "USER": "runner", "PATH": f"{stubs}:/usr/bin:/bin",
                   "HORIZON_SHARED_SOURCE": str(home / "shared")}
            result = subprocess.run(["bash", str(ROOT / "tools/ci/linux-runner.sh"), "install"], env=env,
                                    capture_output=True, text=True, timeout=60)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            settings = dict(line.split("=", 1) for line in (runner / ".env").read_text().splitlines())
            self.assertNotIn("HORIZON_RUNNER_POOL", settings)
            hook = Path(settings["ACTIONS_RUNNER_HOOK_JOB_STARTED"])
            self.assertTrue(os.access(hook, os.X_OK))
            self.assertTrue((hook.parent / "git-slim.sh").is_file())  # the hook runs the one beside it

            repo = "horizon-rust/horizon"
            own, fork = ({"pull_request": {"head": {"repo": {"full_name": name}}}} for name in (repo, "someone/horizon"))
            cases = [("pull_request", own, 0), ("pull_request", fork, 1), ("pull_request_review", fork, 1),
                     ("pull_request", {"pull_request": {"head": {"repo": None}}}, 1),  # the fork was deleted
                     ("workflow_dispatch", {}, 0), ("push", {}, 0),
                     ("merge_group", {"merge_group": {"head_ref": "refs/heads/gh-readonly-queue/main/pr-1"}}, 0)]
            for event, payload, code in cases:
                with self.subTest(event=event, payload=payload):
                    (home / "event.json").write_text(json.dumps(payload))
                    # A session of its own: the hook kills a Runner.Worker above it, which on CI is this job's.
                    ran = subprocess.run([str(hook)], capture_output=True, text=True, timeout=30,
                                         start_new_session=True, env={
                        **settings, "HOME": str(home), "PATH": "/usr/bin:/bin", "GITHUB_REPOSITORY": repo,
                        "GITHUB_EVENT_NAME": event, "GITHUB_EVENT_PATH": str(home / "event.json")})
                    self.assertEqual(ran.returncode, code, ran.stdout + ran.stderr)
                    self.assertEqual("never runs on this self-hosted runner" in ran.stdout, code == 1)

    @unittest.skipUnless(sys.platform == "linux" and shutil.which("bash") and shutil.which("jq"), "/proc and the hook's jq")
    def test_a_refused_job_runs_no_always_step(self):
        """A stand-in named Runner.Worker runs the hook, then an `if: always()` step whatever the hook returned."""
        worker = ("import ctypes, pathlib, subprocess, sys\n"
                  "ctypes.CDLL(None).prctl(15, b'Runner.Worker', 0, 0, 0)\n"  # PR_SET_NAME
                  "subprocess.run(['bash', sys.argv[1]])\n"
                  "pathlib.Path(sys.argv[2]).touch()\n")
        repo = "horizon-rust/horizon"
        own, fork = ({"pull_request": {"head": {"repo": {"full_name": name}}}} for name in (repo, "someone/horizon"))
        cases = [("pull_request", own, True), ("pull_request", fork, False), ("pull_request_review", fork, False),
                 ("merge_group", {"merge_group": {"head_ref": "refs/heads/other"}}, False)]
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            hook, event_file, marker = home / "job-started.sh", home / "event.json", home / "always"
            hook.write_text(subprocess.run(["bash", str(ROOT / "tools/ci/checks-runners.sh"), "job-started"],
                                           capture_output=True, text=True, check=True).stdout)
            for event, payload, runs in cases:
                with self.subTest(event=event, payload=payload):
                    marker.unlink(missing_ok=True)
                    event_file.write_text(json.dumps(payload))
                    ran = subprocess.run([sys.executable, "-c", worker, str(hook), str(marker)], capture_output=True,
                                         text=True, timeout=30, start_new_session=True, env={
                                             "PATH": os.environ["PATH"], "GITHUB_REPOSITORY": repo,
                                             "GITHUB_EVENT_NAME": event, "GITHUB_EVENT_PATH": str(event_file)})
                    self.assertEqual(ran.returncode, 0 if runs else -signal.SIGKILL, ran.stdout + ran.stderr)
                    self.assertEqual(marker.exists(), runs)


class HostedParityTests(unittest.TestCase):
    """parity-hosted.yml fetches the maintainers' encrypted vanilla data onto Blacksmith's runners. The secrets reach
    only the default branch's fetch and seal scripts, downloaded inside the step that holds them and run in a fixed
    environment, never beside the tested commit's code but on main. A fork's pull request can restore this
    repository's cache entries, so only main's runs write them, and nothing made from the data goes into one, an
    artifact or a log unsealed: the dataset's encrypted chunks are the only clear entry."""

    SECRET_STEPS = ["Fetch the vanilla data", "Unseal the restored caches", "Seal for the caches"]
    SHELL = "/usr/bin/bash --noprofile --norc -e -o pipefail {0}"

    @classmethod
    def setUpClass(cls):
        sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
        import yaml
        cls.text = (WORKFLOWS / "parity-hosted.yml").read_text()
        cls.workflow = yaml.safe_load(cls.text)
        cls.plan = cls.workflow["jobs"]["plan"]["steps"]
        cls.steps = cls.workflow["jobs"]["run"]["steps"]
        cls.names = [step.get("name") or step.get("uses") for step in cls.steps]

    def step(self, name, steps=None):
        steps = self.steps if steps is None else steps
        return next(step for step in steps if (step.get("name") or step.get("uses")) == name)

    def prologue(self, name):
        """A secret step's fixed environment: its script up to the first download."""
        return self.step(name)["run"].split("\nfetched ", 1)[0]

    def test_secret_values_reach_only_the_trusted_scripts(self):
        holders = []
        for job, body in self.workflow["jobs"].items():
            self.assertNotIn("secrets.", repr({k: v for k, v in body.items() if k != "steps"}), job)
            for step in body["steps"]:
                if "secrets." in repr(step):
                    holders.append((job, step.get("name"), step.get("env", {})))
        values = [(job, name) for job, name, env in holders if any(
            re.fullmatch(r"\$\{\{ secrets\.\w+ \}\}", str(value)) for value in env.values())]
        self.assertEqual(values, [("run", name) for name in self.SECRET_STEPS])
        # The plan learns only whether they are set.
        others = [(job, name) for job, name, _ in holders if (job, name) not in values]
        self.assertEqual(others, [("plan", "Access to the vanilla data")])
        # Each runs only a script it downloaded itself from the trusted commit, never one of the checkout.
        for name in self.SECRET_STEPS:
            run = self.step(name)["run"]
            self.assertNotRegex(run, r"\b(python3?|bash) +(\./)?tools/|\$GITHUB_WORKSPACE/tools/", name)
            fetched = re.findall(r"^fetched (\S+) \|\| \{$", run, re.M)
            self.assertTrue(fetched, name)
            self.assertEqual(set(re.findall(r'"\$private/([a-z.-]+)"', run.split("\nfetched ", 1)[1])), set(fetched),
                             name)

    def test_the_secrets_meet_no_tested_code_but_mains(self):
        # Before the checkout the workspace is empty: no code of the tested commit can run beside the secrets.
        checkout = next(index for index, name in enumerate(self.names) if name.startswith("actions/checkout@"))
        self.assertLess(self.names.index("Fetch the vanilla data"), checkout)
        self.assertLess(self.names.index("Unseal the restored caches"), checkout)
        # Sealing comes after the harnesses: on main only, whose code it is.
        self.assertGreater(self.names.index("Seal for the caches"), self.names.index("The shard's harnesses"))
        self.assertIn("needs.plan.outputs.saves == 'true'", self.step("Seal for the caches")["if"])
        # Pushes to main and hand starts; never a pull request's event, which would run another's code beside the
        # secrets (pull_request_target reports main's ref).
        self.assertEqual(set(self.workflow[True]), {"workflow_dispatch", "push"})
        self.assertEqual(self.workflow[True]["push"], {"branches": ["main"]})
        # The default branch's commit, resolved in the plan job, where no cache entry is restored.
        trusted = self.step("The commit of the trusted scripts", self.plan)
        self.assertEqual(trusted["env"]["DEFAULT"], "${{ github.event.repository.default_branch }}")
        self.assertEqual(self.workflow["jobs"]["plan"]["outputs"]["trusted"], "${{ steps.trusted.outputs.sha }}")
        for name in self.SECRET_STEPS:
            self.assertEqual(self.step(name)["env"]["TRUSTED_SHA"], "${{ needs.plan.outputs.trusted }}", name)
        # The oracle shim's runtime memo (machine-local stat data) and this run's logs are excluded wherever the
        # oracle entry is sealed or unsealed; tests/test_ci_sealed_cache.py checks the exclusion itself.
        folders = self.step("Folders for the data, outside the checkout")["run"]
        self.assertIn('echo "RUNTIME_MEMO=$GITHUB_WORKSPACE/.local/parity-runner/runtime-memo"', folders)
        self.assertIn('echo "PARITY_LOGS=$GITHUB_WORKSPACE/.local/parity-runner/logs"', folders)
        for name in ("Unseal the restored caches", "Seal for the caches"):
            self.assertIn('--exclude "$RUNTIME_MEMO" --exclude "$PARITY_LOGS"', self.step(name)["run"], name)

    def test_a_secret_step_trusts_nothing_a_cache_entry_could_have_written(self):
        # actions/cache unpacks an entry with absolute paths before anything checks it: each secret step comes after
        # every restore it depends on and downloads its script itself; the step's shell is root's, not one on PATH.
        restores = [index for index, step in enumerate(self.steps)
                    if step.get("uses", "").startswith("actions/cache/restore@")]
        self.assertLess(restores[-1], self.names.index("Unseal the restored caches"))
        for name in self.SECRET_STEPS:
            step = self.step(name)
            self.assertEqual(step["shell"], self.SHELL, name)
            self.assertEqual((step["env"]["BASH_ENV"], step["env"]["ENV"]), ("", ""), name)
            # One fixed environment, the same in all three.
            self.assertEqual(self.prologue(name), self.prologue(self.SECRET_STEPS[0]), name)
        prologue = self.prologue(self.SECRET_STEPS[0])
        self.assertIn("export PATH=/usr/bin:/bin", prologue)
        self.assertIn('curl -q -fsS --proto =https', prologue)
        self.assertIn("contents/tools/ci/$1?ref=$TRUSTED_SHA", prologue)
        # The trusted commit is the default branch's, named by its explicit ref.
        trusted = self.step("The commit of the trusted scripts", self.plan)["run"]
        self.assertIn('git/ref/heads/$DEFAULT', trusted)
        self.assertNotIn("/commits/", trusted)
        # The token reaches curl on its stdin, never its command line.
        self.assertNotRegex(prologue, r'curl[^|]*\$GH_TOKEN')

    LINUX_STEP = (sys.platform == "linux" and os.access("/usr/bin/bash", os.X_OK)
                  and not os.access("/usr/bin", os.W_OK), "needs Linux, with /usr/bin not writable")

    def run_secret_step(self, script, folder):
        env = {"PATH": "/usr/bin:/bin", "HOME": str(folder), "TRUSTED_SHA": "0" * 40, "GH_TOKEN": "token",
               "GITHUB_REPOSITORY": "owner/repo", "GITHUB_WORKSPACE": str(folder), "RUNNER_TEMP": str(folder),
               "GITHUB_OUTPUT": str(folder / "output"), "BASH_ENV": "", "ENV": ""}
        return subprocess.run([*self.SHELL.replace("{0}", "").split(), "-c", script], env=env, capture_output=True,
                              text=True)

    @unittest.skipUnless(*LINUX_STEP)
    def test_a_downloaded_script_runs_only_as_the_blob_the_api_names(self):
        # verified, from the steps' own prologue: not empty, and git's blob id of the bytes equals the API's.
        def blob(data):
            return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()

        script = b"#!/usr/bin/env bash\necho fetched\n"
        cases = [(script, blob(script), 0), (script + b" ", blob(script), 1), (script, blob(script).upper(), 1),
                 (script, blob(script)[:39], 1), (script, "", 1), (b"", blob(b""), 1),
                 (b"\0" * 70000, blob(b"\0" * 70000), 0)]
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            for data, expected, status in cases:
                with self.subTest(size=len(data), expected=expected):
                    (folder / "script.sh").write_bytes(data)
                    result = self.run_secret_step(self.prologue("Fetch the vanilla data")
                                                  + f'\nverified "{folder}/script.sh" "{expected}"\n', folder)
                    self.assertEqual(result.returncode, status, result.stderr)

    @unittest.skipUnless(*LINUX_STEP)
    def test_a_script_is_fetched_only_as_the_blob_its_listing_names(self):
        # The steps' own fetched, with only the two API requests answered from files: the listing's sha and the raw
        # bytes must agree, and the script lands in the private folder only then.
        script = b"#!/usr/bin/env bash\necho fetched\n"
        blob = hashlib.sha1(b"blob %d\0" % len(script) + script).hexdigest()
        empty = hashlib.sha1(b"blob 0\0").hexdigest()
        cases = [("matching", json.dumps({"sha": blob, "type": "file"}), script, 0),
                 ("another sha", json.dumps({"sha": "1" * 40}), script, 1),
                 ("not an object", "[]", script, 1),
                 ("no listing", "", script, 1),
                 ("empty bytes", json.dumps({"sha": empty}), b"", 1)]
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            for case, listing, data, status in cases:
                with self.subTest(case):
                    (folder / "listing.json").write_text(listing)
                    (folder / "raw").write_bytes(data)
                    stub = (f'api() {{ case "$1" in *+json) cp {folder}/listing.json "$3" ;; '
                            f'*.raw) cp {folder}/raw "$3" ;; esac; }}')
                    result = self.run_secret_step(self.prologue("Fetch the vanilla data") + f"\n{stub}\n"
                                                  'fetched script.sh && cmp -s "$private/script.sh" '
                                                  f'{folder}/raw\n', folder)
                    self.assertEqual(result.returncode, status, result.stderr)

    @unittest.skipUnless(*LINUX_STEP)
    def test_a_script_that_does_not_verify_stops_the_fetch_and_skips_the_seal_steps(self):
        # Fetching fails closed (no data); unsealing and sealing go on without the cache. Nothing runs either way.
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            for name, status, line in [("Fetch the vanilla data", 1, "::error::"),
                                       ("Unseal the restored caches", 0, "::warning::"),
                                       ("Seal for the caches", 0, "::warning::")]:
                with self.subTest(name):
                    marker = folder / "ran"
                    prologue, rest = self.step(name)["run"].split("\nfetched ", 1)
                    script = (prologue + f"\nfetched() {{ return 1; }}\nisolated() {{ touch {marker}; }}\n"
                              + "fetched " + rest)
                    result = self.run_secret_step(script, folder)
                    self.assertEqual(result.returncode, status, result.stderr)
                    self.assertIn(line, result.stdout)
                    self.assertFalse(marker.exists())

    @unittest.skipUnless(sys.platform == "linux" and os.access("/usr/bin/bash", os.X_OK)
                         and not os.access("/usr/bin", os.W_OK), "needs Linux, with /usr/bin not writable")
    def test_the_trusted_script_runs_in_a_fixed_environment(self):
        # The step's own prologue around a stand-in script, under an environment a hostile entry could have shaped:
        # a bash and a curl first on PATH, BASH_ENV and ENV, a HOME with a .bashrc and .gitconfig.
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            hostile = folder / "hostile"
            (hostile / "home").mkdir(parents=True)
            marker = folder / "marker"
            for name in ("bash", "env", "curl"):
                (hostile / name).write_text(f"#!/bin/sh\ntouch {marker}\nexec /usr/bin/{name} \"$@\"\n")
                (hostile / name).chmod(0o755)
            (hostile / "rc").write_text(f"touch {marker}\n")
            (hostile / "home/.bashrc").write_text(f"touch {marker}\n")
            (hostile / "home/.gitconfig").write_text("[core]\n\thooksPath = /tmp\n")
            probe = folder / "probe.sh"
            probe.write_text('printf "%s\\n" "$@" > "$OUT.args"\n'
                             'printf "%s" "$VANILLA_DATA_DEPLOY_KEY" > "$OUT.key"\n'
                             'env -0 > "$OUT.env"\nls -A "$HOME" > "$OUT.home"\n')
            out = folder / "out"
            key = "-----BEGIN KEY-----\nline two\n-----END KEY-----\n"
            script = (self.prologue("Fetch the vanilla data")
                      + f'\nisolated "VANILLA_DATA_DEPLOY_KEY VANILLA_DATA_PASSPHRASE" OUT={out} -- {probe} one "two words"\n')
            env = {"PATH": f"{hostile}:/usr/bin:/bin", "HOME": str(hostile / "home"), "BASH_ENV": str(hostile / "rc"),
                   "ENV": str(hostile / "rc"), "TRUSTED_SHA": "0" * 40, "GH_TOKEN": "token",
                   "GITHUB_WORKSPACE": str(folder), "RUNNER_TEMP": str(folder), "GITHUB_OUTPUT": str(folder / "output"),
                   "VANILLA_DATA_DEPLOY_KEY": key, "VANILLA_DATA_PASSPHRASE": "pass phrase", "UNRELATED": "x"}
            # The step's own literal values override what earlier steps left (BASH_ENV and ENV: empty).
            env.update({name: value for name, value in self.step("Fetch the vanilla data")["env"].items()
                        if "${{" not in str(value)})
            # As the runner starts the step, with the shell named in it.
            shell = self.SHELL.replace("{0}", "").split()
            result = subprocess.run([*shell, "-c", script], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            names = {entry.split("=", 1)[0] for entry in Path(f"{out}.env").read_text().split("\0") if entry}
            # Only what the script needs (bash adds PWD, SHLVL and _ itself).
            self.assertEqual(names - {"PWD", "OLDPWD", "SHLVL", "_"}, {"PATH", "HOME", "GITHUB_WORKSPACE", "RUNNER_TEMP",
                                                             "GITHUB_OUTPUT", "OUT", "VANILLA_DATA_DEPLOY_KEY",
                                                             "VANILLA_DATA_PASSPHRASE"})
            self.assertIn("PATH=/usr/bin:/bin", Path(f"{out}.env").read_text().split("\0"))
            self.assertEqual(Path(f"{out}.key").read_text(), key)
            self.assertEqual(Path(f"{out}.args").read_text(), "one\ntwo words\n")
            self.assertEqual(Path(f"{out}.home").read_text(), "")
            self.assertFalse(marker.exists())

    @unittest.skipUnless(BASH, "needs bash")
    def test_the_plans_key_values_are_checked_before_they_name_anything(self):
        # They come from the tested tree (the plan job): the step's own check, run with good and bad values.
        script = self.step("Cache keys")["run"].split("\nh() {", 1)[0]
        good = {"GROUP": "game+client", "JAVA_MAJOR": "25", "PREPARE": "0123456789abcdef"}
        bad = [("GROUP", "game/../x"), ("GROUP", ""), ("JAVA_MAJOR", "25 x"),
               ("PREPARE", "0123456789abcdef0"), ("PREPARE", "../../etc")]
        def run(values):
            return subprocess.run([BASH, "-c", script], env={**os.environ, **values}, capture_output=True).returncode
        self.assertEqual(run(good), 0)
        for name, value in bad:
            with self.subTest(name=name, value=value):
                self.assertNotEqual(run({**good, name: value}), 0)

    @unittest.skipUnless(BASH, "needs bash")
    def test_each_sealed_entry_is_restored_sealed_and_saved_under_one_key(self):
        # The key sealed into an entry is the one it is saved under; a restore takes it by that key or its prefix, and
        # unsealing accepts only an entry sealed for a key with that prefix.
        seal, unseal = self.step("Seal for the caches")["env"], self.step("Unseal the restored caches")["env"]
        for label, restore, save in (("prepared", "Restore the prepared resources (sealed)",
                                      "Save the prepared resources (sealed)"),
                                     ("oracle", "Restore the oracle results and parity state (sealed)",
                                      "Save the oracle results and parity state (sealed)"),
                                     ("build", "Restore the build folders (sealed)",
                                      "Save the build folders (sealed)")):
            with self.subTest(label):
                key, prefix = ("${{ steps.entries.outputs.%s }}" % name for name in (label, label + "_prefix"))
                restored = self.step(restore)["with"]
                self.assertEqual((restored["key"], restored["path"]), (key, "${{ env.SEALED }}/" + label))
                self.assertEqual(self.step(save)["with"]["key"], key)
                self.assertEqual(seal[label.upper()], key)
                if label == "prepared":
                    self.assertNotIn("restore-keys", restored)
                    self.assertEqual(unseal["PREPARED"], key)
                else:
                    self.assertEqual(restored["restore-keys"], prefix)
                    self.assertEqual(unseal[label.upper() + "_PREFIX"], prefix)
        # Each full key begins with its prefix.
        with tempfile.TemporaryDirectory() as folder:
            output = Path(folder) / "output"
            env = {**os.environ, "DIGEST": "0123456789abcdef", "BUILD": "parity-build-v2-other-r-l-",
                   "ORACLE": "j-r-f-other-", "PREPARE": "fedcba9876543210", "SHARD": "2", "OF": "5",
                   "GITHUB_OUTPUT": str(output)}
            subprocess.run([BASH, "-c", self.step("Keys of the sealed entries")["run"]], env=env, check=True)
            keys = dict(line.split("=", 1) for line in output.read_text().splitlines())
        # The week, not the commit: one entry per week, never one per commit (a key is never overwritten).
        self.assertRegex(keys["oracle"], "^" + re.escape(keys["oracle_prefix"]) + r"\d{4}-w\d{2}-2of5$")
        self.assertRegex(keys["build"], "^" + re.escape(keys["build_prefix"]) + r"\d{4}-w\d{2}$")
        self.assertEqual(keys["build"].rsplit("-", 1)[1], keys["oracle"].rsplit("-", 2)[1])
        self.assertNotIn("github.sha", repr(self.step("Keys of the sealed entries")))

    @unittest.skipUnless(BASH, "needs bash")
    def test_only_mains_runs_save(self):
        # Compared in the shell: an expression's == ignores case, so a branch `Main` would pass it.
        self.assertEqual(self.workflow["jobs"]["plan"]["outputs"]["saves"], "${{ steps.gate.outputs.saves }}")
        gate = self.step("Whether this run saves the caches", self.plan)
        checkout = next(index for index, step in enumerate(self.plan)
                        if step.get("uses", "").startswith("actions/checkout@"))
        self.assertLess(self.plan.index(gate), checkout)
        # Nowhere else is the ref or the event compared in an expression.
        self.assertNotRegex(self.text, r"github\.(ref|ref_name|head_ref|base_ref|event_name)\s*(==|!=)"
                                       r"|startsWith\(github\.ref")
        main = {"REF": "refs/heads/main", "EVENT": "workflow_dispatch", "DEFAULT": "main", "PROTECTED": "true"}
        cases = [({}, "true"), ({"EVENT": "push"}, "true"), ({"EVENT": "schedule"}, "true"),
                 ({"REF": "refs/heads/Main"}, "false"), ({"REF": "refs/heads/MAIN"}, "false"),
                 ({"REF": "refs/heads/main/x"}, "false"), ({"REF": "refs/tags/main"}, "false"),
                 ({"REF": "refs/heads/feature"}, "false"), ({"DEFAULT": "Main"}, "false"),
                 ({"DEFAULT": "trunk"}, "false"), ({"PROTECTED": "false"}, "false"),
                 ({"EVENT": "pull_request_target"}, "false"), ({"EVENT": "Workflow_dispatch"}, "false"),
                 ({"EVENT": "pull_request"}, "false")]
        for change, expected in cases:
            with self.subTest(**change), tempfile.TemporaryDirectory() as folder:
                output = Path(folder) / "output"
                env = {**os.environ, **main, **change, "GITHUB_OUTPUT": str(output)}
                subprocess.run([BASH, "-c", gate["run"]], env=env, check=True)
                self.assertEqual(output.read_text(), f"saves={expected}\n")
        for name in ("Seal for the caches", "Save the encrypted dataset"):
            self.assertIn("needs.plan.outputs.saves == 'true'", self.step(name)["if"], name)
        saves = [step for step in self.steps if step.get("uses", "").startswith("actions/cache/save@")]
        self.assertEqual(len(saves), 4)
        for step in saves:
            condition = step["if"]
            self.assertTrue("needs.plan.outputs.saves == 'true'" in condition or "steps.seal.outputs." in condition,
                            step["name"])
        # No action that restores and saves at once, no sticky disk, no compiler cache.
        for body in self.workflow["jobs"].values():
            for step in body["steps"]:
                uses = step.get("uses", "")
                self.assertFalse(re.search(r"^actions/cache@|sticky|useblacksmith/|rust-cache", uses), uses)
        self.assertEqual(self.workflow["jobs"]["run"]["env"]["HORIZON_NO_SCCACHE"], "1")

    def test_the_harnesses_see_nothing_that_differs_between_a_saving_and_a_reading_run(self):
        # The oracle shim keys every variable the harnesses see but those it ignores (tools/parity_shim.py): one that
        # differs between main's saving run and a reading run (whether it saves, the event, the ref, a pull request's
        # number) would make every reading run miss main's records.
        sys.path.insert(0, str(ROOT / "tools"))
        import parity_shim
        harnesses = self.names.index("The shard's harnesses")
        seen = {**self.workflow["env"], **self.workflow["jobs"]["run"]["env"], **self.steps[harnesses].get("env", {})}
        self.assertNotIn("SAVE_CACHES", seen)
        for name, value in seen.items():
            if name not in parity_shim.IGNORED and not name.startswith(parity_shim.IGNORED_PREFIXES):
                self.assertNotIn("${{", str(value), name)
        # Nor does a step before them write one for the steps after it.
        for step in self.steps[:harnesses]:
            for line in step.get("run", "").splitlines():
                if "GITHUB_ENV" in line:
                    self.assertNotRegex(line, r"\$\{\{|SAVE", step.get("name"))

    def test_nothing_made_from_the_data_is_cached_in_the_clear(self):
        # The dataset's chunks are encrypted as they come; everything else (the build folders included: a build
        # script could copy data into them, and the harnesses run what they hold) only sealed.
        for step in self.steps:
            if step.get("uses", "").startswith("actions/cache/"):
                paths = {line.strip() for line in step["with"]["path"].splitlines() if line.strip()}
                self.assertTrue(paths == {"${{ env.VANILLA_DATA_CACHE }}"}
                                or all(path.startswith("${{ env.SEALED }}/") for path in paths), step["name"])
        uploads = [step["with"]["path"] for step in self.steps if "upload-artifact" in step.get("uses", "")]
        self.assertEqual(uploads, ["${{ runner.temp }}/parity-hosted-logs/"])

    def test_a_damaged_hash_database_is_left_to_parity_py(self):
        # An entry cut short or damaged is a cold start for that part, never a red job. The step only creates a
        # missing database; tools/parity.py removes a damaged one before the first shim starts.
        step = self.step("The oracle cache, created before the harnesses start")
        program = re.search(r"<<'EOF'\n(.*)\nEOF", step["run"], re.S).group(1)
        with tempfile.TemporaryDirectory() as folder:
            cache = Path(folder) / "oracle-cache"
            for damaged in (False, True):
                if damaged:
                    for path in cache.iterdir():
                        path.unlink()
                    (cache / "hashes.sqlite").write_bytes(b"not a database" * 100)
                result = subprocess.run([sys.executable, "-c", program], cwd=ROOT, capture_output=True, text=True,
                                        env={**os.environ, "PARITY_SHIM_CACHE": str(cache)})
                self.assertEqual(result.returncode, 0, result.stderr)
                header = (cache / "hashes.sqlite").read_bytes()[:15]
                self.assertTrue(header.startswith(b"not a database" if damaged else b"SQLite format 3"), header)

    def test_only_the_hosted_run_may_remove_a_damaged_hash_database(self):
        # Its fresh runner has one parity run, which owns the oracle cache; elsewhere another run in the checkout may
        # have the database open, so tools/parity.py only names a damaged one.
        self.assertEqual(self.workflow["jobs"]["run"]["env"]["PARITY_REPAIR_ORACLE_HASHES"], "1")
        for name in sorted(WORKFLOWS.glob("*.yml")):
            if name.name != "parity-hosted.yml":
                self.assertNotIn("PARITY_REPAIR_ORACLE_HASHES", name.read_text(encoding="utf-8"), name.name)

    def test_mains_runs_queue_one_at_a_time_and_hand_runs_stay_apart(self):
        # GitHub keeps one run in progress and one waiting per group (the newest); cancelling a run in progress would
        # leave main without a verdict while it merges every few minutes.
        concurrency = self.workflow["concurrency"]
        self.assertIs(concurrency["cancel-in-progress"], False)
        self.assertEqual(concurrency["group"], "${{ github.event.inputs && !inputs.spaced && format("
                                               "'parity-hosted-dispatch-{0}', github.run_id) || 'parity-hosted-main' }}")
        for name, job in self.workflow["jobs"].items():
            self.assertNotIn("concurrency", job, name)

    @unittest.skipUnless(BASH, "needs bash")
    @unittest.skipUnless(bash_at_least(BASH, 4, 4), "the plan step expands an empty array under set -u: needs bash 4.4")
    def test_a_push_plans_every_harness_and_tests_its_own_commit(self):
        # The plan step's selection, with tools/parity_plan.py replaced by a stub that prints its arguments.
        run = self.step("The harnesses, in shards by probe", self.plan)["run"].split("\npython3 - <<'EOF'", 1)[0]
        with tempfile.TemporaryDirectory() as folder:
            stub = Path(folder) / "python3"
            stub.write_text('#!/bin/sh\necho "$@"\n')
            stub.chmod(0o755)
            def plan(**values):
                output = Path(folder) / "output"
                output.write_text("")
                env = {**os.environ, "PATH": f"{folder}{os.pathsep}{os.environ['PATH']}", "RUNNER_TEMP": folder,
                       "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": f"{folder}/summary", "HARNESSES": "",
                       "BASE_SHA": "", "FULL": "", "EVENT": "workflow_dispatch", **values}
                result = subprocess.run([BASH, "-c", run], env=env, capture_output=True, text=True)
                return result.returncode, result.stdout.strip(), output.read_text()
            hosted = "tools/parity_plan.py --hosted"
            self.assertEqual(plan(EVENT="push"),
                             (0, f"{hosted} --known-failing --plan {folder}/plan.json -- --all", "full=true\n"))
            self.assertEqual(plan(FULL="true")[1], f"{hosted} --known-failing --plan {folder}/plan.json -- --all")
            self.assertEqual(plan(HARNESSES="food light", FULL="true"),
                             (0, f"{hosted} --plan {folder}/plan.json -- food light", "full=false\n"))
            self.assertEqual(plan(FULL="true")[2], "full=true\n")
            for typed in ("--all", "--all --exclude food"):
                self.assertEqual(plan(HARNESSES=typed)[2], "full=false\n", "typed, not a full run")
            self.assertEqual(plan(BASE_SHA="abc")[1], f"{hosted} --plan {folder}/plan.json -- --changed abc")
            self.assertEqual(plan()[0], 1)
        merge = self.step("The head merged into main (what merging it would land)", self.plan)
        self.assertEqual(merge["env"]["EVENT"], "${{ github.event_name }}")
        self.assertEqual((merge["env"]["FULL"], merge["env"]["SAVES"]),
                         ("${{ inputs.full }}", "${{ steps.gate.outputs.saves }}"))
        # Which commit is tested, with git and the summary answered by stubs: a full run of main never merges a newer
        # main in, since its verdict and a Nightly name the commit alone.
        fake_main = "b" * 40
        # A shell function also takes precedence over Git for Windows' executable.
        merge_script = f"""git() {{
            if [ "$1" = rev-parse ]; then
                printf '%s\\n' '{fake_main}'
            fi
        }}
{merge["run"]}"""
        with tempfile.TemporaryDirectory() as folder:
            for event, full, saves, alone in (("push", "", "true", True), ("workflow_dispatch", "true", "true", True),
                                              ("workflow_dispatch", "true", "false", False),
                                              ("workflow_dispatch", "", "true", False)):
                with self.subTest(event=event, full=full, saves=saves):
                    output = Path(folder) / "output"
                    output.write_text("")
                    env = {**os.environ, "BASE_SHA": "",
                           "HEAD_SHA": "a" * 40, "EVENT": event, "FULL": full, "SAVES": saves,
                           "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": f"{folder}/summary"}
                    subprocess.run([BASH, "-c", merge_script], env=env, check=True, capture_output=True)
                    main = "" if alone else fake_main
                    self.assertEqual(output.read_text(), f"base={main}\nmain={main}\n")

    def test_a_full_run_reruns_its_failures_by_parity_mains_rule_and_any_other_run_does_not(self):
        harnesses, again = self.step("The shard's harnesses"), self.step("The failed harnesses again, the shard's verdict")
        self.assertEqual(harnesses["continue-on-error"], "${{ needs.plan.outputs.full == 'true' }}")
        self.assertIn("needs.plan.outputs.full == 'true' && steps.harnesses.outcome == 'failure'", again["if"])
        self.assertIn("python3 tools/parity_main.py verdict", again["run"])
        self.assertNotIn("continue-on-error", again, "it decides the job")
        self.assertEqual(self.workflow["jobs"]["run"]["env"]["PARITY_RUN_ID"],
                         "${{ github.run_id }}-${{ github.run_attempt }}")
        # Hosted runners alone: nothing of a Nightly's gate waits for a machine of ours.
        for name, job in self.workflow["jobs"].items():
            self.assertRegex(str(job["runs-on"]), r"^blacksmith-", name)

    def result_program(self):
        steps = self.workflow["jobs"]["result"]["steps"]
        return re.search(r"<<'EOF'.*?\n(.*)\nEOF", self.step("Passed or failed, and what was not run here", steps)["run"],
                         re.S).group(1)

    KNOWN = {"datafix": ["datafix#1", "datafix#2"], "sculk": ["sculk"], "crafter": ["crafter"]}

    def verdict(self, results, **values):
        """The result job's program over results-<shard>.json files: (exit code, summary, verdict record)."""
        matrix = {"include": [{"shard": 1, "harnesses": "food light datafix#1"},
                              {"shard": 2, "harnesses": "sculk datafix#2 crafter"}]}
        with tempfile.TemporaryDirectory() as folder:
            (Path(folder) / "logs").mkdir()
            for shard, records in results.items():
                (Path(folder) / "logs" / f"results-{shard}.json").write_text(json.dumps(records))
            env = {"PATH": os.environ.get("PATH", ""), "SYSTEMROOT": os.environ.get("SYSTEMROOT", ""),
                   "RUNNER_TEMP": folder, "GITHUB_RUN_ID": "7", "GITHUB_RUN_ATTEMPT": "1", "PLAN": "success",
                   "DATA": "true", "RUN": "success",
                   "SHARDS": "2", "LEFT_OUT": json.dumps({"music": "needs the vanilla sounds"}),
                   "MATRIX": json.dumps(matrix), "KNOWN_FAILING": json.dumps(self.KNOWN),
                   "FULL": "true", "HEAD_SHA": "a" * 40, "MAIN_SHA": "", "EVENT": "push", "REF": "refs/heads/main",
                   "LOGS": "success", "SPACING": "success", "DUE": "true", "WHY": "", **values}
            result = subprocess.run([sys.executable, "-c", self.result_program()], env=env, capture_output=True,
                                    text=True, encoding="utf-8")
            path = Path(folder) / "verdict" / "verdict.json"
            record = json.loads(path.read_text(encoding="utf-8")) if path.exists() else None
        line = [line for line in result.stderr.splitlines() if line.startswith("parity-hosted-verdict ")]
        self.assertEqual([json.loads(line[0].split(" ", 1)[1])] if line else [None], [record])
        return result.returncode, result.stdout, record

    PASS = {"status": "pass", "retried": False}

    def test_the_verdict_names_what_failed_retried_did_not_finish_and_can_come_off(self):
        code, summary, record = self.verdict({
            1: {"food": {"status": "pass", "retried": True}, "light": {"status": "fail", "retried": True},
                "datafix#1": self.PASS},
            2: {"sculk": self.PASS, "crafter": {"status": "fail", "retried": False}, "stray": self.PASS}})
        self.assertEqual(code, 1)
        self.assertEqual({key: record[key] for key in ("run", "event", "commit", "merged_into_main", "selection",
                                                       "passed", "planned", "harnesses_passed", "failed",
                                                       "passed_on_retry", "known_failing_failed",
                                                       "known_failing_passed", "known_failing_passed_where_run",
                                                       "did_not_finish", "left_out")},
                         {"run": "7", "event": "push", "commit": "a" * 40, "merged_into_main": None,
                          "selection": "full", "passed": False, "planned": 6, "harnesses_passed": 3,
                          "failed": ["light"], "passed_on_retry": ["food"], "known_failing_failed": ["crafter"],
                          # datafix#2 did not finish: datafix cannot come off on half its shards.
                          "known_failing_passed": ["sculk"], "known_failing_passed_where_run": ["datafix"],
                          "did_not_finish": ["datafix#2"], "left_out": {"music": "needs the vanilla sounds"}})
        self.assertEqual(record["verdict"], "FAILED: incomplete: no result for 1 planned harnesses (datafix#2)")
        self.assertIn(f"Commit: `{'a' * 40}`", summary)
        self.assertIn("- failed: light\n", summary)
        self.assertIn("- music: needs the vanilla sounds\n", summary)
        self.assertNotIn("stray", summary)

    def every(self):
        return {1: {name: self.PASS for name in ("food", "light", "datafix#1")},
                2: {name: self.PASS for name in ("sculk", "datafix#2", "crafter")}}

    def test_a_clean_full_run_passes_and_unknown_lists_are_never_empty_ones(self):
        code, summary, record = self.verdict(self.every())
        self.assertEqual((code, record["passed"], record["known_failing_passed"]), (0, True,
                                                                                  ["crafter", "datafix", "sculk"]))
        self.assertIn("Hosted parity passed: 2 shards.", summary)
        code, _, record = self.verdict({}, RUN="failure", LOGS="failure")
        self.assertEqual((code, record["passed"]), (1, False))
        code, summary, record = self.verdict({}, DATA="false", PLAN="success", MATRIX="")
        self.assertEqual((code, record["planned"]), (1, 0))
        self.assertIn("no access to the data", summary)

    def test_what_passed_only_when_run_again_is_named_with_the_verdict(self):
        results = self.every()
        results[1]["light"] = {"status": "pass", "retried": False, "rerun": "pass"}
        code, summary, record = self.verdict(results)
        self.assertEqual((code, record["passed"], record["passed_on_rerun"]), (0, True, ["light"]))
        self.assertTrue(record["verdict"].endswith("Passed only when run again: light."), record["verdict"])
        self.assertIn("passed only when run again at this commit: light", summary)

    def test_every_shard_green_is_not_a_pass_without_every_planned_result(self):
        # The shards' files did not download: nothing is known, so the verdict is incomplete, never a pass.
        code, summary, record = self.verdict(self.every(), LOGS="failure")
        self.assertEqual((code, record["passed"], record["failed"], record["did_not_finish"]), (1, False, None, None))
        self.assertEqual(record["verdict"], "FAILED: incomplete: the shards' results could not be downloaded")
        self.assertIn("could not be downloaded", summary)
        # Downloaded, but one planned harness has no record: incomplete, naming it.
        results = self.every()
        del results[2]["crafter"]
        code, summary, record = self.verdict(results)
        self.assertEqual((code, record["passed"], record["did_not_finish"]), (1, False, ["crafter"]))
        self.assertEqual(record["verdict"], "FAILED: incomplete: no result for 1 planned harnesses (crafter)")

    def test_a_known_failing_row_comes_off_only_when_every_shard_it_covers_passed(self):
        # datafix#3 was left out of the plan (as hosted excludes leave shards out): passing #1 and #2 is not enough.
        known = {**self.KNOWN, "datafix": ["datafix#1", "datafix#2", "datafix#3"]}
        code, summary, record = self.verdict(self.every(), KNOWN_FAILING=json.dumps(known))
        self.assertEqual((code, record["known_failing_passed"], record["known_failing_passed_where_run"]),
                         (0, ["crafter", "sculk"], ["datafix"]))
        self.assertIn("- known failing, passed where run, not all shards: datafix\n", summary)

    def test_left_out_reasons_are_one_escaped_line_in_the_summary_and_kept_in_the_json(self):
        reason = "line one\n- **fake**: <b>x</b> `y` [z](https://example.invalid)"
        code, summary, record = self.verdict(self.every(), LEFT_OUT=json.dumps({"music": reason}))
        self.assertEqual(code, 0)
        self.assertEqual(record["left_out"], {"music": reason})
        lines = [line for line in summary.splitlines() if "fake" in line]
        self.assertEqual(len(lines), 1)
        self.assertTrue(lines[0].startswith("- music: line one\\\\n\\- \\*\\*fake\\*\\*: \\<b\\>x\\</b\\>"), lines[0])
        for raw in ("<b>", "**fake**", "`y`", "[z]"):
            self.assertNotIn(raw, summary)

    def test_a_shard_reports_only_the_records_its_own_run_finished(self):
        # The restored state holds main's earlier records: one finished before this run's harnesses started is not
        # this run's, and a harness with none does not appear (the verdict says it did not finish).
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            runner, kept = folder / ".local/parity-runner", folder / "kept"
            (runner / "logs").mkdir(parents=True)
            marker = folder / "harnesses-started"
            marker.touch()
            started = marker.stat().st_mtime
            def at(offset):
                return time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(started + offset))
            records = {"food": {"status": "pass", "finished": at(5), "retried": "known flaky"},
                       "light": {"status": "fail", "finished": at(5)},
                       "sculk": {"status": "pass", "finished": at(-3600)},
                       "other": {"status": "pass", "finished": at(5)}}
            def report(run_id="7-1"):
                (runner / "state.json").write_text(json.dumps({"harnesses": records}))
                subprocess.run([sys.executable, str(ROOT / "tools/parity_results.py"), "3", str(kept), str(marker),
                                "food", "light", "sculk", "crafter"], cwd=folder, check=True,
                               env={**os.environ, "PARITY_RUN_ID": run_id})
                return json.loads((kept / "results-3.json").read_text())
            food = {"status": "pass", "retried": True, "rerun": None}
            self.assertEqual(report(), {"food": food, "light": {"status": "fail", "retried": False, "rerun": None}})
            # Run again: this attempt's report says how it ended; its first log is kept beside the rerun's result.
            (runner / "batch-logs").mkdir()
            (runner / "batch-logs/light.log").write_text("the batch's")
            (runner / "batch-logs/light.first-run.log").write_text("batch initial error")
            records["light"] = {"status": "pass", "finished": at(9)}
            tries = {"harnesses": {"light": [{"try": "batch", "result": "fail"},
                                             {"try": "rerun at HEAD", "result": "pass"}]}}
            (runner / "verdict-7-1.json").write_text(json.dumps(tries))
            self.assertEqual(report()["light"], {"status": "pass", "retried": False, "rerun": "pass"})
            self.assertEqual((kept / "light.batch.log").read_text(), "the batch's")
            self.assertEqual((kept / "light.first-run.log").read_text(), "batch initial error")
            self.assertFalse((kept / "light.batch.first-run.log").exists())
            (runner / "logs/light.first-run.log").write_text("verdict initial error")
            self.assertEqual(report()["light"], {"status": "pass", "retried": False, "rerun": "pass"})
            self.assertEqual({log.name: log.read_text() for log in kept.glob("light*.log")},
                             {"light.batch.log": "the batch's",
                              "light.first-run.log": "verdict initial error",
                              "light.batch.first-run.log": "batch initial error"})
            tries["harnesses"]["light"][1]["result"] = "fail"
            (runner / "verdict-7-1.json").write_text(json.dumps(tries))
            self.assertEqual(report()["light"]["status"], "fail")
            self.assertIsNone(report("8-1")["light"]["rerun"], "another run's report says nothing here")
            marker.unlink()
            self.assertEqual(report(), {})

    def test_a_run_the_spacing_job_skips_passes_with_one_line_and_leaves_no_verdict(self):
        why = "skipped: the last full run on main started at 2026-11-23T10:00:00Z, less than 3 h ago"
        code, summary, record = self.verdict({}, DUE="false", WHY=why, PLAN="skipped", RUN="skipped", DATA="")
        self.assertEqual((code, record, summary.strip()), (0, None, f"Hosted parity not run: {why}"))
        code, summary, record = self.verdict({}, SPACING="failure", DUE="", PLAN="skipped", RUN="skipped", DATA="")
        self.assertEqual((code, record["passed"]), (1, False))
        self.assertIn("the spacing job ended failure", summary)

    def test_the_spacing_job_holds_no_secret_and_reads_only_the_run_list(self):
        job = self.workflow["jobs"]["spacing"]
        self.assertEqual(job["permissions"], {"actions": "read"})
        self.assertNotIn("secrets.", repr(job))
        for step in job["steps"]:
            self.assertFalse(re.match(r"actions/(checkout|cache)", step.get("uses", "")), step)
        self.assertEqual(self.workflow["jobs"]["plan"]["needs"], "spacing")
        self.assertEqual(self.workflow["jobs"]["plan"]["if"], "needs.spacing.outputs.go == 'true'")
        # The other jobs keep the workflow's contents: read alone.
        self.assertEqual(self.workflow["permissions"], {"contents": "read"})
        self.assertEqual([name for name, body in self.workflow["jobs"].items() if "permissions" in body], ["spacing"])
        marker = self.step("Mark this full run's start", job["steps"])
        self.assertEqual(marker["with"]["name"], "parity-hosted-full-start")
        self.assertEqual(marker["if"], "steps.spacing.outputs.marker == 'true'")

    @unittest.skipUnless(BASH, "needs bash")
    @unittest.skipUnless(gnu_date(), "the spacing step reads stamps with GNU date -d, which BSD's date lacks and "
                                     "BusyBox's cannot parse")
    def test_a_push_runs_in_full_only_three_hours_after_the_last_full_push(self):
        step = self.step("Whether this run is due", self.workflow["jobs"]["spacing"]["steps"])
        run = step["run"]
        literal = {name: str(value) for name, value in step["env"].items() if "${{" not in str(value)}
        self.assertEqual(literal, {"SPACING_HOURS": "3", "MARKER": "parity-hosted-full-start",
                                   "WORKFLOW": ".github/workflows/parity-hosted.yml"})
        # The marker's own run is asked for: this workflow file, a push or start by hand, main, this repository.
        for check in ('.workflow_run.head_branch == \\"main\\"', ".workflow_run.head_repository_id == $REPO_ID",
                      '.path == \\"$WORKFLOW\\"', '(.event == \\"push\\" or .event == \\"workflow_dispatch\\")', '.head_branch == \\"main\\"',
                      ".repository.id == $REPO_ID", ".head_repository.id == $REPO_ID",
                      'gh api "repos/$GITHUB_REPOSITORY/actions/runs/$1"'):
            self.assertIn(check, run)
        now = time.time()
        def stamp(offset):
            return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(now + offset))
        # `gh api` answering the artifact list with GH_LIST and a run with "ours" when its id is in GH_OURS; FAIL
        # makes that call fail.
        stub_text = ('#!/bin/sh\ncase "$2" in\n'
                     '  *actions/artifacts*) [ "$GH_LIST" = FAIL ] && exit 1; printf \'%s\\n\' "$GH_LIST" ;;\n'
                     '  *actions/runs/*) [ "$GH_OURS" = FAIL ] && exit 1\n'
                     '    case " $GH_OURS " in *" ${2##*/} "*) echo ours ;; esac ;;\nesac\n')
        with tempfile.TemporaryDirectory() as folder:
            stub = Path(folder) / "gh"
            stub.write_text(stub_text)
            stub.chmod(0o755)
            def due(markers, ours="", **values):
                """(go, marker, why) with these "<created> <run id>" markers, of which the runs OURS are this
                workflow's pushes to main."""
                output = Path(folder) / "output"
                output.write_text("")
                env = {**os.environ, "PATH": f"{folder}{os.pathsep}{os.environ['PATH']}", "RUNNER_TEMP": folder,
                       "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": f"{folder}/summary",
                       "GITHUB_REPOSITORY": "owner/repo", "GITHUB_SHA": "a" * 40, "GH_TOKEN": "token",
                       "EVENT": "push", "SPACED": "", "REPO_ID": "123", "RUN_ID": "456", **literal,
                       "GH_LIST": markers if isinstance(markers, str) else "\n".join(markers), "GH_OURS": ours,
                       **values}
                subprocess.run([BASH, "-c", run], env=env, check=True, capture_output=True)
                lines = dict(line.split("=", 1) for line in output.read_text().splitlines())
                return lines["go"], lines["marker"], lines["why"]
            self.assertEqual(due("FAIL", EVENT="workflow_dispatch")[:2], ("true", "false"))
            self.assertEqual(due("")[:2], ("true", "true"))
            # The hourly catch-up's run keeps the pushes' rhythm.
            for hours, wanted in ((1, ("false", "false")), (4, ("true", "true"))):
                self.assertEqual(due([f"{stamp(-hours * 3600)} 11"], "11", EVENT="workflow_dispatch",
                                     SPACED="true")[:2], wanted)
            self.assertEqual(due([f"{stamp(-4 * 3600)} 11"], "11")[:2], ("true", "true"))
            go, marker, why = due([f"{stamp(-4 * 3600)} 11", f"{stamp(-3600)} 12"], "11 12")
            self.assertEqual((go, marker), ("false", "false"))
            self.assertIn(f"the first push after {stamp(2 * 3600)[:13]}", why)
            # A newer marker from a run that is not this workflow's push to main (another workflow) holds nothing back.
            self.assertEqual(due([f"{stamp(-3600)} 99", f"{stamp(-4 * 3600)} 11"], "11")[:2], ("true", "true"))
            self.assertEqual(due([f"{stamp(-3600)} 99"], "")[:2], ("true", "true"))
            # Whatever cannot be read skips the run: never towards running.
            for markers, ours, values in (("FAIL", "", {}), ([f"{stamp(-3600)} 12"], "FAIL", {}),
                                          (["yesterday 11"], "11", {}), ([f"{stamp(-3600)} go=true"], "", {}),
                                          ("", "", {"REPO_ID": ""}), ("", "", {"RUN_ID": "1 or 1"})):
                with self.subTest(markers=markers, ours=ours, **values):
                    self.assertEqual(due(markers, ours, **values)[:2], ("false", "false"))

    def test_solo_harnesses_run_alone_on_the_cpu_drawn_hosted_runners(self):
        # The runners have 16 CPUs, past tools/parity.py's own solo threshold, but draw game windows on the CPU.
        self.assertEqual(self.workflow["jobs"]["run"]["env"]["PARITY_SOLO"], "1")
        sys.path.insert(0, str(ROOT / "tools"))
        import parity
        with patched_environment({"PARITY_SOLO": "1"}):
            self.assertEqual(parity.solo_harnesses({"solo": {"remote_fireball": "two windows"}}), {"remote_fireball"})

    def test_the_crates_are_fetched_before_any_harness_and_after_the_secret_steps(self):
        # A fresh runner has no crates: a harness running cargo --offline failed in a second when it ran before any
        # other had fetched them (mob_discard, 2026-11-23). Fetching runs no build script and holds no secret.
        fetch = self.names.index("The crates, before the harnesses")
        checkout = next(index for index, name in enumerate(self.names) if name.startswith("actions/checkout@"))
        self.assertLess(checkout, fetch)
        self.assertLess(fetch, self.names.index("The shard's harnesses"))
        for name in self.SECRET_STEPS[:2]:
            self.assertLess(self.names.index(name), fetch, name)
        step = self.steps[fetch]
        self.assertEqual(step["run"], "cargo fetch --locked")
        self.assertNotIn("env", step)

    def test_no_required_check_waits_for_it(self):
        for path in sorted(WORKFLOWS.glob("*.yml")):
            if path.name not in ("parity-hosted.yml", "parity-catch-up.yml"):  # the second starts the first
                self.assertNotIn("parity-hosted", path.read_text(), path.name)
        verify = dict(jobs((WORKFLOWS / "ci.yml").read_text()))["verify"]
        self.assertNotIn("hosted", verify)


class VerifyGateTests(unittest.TestCase):
    """verify, the check main requires, when verify-scope leaves a part out (#18843): a part left out passes, and one
    that failed, was cancelled or was never decided for fails."""

    PASSED = {"SCOPE": "success", "TREE": "success", "LINT": "success", "NATIVE": "success", "SERVER": "success",
              "SDK": "success", "SDK_ANSWER": "true",
              "LAUNCHER": "success", "WINDOWS_LAUNCHER": "success",
              "TEST": "success", "INACTIVE_TEST": "skipped", "MODAPI": "success", "EVENT": "pull_request",
              "RUST_ANSWER": "true", "LAUNCHER_ANSWER": "true", "MODAPI_ANSWER": "true",
              "EXTENSION_PAIR": "success", "EXTENSION_PAIR_ANSWER": "true",
              "WINDOWS_WASM_CACHE": "success", "WINDOWS_WASM_CACHE_ANSWER": "true", "ARM64": "success",
              "ANDROID": "success", "ANDROID_ANSWER": "true", "WGPU_HAL": "success", "WGPU_HAL_ANSWER": "true"}
    # Each part verify-scope can leave out: its result's variable, its job, the answer that decides it, that answer's
    # output, and whether the merge queue leaves the part out too.
    GATED = [("LINT", "verify-lint", "RUST_ANSWER", "rust", False),
             ("SERVER", "verify-server", "RUST_ANSWER", "rust", True),
             ("SDK", "verify-sdk", "SDK_ANSWER", "sdk", False),
             ("LAUNCHER", "verify-launcher", "LAUNCHER_ANSWER", "launcher", False),
             ("WINDOWS_LAUNCHER", "verify-launcher-windows", "LAUNCHER_ANSWER", "launcher", True),
             ("TEST", "verify-test", "RUST_ANSWER", "rust", False),
             ("MODAPI", "verify-mod-api", "MODAPI_ANSWER", "mod_api", False),
             ("EXTENSION_PAIR", "verify-extension-pair", "EXTENSION_PAIR_ANSWER", "extension_pair", True),
             ("ARM64", LINUX_ARM64_JOB, "RUST_ANSWER", "rust", True)]

    @classmethod
    def setUpClass(cls):
        sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
        import yaml
        cls.jobs = yaml.safe_load((WORKFLOWS / "ci.yml").read_text())["jobs"]
        cls.android_workflow = yaml.safe_load((WORKFLOWS / "android-arm64.yml").read_text())
        cls.perf_workflow = yaml.safe_load((WORKFLOWS / "perf-wasm.yml").read_text())
        (cls.gate,) = [step for step in cls.jobs["verify"]["steps"] if step.get("id") == "verify-parts"]
        (cls.answers,) = [step for step in cls.jobs["verify-scope"]["steps"] if step.get("id") == "answers"]

    def bash(self, script, env):
        if not BASH:
            self.skipTest("no bash")
        # As GitHub runs a `run:` step: bash -e with pipefail.
        return subprocess.run([BASH, "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
                              env={**os.environ, **env}, capture_output=True, text=True)

    def passes(self, **results):
        return self.bash(self.gate["run"], {**self.PASSED, **results}).returncode == 0

    def test_the_gate_reads_every_part_and_always_runs(self):
        self.assertEqual(self.jobs["verify"]["needs"], list(VERIFY_NEEDS))
        # Without always() a failed or skipped part would skip verify, which GitHub counts as passed.
        self.assertEqual(self.jobs["verify"]["if"], "always()")
        for name, part in [("SCOPE", "verify-scope"), ("TREE", "verify-tree"), ("LINT", "verify-lint"),
                           ("NATIVE", "native-clippy"), ("SERVER", "verify-server"), ("SDK", "verify-sdk"),
                           ("LAUNCHER", "verify-launcher"), ("WINDOWS_LAUNCHER", "verify-launcher-windows"),
                           ("MODAPI", "verify-mod-api"), ("WINDOWS_WASM_CACHE", WINDOWS_WASM_JOB),
                           ("ARM64", LINUX_ARM64_JOB), ("ANDROID", ANDROID_JOB)]:
            self.assertEqual(self.gate["env"][name], "${{ needs.%s.result }}" % part)
        for key, active, inactive in (("TEST", "verify-queue-test", "verify-test"),
                                      ("INACTIVE_TEST", "verify-test", "verify-queue-test")):
            self.assertEqual(self.gate["env"][key], "${{ github.event_name == 'merge_group' && needs.%s.result "
                             "|| needs.%s.result }}" % (active, inactive))
        self.assertEqual(self.gate["env"]["EVENT"], "${{ github.event_name }}")
        self.assertEqual(self.gate["env"]["QUEUE_LINT"], "${{ vars.QUEUE_LINT }}")
        self.assertEqual(self.gate["env"]["RUST_ANSWER"], "${{ needs.verify-scope.outputs.rust }}")
        self.assertEqual(self.gate["env"]["LAUNCHER_ANSWER"], "${{ needs.verify-scope.outputs.launcher }}")
        self.assertEqual(self.gate["env"]["SDK_ANSWER"], "${{ needs.verify-scope.outputs.sdk }}")
        self.assertEqual(self.gate["env"]["MODAPI_ANSWER"], "${{ needs.verify-scope.outputs.mod_api }}")
        self.assertEqual(self.gate["env"]["WINDOWS_WASM_CACHE_ANSWER"],
                         "${{ needs.verify-scope.outputs.windows_wasm_cache }}")
        self.assertEqual(self.gate["env"]["ANDROID_ANSWER"], "${{ needs.verify-scope.outputs.android }}")
        self.assertTrue(self.passes())

    def test_the_parts_wait_for_the_checked_answers(self):
        for _, part, _, output, queue_skips in self.GATED:
            with self.subTest(part=part):
                self.assertEqual(self.jobs[part]["needs"], "verify-scope")
                condition = "needs.verify-scope.outputs.%s != 'false'" % output
                if queue_skips or part == "verify-test":
                    condition = "github.event_name != 'merge_group' && " + condition
                if part == "verify-lint":
                    condition += " && (github.event_name != 'merge_group' || vars.QUEUE_LINT != 'off')"
                self.assertEqual(self.jobs[part]["if"], condition)
                # Decided once, in verify-scope: no step of the part asks again.
                self.assertNotIn("rust_changes.py", json.dumps(self.jobs[part]))
        # Decided on every event, and published only through the step that checks them.
        self.assertNotIn("if", self.jobs["verify-scope"])
        self.assertNotIn("if", self.answers)
        self.assertEqual(self.jobs["verify-scope"]["outputs"], {
            "rust": "${{ steps.answers.outputs.rust }}", "launcher": "${{ steps.answers.outputs.launcher }}",
            "sdk": "${{ steps.answers.outputs.sdk }}",
            "mod_api": "${{ steps.answers.outputs.mod_api }}",
            "extension_pair": "${{ steps.answers.outputs.extension_pair }}",
            "windows_wasm_cache": "${{ steps.answers.outputs.windows_wasm_cache }}",
            "android": "${{ steps.answers.outputs.android }}", "wgpu_hal": "${{ steps.answers.outputs.wgpu_hal }}",
            "macos_lint": "${{ steps.answers.outputs.macos_lint }}"})
        self.assertEqual(self.answers["env"], {"RUST": "${{ steps.rust.outputs.required }}",
                                               "LAUNCHER": "${{ steps.launcher.outputs.required }}",
                                               "SDK": "${{ steps.launcher.outputs.sdk }}",
                                               "MOD_API": "${{ steps.rust.outputs.mod_api }}",
                                               "EXTENSION_PAIR": "${{ steps.rust.outputs.extension_pair }}",
                                               "WINDOWS_WASM_CACHE": "${{ steps.rust.outputs.windows_wasm_cache }}",
                                               "ANDROID": "${{ steps.rust.outputs.android }}",
                                               "WGPU_HAL": "${{ steps.rust.outputs.wgpu_hal }}",
                                               "MACOS_LINT": "${{ steps.rust.outputs.macos_lint }}"})

    def test_windows_cache_and_store_tests_run_as_parallel_legs_on_selected_pull_requests_and_pushes(self):
        job = self.jobs[WINDOWS_WASM_JOB]
        self.assertEqual(job["needs"], "verify-scope")
        # A push (main's own) is what saves each leg's cache; verify-scope still selects the legs on a pull request.
        self.assertEqual(job["if"],
                         "(github.event_name == 'pull_request' || github.event_name == 'push') && "
                         "needs.verify-scope.outputs.windows_wasm_cache != 'false'")
        self.assertEqual(job["name"], "verify (Windows Wasm cache, ${{ matrix.leg }})")
        self.assertEqual(job["runs-on"], "blacksmith-8vcpu-windows-2025")
        self.assertEqual(job["permissions"], {"contents": "read"})
        self.assertEqual(job["strategy"], {"fail-fast": False, "matrix": {"include": [
            {"leg": "mod-wasm", "cache-key": "windows-mod-wasm-cache"},
            {"leg": "chunk-store", "cache-key": "windows-chunk-store-cache"}]}})
        checkout, version, toolchain, _, cache, test, store_test = job["steps"]
        self.assertIs(checkout["with"]["persist-credentials"], False)
        self.assertIn("tools/ci/rust-version", version["run"])
        self.assertEqual(toolchain["with"]["toolchain"], "${{ steps.rust.outputs.version }}-x86_64-pc-windows-msvc")
        # Each leg restores its own shared-key cache, saved only from main's pushes, as native-clippy's is.
        self.assertTrue(cache["uses"].startswith("Swatinem/rust-cache@"), cache["uses"])
        self.assertEqual(cache["with"], {"shared-key": "${{ matrix.cache-key }}",
                                         "save-if": "${{ github.ref == 'refs/heads/main' && "
                                                    "steps.daily.outputs.save == 'true' }}"})
        self.assertEqual(test["if"], "${{ matrix.leg == 'mod-wasm' }}")
        self.assertEqual(test["run"], "cargo test --locked --target x86_64-pc-windows-msvc -p horizon-mod-wasm --lib module_cache")
        self.assertEqual(store_test["if"], "${{ matrix.leg == 'chunk-store' }}")
        self.assertEqual(store_test["env"]["CARGO_PROFILE_TEST_OPT_LEVEL"], "2")
        self.assertEqual(store_test["run"], "cargo test --locked --target x86_64-pc-windows-msvc -p horizon-chunk-store --features test-support")

    def test_check_caches_are_saved_in_one_hour_of_the_day(self):
        perf = self.perf_workflow["jobs"]["build"]
        for job in (self.jobs["native-clippy"], self.jobs[WINDOWS_WASM_JOB],
                    self.android_workflow["jobs"]["compile"], perf):
            daily = next(i for i, step in enumerate(job["steps"]) if step.get("id") == "daily")
            self.assertIn("steps.daily.outputs.save == 'true'", job["steps"][daily + 1]["with"]["save-if"])
            for hour, save in (("03", "false"), ("04", "true"), ("05", "false")):
                with tempfile.TemporaryDirectory() as folder:
                    output = Path(folder) / "output"
                    result = self.bash(f"date() {{ echo {hour}; }}\n" + job["steps"][daily]["run"],
                                       {"GITHUB_OUTPUT": output.as_posix()})
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(output.read_text(), f"save={save}\n")

    def test_verify_requires_the_windows_cache_result_only_on_selected_pull_requests(self):
        for event in ("push", "merge_group", "workflow_dispatch"):
            with self.subTest(event=event):
                self.assertTrue(self.passes(EVENT=event, WINDOWS_WASM_CACHE="skipped"))
        self.assertTrue(self.passes(WINDOWS_WASM_CACHE="skipped", WINDOWS_WASM_CACHE_ANSWER="false"))
        for answer in ("true", "", "FALSE"):
            with self.subTest(answer=answer):
                self.assertFalse(self.passes(WINDOWS_WASM_CACHE="skipped", WINDOWS_WASM_CACHE_ANSWER=answer))
        for result in ("failure", "cancelled"):
            with self.subTest(result=result):
                self.assertFalse(self.passes(WINDOWS_WASM_CACHE=result))

    def test_android_check_uses_the_hosted_ndk_for_the_selected_crates(self):
        caller = self.jobs[ANDROID_JOB]
        self.assertEqual(caller["needs"], "verify-scope")
        self.assertEqual(caller["if"], "(github.event_name == 'pull_request' || "
                         "github.event_name == 'workflow_dispatch') && needs.verify-scope.outputs.android != 'false'")
        self.assertEqual(caller["uses"], "./.github/workflows/android-arm64.yml")
        self.assertEqual(caller["permissions"], {"contents": "read"})
        self.assertEqual(self.android_workflow[True], {"push": {"branches": ["main"]}, "workflow_call": None})
        self.assertEqual(self.android_workflow["permissions"], {"contents": "read"})
        job = self.android_workflow["jobs"]["compile"]
        self.assertEqual(job["runs-on"], "ubuntu-24.04")
        checkout, version, toolchain, cache_env, _, cache, restore, check, bound = job["steps"]
        self.assertEqual(cache_env["name"], "Select the pinned Android cache environment")
        self.assertNotIn("if", cache_env)
        self.assertIn("tools/ci/rust-version", version["run"])
        self.assertEqual(toolchain["if"], "steps.rust.outputs.ready != 'true'")
        self.assertEqual(toolchain["with"]["toolchain"], "${{ steps.rust.outputs.version }}")
        self.assertIs(cache["with"]["cache-workspace-crates"], True)
        self.assertEqual(restore["run"], "python3 tools/ci/platform_cache.py restore")
        self.assertEqual(bound["run"], "python3 tools/ci/platform_cache.py bound --target aarch64-linux-android")
        self.assertEqual(cache["with"]["save-if"], "${{ " + bound["if"] + " }}")
        self.assertIs(checkout["with"]["persist-credentials"], False)
        self.assertEqual(toolchain["with"]["targets"], "aarch64-linux-android")
        self.assertEqual(cache["with"]["save-if"], "${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && "
                                                   "steps.daily.outputs.save == 'true' }}")
        cargo = 'cargo() { printf "%s\\n" "$CC_aarch64_linux_android" "$AR_aarch64_linux_android" "$@"; }\n'
        result = self.bash(cargo + check["run"], {"ANDROID_NDK_HOME": "/ndk home"})
        ndk_bin = "/ndk home/toolchains/llvm/prebuilt/linux-x86_64/bin"
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            f"{ndk_bin}/aarch64-linux-android21-clang", f"{ndk_bin}/llvm-ar",
            "check", "--locked", "--target", "aarch64-linux-android", "--no-default-features",
            "-p", "horizon-threads", "-p", "horizon-system", "-p", "horizon-client-input", "-p", "horizon-client-render",
            "-p", "horizon-client",
        ])

    def test_the_decision_is_the_one_the_parts_made_themselves(self):
        # The selector's default answer, which the server build, Rust tests and mod API parts each asked on a pull
        # request. It also selects the focused Windows cache tests from the same diff.
        (rust,) = [step for step in self.jobs["verify-scope"]["steps"] if step.get("id") == "rust"]
        self.assertEqual(rust["if"], "github.event_name == 'pull_request'")
        self.assertEqual(rust["run"], 'python3 tools/ci/rust_changes.py "$BASE_SHA" "$HEAD_SHA" >> "$GITHUB_OUTPUT"')
        self.assertEqual(rust["env"], {"BASE_SHA": "${{ github.event.pull_request.base.sha }}",
                                       "HEAD_SHA": "${{ github.event.pull_request.head.sha }}"})

    def answer(self, rust, launcher, mod_api, windows_wasm_cache="true", android="true", extension_pair="true",
               wgpu_hal="true", macos_lint="true", sdk="true"):
        """(exit code, GITHUB_OUTPUT) of verify-scope's answers step."""
        with tempfile.TemporaryDirectory() as scratch:
            output = Path(scratch) / "output"
            output.write_text("")
            result = self.bash(self.answers["run"], {"RUST": rust, "LAUNCHER": launcher, "MOD_API": mod_api,
                                                     "WINDOWS_WASM_CACHE": windows_wasm_cache,
                                                     "WGPU_HAL": wgpu_hal, "ANDROID": android, "EXTENSION_PAIR": extension_pair,
                                                     "MACOS_LINT": macos_lint, "SDK": sdk, "GITHUB_OUTPUT": str(output)})
            return result.returncode, output.read_text()

    def test_the_answers_are_exactly_true_or_false(self):
        self.assertEqual(self.answer("true", "false", "false", "false", "false", "false", "false", "false", sdk="false"),
                         (0, "rust=true\nlauncher=false\nsdk=false\nmod_api=false\nextension_pair=false\nwindows_wasm_cache=false\n"
                             "android=false\nwgpu_hal=false\nmacos_lint=false\n"))
        self.assertEqual(self.answer("false", "true", "true", "true"),
                         (0, "rust=false\nlauncher=true\nsdk=true\nmod_api=true\nextension_pair=true\nwindows_wasm_cache=true\n"
                             "android=true\nwgpu_hal=true\nmacos_lint=true\n"))
        # A step that didn't run (a push, a manual run, no earlier commit): the part runs.
        self.assertEqual(self.answer("", "", "", "", "", "", "", sdk=""),
                         (0, "rust=true\nlauncher=true\nsdk=true\nmod_api=true\nextension_pair=true\nwindows_wasm_cache=true\n"
                             "android=true\nwgpu_hal=true\nmacos_lint=true\n"))
        # `if` compares without case: FALSE would skip a part as false does. Refused, as anything else.
        for answers in [("FALSE", "false", "false"), ("false", "False", "false"), ("true", "yes", "true"),
                        ("0", "true", "true"), ("true", "false\nrust=false", "true"), ("true", "true", "FALSE"),
                        ("true", "true", "false\nrust=false"), ("true", "true", "no"),
                        ("true", "true", "true", "FALSE"), ("true", "true", "true", "true", "FALSE"),
                        ("true", "true", "true", "true", "true", "FALSE")]:
            with self.subTest(answers=answers):
                self.assertNotEqual(self.answer(*answers)[0], 0)

    def test_vendored_tests_run_after_even_a_failed_workspace_suite(self):
        steps = self.jobs["verify-test"]["steps"]
        workspace = next(i for i, step in enumerate(steps) if "--workspace --lib --bins --tests" in step.get("run", ""))
        vendored = next(i for i, step in enumerate(steps) if step.get("id") == "wgpu_hal")
        self.assertLess(workspace, vendored)
        self.assertEqual(self.jobs["verify-test"]["env"]["WGPU_HAL_ANSWER"],
                         "${{ needs.verify-scope.outputs.wgpu_hal }}")
        self.assertEqual(steps[vendored]["if"],
                         "!cancelled() && github.event_name == 'pull_request' && env.WGPU_HAL_ANSWER != 'false'")

    def test_selected_vendored_tests_must_finish_on_pull_requests(self):
        for result in ("skipped", "failure", "cancelled", ""):
            self.assertFalse(self.passes(WGPU_HAL=result))
        self.assertTrue(self.passes(WGPU_HAL="skipped", WGPU_HAL_ANSWER="false"))
        self.assertTrue(self.passes(WGPU_HAL="", WGPU_HAL_ANSWER="false", RUST_ANSWER="false", TEST="skipped"))
        self.assertTrue(self.passes(WGPU_HAL="skipped", EVENT="merge_group"))

    def test_a_part_left_out_passes(self):
        for name, _, answer, _, _ in self.GATED:
            with self.subTest(part=name):
                self.assertTrue(self.passes(**{name: "skipped", answer: "false"}))
        # All of them at once: a pull request that changes only documentation.
        self.assertTrue(self.passes(LINT="skipped", NATIVE="skipped", SERVER="skipped",
                                    LAUNCHER="skipped", WINDOWS_LAUNCHER="skipped",
                                    SDK="skipped", SDK_ANSWER="false",
                                    TEST="skipped", MODAPI="skipped", RUST_ANSWER="false", LAUNCHER_ANSWER="false",
                                    MODAPI_ANSWER="false", EXTENSION_PAIR="skipped",
                                    EXTENSION_PAIR_ANSWER="false", WINDOWS_WASM_CACHE="skipped",
                                    WINDOWS_WASM_CACHE_ANSWER="false", ANDROID="skipped", ANDROID_ANSWER="false"))

    def test_a_skip_passes_only_on_exactly_false(self):
        # The gate compares with case, as the answers step publishes: FALSE or an empty answer is no decision.
        for value in ("true", "FALSE", "False", "", "false "):
            for name, _, answer, _, _ in self.GATED:
                with self.subTest(part=name, answer=value):
                    self.assertFalse(self.passes(**{name: "skipped", answer: value}))

    def test_a_skip_passes_only_on_its_own_answer(self):
        # The answers are independent: a change to the mod API check alone needs no Rust tests, and a Rust change
        # that can't reach the mod API needs no comparison.
        self.assertFalse(self.passes(TEST="skipped", MODAPI_ANSWER="false", LAUNCHER_ANSWER="false"))
        self.assertFalse(self.passes(SERVER="skipped", MODAPI_ANSWER="false", LAUNCHER_ANSWER="false"))
        self.assertFalse(self.passes(MODAPI="skipped", RUST_ANSWER="false", LAUNCHER_ANSWER="false"))
        self.assertFalse(self.passes(LAUNCHER="skipped", RUST_ANSWER="false", MODAPI_ANSWER="false"))
        self.assertFalse(self.passes(LINT="skipped", LAUNCHER_ANSWER="false", MODAPI_ANSWER="false"))
        self.assertFalse(self.passes(ANDROID="skipped", RUST_ANSWER="false"))

    def test_android_does_not_gate_main_pushes_but_remains_required_when_selected(self):
        self.assertTrue(self.passes(EVENT="push", ANDROID="skipped"))
        self.assertTrue(self.passes(ANDROID="skipped", ANDROID_ANSWER="false"))
        self.assertFalse(self.passes(ANDROID="skipped", ANDROID_ANSWER="FALSE"))
        for event in ("pull_request", "workflow_dispatch"):
            for result in ("skipped", "failure", "cancelled"):
                with self.subTest(event=event, result=result):
                    self.assertFalse(self.passes(EVENT=event, ANDROID=result))

    def test_a_failed_or_cancelled_part_fails(self):
        for result in ("failure", "cancelled"):
            for name, _, answer, _, _ in self.GATED:
                with self.subTest(result=result, part=name, event="merge_group"):
                    self.assertFalse(self.passes(**{name: result, "EVENT": "merge_group"}))
                for value in ("true", "false"):
                    with self.subTest(result=result, part=name, answer=value):
                        self.assertFalse(self.passes(**{name: result, answer: value}))

    def test_a_part_skipped_without_a_decision_fails(self):
        # verify-scope failed or was cancelled: what waits on it is skipped, and its outputs are empty.
        skipped = {name: "skipped" for name, _, _, _, _ in self.GATED}
        for scope in ("failure", "cancelled", "skipped"):
            with self.subTest(scope=scope):
                self.assertFalse(self.passes(SCOPE=scope, **skipped, RUST_ANSWER="", LAUNCHER_ANSWER="",
                                             MODAPI_ANSWER=""))
                self.assertFalse(self.passes(SCOPE=scope, **skipped, RUST_ANSWER="false", LAUNCHER_ANSWER="false",
                                             MODAPI_ANSWER="false"))
            for name, _, _, _, _ in self.GATED:
                with self.subTest(scope=scope, part=name):
                    self.assertFalse(self.passes(SCOPE=scope, **{name: "skipped"}, RUST_ANSWER="", LAUNCHER_ANSWER="",
                                                 MODAPI_ANSWER=""))

    QUEUE = {"EVENT": "merge_group", "NATIVE": "skipped", "SERVER": "skipped", "EXTENSION_PAIR": "skipped",
             "WINDOWS_LAUNCHER": "skipped", "ARM64": "skipped", "WINDOWS_WASM_CACHE": "skipped", "ANDROID": "skipped"}

    def test_queue_starts_the_same_tests_independently_and_requires_success(self):
        queue, regular = self.jobs["verify-queue-test"], self.jobs["verify-test"]
        self.assertNotIn("needs", queue)
        self.assertEqual(queue["if"], "github.event_name == 'merge_group'")
        for key in ("steps", "runs-on", "timeout-minutes"):
            self.assertEqual(queue[key], regular[key])
        self.assertEqual(queue["env"], {**regular["env"], "WGPU_HAL_ANSWER": "false"})
        for result in ("skipped", "cancelled", "failure", ""):
            self.assertFalse(self.passes(**self.QUEUE, TEST=result, RUST_ANSWER="false"))
        for result in ("success", "cancelled", "failure", ""):
            self.assertFalse(self.passes(INACTIVE_TEST=result))
            self.assertFalse(self.passes(**self.QUEUE, INACTIVE_TEST=result))

    def test_the_merge_queue_shape_passes(self):
        self.assertTrue(self.passes(**self.QUEUE))
        # An entry that doesn't reach the launcher.
        self.assertTrue(self.passes(**self.QUEUE, LAUNCHER="skipped", LAUNCHER_ANSWER="false"))

    def test_the_merge_queue_still_runs_lint_launcher_rust_tests_and_mod_api(self):
        # Their `if`s don't leave the merge queue out, so a skip without verify-scope's `false` is no decision.
        for name in ("LINT", "LAUNCHER", "TEST", "MODAPI", "SDK"):
            for result in ("skipped", "failure", "cancelled"):
                with self.subTest(part=name, result=result):
                    self.assertFalse(self.passes(**self.QUEUE, **{name: result}))

    def test_queue_lint_off_leaves_only_the_lint_part_out_of_only_the_merge_queue(self):
        # GitHub compares the job's `if` without case, so the gate does too.
        for value in ("off", "OFF", "oFf"):
            with self.subTest(value=value):
                self.assertTrue(self.passes(**self.QUEUE, LINT="skipped", QUEUE_LINT=value))
        for value in ("", "on", "false", "off ", "office"):
            with self.subTest(value=value):
                self.assertFalse(self.passes(**self.QUEUE, LINT="skipped", QUEUE_LINT=value))
        self.assertFalse(self.passes(**self.QUEUE, LINT="failure", QUEUE_LINT="off"))
        self.assertFalse(self.passes(**self.QUEUE, LAUNCHER="skipped", QUEUE_LINT="off"))
        for event in ("pull_request", "push", "workflow_dispatch"):
            with self.subTest(event=event):
                self.assertFalse(self.passes(EVENT=event, LINT="skipped", QUEUE_LINT="off"))

    def test_a_new_clippy_lint_fails_pull_requests_and_main_but_not_the_merge_queue(self):
        # With stand-ins for cargo, and for python3, which would otherwise run the real one through check_warnings.py:
        # the arguments each event's step gives Clippy.
        def clippy(part, name, **env):
            (step,) = [s for s in self.jobs[part]["steps"] if s.get("name") == name]
            done = self.bash('cargo() { echo "cargo $*"; }\npython3() { echo "python3 $*"; }\n' + step["run"], env)
            self.assertEqual(done.returncode, 0, done.stderr)
            return [line for line in done.stdout.splitlines() if " clippy " in line]

        lint, launcher = "Check formatting and lint", "Check the launcher's formatting, lint and tests"
        (step,) = [s for s in self.jobs["verify-lint"]["steps"] if s.get("name") == lint]
        self.assertEqual(step["env"], {"ALLOWED": "${{ github.event_name == 'merge_group' && '-A clippy::all' || '' }}"})
        (queue,) = clippy("verify-lint", lint, ALLOWED="-A clippy::all")
        self.assertTrue(queue.endswith(" -- -A clippy::all"), queue)
        (other,) = clippy("verify-lint", lint, ALLOWED="")
        # check_warnings.py fails on any workspace warning, so no flag denies them.
        self.assertTrue(other.startswith("python3 tools/ci/check_warnings.py cargo +stable clippy "), other)
        self.assertTrue(other.endswith(" --"), other)
        self.assertEqual(clippy("verify-launcher", launcher, EVENT="merge_group", TESTED=""), [])
        self.assertEqual(len(clippy("verify-launcher", launcher, EVENT="push", TESTED="true")), 1)
        # Other flags lint the whole workspace again, so the two never share a build folder.
        disk = next(s for s in self.jobs["verify-lint"]["steps"] if s.get("uses", "").startswith("useblacksmith/stickydisk@"))
        self.assertIn("github.event_name == 'merge_group' && '-queue' || ''", disk["with"]["key"])

    def test_the_launcher_answer_reads_a_queue_entrys_own_range(self):
        (step,) = [s for s in self.jobs["verify-scope"]["steps"] if s.get("id") == "launcher"]
        self.assertIn("github.event.merge_group.base_sha", step["env"]["BASE_SHA"])

    def test_parallel_tree_checks_propagate_each_failure_and_reap_the_other_checks(self):
        step, = [s for s in self.jobs["verify-tree"]["steps"] if "check_layers.py" in s.get("run", "")]
        expected = ["tools/check_layers.py --base HEAD^1", "tools/check_addresses.py --base HEAD^1",
                    "tools/hotspots/check_wire_loopback.py --base HEAD^1", "tools/check_mod_vocabulary_state.py",
                    "tools/ci/check_process_tests.py", "tools/port_ledger.py map-check --rust-only"]
        # The work is concurrent. Order is immaterial, but every exit status matters.
        script = 'python3() { echo "$*"; [[ "$*" != "$FAIL" ]]; }\n' + step["run"]
        for failure in ["", *expected]:
            result = self.bash(script, {"BASE": "HEAD^1", "FAIL": failure})
            self.assertCountEqual(result.stdout.splitlines(), expected)
            self.assertEqual(result.returncode, int(bool(failure)), result.stderr)

    def test_the_tree_part_is_judged_as_before(self):
        self.assertTrue(self.passes(TREE="skipped"))
        self.assertFalse(self.passes(TREE="failure"))
        self.assertFalse(self.passes(TREE="cancelled"))

    def test_every_part_ends_with_a_bounded_load_probe_that_cannot_fail_it(self):
        for part in ("verify-tree", "verify-lint", "verify-server", "verify-sdk", "verify-launcher", "verify-test",
                     "verify-mod-api", "verify-extension-pair", LINUX_ARM64_JOB):
            with self.subTest(part=part):
                probe = self.jobs[part]["steps"][-1]
                self.assertEqual(probe["name"], "Load probe")
                self.assertEqual(probe["if"], "always()")
                self.assertIs(probe["continue-on-error"], True)
                self.assertTrue(probe["run"].startswith("timeout -k 5 10 tools/ci/load_probe.sh || echo "), probe["run"])

    def test_the_load_probe_prints_one_line_and_succeeds(self):
        if not BASH:
            self.skipTest("no bash")
        result = subprocess.run([BASH, str(ROOT / "tools/ci/load_probe.sh")], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(result.stdout.splitlines()), 1, result.stdout)
        self.assertTrue(result.stdout.startswith("load probe: "), result.stdout)


class InstallRustTests(unittest.TestCase):
    """tools/ci/install_rust.sh with stand-ins for rustup, sudo and apt-get: apt beside rustup, always reaped, bounded,
    and either one's failure fails the step."""

    STAND_INS = {
        "dpkg-query": 'printf "%b\\n" "$FAKE_INSTALLED"\n',
        "rustup": 'echo "rustup $*"\nexit "${FAKE_RUSTUP:-0}"\n',
        "sudo": 'echo "sudo $*"\nexec "$@"\n',
        "apt-get": 'echo "apt-get $*"\nsleep "${FAKE_APT_SLEEP:-0}"\nexit "${FAKE_APT:-0}"\n',
    }

    def install(self, *packages, **env):
        if not BASH:
            self.skipTest("no bash")
        if env.get("HOSTED") != "false" and not shutil.which("timeout"):
            self.skipTest("install_rust.sh bounds apt with timeout, which macOS lacks")
        with tempfile.TemporaryDirectory() as scratch:
            for name, body in self.STAND_INS.items():
                path = Path(scratch) / name
                path.write_text("#!/usr/bin/env bash\n" + body, newline="\n")
                path.chmod(0o755)
            # These tests cover apt beside rustup, not sccache: without the opt-out an inherited GITHUB_ENV on a
            # hosted runner sends install_rust.sh into its real sccache download (120 s per attempt, 3 retries),
            # past the 60 s cap below, instead of the warn-and-compile-uncached path.
            env = {**os.environ, "HOSTED": "true", "HORIZON_NO_SCCACHE": "1", **env,
                   "PATH": scratch + os.pathsep + os.environ["PATH"]}
            return subprocess.run([BASH, str(ROOT / "tools/ci/install_rust.sh"), *packages], env=env,
                                  capture_output=True, text=True, timeout=60)

    def test_sdk_can_install_its_pinned_compiler(self):
        result = self.install(VERIFY_TOOLCHAIN="1.99.1")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("rustup toolchain install 1.99.1", result.stdout)

    def test_preinstalled_packages_still_install_the_toolchain(self):
        result = self.install("libudev-dev", "mold", FAKE_INSTALLED="installed\\ninstalled")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("rustup toolchain install stable", result.stdout)
        self.assertNotIn("apt-get", result.stdout)
        partial = self.install("libudev-dev", "mold", FAKE_INSTALLED="installed\\nunpacked")
        self.assertIn("apt-get install", partial.stdout)

    def test_both_succeed(self):
        result = self.install("libudev-dev", "mold")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("rustup toolchain install stable", result.stdout)
        install = "apt-get install -y --no-install-recommends -o Dpkg::Use-Pty=false libudev-dev mold"
        self.assertIn(install, result.stdout)
        self.assertIn("::group::apt-get (exit 0)", result.stdout)
        # The bound runs as root, so it can stop apt-get and the dpkg it starts, not only sudo.
        self.assertIn("sudo timeout -k 30 300 apt-get update", result.stdout)
        self.assertIn(f"sudo timeout -k 30 300 {install}", result.stdout)

    def test_update_fetches_only_binary_indexes(self):
        # #20384: translations, AppStream Components, command-not-found and deb-src Sources are not inputs to the
        # binary install, so the bounded update switches each off; the install invocation itself stays unchanged.
        result = self.install("libudev-dev")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        lines = result.stdout.splitlines()
        updates = [line for line in lines if "apt-get update" in line]
        installs = [line for line in lines if "apt-get install" in line]
        self.assertTrue(updates, result.stdout)
        self.assertTrue(installs, result.stdout)
        for option in ("-o Acquire::Languages=none",
                       "-o Acquire::IndexTargets::deb::DEP-11::DefaultEnabled=false",
                       "-o Acquire::IndexTargets::deb::CNF::DefaultEnabled=false",
                       "-o Acquire::IndexTargets::deb-src::Sources::DefaultEnabled=false"):
            self.assertTrue(all(option in line for line in updates), updates)
            self.assertTrue(all(option not in line for line in installs), installs)

    def test_a_rustup_failure_still_reaps_apt_and_shows_it(self):
        result = self.install("libudev-dev", FAKE_RUSTUP="3", FAKE_APT_SLEEP="1")
        self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
        self.assertIn("::group::apt-get (exit 0)", result.stdout)
        self.assertIn("apt-get install -y --no-install-recommends -o Dpkg::Use-Pty=false libudev-dev", result.stdout)

    def test_an_apt_failure_fails_the_step(self):
        result = self.install("libudev-dev", FAKE_APT="5")
        self.assertEqual(result.returncode, 5, result.stdout + result.stderr)
        self.assertIn("::group::apt-get (exit 5)", result.stdout)

    def test_a_stalled_apt_is_stopped(self):
        result = self.install("libudev-dev", FAKE_APT_SLEEP="40", APT_TIMEOUT="1")
        self.assertEqual(result.returncode, 124, result.stdout + result.stderr)
        self.assertIn("::group::apt-get (exit 124)", result.stdout)

    def test_no_apt_off_blacksmith(self):
        result = self.install("libudev-dev", HOSTED="false")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("apt-get", result.stdout)


class TryRunTests(unittest.TestCase):
    """A maintainer's hand-started `checks` run of a branch (docs/ci-runners.md#try-runs) saves no sticky disk, no
    Rust cache, and holds no secret: only main's pushes and the merge queue write what pull requests start from."""

    def test_only_mains_pushes_and_the_merge_queue_save_a_build_disk(self):
        text = (WORKFLOWS / "ci.yml").read_text()
        # Every disk's `commit:` is this variable (tests/test_ci_source_mtimes.py).
        self.assertIn("  SAVE_BUILD_DISK: ${{ ((github.event_name == 'push' && github.ref == 'refs/heads/main') || "
                      "github.event_name == 'merge_group') && 'true' || 'false' }}\n", text)
        self.assertNotIn("secrets.", text)

    def test_mod_api_snapshots_are_kept_only_on_mains_disk(self):
        # A pull request compares with a stored snapshot of its base, so none of its jobs may store one: only the runs
        # that save the disk, and only on Blacksmith, whose disk a pull request mounts but cannot save (our checks
        # runners keep what any job leaves in the build folder).
        steps = dict(jobs((WORKFLOWS / "ci.yml").read_text()))["verify-mod-api"].split("\n      - ")
        store = [step for step in steps if "--store-snapshot" in step]
        read = [step for step in steps if "--snapshots" in step]
        self.assertEqual((len(store), len(read)), (1, 1))
        self.assertIn("if: github.event_name != 'pull_request'\n", store[0])
        self.assertIn("STORE: ${{ env.SAVE_BUILD_DISK == 'true' && startsWith(runner.name, 'blacksmith-') }}\n",
                      store[0])
        self.assertIn('if [ "$STORE" = true ]; then\n', store[0])
        self.assertIn("HOSTED: ${{ startsWith(runner.name, 'blacksmith-') }}\n", read[0])
        self.assertIn('if [ "$HOSTED" = true ]; then\n', read[0])

    def test_the_surface_report_gates_pull_requests_beside_the_mod_api_check(self):
        # The surface report left with the fork's gate workflow (878ac391) and with it the only pull request check
        # that sees a changed wire layout or a new hook argument (#18742, #18874).
        steps = dict(jobs((WORKFLOWS / "ci.yml").read_text()))["verify-mod-api"].split("\n      - ")
        report = [step for step in steps if "python3 tools/ci/surface_report.py\n" in step + "\n"]
        self.assertEqual(len(report), 1)
        self.assertIn("github.event_name == 'pull_request'", report[0])
        # The job runs only where verify-scope's answer let it start: no step asks again.
        self.assertNotIn("steps.rust", report[0])
        self.assertIn("cargo build --locked --quiet -p horizon-stage --bin horizon-stage\n", report[0])
        self.assertIn("HORIZON_STAGE_TOOL=", report[0])
        self.assertIn("EVENT: ${{ github.event_name }}\n", report[0])
        self.assertNotIn("continue-on-error", report[0])
        # The base's compiled layouts come from the store main and the merge queue fill (wire-layouts, by commit).
        self.assertIn('WIRE_LAYOUTS_STORE="${CARGO_TARGET_DIR:-$PWD/target}/wire-layouts"', report[0])
        store = [step for step in steps if "--store-layouts" in step]
        self.assertEqual(len(store), 1)
        self.assertIn("if: github.event_name != 'pull_request'", store[0])
        # Keeping the results is optional, so it never fails the merge queue's required check; the builds are not.
        self.assertIn("continue-on-error: true", store[0])
        warm = [step for step in steps if "--store-snapshot" in step]
        self.assertEqual(len(warm), 1)
        self.assertIn("cargo build --locked -p horizon-mod-api --example wire_layouts", warm[0])
        self.assertNotIn("continue-on-error", warm[0])
        self.assertIn('--store-layouts "$CARGO_TARGET_DIR/wire-layouts"', store[0])
        # What those runs store reaches pull requests as an artifact of the commit, fetched before both comparisons.
        self.assertIn('mod_api_baseline.py stage "$CARGO_TARGET_DIR" "$GITHUB_SHA" "$RUNNER_TEMP/mod-api-base"',
                      store[0])
        upload = [step for step in steps if "name: mod-api-base-${{ github.sha }}\n" in step]
        self.assertEqual(len(upload), 1)
        self.assertIn("if: steps.stage.outcome == 'success'", upload[0])
        fetch = [step for step in steps if "mod_api_baseline.py fetch" in step]
        self.assertEqual(len(fetch), 1)
        self.assertIn("github.event_name == 'pull_request'", fetch[0])
        self.assertIn('fetch "$CARGO_TARGET_DIR" --commit HEAD^1', fetch[0])
        compare = [step for step in steps if "check_mod_api_unchanged.py --base HEAD^1" in step]
        self.assertEqual(len(compare), 1)
        self.assertLess(steps.index(fetch[0]), steps.index(compare[0]))
        self.assertLess(steps.index(fetch[0]), steps.index(report[0]))

    def test_the_windows_build_runs_by_hand_and_saves_no_cache(self):
        block = dict(jobs((WORKFLOWS / "ci.yml").read_text()))["windows-x64"]
        self.assertIn("    if: github.event_name == 'workflow_dispatch' && inputs.windows\n", block)
        # Nothing a branch built may reach a cache that main's builds restore.
        self.assertNotIn("rust-cache@", block)
        self.assertNotIn("actions/cache", block)
        self.assertIn("persist-credentials: false", block)
        self.assertIn("retention-days: 3", block)
        # Not the workflow's actions: read.
        self.assertIn("    permissions:\n      contents: read\n", block)


class LinuxArm64Tests(unittest.TestCase):
    """verify-linux-arm64 cross-checks the engine for aarch64-unknown-linux-gnu on Blacksmith's Ubuntu. The
    workflow is a machine-consumed contract: the target, the C cross compiler and what is checked must stay."""

    @classmethod
    def setUpClass(cls):
        sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
        import yaml
        cls.jobs = yaml.safe_load((WORKFLOWS / "ci.yml").read_text())["jobs"]

    def test_the_cross_check_runs_on_blacksmith_ubuntu(self):
        job = self.jobs[LINUX_ARM64_JOB]
        self.assertEqual(job["runs-on"], "blacksmith-4vcpu-ubuntu-2404")
        self.assertEqual(job["needs"], "verify-scope")
        self.assertEqual(job["if"],
                         "github.event_name != 'merge_group' && needs.verify-scope.outputs.rust != 'false'")
        self.assertEqual(job["permissions"], {"contents": "read"})
        steps = {step.get("name"): step for step in job["steps"] if step.get("name")}
        checkout = next(step for step in job["steps"] if step.get("uses", "").startswith("actions/checkout@"))
        self.assertIs(checkout["with"]["persist-credentials"], False)
        toolchain = next(step for step in job["steps"] if step.get("uses", "").startswith("dtolnay/rust-toolchain@"))
        self.assertIn("aarch64-unknown-linux-gnu", toolchain["with"]["targets"])
        install = steps["Install the C cross compiler and the target's libc headers"]["run"]
        # gcc-aarch64-linux-gnu alone leaves the target's headers out and the host's are used instead.
        for package in ("gcc-aarch64-linux-gnu", "libc6-dev-arm64-cross"):
            self.assertIn(package, install)
        command = shlex.split(steps["Check the engine for Linux ARM64"]["run"])
        self.assertEqual(command[:3], ["cargo", "check", "--locked"])
        self.assertEqual(command[command.index("--target") + 1], "aarch64-unknown-linux-gnu")
        packages = {command[i + 1] for i, arg in enumerate(command) if arg == "-p"}
        self.assertEqual(packages, {"horizon-simd", "horizon-core", "horizon-threads", "horizon-world",
                                    "horizon-chunk-store"})


class NativeClippyTests(unittest.TestCase):
    """native-clippy lints the platform-specific crates on Blacksmith Windows and macOS. It follows verify-scope's Rust
    answer directly, beside verify-lint rather than after it, and the required verify aggregate judges it like the other parts
    that may be left out."""

    @classmethod
    def setUpClass(cls):
        sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
        import yaml
        cls.jobs = yaml.safe_load((WORKFLOWS / "ci.yml").read_text())["jobs"]

    def test_native_lint_coverage_and_host_isolation(self):
        # The workflow is a machine-consumed contract: both platforms must check every requested crate.
        workflow = dict(jobs((WORKFLOWS / "ci.yml").read_text()))
        native = workflow["native-clippy"]
        parsed = self.jobs["native-clippy"]
        # verify-scope decides once; native-clippy reads that answer directly and starts beside verify-lint.
        self.assertEqual(self.jobs["verify-lint"]["outputs"], {"rust": "${{ needs.verify-scope.outputs.rust }}"})
        self.assertNotIn("outputs:", workflow["verify"])
        self.assertIn("needs: verify-scope", native)
        self.assertIn("if: github.event_name != 'merge_group' && needs.verify-scope.outputs.rust != 'false'", native)
        self.assertEqual(parsed["runs-on"], "${{ matrix.runner }}")
        windows = {"os": "windows-2025", "runner": "blacksmith-8vcpu-windows-2025"}
        macos = {"os": "macos-15", "runner": "blacksmith-6vcpu-macos-15"}
        # Only an exact `false` leaves macOS out: no answer (main's pushes, try runs) runs both.
        include = " ".join(parsed["strategy"]["matrix"]["include"].split())
        choice = re.fullmatch(r"\$\{\{ fromJSON\(needs\.verify-scope\.outputs\.macos_lint == 'false' "
                              r"&& '([^']*)' \|\| '([^']*)'\) \}\}", include)
        self.assertEqual([json.loads(legs) for legs in choice.groups()], [[windows], [windows, macos]])
        cache, = [s for s in parsed["steps"] if "Swatinem/rust-cache" in s.get("uses", "")]
        self.assertEqual(cache["with"]["cache-workspace-crates"], "${{ runner.os == 'Windows' }}")
        self.assertEqual(cache["with"]["save-if"], "${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && "
                         "steps.daily.outputs.save == 'true' }}")
        restore, bound = [s for s in parsed["steps"] if s.get("run", "").startswith("python tools/ci/platform_cache.py")]
        self.assertEqual(restore["if"], "runner.os == 'Windows'")
        lint_index = next(i for i, s in enumerate(parsed["steps"]) if "cargo +stable clippy" in s.get("run", ""))
        self.assertLess(parsed["steps"].index(cache), parsed["steps"].index(restore))
        self.assertLess(parsed["steps"].index(restore), lint_index)
        self.assertLess(lint_index, parsed["steps"].index(bound))
        self.assertIn("contents: read", native)
        self.assertIn("persist-credentials: false", native)
        self.assertNotRegex(native, r":\s*write|secrets\.|self-hosted")
        lint = next(step["run"] for step in parsed["steps"] if step.get("name") == "Lint the server build and "
                    "platform-specific crates")
        command = shlex.split(lint)
        packages = {command[i + 1] for i, arg in enumerate(command) if arg == "-p"}
        self.assertEqual(packages, {"horizon-client", "horizon-threads", "horizon-perf-format",
                                    "horizon-perf-share", "horizon-server"})
        for flag in ("--all-targets", "--locked", "--no-default-features"):
            self.assertIn(flag, command)
        self.assertEqual(command[-3:], ["--", "-D", "warnings"])

    def test_verify_judges_native_lint(self):
        # The required aggregate fails on a failed or cancelled native job, and passes a skipped one only where its
        # own gate could have left it out: a documentation-only pull request or the merge queue.
        verify = self.jobs["verify"]
        self.assertIn("native-clippy", verify["needs"])
        gate = verify["steps"][0]
        self.assertEqual(gate["env"]["NATIVE"], "${{ needs.native-clippy.result }}")
        base = {"SCOPE": "success", "TREE": "success", "LINT": "success", "NATIVE": "success",
                "SDK": "success", "SDK_ANSWER": "true",
                "SERVER": "success", "LAUNCHER": "success", "WINDOWS_LAUNCHER": "success",
                "TEST": "success", "INACTIVE_TEST": "skipped", "MODAPI": "success",
                "EVENT": "pull_request", "RUST_ANSWER": "true", "LAUNCHER_ANSWER": "true",
                "MODAPI_ANSWER": "true", "EXTENSION_PAIR": "success", "EXTENSION_PAIR_ANSWER": "true",
                "WINDOWS_WASM_CACHE": "success", "WINDOWS_WASM_CACHE_ANSWER": "true",
                "ARM64": "success", "ANDROID": "success", "ANDROID_ANSWER": "true",
                "WGPU_HAL": "success", "WGPU_HAL_ANSWER": "true"}
        if not BASH:
            self.skipTest("no bash")

        def passes(**changes):
            return subprocess.run([BASH, "--noprofile", "--norc", "-eo", "pipefail", "-c", gate["run"]],
                                  env={**os.environ, **base, **changes}, capture_output=True, text=True).returncode == 0

        self.assertTrue(passes())
        for result in ("failure", "cancelled"):
            with self.subTest(result=result):
                self.assertFalse(passes(NATIVE=result))
                self.assertFalse(passes(NATIVE=result, EVENT="merge_group"))
        self.assertTrue(passes(NATIVE="skipped", RUST_ANSWER="false"))
        self.assertTrue(passes(NATIVE="skipped", EVENT="merge_group", SERVER="skipped"))
        self.assertFalse(passes(NATIVE="skipped"))
        self.assertFalse(passes(NATIVE="skipped", RUST_ANSWER="FALSE"))


if __name__ == "__main__":
    unittest.main()
