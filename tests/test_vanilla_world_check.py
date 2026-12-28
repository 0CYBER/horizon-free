"""Exercise the server check's real stdin, log pump and exit handling without game data."""
from contextlib import redirect_stderr, redirect_stdout
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from tools import vanilla_world_check


SERVER = """print('Done (1.0s)!')
assert input() == 'stop'
print('saving world')
"""


class WorldCheckTests(unittest.TestCase):
    def check_server(self, script, *arguments):
        popen = subprocess.Popen

        def launch_server(command, **kwargs):
            return popen([sys.executable, '-u', '-c', script], **kwargs)

        with tempfile.TemporaryDirectory() as root:
            argv = ['vanilla_world_check.py', '--dir', root, '--jar', 'server.jar',
                    '--port', '12345', '--wait-after', '0', '--timeout', '2', *arguments]
            output = io.StringIO()
            with patch.object(sys, 'argv', argv), patch.object(subprocess, 'Popen', launch_server), \
                    redirect_stdout(output), redirect_stderr(output):
                status = vanilla_world_check.main()
            return status, output.getvalue(), (Path(root) / 'check.log').read_text(encoding='utf-8')

    def test_clean_stop_drains_the_log(self):
        status, output, log = self.check_server(SERVER + "print('saved')")
        self.assertEqual(status, 0, output)
        self.assertTrue(log.endswith("saving world\nsaved\n"))

    def test_nonzero_exit_without_suspicious_log_lines_fails(self):
        status, output, log = self.check_server(SERVER + 'raise SystemExit(3)')
        self.assertEqual(status, 1, output)
        self.assertIn('status 3', output)
        self.assertIn('saving world', log)

    def test_stalled_stop_fails_and_preserves_the_log(self):
        status, output, log = self.check_server(SERVER + 'import threading\nthreading.Event().wait(30)')
        self.assertEqual(status, 1, output)
        self.assertIn('timed out', output)
        self.assertIn('saving world', log)

    def test_closed_console_fails_without_losing_the_log(self):
        status, output, log = self.check_server(
            "import os, threading\nos.close(0)\nprint('Done (1.0s)!')\n"
            "threading.Event().wait(0.5)\nraise SystemExit(0)\n")
        self.assertEqual(status, 1, output)
        self.assertIn('could not send stop', output)
        self.assertIn('Done (1.0s)!', log)

    def test_suspicious_last_line_still_fails_after_zero_exit(self):
        status, output, log = self.check_server(SERVER + "print('ERROR saving chunk')")
        self.assertEqual(status, 1, output)
        self.assertIn('ERROR saving chunk', output)
        self.assertTrue(log.endswith('ERROR saving chunk\n'))

    def test_log_after_a_byte_that_is_not_utf_8_is_checked(self):
        status, output, log = self.check_server(
            SERVER + "import sys\nsys.stdout.buffer.write(b'\\xff bad\\nERROR saving chunk\\n')")
        self.assertEqual(status, 1, output)
        self.assertIn('ERROR saving chunk', output)
        self.assertTrue(log.endswith('\ufffd bad\nERROR saving chunk\n'), log)

    def test_server_that_ends_before_a_command_fails_and_preserves_the_log(self):
        status, output, log = self.check_server(
            "import os, threading\nos.close(0)\nprint('Done (1.0s)!')\nthreading.Event().wait(0.5)\n",
            '--command', 'save-all')
        self.assertEqual(status, 1, output)
        self.assertIn("could not send 'save-all'", output)
        self.assertIn('Done (1.0s)!', log)
