"""Branch builds of the launcher are unsigned and run on hosted runners; signing stays on main.

launcher.yml is evaluated, not grepped: every `${{ }}` expression and `if:` of every job, matrix entry and step is
computed for a few events and refs, the way GitHub would, and what a run off main can reach is checked.
"""
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .environment import bash_at_least, workflow_bash
else:
    from environment import bash_at_least, workflow_bash

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml  # noqa: E402

WORKFLOW = ROOT / ".github/workflows/launcher.yml"
HOSTED = re.compile(r"^(ubuntu-(latest|\d+\.\d+)|windows-(latest|\d+|11-vs\d+-arm)|macos-(latest|\d+(-intel)?)"
                    r"|blacksmith-\d+vcpu-(ubuntu|windows|macos)-\d+)$")
# Repository variables as a configured repository has them: with them empty, signing would never be reached anyway.
VARS = {"MAC_RUNNER": "own-mac-runner", "MACOS_SIGN_IDENTITY": "Developer ID Application: Test (TEAM)",
        "RELEASES_PAUSED": "", "HORIZON_MSA_CLIENT_ID": "client",
        "SIGNPATH_ORGANIZATION_ID": "test-org", "SIGNPATH_PROJECT_SLUG": "horizon-launcher",
        "SIGNPATH_SIGNING_POLICY_SLUG": "release-signing"}
BUILD_SECRETS = {"HORIZON_CURSEFORGE_API_KEY"}
SIGNING_SECRETS = {"RELEASE_SIGNING_KEY", "RELEASE_SIGNING_KEY_NEXT", "SIGNPATH_API_TOKEN"}
TOKEN = re.compile(r"\s*('(?:[^']|'')*'|-?\d+(?:\.\d+)?|==|!=|&&|\|\||!|\(|\)|,|[A-Za-z_][A-Za-z0-9_-]*"
                   r"(?:\.[A-Za-z_][A-Za-z0-9_-]*)*)")
TEMPLATE = re.compile(r"\$\{\{(.*?)\}\}", re.S)
BASH = workflow_bash()
PUBLISH = re.compile(r"\bgh release (create|upload|edit)\b")


class Expressions:
    """GitHub Actions expressions: literals, contexts, ==, !=, !, &&, ||, and the functions launcher.yml calls."""

    def __init__(self, contexts):
        self.contexts = contexts
        self.secrets = set()

    def text(self, value):
        if value is None:
            return ""
        if isinstance(value, bool):
            return "true" if value else "false"
        return str(value)

    def template(self, value):
        """A string with `${{ }}` parts, as GitHub substitutes them."""
        whole = TEMPLATE.fullmatch(value.strip())
        if whole:
            return self.evaluate(whole.group(1))
        return TEMPLATE.sub(lambda m: self.text(self.evaluate(m.group(1))), value)

    def condition(self, value):
        """An `if:`, with or without `${{ }}`; none means success()."""
        if value is None:
            return True
        if isinstance(value, bool):
            return value
        whole = TEMPLATE.fullmatch(value.strip())
        return bool(self.evaluate(whole.group(1) if whole else value))

    def evaluate(self, source):
        tokens, pos = [], 0
        source = source.strip()
        while pos < len(source):
            match = TOKEN.match(source, pos)
            if not match or match.end() == pos:
                raise ValueError(f"cannot read {source[pos:]!r}")
            tokens.append(match.group(1))
            pos = match.end()
            while pos < len(source) and source[pos].isspace():
                pos += 1
        self.tokens, self.at = tokens, 0
        value = self.or_()
        if self.at != len(tokens):
            raise ValueError(f"left over in {source!r}: {tokens[self.at:]}")
        return value

    def peek(self):
        return self.tokens[self.at] if self.at < len(self.tokens) else None

    def take(self, expected=None):
        token = self.peek()
        if expected is not None and token != expected:
            raise ValueError(f"expected {expected!r}, found {token!r}")
        self.at += 1
        return token

    # Short-circuiting as GitHub does: the skipped side is never read (a secret in it included).
    def or_(self):
        value = self.and_()
        while self.peek() == "||":
            self.take()
            if value:
                self.skip(self.and_)
            else:
                value = self.and_()
        return value

    def and_(self):
        value = self.compare()
        while self.peek() == "&&":
            self.take()
            if not value:
                self.skip(self.compare)
            else:
                value = self.compare()
        return value

    def skip(self, parse):
        secrets = set(self.secrets)
        parse()
        self.secrets = secrets

    def compare(self):
        value = self.unary()
        while self.peek() in ("==", "!="):
            op = self.take()
            other = self.unary()
            same = self.equal(value, other)
            value = same if op == "==" else not same
        return value

    def equal(self, a, b):
        # Strings compare case-insensitively; launcher.yml compares nothing but strings with strings.
        if isinstance(a, str) and isinstance(b, str):
            return a.lower() == b.lower()
        return a == b

    def unary(self):
        if self.peek() == "!":
            self.take()
            return not self.unary()
        return self.primary()

    def primary(self):
        token = self.take()
        if token == "(":
            value = self.or_()
            self.take(")")
            return value
        if token.startswith("'"):
            return token[1:-1].replace("''", "'")
        if re.fullmatch(r"-?\d+(\.\d+)?", token):
            return float(token) if "." in token else int(token)
        if token in ("true", "false"):
            return token == "true"
        if token == "null":
            return None
        if self.peek() == "(":
            self.take()
            args = []
            while self.peek() != ")":
                args.append(self.or_())
                if self.peek() == ",":
                    self.take()
            self.take(")")
            return self.call(token, args)
        return self.lookup(token)

    def call(self, name, args):
        if name in ("always", "success"):
            return True
        if name == "format":
            return re.sub(r"\{(\d+)\}", lambda m: self.text(args[1 + int(m.group(1))]), args[0])
        raise ValueError(f"no function {name} in this evaluator")

    def lookup(self, path):
        head, *rest = path.split(".")
        if head not in self.contexts:
            raise ValueError(f"unknown context {head}")
        if head == "secrets":
            self.secrets.add(rest[0])
        value = self.contexts[head]
        for part in rest:
            if not isinstance(value, dict):
                return None
            if part not in value and head in ("github", "runner"):
                raise ValueError(f"{path} is not modelled")
            value = value.get(part)
        return value


def strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for item in value.values():
            yield from strings(item)
    elif isinstance(value, list):
        for item in value:
            yield from strings(item)


def run(event, ref, inputs=None, variables=VARS, blank=(), edit=None):
    """Everything a run reaches: per job (and matrix entry), runs-on, environment, permissions, steps run, secrets
    read. `blank` empties those outputs of decide's mode step; `edit` changes the parsed workflow first."""
    workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    if edit:
        edit(workflow)
    github = {"event_name": event, "ref": ref, "sha": "c0ffee", "token": "token", "repository": "horizon-rust/horizon"}
    secrets = {name: f"<{name}>" for name in BUILD_SECRETS | SIGNING_SECRETS}
    base = {"github": github, "inputs": inputs or {}, "vars": variables, "secrets": secrets}
    reached = []

    # decide: the mode step itself runs in bash; the job's outputs are its own `outputs:` mapping over its steps.
    decide = workflow["jobs"]["decide"]
    mode = next(step for step in decide["steps"] if step.get("id") == "mode")
    found = Expressions({**base, "steps": {}})
    env = {key: found.text(found.template(value)) for key, value in mode.get("env", {}).items()}
    with tempfile.TemporaryDirectory() as folder:
        output = Path(folder) / "output"
        output.touch()
        subprocess.run([BASH, "-e", "-c", found.template(mode["run"])], check=True,
                       env={**os.environ, **env, "GITHUB_REF": ref, "GITHUB_OUTPUT": str(output)})
        answers = dict(line.split("=", 1) for line in output.read_text().splitlines())
    answers = {key: "" if key in blank else value for key, value in answers.items()}
    # A dry run always builds (the decide script's own rule); for main's real release, assume one is due.
    decided = {"release": "true", "tag": "launcher@0.2.99", "head": "c0ffee", "version": "0.2.99"}
    steps_ctx = {"mode": {"outputs": answers}, "decide": {"outputs": decided}}
    found = Expressions({**base, "steps": steps_ctx})
    outputs = {key: found.text(found.template(value)) for key, value in (decide.get("outputs") or {}).items()}
    needs = {"decide": {"outputs": outputs, "result": "success"}}
    default_permissions = workflow.get("permissions") or {}

    for name, job in workflow["jobs"].items():
        entries = (job.get("strategy") or {}).get("matrix", {}).get("include") or [{}]
        for entry in entries:
            ex = Expressions({**base, "needs": needs, "matrix": entry, "steps": steps_ctx})
            if not ex.condition(job.get("if")):
                continue
            runs_on = ex.template(job["runs-on"])
            hosted = bool(HOSTED.match(runs_on))
            os_name = ("macOS" if "macos" in runs_on or entry.get("mac") else
                       "Windows" if "windows" in runs_on else "Linux")
            ex.contexts["runner"] = {"os": os_name, "environment": "github-hosted" if hosted else "self-hosted"}
            environment = ex.template(job["environment"]) if "environment" in job else ""
            for key, value in job.items():
                if key not in ("steps", "if", "outputs", "strategy"):
                    for text in strings(value):
                        ex.template(text)
            steps = []
            for step in job.get("steps", []):
                if not ex.condition(step.get("if")):
                    continue
                env = {key: ex.template(value) if isinstance(value, str) else value
                       for key, value in (step.get("env") or {}).items()}
                with_ = {key: ex.template(value) if isinstance(value, str) else value
                         for key, value in (step.get("with") or {}).items()}
                body = ex.template(step["run"]) if "run" in step else ""
                steps.append({"name": step.get("name", step.get("uses", "")), "uses": step.get("uses", ""),
                              "env": env, "with": with_, "run": body})
            permissions = job.get("permissions", default_permissions)
            writes = {scope for scope, level in permissions.items() if level == "write"} \
                if isinstance(permissions, dict) else {"all"} if permissions == "write-all" else set()
            label = f"{name} {entry.get('name', '')}".strip()
            reached.append({"job": label, "runs_on": runs_on, "hosted": hosted, "environment": environment,
                            "steps": steps, "secrets": set(ex.secrets), "writes": writes,
                            "env": {k: ex.template(v) if isinstance(v, str) else v
                                    for k, v in (job.get("env") or {}).items()}})
    return outputs, reached


