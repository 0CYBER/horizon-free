"""Exercise cancellation decisions using the workflow's shell step and fake GitHub responses."""

import os
import shutil
import subprocess
import unittest

if __package__:
    from .test_windows_signing_workflow import load
    from .environment import workflow_bash
else:
    from test_windows_signing_workflow import load
    from environment import workflow_bash


class CancelOnClose(unittest.TestCase):
    @unittest.skipUnless(workflow_bash() and shutil.which("jq"), "requires Bash and jq")
    def test_cancels_only_the_closed_pull_requests_runs(self):
        script = load("cancel-on-close.yml")["jobs"]["cancel"]["steps"][0]["run"]
        fake_gh = r"""
gh() {
    case "$*" in
        *"/pulls/1/commits "*) echo '[{"sha":"old"},{"sha":"shared"},{"sha":"last"}]' ;;
        *"/pulls/2/commits "*) echo '[{"sha":"shared"},{"sha":"other"}]' ;;
        *"/pulls "*) cat <<'JSON'
[
  {"number":1,"head":{"sha":"last"},"created_at":"2026-12-01T00:00:00Z"},
  {"number":2,"head":{"sha":"other"},"created_at":"2026-12-01T00:00:00Z"},
  {"number":3,"head":{"sha":"last"},"created_at":"2026-12-03T00:00:00Z"}
]
JSON
        ;;
        *"/actions/runs "*"status=queued"*) jq -nc '
          def run($id; $sha; $prs; $when):
            {id: $id, head_sha: $sha, pull_requests: ($prs | map({number: .})),
             head_repository: {full_name: "fork/horizon"}, created_at: $when};
          "2026-12-02T00:00:00Z" as $closed |
          {workflow_runs: [
            run(11; "old"; []; $closed),
            run(12; "last"; []; "2026-12-03T01:00:00Z"),
            run(13; "last"; [2]; $closed),
            run(14; "shared"; []; $closed),
            run(15; "unknown"; [1]; $closed),
            run(16; "last"; []; $closed),
            run(17; "old"; []; "2026-11-30T00:00:00Z")
          ]}
        ' ;;
        *"/actions/runs "*) echo '{"workflow_runs":[]}' ;;
        "run cancel "*) printf '%s\n' "$5" ;;
        *) printf 'Unexpected gh call: %s\n' "$*" >&2; return 1 ;;
    esac
}
"""
        result = subprocess.run(
            [workflow_bash(), "-c", fake_gh + script],
            env=dict(os.environ, REPO="horizon-rust/horizon", BRANCH="topic", HEAD_REPO="fork/horizon",
                     PR_NUMBER="1", HEAD_SHA="last", OPENED_AT="2026-12-01T00:00:00Z",
                     CLOSED_AT="2026-12-02T00:00:00Z"),
            capture_output=True, text=True, timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), ["11", "15", "16"])
