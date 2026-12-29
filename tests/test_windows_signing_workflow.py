"""windows-signing.yml: SignPath's rules for the run, who holds its token, and that it builds what launcher.yml does."""
import re
import shlex
import sys
import unittest
from pathlib import Path

if __package__:
    from .test_launcher_workflow import Expressions
else:
    from test_launcher_workflow import Expressions

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml  # noqa: E402

GITHUB_HOSTED = re.compile(r"(ubuntu|windows)-(latest|\d+\.\d+|\d+|11-vs\d+-arm)")


def load(name):
    return yaml.safe_load((ROOT / ".github/workflows" / name).read_text(encoding="utf-8"))


def windows_builds(workflow):
    """What each Windows leg of `build` compiles with and checks, as GitHub would evaluate it on main."""
    job, legs = workflow["jobs"]["build"], {}
    for entry in job["strategy"]["matrix"]["include"]:
        if not entry["name"].startswith("windows"):
            continue
        ex = Expressions({
            "matrix": entry, "vars": {"HORIZON_MSA_CLIENT_ID": "client"}, "secrets": {}, "inputs": {},
            "github": {"event_name": "workflow_dispatch", "ref": "refs/heads/main"},
            "runner": {"os": "Windows", "environment": "github-hosted"},
            "needs": {"decide": {"outputs": {"version": "0.2.99", "tag": "launcher@0.2.99", "main": "true",
                                             "dry_run": "true", "hosted_macos": "true", "macos_on_intel": "false"}}}})
        env = {key: ex.template(value) for key, value in job["env"].items()}
        steps = [step for step in job["steps"] if ex.condition(step.get("if"))]
        # Bash's ${NAME:+...} parts are for macOS only, and one check goes through a variable.
        scripts = [re.sub(r"\$\{\w+:\+.*?\}(?=\s|$)", "", ex.template(step["run"])).replace('"$file"', '"$BIN/horizon-launcher.exe"')
                   for step in steps if "run" in step]
        toolchain = next(step for step in steps if "rust-toolchain" in step.get("uses", ""))
        legs[entry["name"]] = {
            "runs_on": ex.template(job["runs-on"]).strip(),
            "env": {key: str(env[key]).strip() for key in (
                "RUSTFLAGS", "BIN", "HORIZON_MSA_CLIENT_ID", "HORIZON_LAUNCHER_VERSION", "HORIZON_LAUNCHER_TAG")},
            "cargo": [line.split() for script in scripts for line in re.findall(r"^cargo .*", script, re.M)],
            "checks": {command.strip() for script in scripts
                       for command in re.findall(r"python \.\./tools/[^;\n]*", script)},
            "toolchain": (toolchain["uses"], {key: ex.template(value).strip() for key, value in toolchain["with"].items()}),
        }
    return legs


class WindowsSigning(unittest.TestCase):
    def setUp(self):
        self.workflow = load("windows-signing.yml")

    def test_the_windows_launchers_are_built_as_the_release_builds_them(self):
        ours, released = windows_builds(self.workflow), windows_builds(load("launcher.yml"))
        self.assertEqual(set(ours), {"windows", "windows-arm64"})
        self.assertEqual(ours, released)
        for name, leg in ours.items():
            self.assertEqual((len(leg["cargo"]), len(leg["checks"])), (1, 3), name)

    def test_every_job_runs_on_a_github_hosted_runner(self):
        # SignPath refuses the request otherwise.
        for name, job in self.workflow["jobs"].items():
            self.assertNotIn("uses", job, name)
            for entry in (job.get("strategy") or {}).get("matrix", {}).get("include", [{}]):
                runner = Expressions({"matrix": entry}).template(job["runs-on"])
                self.assertRegex(runner, rf"^{GITHUB_HOSTED.pattern}$", name)

    def test_only_a_job_without_repository_code_holds_the_token(self):
        self.assertEqual(self.workflow["permissions"], {"contents": "read"})
        self.assertNotIn("secrets", repr({k: v for k, v in self.workflow.items() if k != "jobs"}))
        for name, job in self.workflow["jobs"].items():
            self.assertNotIn("write", (job.get("permissions") or {}).values(), name)
            if name != "sign":
                self.assertNotIn("secrets", repr(job), name)
                self.assertNotIn("environment", job, name)
        sign = self.workflow["jobs"]["sign"]
        self.assertEqual(sign["environment"], "windows-signing")
        self.assertFalse(any(step.get("uses", "").startswith(("actions/checkout@", "./")) for step in sign["steps"]))
        holders = [step for step in sign["steps"] if "secrets" in repr(step)]
        self.assertEqual([step["uses"].split("@")[0] for step in holders],
                         ["SignPath/github-action-submit-signing-request"])

    def test_the_package_zip_holds_the_launcher_at_its_root(self):
        # Release ZIPs hold a bare horizon-launcher.exe (launcher.yml archives from inside dist/);
        # archiving "./$EXE" from the root would store the nested signed/<arch>/ path instead.
        step = next(step for step in self.workflow["jobs"]["package"]["steps"] if "ZIP" in step.get("name", ""))
        script = step["run"]
        self.assertRegex(
            script,
            r'\(cd "signed/\$\{\{ matrix\.pe_arch \}\}" && 7z a "[^"]*\$\{\{ matrix\.asset \}\}" horizon-launcher\.exe\)')
        archive = next(line for line in script.splitlines() if "7z a" in line)
        self.assertNotIn("$EXE", archive)
        # The check must preserve paths (7z x), not flat-extract (7z e), which would mask a nested entry.
        self.assertNotRegex(script, r"\b7z e\b")
        self.assertRegex(script, r"\b7z x\b[^\n]*\$\{\{ matrix\.asset \}\}")
        self.assertIn("cmp check/horizon-launcher.exe", script)

    def test_it_only_signs_with_the_test_certificate_by_hand(self):
        self.assertEqual(set(self.workflow.get("on", self.workflow.get(True))), {"workflow_dispatch"})
        request = next(step for step in self.workflow["jobs"]["sign"]["steps"] if step.get("id") == "signpath")
        self.assertEqual(request["with"]["signing-policy-slug"], "test-signing")

    def test_package_compares_each_signed_launcher_to_its_build_before_running_it(self):
        job = self.workflow["jobs"]["package"]
        for leg in job["strategy"]["matrix"]["include"]:
            ex = Expressions({"matrix": leg})
            arch = leg["pe_arch"]
            steps = [step for step in job["steps"] if ex.condition(step.get("if"))]
            execute = next(i for i, step in enumerate(steps) if "check_windows_launcher.ps1" in step.get("run", ""))
            before = steps[:execute]
            compare = next(i for i, step in enumerate(before) if "--signed-from" in step.get("run", ""))
            downloads = {ex.template(step["with"]["name"]): step["with"]["path"] for step in before[:compare]
                         if step.get("uses", "").startswith("actions/download-artifact@")}
            original = f'{downloads[f"unsigned-{arch}"]}/{arch}/horizon-launcher.exe'
            signed = f'{downloads["windows-signed"]}/{arch}/horizon-launcher.exe'
            self.assertEqual(ex.template(job["env"]["EXE"]), signed)
            command = shlex.split(ex.template(before[compare]["run"]))
            self.assertEqual(command, ["python", "tools/check_pe_arch.py", arch, "$EXE", "--signed-from", original])


if __name__ == "__main__":
    unittest.main()
