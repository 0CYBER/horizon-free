"""One scheduled driver can check a second harness's cases without losing its public name."""
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

from tools import parity, test_text_display_transform_parity as transform


class AliasTests(unittest.TestCase):
    def test_selection_and_repeats_follow_the_combined_driver(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "tools").mkdir()
            phase = "tools/test_metadata_parity.py"
            (root / phase).write_text('PARITY_ALIAS = "matrices"\n')
            (root / "tools/test_matrices_parity.py").touch()
            (root / "tools/test_unrelated_parity.py").touch()
            state = root / "state.json"
            state.write_text(json.dumps({"harnesses": {
                "metadata": {"status": "fail"},
                "matrices": {"dependencies": ["mods/horizon/src/test/Metadata.java"]},
                "unrelated": {"dependencies": []}}, "hashes": {}}))
            changed = root / "changed"
            changed.write_text(phase + "\n")

            def listed(*args):
                with mock.patch.object(sys, "argv", ["parity.py", "--list", *args]), redirect_stdout(StringIO()) as out:
                    self.assertEqual(parity.main(), 0)
                    return out.getvalue().splitlines()

            with mock.patch.multiple(parity, ROOT=root, STATE_DIR=root, STATE=state, ALIASES={},
                                     SHARED=root / "shared", environment_key=lambda _: "fixture",
                                     exit_on_termination=lambda: None, changed_files=lambda _: {phase}):
                for args in [("metadata",), ("matrices", "metadata"), ("--changed-files", str(changed)),
                             ("--failed",), ("--all",)]:
                    with self.subTest(args=args):
                        lines = listed(*args)
                        self.assertEqual(lines.count("matrices"), 1)
                        self.assertNotIn("metadata", lines)
                        self.assertEqual("unrelated" in lines, "--all" in args)
                self.assertNotIn("matrices", listed("--all", "--exclude", "metadata"))
                lines = listed("--flake-check", "base", "--flake-rounds", "4")
                self.assertIn("Flake check: matrices must pass 4 times.", lines)

    def test_metadata_failure_invalidates_both_reports_and_leaves_standalone_files_alone(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            build = root / "text-display-transform-parity"
            standalone = root / "text-display-parity"
            for directory in (build, build / "metadata", standalone):
                directory.mkdir()
                (directory / "report.json").write_text("old")
            with mock.patch.object(transform.lab, "LOCAL", root), \
                    mock.patch.object(transform.base, "verify_artifacts", side_effect=ValueError("missing inputs")), \
                    self.assertRaisesRegex(ValueError, "missing inputs"):
                transform.main()
            self.assertFalse((build / "report.json").exists())
            self.assertFalse((build / "metadata/report.json").exists())
            self.assertEqual((standalone / "report.json").read_text(), "old")
