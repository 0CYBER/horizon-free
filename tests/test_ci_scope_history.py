from pathlib import Path
import os
import subprocess
import tempfile
import unittest

from tools.ci.scope_history import needs_history


class ScopeHistoryTests(unittest.TestCase):
    def test_require_history_only_for_missing_or_truncated_ranges(self):
        with tempfile.TemporaryDirectory() as scratch:
            old = Path.cwd()
            try:
                os.chdir(scratch)

                def git(*args):
                    return subprocess.check_output(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.org",
                                                    *args], input="", text=True).strip()

                git("init", "--quiet")
                tree = git("mktree")
                base = git("commit-tree", tree, "-m", "root")
                side = git("commit-tree", tree, "-p", base, "-m", "side")
                tip = git("commit-tree", tree, "-p", base, "-p", side, "-m", "merge")
                Path(".git/shallow").write_text(base + "\n")
                self.assertFalse(needs_history(base, tip))
                self.assertTrue(needs_history("a" * 40, tip))
                Path(".git/shallow").write_text(side + "\n")
                self.assertTrue(needs_history(base, tip))
            finally:
                os.chdir(old)