def saves_cache(step):
    uses = step["uses"]
    if uses.startswith("Swatinem/rust-cache@"):
        return str(step["with"].get("save-if", True)).lower() != "false"
    if uses.startswith("actions/cache@") or uses.startswith("actions/cache/save@"):
        return True
    return False


def drop_output(name):
    def edit(workflow):
        del workflow["jobs"]["decide"]["outputs"][name]
    return edit


@unittest.skipUnless(BASH, "the mode step runs in bash")
class BranchBuilds(unittest.TestCase):
    OFF_MAIN = [
        ("push", "refs/heads/launcher", None),
        # Another branch, which an expression's case-insensitive == would take for main.
        ("push", "refs/heads/Main", None),
        ("workflow_dispatch", "refs/heads/MAIN", {"dry_run": True, "force": False, "hosted_macos": True}),
        ("push", "refs/heads/launcher-anything", None),
        ("workflow_dispatch", "refs/heads/some-branch", {"dry_run": False, "force": True}),
        ("workflow_dispatch", "refs/heads/some-branch", {"dry_run": True, "force": False}),
        ("workflow_dispatch", "refs/tags/launcher@0.2.99", {"dry_run": False, "force": True}),
        ("workflow_dispatch", "refs/tags/launcher-v9.9.9", {"dry_run": False, "force": False}),
    ]
    MAIN_RELEASES = [("push", None), ("schedule", None),
                     ("workflow_dispatch", {"dry_run": False, "force": True, "hosted_macos": False})]

    def assert_safe(self, jobs):
        """Hosted, unsigned (throwaway key only), no protected environment, no cache saved, nothing published, and
        no token that writes."""
        self.assertTrue(any(job["job"] == "build macos" for job in jobs))
        for job in jobs:
            where = job["job"]
            self.assertTrue(job["hosted"], f"{where} runs on {job['runs_on']}")
            self.assertEqual(job["environment"], "", where)
            self.assertEqual(job["secrets"], set(), where)
            self.assertEqual(job["writes"], set(), where)
            for step in job["steps"]:
                what = f"{where}: {step['name']}"
                self.assertNotIn("keychain.sh", step["run"], what)
                self.assertEqual(step["env"].get("MACOS_SIGN_IDENTITY", ""), "", what)
                self.assertEqual(step["env"].get("MACOS_NOTARY_PROFILE", ""), "", what)
                self.assertFalse(step["uses"].startswith("SignPath/"), what)
                self.assertFalse(saves_cache(step), what)
                self.assertIsNone(PUBLISH.search(step["run"]), what)
                if "EPHEMERAL" in step["env"]:
                    # The throwaway key, and the signature checked against it.
                    self.assertEqual(step["env"]["EPHEMERAL"], "yes", what)

    def assert_writers_run_no_checkout(self, jobs):
        for job in jobs:
            if job["writes"]:
                self.assertFalse(any(step["uses"].startswith("actions/checkout@") for step in job["steps"]),
                                 f"{job['job']} writes and runs the repository's code")

    def test_off_main_nothing_signs_and_every_job_is_hosted(self):
        for variables in (VARS, {**VARS, "MAC_RUNNER": ""}):
            for event, ref, inputs in self.OFF_MAIN:
                with self.subTest(event=event, ref=ref, inputs=inputs, mac_runner=variables["MAC_RUNNER"]):
                    outputs, jobs = run(event, ref, inputs, variables)
                    self.assertEqual((outputs["main"], outputs["dry_run"]), ("false", "true"))
                    self.assert_safe(jobs)

    def test_an_empty_or_missing_answer_is_a_branch_build(self):
        # Main's real release, but with decide's main or dry_run answer empty, or its output binding gone.
        for event, inputs in self.MAIN_RELEASES:
            for name in ("main", "dry_run"):
                for how, options in (("empty", {"blank": (name,)}), ("unbound", {"edit": drop_output(name)})):
                    with self.subTest(event=event, output=name, how=how):
                        outputs, jobs = run(event, "refs/heads/main", inputs, **options)
                        self.assertEqual(outputs.get(name, ""), "")
                        if name == "dry_run":
                            # main stays true: its runner and Apple signing stay, as on a dry run on main.
                            jobs = [job for job in jobs if not job["job"].startswith("build ")]
                            self.assertTrue(jobs)
                            self.assertFalse(any(job["job"] == "publish" for job in jobs))
                            for job in jobs:
                                self.assertEqual(job["environment"], "", job["job"])
                                self.assertEqual(job["secrets"], set(), job["job"])
                                self.assertEqual(job["writes"], set(), job["job"])
                                for step in job["steps"]:
                                    self.assertIsNone(PUBLISH.search(step["run"]), job["job"])
                                    if "EPHEMERAL" in step["env"]:
                                        self.assertEqual(step["env"]["EPHEMERAL"], "yes", job["job"])
                        else:
                            self.assert_safe(jobs)

    def test_manual_signing_without_a_runner_override_uses_the_release_label(self):
        inputs = {"dry_run": False, "force": True, "hosted_macos": False}
        _, jobs = run("workflow_dispatch", "refs/heads/main", inputs, {**VARS, "MAC_RUNNER": ""})
        macs = [job["runs_on"] for job in jobs if job["job"].startswith("build macos")]
        self.assertEqual(macs, ["horizon-release", "horizon-release"])

    def test_main_keeps_its_runner_signing_cache_and_release(self):
        for event, inputs in self.MAIN_RELEASES:
            with self.subTest(event=event):
                outputs, jobs = run(event, "refs/heads/main", inputs)
                self.assertEqual((outputs["main"], outputs["dry_run"]), ("true", "false"))
                by_name = {job["job"]: job for job in jobs}
                for leg in ("build macos", "build macos-x64"):
                    mac = by_name[leg]
                    self.assertEqual(mac["secrets"], BUILD_SECRETS)
                    names = [step["name"] for step in mac["steps"]]
                    if event != "workflow_dispatch":
                        # Nobody chose the signing Mac: a release never waits for one that may not be there.
                        self.assertEqual(mac["runs_on"], "macos-15")
                        self.assertNotIn("The signing keychain, unlocked", names)
                        continue
                    self.assertEqual(mac["runs_on"], VARS["MAC_RUNNER"])
                    self.assertIn("The signing keychain, unlocked", names)
                    self.assertIn("The signing keychain, locked again", names)
                    package = next(step for step in mac["steps"] if step["name"] == "Package")
                    self.assertEqual(package["env"]["MACOS_SIGN_IDENTITY"], VARS["MACOS_SIGN_IDENTITY"])
                self.assertTrue(any(saves_cache(step) for step in by_name["build linux"]["steps"]))
                self.assertEqual(by_name["sign"]["environment"], "release")
                self.assertTrue(SIGNING_SECRETS <= by_name["sign"]["secrets"])
                self.assertIn("Sign Windows binaries (SignPath)", [s["name"] for s in by_name["sign"]["steps"]])
                self.assertIn("Overlay signed Windows binaries", [s["name"] for s in by_name["release"]["steps"]])
                self.assertIn("Overlay signed Windows binaries", [s["name"] for s in by_name["publish"]["steps"]])
                # Notes and the signature check read only; only the tag and publish jobs write.
                self.assertEqual(by_name["release"]["writes"], set())
                publish = by_name["publish"]
                self.assertEqual(publish["writes"], {"contents"})
                self.assertEqual(publish["environment"], "release")
                self.assertTrue(any(PUBLISH.search(step["run"]) for step in publish["steps"]))
                self.assertEqual([job["job"] for job in jobs if job["writes"]], ["tag", "publish"])
                self.assert_writers_run_no_checkout(jobs)

    @unittest.skipUnless(bash_at_least(BASH, 4, 1), "the step ends on a failed [[ under set -e: needs bash 4.1")
    def test_the_release_takes_the_tag_made_before_the_build(self):
        # GitHub refuses the run's token a new tag, or a --target, on a commit whose workflow files differ from
        # main's: each job's script runs here against a `gh` that has that one rule.
        jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
        fake = """
            gh() {
              echo "$*" >> calls
              case "$*" in
                *"-X DELETE"*"/git/refs/tags/"*) rm tag ;;
                *"-X DELETE"*"/releases/7") rm draft ;;
                *"/git/refs -f"*) [[ ! -f tag && ! -f main-moved ]] && echo "${!#}" | cut -d= -f2 > tag ;;
                *"/git/ref/tags/"*) cat tag ;;
                *"/releases/tags/"*)
                  [[ -f api-down ]] && { echo "gh: Server Error (HTTP 502)" >&2; return 1; }
                  grep -qx "$TAG" releases || { echo "gh: Not Found (HTTP 404)" >&2; return 1; } ;;
                *"--paginate"*) if [[ -f draft ]]; then echo 7; fi ;;
                "release create"*) [[ -f tag && " $* " == *" --verify-tag "* && " $* " != *" --target "* ]] &&
                  echo "$3" >> releases ;;
              esac
            }
        """

        def script(job, folder):
            return subprocess.run([BASH, "-e", "-c", fake + jobs[job]["steps"][-1]["run"]], cwd=folder,
                                  env={**os.environ, "GH_REPO": "o/r", "TAG": "launcher@0.2.99", "HEAD": "c0ffee"},
                                  capture_output=True).returncode

        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            (folder / "notes").mkdir()
            (folder / "notes/title.txt").write_text("Horizon launcher 0.2.99")
            (folder / "releases").write_text("launcher@0.2.98\n")
            # A failed run gives the tag back.
            self.assertEqual(script("tag", folder), 0)
            self.assertEqual(script("untag", folder), 0)
            self.assertFalse((folder / "tag").exists())
            # A draft is not a release: the cancelled upload's goes, and the tag with it.
            self.assertEqual(script("tag", folder), 0)
            (folder / "draft").touch()
            self.assertEqual(script("untag", folder), 0)
            self.assertFalse((folder / "draft").exists())
            self.assertFalse((folder / "tag").exists())
            # No answer about the release: the job fails and the tag stays.
            self.assertEqual(script("tag", folder), 0)
            (folder / "api-down").touch()
            self.assertNotEqual(script("untag", folder), 0)
            self.assertTrue((folder / "tag").exists())
            (folder / "api-down").unlink()
            # main's workflows change while the build runs: the release goes out on the tag already there.
            (folder / "main-moved").touch()
            self.assertEqual(script("publish", folder), 0)
            self.assertIn("launcher@0.2.99", (folder / "releases").read_text().split())
            # A published release keeps its tag.
            self.assertEqual(script("untag", folder), 0)
            self.assertTrue((folder / "tag").exists())
            # A tag on another commit is never released, nor deleted.
            (folder / "tag").write_text("facade\n")
            (folder / "releases").write_text("launcher@0.2.98\n")
            self.assertNotEqual(script("publish", folder), 0)
            self.assertEqual(script("untag", folder), 0)
            self.assertEqual((folder / "tag").read_text(), "facade\n")

    def test_main_skips_signpath_when_organization_id_is_unset(self):
        variables = {**VARS, "SIGNPATH_ORGANIZATION_ID": ""}
        outputs, jobs = run("push", "refs/heads/main", None, variables)
        self.assertEqual((outputs["main"], outputs["dry_run"]), ("true", "false"))
        by_name = {job["job"]: job for job in jobs}
        self.assertNotIn("SIGNPATH_API_TOKEN", by_name["sign"]["secrets"])
        self.assertNotIn("Sign Windows binaries (SignPath)", [s["name"] for s in by_name["sign"]["steps"]])
        self.assertNotIn("Overlay signed Windows binaries", [s["name"] for s in by_name["release"]["steps"]])
        self.assertNotIn("Overlay signed Windows binaries", [s["name"] for s in by_name["publish"]["steps"]])

    def test_a_dry_run_cannot_replace_a_pending_release(self):
        group = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["concurrency"]["group"]

        def queue(event, dry_run):
            return Expressions({"github": {"ref": "refs/heads/main", "event_name": event},
                                "inputs": {"dry_run": dry_run}}).template(group)

        release = queue("push", False)
        self.assertEqual(queue("workflow_dispatch", False), release)
        self.assertNotEqual(queue("workflow_dispatch", True), release)

    def test_a_dry_run_on_main_builds_main_on_its_runner_and_publishes_nothing(self):
        inputs = {"dry_run": True, "force": False, "hosted_macos": False}
        outputs, jobs = run("workflow_dispatch", "refs/heads/main", inputs)
        self.assertEqual((outputs["main"], outputs["dry_run"]), ("true", "true"))
        by_name = {job["job"]: job for job in jobs}
        self.assertEqual(by_name["build macos"]["runs_on"], VARS["MAC_RUNNER"])
        self.assertFalse(any(job["secrets"] for job in jobs))
        self.assertEqual(by_name["sign"]["environment"], "")
        self.assertEqual(by_name["sign"]["secrets"] & SIGNING_SECRETS, set())
        self.assertNotIn("publish", by_name)
        self.assertEqual([job["job"] for job in jobs if job["writes"]], [])
        self.assertFalse(any(PUBLISH.search(step["run"]) for job in jobs for step in job["steps"]))

    def test_hosted_macos_keeps_the_release_gates(self):
        for dry_run in (True, False):
            with self.subTest(dry_run=dry_run):
                inputs = {"dry_run": dry_run, "force": False, "hosted_macos": False}
                regular_outputs, regular = run("workflow_dispatch", "refs/heads/main", inputs)
                outputs, hosted = run("workflow_dispatch", "refs/heads/main", {**inputs, "hosted_macos": True})
                self.assertEqual(regular_outputs["hosted_macos"], "false")
                self.assertEqual(outputs, {**regular_outputs, "hosted_macos": "true"})
                regular = {job["job"]: job for job in regular}
                hosted = {job["job"]: job for job in hosted}
                for job_name in ("build macos", "build macos-x64"):
                    normal_job = regular.pop(job_name)
                    mac = hosted.pop(job_name)
                    self.assertEqual(mac["runs_on"], "macos-15")
                    self.assertEqual(mac["environment"], "")
                    self.assertEqual(mac["writes"], set())
                    self.assertEqual(mac["secrets"], set() if dry_run else BUILD_SECRETS)
                    steps = {step["name"]: step for step in mac["steps"]}
                    normal_steps = {step["name"]: step for step in normal_job["steps"]}
                    self.assertNotIn("The launcher, compiled in its turn", steps)
                    self.assertFalse(any("keychain.sh" in step["run"] for step in mac["steps"]))
                    self.assertFalse(any(saves_cache(step) for step in mac["steps"]))
                    self.assertEqual(steps["Package"], {
                        **normal_steps["Package"], "env": {"MACOS_SIGN_IDENTITY": ""},
                    })
                self.assertEqual(hosted, regular)

    def test_macos_on_intel_moves_both_mac_legs(self):
        inputs = {"dry_run": False, "force": False, "hosted_macos": True}
        _, hosted = run("workflow_dispatch", "refs/heads/main", inputs)
        outputs, moved = run("workflow_dispatch", "refs/heads/main", {**inputs, "macos_on_intel": True})
        self.assertEqual(outputs["macos_on_intel"], "true")
        hosted = {job["job"]: job for job in hosted}
        moved = {job["job"]: job for job in moved}
        arm = moved.pop("build macos")
        self.assertEqual(arm["runs_on"], "macos-15-intel")
        toolchain = next(step for step in arm["steps"] if step["uses"].startswith("dtolnay/rust-toolchain@"))
        self.assertEqual(toolchain["with"]["targets"].strip(), "aarch64-apple-darwin")
        # The Intel launcher builds natively there, and still runs its checks.
        intel = moved.pop("build macos-x64")
        self.assertEqual(intel["runs_on"], "macos-15-intel")
        self.assertEqual(intel["env"]["ARM64_ON_INTEL"], "")
        regular_intel = hosted.pop("build macos-x64")
        self.assertEqual(regular_intel["runs_on"], "macos-15")
        self.assertEqual(intel["steps"], regular_intel["steps"])
        # decide builds the dispatched commit (test_macos_on_intel_releases_the_dispatched_commit); nothing else moves.
        for jobs in (moved, hosted):
            for step in jobs["decide"]["steps"]:
                step["env"].pop("HEAD_SHA", None)
        self.assertEqual(arm["env"]["BIN"], "target/aarch64-apple-darwin/release")
        self.assertEqual(arm["env"]["ARM64_ON_INTEL"], "yes")
        self.assertEqual(arm["secrets"], BUILD_SECRETS)
        self.assertEqual((arm["environment"], arm["writes"]), ("", set()))
        names = {step["name"] for step in arm["steps"]}
        # An Intel Mac can't run the arm64 launcher: no version check.
        self.assertNotIn("Smoke test", names)
        self.assertNotIn("The version is the release's", names)
        self.assertEqual(hosted.pop("build macos")["env"]["ARM64_ON_INTEL"], "")
        # Its smoke job asks for no Apple silicon runner either.
        smoke = moved.pop("smoke macos")
        self.assertEqual(smoke["runs_on"], "macos-15-intel")
        self.assertNotIn("Smoke test", [step["name"] for step in smoke["steps"]])
        self.assertEqual(hosted.pop("smoke macos")["runs_on"], "macos-15")
        # Nor do the tests: the Intel ones run, the arm64 ones only compile.
        for name, arm64 in (("test macos", "yes"), ("test macos-x64", "")):
            tests, regular = moved.pop(name), hosted.pop(name)
            self.assertEqual((tests["runs_on"], tests["env"]["ARM64_ON_INTEL"]), ("macos-15-intel", arm64))
            self.assertEqual((regular["runs_on"], regular["env"]["ARM64_ON_INTEL"]), ("blacksmith-12vcpu-macos-15", ""))
            self.assertIn("${ARM64_ON_INTEL:+--target aarch64-apple-darwin --no-run}",
                          next(step["run"] for step in tests["steps"] if step["name"].startswith("Test every")))
        self.assertEqual(moved, hosted)
        # Without hosted_macos, or off main, the input changes nothing.
        for event, ref, extra in (("workflow_dispatch", "refs/heads/main", {"hosted_macos": False}),
                                  ("workflow_dispatch", "refs/heads/some-branch", {"dry_run": True})):
            with self.subTest(ref=ref, extra=extra):
                outputs, jobs = run(event, ref, {**inputs, **extra, "macos_on_intel": True})
                self.assertEqual(outputs["macos_on_intel"], "false")
                mac = next(job for job in jobs if job["job"] == "build macos")
                self.assertNotEqual(mac["runs_on"], "macos-15-intel")

    def test_the_downloaded_game_never_runs_where_a_release_is_built(self):
        # `install latest` and the game it brings are downloaded code: a job of its own, on a hosted
        # machine with no signing secret, never one that packages or signs.
        for event, inputs in self.MAIN_RELEASES:
            _, jobs = run(event, "refs/heads/main", inputs)
            installs = [job for job in jobs if any("install latest" in step["run"] for step in job["steps"])]
            self.assertIn("smoke macos", [job["job"] for job in installs])
            for job in installs:
                where = job["job"]
                self.assertTrue(where.startswith("smoke "), where)
                self.assertTrue(job["hosted"], where)
                self.assertEqual((job["secrets"] - {"token"}, job["writes"]), (set(), set()), where)
                self.assertNotIn("Package", [step["name"] for step in job["steps"]], where)
        workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        self.assertIn("smoke", workflow["jobs"]["sign"]["needs"])

    def test_the_tests_run_on_every_platform_built_without_a_secret_and_hold_the_release(self):
        for event, inputs in self.MAIN_RELEASES:
            _, jobs = run(event, "refs/heads/main", inputs)
            legs = {job["job"].removeprefix("test "): job for job in jobs if job["job"].startswith("test ")}
            built = {job["job"].removeprefix("build ") for job in jobs if job["job"].startswith("build ")}
            self.assertEqual(set(legs), built)
            for name, job in legs.items():
                self.assertEqual((job["secrets"], job["writes"], job["hosted"]), (set(), set(), True), name)
                self.assertTrue(any("cargo test --release --locked" in step["run"] for step in job["steps"]), name)
        jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
        self.assertIn("test", jobs["sign"]["needs"])
        self.assertEqual(jobs["test"]["continue-on-error"], "${{ matrix.name == 'windows-arm64' }}")

    def test_a_windows_arm64_launcher_that_fails_its_tests_or_smoke_test_is_left_out(self):
        _, jobs = run("push", "refs/heads/main")
        jobs = {job["job"]: job for job in jobs}

        def script(job, step, folder):
            body = next(s["run"] for s in jobs[job]["steps"] if s["name"].startswith(step))
            subprocess.run([BASH, "-e", "-c", body], cwd=folder, check=True, capture_output=True)

        arm = ["horizon-launcher-setup-arm64.exe", "horizon-launcher-windows-arm64.zip"]
        x64 = ["horizon-launcher-windows-x86_64.zip"]
        for marks in (("tests", "smoke"), ("tests",), ("smoke",), ()):
            passed = len(marks) == 2
            with self.subTest(marks=marks), tempfile.TemporaryDirectory() as temporary:
                folder = Path(temporary)
                (folder / "dist").mkdir()
                (folder / "passed").mkdir()
                for name in arm + x64:
                    (folder / "dist" / name).touch()
                for mark in marks:
                    (folder / f"passed/{mark}-passed").touch()
                script("sign", "The Windows ARM64 launcher", folder)
                kept = sorted(path.name for path in (folder / "dist").iterdir())
                self.assertEqual(kept, sorted(x64 + arm * passed))
                # The later jobs download the build's files again, and go by what sign listed.
                (folder / "dist/SHA256SUMS").write_text("".join(f"00  {name}\n" for name in kept))
                for job, step in (("release", "The Windows ARM64 launcher"), ("publish", "Without the ARM64")):
                    for name in arm:
                        (folder / "dist" / name).touch()
                    script(job, step, folder)
                    left = sorted(path.name for path in (folder / "dist").iterdir())
                    self.assertEqual(left, sorted(["SHA256SUMS", *kept]), job)

    def test_macos_on_intel_releases_the_dispatched_commit(self):
        workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        decide = next(step for step in workflow["jobs"]["decide"]["steps"] if step.get("id") == "decide")
        github = {"event_name": "workflow_dispatch", "ref": "refs/heads/main", "sha": "c0ffee"}

        def released(inputs, event="workflow_dispatch"):
            ex = Expressions({"github": {**github, "event_name": event}, "inputs": inputs, "vars": VARS, "secrets": {},
                              "steps": {"mode": {"outputs": {"main": "true", "dry_run": "false"}}}})
            return ex.text(ex.template(decide["env"]["HEAD_SHA"])).strip()

        real = {"dry_run": False, "force": True, "hosted_macos": True}
        # Otherwise release_train.py picks main's newest commit with green checks (an empty HEAD_SHA).
        self.assertEqual(released(real), "")
        self.assertEqual(released({**real, "hosted_macos": False, "macos_on_intel": True}), "")
        self.assertEqual(released({**real, "macos_on_intel": True}), "c0ffee")
        self.assertEqual(released({}, event="schedule"), "")

    def test_the_homebrew_tap_follows_main_releases_only(self):
        _, main = run("push", "refs/heads/main")
        homebrew = next(job for job in main if job["job"] == "homebrew")
        self.assertEqual(homebrew["writes"], set())
        self.assertEqual(homebrew["environment"], "release")
        self.assertEqual(homebrew["secrets"], {"HOMEBREW_TAP_TOKEN"})
        steps = {step["name"]: step for step in homebrew["steps"]}
        update = steps["Update the Homebrew tap"]
        self.assertEqual(update["env"]["TAP_REPOSITORY"], "horizon-rust/homebrew-tap")
        self.assertIn("packaging/macos/homebrew-cask.sh update", update["run"])
        for event, ref, inputs in [
            ("workflow_dispatch", "refs/heads/main", {"dry_run": True, "force": False}),
            ("push", "refs/heads/some-branch", None),
        ]:
            with self.subTest(event=event, ref=ref):
                _, jobs = run(event, ref, inputs)
                self.assertFalse(any(job["job"] == "homebrew" for job in jobs))

    def test_the_workflow_has_no_other_way_in(self):
        workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        triggers = workflow.get("on", workflow.get(True))
        # A new trigger (tags, workflow_call, pull requests) needs its own cases above.
        self.assertEqual(set(triggers), {"push", "schedule", "workflow_dispatch"})
        self.assertEqual(set(triggers["push"]), {"branches", "paths"})
        inputs = triggers["workflow_dispatch"]["inputs"]
        self.assertEqual(set(inputs), {"dry_run", "force", "hosted_macos", "macos_on_intel"})
        for name, default in (("hosted_macos", True), ("macos_on_intel", False)):
            self.assertEqual(inputs[name]["type"], "boolean")
            self.assertIs(inputs[name]["default"], default)
        for job in workflow["jobs"].values():
            self.assertNotIn("uses", job, "a called workflow is not evaluated here")


if __name__ == "__main__":
    unittest.main()
