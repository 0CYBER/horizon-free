"""Regression tests for the data-pack upgrade fidelity harness: its log scan and what it calls a pass."""
import contextlib
import io
from pathlib import Path
import tempfile
import threading
import unittest
from unittest import mock

from tools import datapack_upgrade_fidelity as fidelity


class ErrorsPatternTests(unittest.TestCase):
    def test_benign_chat_is_not_a_pack_error(self):
        # A player chat echo merely contains the words "Missing"/"No key"; it is not a
        # data-pack or registry diagnostic, so it must never become a fatal problem.
        for line in ("<Steve> Missing key", "<Alex> No key for that",
                     "[20:15:30] [Server thread/INFO]: <Steve> Missing key"):
            with self.subTest(line=line):
                self.assertIsNone(fidelity.ERRORS.search(line))

    def test_real_pack_errors_still_match(self):
        for line in ("[Server] Failed to load datapacks",
                     "Missing key minecraft:foo",
                     "[20:15:30] [Server thread/ERROR]: Missing key minecraft:foo",
                     "[20:15:30] [Server thread/ERROR]: No key type in registry",
                     "Unknown registry key minecraft:missing",
                     "Errors in registry minecraft:predicate"):
            with self.subTest(line=line):
                self.assertIsNotNone(fidelity.ERRORS.search(line))


def chunk(status="minecraft:full", block="minecraft:stone", sections=(0,)):
    return {"Status": status, "sections": [{"Y": y, "block_states": {"palette": [block]}} for y in sections]}


class Server:
    """A server that logs an error while it generates, among the lines of a poll that is then dropped."""
    def __init__(self, *_):
        self.output = threading.Condition()
        self.lines = ['[Server/INFO]: Done (1.0s)! For help, type "help"']
        self.polls = 0

    def wait_for(self, pattern, timeout):
        if "poll" in pattern:
            self.polls += 1
            if self.polls == 1:
                self.lines += ["[Server/ERROR]: Failed to load structure x", "[Server/INFO]: [Server] unloaded"]

    def console(self, _):
        pass

    def stop(self):
        pass


class VerdictTests(unittest.TestCase):
    def compare(self, old, new, *arguments, problems=()):
        """The exit code and the output for worlds whose one region holds `old` and `new` at chunk 0,0."""
        def region(path):
            return {(0, 0): old if "26.2" in path.parts else new}
        out = io.StringIO()
        with mock.patch.object(fidelity, "run_server", return_value=list(problems)), \
                mock.patch.object(fidelity.anvil_dump, "region_chunks", side_effect=region), \
                mock.patch.object(Path, "exists", return_value=True), \
                mock.patch("sys.argv", ["fidelity", "--site", "0,0", "--radius", "0", *arguments]), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            try:
                fidelity.main()
            except SystemExit as stop:
                return stop.code, out.getvalue()
        return 0, out.getvalue()

    def test_generated_chunks_are_compared(self):
        code, out = self.compare(chunk(), chunk())
        self.assertEqual(code, 0, out)
        self.assertIn("compared 4096 blocks in 1 chunks (0 missing): 0 differ", out)
        # What differs is the harness's result, not its failure.
        code, out = self.compare(chunk(), chunk(block="minecraft:dirt"))
        self.assertEqual(code, 0, out)
        self.assertIn("4096 differ", out)

    def test_a_chunk_that_is_not_generated_is_missing(self):
        for name, unfinished in [("empty", chunk("minecraft:empty", sections=())), ("carvers", chunk("minecraft:carvers")),
                                 ("no status", {"sections": []}), ("no sections", chunk(sections=()))]:
            for old, new in [(unfinished, chunk()), (chunk(), unfinished), (unfinished, unfinished)]:
                with self.subTest(name):
                    code, out = self.compare(old, new)
                    self.assertEqual(code, 1, out)
                    self.assertIn("(1 missing)", out)

    def test_a_negative_radius_is_refused(self):
        code, out = self.compare(chunk(), chunk(), "--radius", "-1")
        self.assertEqual(code, 2, out)
        self.assertIn("no chunk to compare", out)

    def test_a_section_saved_twice_is_an_error(self):
        with self.assertRaisesRegex(ValueError, "section 3 twice"):
            self.compare(chunk(sections=(3, 3)), chunk())

    def test_an_error_logged_while_generating_is_a_problem(self):
        with tempfile.TemporaryDirectory() as root, mock.patch.object(fidelity, "Server", Server), \
                mock.patch.object(fidelity.time, "sleep"):
            problems = fidelity.run_server("26.2", Path(root) / "server", "1", None, [(0, 0)])
        self.assertEqual(problems, ["[Server/ERROR]: Failed to load structure x"])


if __name__ == "__main__":
    unittest.main()
