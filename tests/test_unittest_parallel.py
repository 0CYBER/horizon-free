"""Regression: a forked test module runs the atexit handlers the subprocess path would."""
import os
from pathlib import Path
import subprocess
import sys
import textwrap
import unittest

ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(hasattr(os, "fork"), "needs fork")
class ForkedChildExitTests(unittest.TestCase):
    def test_child_runs_atexit_handlers_before_exiting(self):
        # A module that made scratch folders through tools.lab leaves them behind if the child's
        # os._exit skips atexit; the handler here stands in for that cleanup.
        script = textwrap.dedent(
            """
            import atexit, os, sys, tempfile
            sys.path.insert(0, "tools/ci")
            import unittest_parallel
            read, write = os.pipe()
            atexit.register(lambda: os.write(write, b"ran"))
            output = tempfile.TemporaryFile(mode="w+")
            pid = os.fork()
            if pid == 0:
                unittest_parallel.child("no_such_module", output)
            os.close(write)
            os.waitpid(pid, 0)
            sys.exit(0 if os.read(read, 3) == b"ran" else 1)
            """
        )
        result = subprocess.run(
            [sys.executable, "-c", script], cwd=ROOT, capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
