"""Exercise the gate verdict with a real scratch parity subprocess."""

import argparse
import contextlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from tools import gate, supervise


WORKER = """
import json
import os
from pathlib import Path
import sys

report = Path(".local/parity-runner/last-run.json")
report.parent.mkdir(parents=True, exist_ok=True)
report.write_text(json.dumps({
    "run": os.environ["PARITY_RUN_ID"],
    "failed": json.loads(sys.argv[2]),
}), encoding="utf-8")
raise SystemExit(int(sys.argv[1]))
"""


class GateRunnerStatusTests(unittest.TestCase):
    def test_completion_report_does_not_hide_unexpected_runner_exit(self):
        cases = [
            (0, [], 0),
            (1, ["known#1"], 0),
            (1, ["unknown"], 1),
            (1, [], 1),
            (2, [], 1),
            (2, ["known#1"], 1),
        ]
        for runner_status, failures, expected in cases:
            with self.subTest(runner_status=runner_status, failures=failures), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                result = root / ".local/gate.json"
                command = [sys.executable, "-c", WORKER, str(runner_status), json.dumps(failures)]
                with mock.patch.object(gate, "ROOT", root), \
                        mock.patch.object(gate, "RESULT", result), \
                        mock.patch.object(gate, "head", return_value="fixture"), \
                        mock.patch.object(gate, "steps", return_value=[("vanilla harnesses", command)]), \
                        mock.patch.object(sys, "argv", ["gate.py", "--known-failures", "known"]), \
                        contextlib.redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(gate.main(), expected, output.getvalue())
                report = json.loads(result.read_text(encoding="utf-8"))
                self.assertEqual(report["passed"], expected == 0)
                if runner_status != 0 and (runner_status != 1 or not failures):
                    self.assertIn(f"runner exited with status {runner_status}", output.getvalue())

    def test_gate_records_the_final_worktree_and_flags_changes_in_status(self):
        git = ["git", "-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgSign=false"]
        edit = "from pathlib import Path; Path('tracked').write_text('edited')"
        cases = [
            ("clean", [*git, "status", "--porcelain"], 0, False),
            ("edit", [sys.executable, "-c", edit], 0, True),
            ("failed edit", [sys.executable, "-c", edit + "; raise SystemExit(1)"], 1, True),
            ("new commit", [*git, "commit", "--allow-empty", "-m", "advance"], 0, False),
        ]
        for name, command, status, dirty in cases:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                (root / ".gitignore").write_text(".local/\n")
                (root / "tracked").write_text("initial")
                for args in (["init", "-q", "-b", "base"], ["add", "."], ["commit", "-qm", "start"]):
                    subprocess.run([*git, *args], cwd=root, check=True, capture_output=True)
                result = root / ".local/gate.json"
                with mock.patch.object(gate, "ROOT", root), mock.patch.object(gate, "RESULT", result), \
                        mock.patch.object(gate, "steps", return_value=[("fixture", command)]), \
                        mock.patch.object(sys, "argv", ["gate.py", "--quick"]), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(gate.main(), status)
                report = json.loads(result.read_text())
                self.assertEqual(report["passed"], status == 0)
                self.assertEqual(report["final_dirty"], dirty)
                self.assertEqual(report["dirty"], name != "clean")  # Earlier supervisors only know this flag.
                current = subprocess.check_output([*git, "rev-parse", "HEAD"], cwd=root, text=True).strip()
                self.assertEqual(report["commit"], current)

                def status_line():
                    with mock.patch.object(supervise, "ROOT", root), contextlib.redirect_stdout(io.StringIO()) as output:
                        supervise.status(argparse.Namespace(base="base", push_to="integration"))
                    return output.getvalue()

                line = status_line()
                self.assertEqual("changed during run" in line, name != "clean")
                if name == "new commit":
                    self.assertNotIn("older commit", line)
                    subprocess.run([*git, "commit", "-qm", "later", "--allow-empty"], cwd=root, check=True)
                    later = status_line()
                    self.assertIn("older commit", later)
                    self.assertIn("changed during run", later)
