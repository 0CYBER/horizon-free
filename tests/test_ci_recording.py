"""The stored recordings of the Nightly's tuned builds (tools/ci/recording.py): whatever is wrong with one, the build is a
normal one and never uses it."""
import contextlib
import datetime as dt
import hashlib
import http.client
import io
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools.ci import recording

COUNTS = b"counts of the game " * 1000
MADE = dt.date(2026, 12, 28)


class RecordingTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        play = self.folder / "play.profdata"
        play.write_bytes(COUNTS)
        packed, entry = recording.pack("linux", play, "a" * 40, "1.99.1", MADE)
        self.stored = {"linux": entry}
        self.assets = {recording.RELEASE + packed.name: packed.read_bytes()}
        self.out = self.folder / "fetched.profdata"

    def fetch(self, system="linux", rust="1.99.1", today=MADE, manifest=None):
        def download(url):
            asset = self.assets.get(url, OSError("404"))
            if isinstance(asset, Exception):
                raise asset
            return asset
        file = self.folder / "recordings.json"
        file.write_text(json.dumps(self.stored) if manifest is None else manifest, encoding="utf-8")
        said = io.StringIO()
        with mock.patch.object(recording, "download", download), contextlib.redirect_stdout(said):
            problem = recording.fetch(system, self.out, file, rust, today)
        return problem, said.getvalue()

    def test_a_packed_recording_comes_back_as_it_was(self):
        problem, _ = self.fetch()
        self.assertIsNone(problem)
        self.assertEqual(self.out.read_bytes(), COUNTS)

    def test_a_recording_older_than_a_week_is_used_with_a_warning(self):
        for days, warned in ((7, False), (8, True)):
            with self.subTest(days=days):
                problem, said = self.fetch(today=MADE + dt.timedelta(days=days))
                self.assertIsNone(problem)
                self.assertTrue(self.out.exists())
                self.assertEqual("::warning::" in said, warned)

    def test_a_missing_or_wrong_one_leaves_no_file_not_even_an_earlier_one(self):
        url, = self.assets
        good, entry, broken = self.assets[url], self.stored["linux"], b"no xz file"
        for name, asset, entry_now, how in (
                ("none is stored", good, entry, {"system": "windows"}),
                ("another Rust", good, entry, {"rust": "2.0.0"}),
                ("no download", OSError("404"), entry, {}),
                ("a download that ends early", http.client.IncompleteRead(b"x"), entry, {}),
                ("other content", good + b"x", entry, {}),
                ("the named file, but no xz", broken, {**entry, "sha256": hashlib.sha256(broken).hexdigest()}, {}),
                ("a missing key", good, {"rust": "1.99.1"}, {}),
                ("a wrong date", good, {**entry, "made": "yesterday"}, {}),
                ("a wrong type", good, "linux.xz", {}),
                ("no JSON", good, entry, {"manifest": "{"}),
                ("a list", good, entry, {"manifest": "[]"})):
            with self.subTest(name):
                self.assets[url], self.stored["linux"] = asset, entry_now
                self.out.write_bytes(b"an earlier one")
                problem, _ = self.fetch(**how)
                self.assertTrue(problem)
                self.assertFalse(self.out.exists())

    def test_the_workflow_hears_of_a_usable_recording_only(self):
        outputs = self.folder / "outputs"
        for problem, heard in ((None, "usable=true\n"), ("no recording is stored", "")):
            with self.subTest(problem=problem):
                outputs.write_text("", encoding="utf-8")
                with mock.patch.object(recording, "fetch", return_value=problem), \
                        mock.patch.dict(os.environ, GITHUB_OUTPUT=str(outputs)), \
                        mock.patch("sys.argv", ["recording.py", "fetch", "linux", str(self.out)]), \
                        contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(recording.main(), 0)
                self.assertEqual(outputs.read_text(encoding="utf-8"), heard)


if __name__ == "__main__":
    unittest.main()
