"""Exercise the advisory report with local GitHub responses."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from tests.environment import bash_runs, workflow_bash

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml

BASH = workflow_bash()
WORKFLOW = ROOT / ".github/workflows/codeowners-report.yml"


@unittest.skipUnless(bash_runs(BASH, "jq --version"), "needs bash and jq")
class CodeownersReportTests(unittest.TestCase):
    def report(self, game='{"errors":[]}', registry='{"errors":[]}'):
        script = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["report"]["steps"][0]["run"]
        curl = r"""
curl() {
  case "$*" in
    *horizon-rust/horizon/codeowners/errors*) data=$GAME ;;
    *horizon-rust/horizon-mods/codeowners/errors*) data=$REGISTRY ;;
    *) return 22 ;;
  esac
  [[ "$data" != "curl-error" ]] || return 22
  printf '%s' "$data"
}
"""
        with tempfile.TemporaryDirectory() as work:
            result = subprocess.run([BASH, "-eo", "pipefail", "-c", curl + script], cwd=work,
                                    env=dict(os.environ, GAME=game, REGISTRY=registry, GITHUB_STEP_SUMMARY="summary"),
                                    capture_output=True, encoding="utf-8")
            return result.returncode, (Path(work) / "summary").read_text(encoding="utf-8")

    def test_bad_owner_names_the_repository_and_line(self):
        self.assertEqual(self.report()[0], 0)
        code, summary = self.report(registry='{"errors":[{"kind":"Unknown owner","line":8}]}')
        self.assertEqual(code, 1)
        self.assertIn("Unknown owner", summary.split("horizon-mods]")[1])
        self.assertIn("Line 8", summary)

    def test_unavailable_validation_still_checks_the_other_repository(self):
        for game in ("curl-error", '{"message":"unavailable"}'):
            code, summary = self.report(game=game)
            self.assertEqual(code, 1)
            self.assertIn("unavailable", summary)
            self.assertIn("no errors", summary.split("horizon-mods]")[1])

    def test_empty_registry_response_cannot_reuse_clean_game_result(self):
        code, summary = self.report(registry="")
        self.assertEqual(code, 1)
        game, registry = summary.split("horizon-mods]")
        self.assertIn("no errors", game)
        self.assertIn("unavailable", registry)
