"""The patch report should survive missing pins, and skip irrelevant diffs."""
from collections import Counter
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from tests.symlinks import symlink_or_skip
from tools.ci import patch_impact as impact


class PatchImpactTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)

    @unittest.skipUnless(sys.platform == "linux", "the advisory runs on Linux")
    def test_an_expired_index_stops_the_writer_before_cleanup(self):
        import os
        import select

        # The pipe closes only when the child that writes the index exits.
        pipe = self.work / "writer"
        os.mkfifo(pipe)
        script = """
import os, signal, sys
if os.fork() == 0:
    with open(sys.argv[2], "wb", buffering=0) as writer:
        writer.write(b"started")
        signal.alarm(5)
        signal.pause()
else:
    os.wait()
"""
        with os.fdopen(os.open(pipe, os.O_RDONLY | os.O_NONBLOCK), "rb", buffering=0) as reader:
            with patch.object(impact, "COMPARE", [sys.executable, "-c", script]):
                with self.assertRaises(subprocess.TimeoutExpired):
                    impact.index(self.work, pipe, timeout=1)
            self.assertEqual(reader.read(7), b"started")
            self.assertTrue(select.select([reader], [], [], 1)[0], "the writer kept running")
            self.assertEqual(reader.read(1), b"")

    def test_slow_pins_cannot_spend_the_budget_of_later_stages(self):
        # The first fetch spends the remaining time. An already cached, less
        # common pin must still be compared, and a partial index must stay out.
        cache = self.work / "cache"
        (cache / "pins" / "third").mkdir(parents=True)
        (cache / "pins" / "third" / "index.json").write_text("{}")
        symlink_or_skip(self.work / "link", cache, target_is_directory=True)  # as `prepare_pins` links each pin
        clock = [0]

        def slow(pin, dest, version, deadline):
            dest.mkdir()
            (dest / "index.json").write_text("partial")
            clock[0] += 500
            raise subprocess.TimeoutExpired("index", 500)

        with patch.object(impact, "fetch_pin", slow), patch.object(impact.time, "monotonic", lambda: clock[0]):
            impact.prepare_pins(Counter(first=5, second=4, third=3), self.work, "26.4.1")
        self.assertEqual(clock[0], 500)
        self.assertEqual([p.name for p in (self.work / "pins").iterdir()], ["third"])
        self.assertFalse((cache / "pins" / "first").exists())

    def test_cached_packages_are_verified_again_and_read_without_a_network(self):
        packages = self.work / "cache/packages"
        packages.mkdir(parents=True)
        archive = self.work / "mod.zip"
        pin = "a" * 40
        with zipfile.ZipFile(archive, "w") as bundle:
            bundle.writestr("horizon-mod.toml", f"[native]\ngame='26.4.1'\nhorizon='{pin}'\n[[native.mixin]]")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        archive.rename(packages / (digest + ".hmod"))
        (packages / ("b" * 64 + ".hmod")).write_bytes((packages / (digest + ".hmod")).read_bytes())
        mods = [{"url": "https://github.com/test/mod", "sha256": sha} for sha in [digest, "b" * 64]]
        with patch.object(impact.mod_impact, "packages", return_value=mods), \
                patch("urllib.request.urlopen", side_effect=OSError):
            self.assertEqual(impact.collect(None, self.work, "26.4.1"), 1)
        self.assertEqual([p.stem for p in (self.work / "mods").iterdir()], [digest])

    def test_unchanged_indexes_skip_the_registry(self):
        with patch.object(impact, "sources"), patch.object(impact, "game", return_value="26.4.1"), \
                patch.object(impact, "index", lambda root, dest: dest.write_bytes(b"same")):
            self.assertFalse(impact.scope(self.work))


if __name__ == "__main__":
    unittest.main()
