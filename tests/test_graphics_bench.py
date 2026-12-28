"""Check graphics benchmark reporting for missing measurements."""
import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from tools import graphics_bench as gb


def _scene(avg_fps=60.0):
    return {
        "avg_fps": avg_fps,
        "low_1pct_fps": 50.0,
        "p99_ms": 16.0,
        "cpu": {"avg_ms": 5.0},
        "gpu": {"avg_ms": 7.0},
    }


class CompareMissingSceneTests(unittest.TestCase):
    def test_scene_absent_from_after_is_reported_not_dropped(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            reports = root / "benchmarks" / "graphics"
            reports.mkdir(parents=True)
            before = {"distances": {"8": {"renderer": "x", "alpha": _scene(), "beta": _scene()}}}
            after = {"distances": {"8": {"renderer": "x", "alpha": _scene(90.0)}}}
            (reports / "before.json").write_text(json.dumps(before))
            (reports / "after.json").write_text(json.dumps(after))

            out = io.StringIO()
            with mock.patch.object(gb, "ROOT", root), contextlib.redirect_stdout(out):
                gb.compare("before", "after")
            table = out.getvalue()

            # The baseline-only scene must be called out instead of vanishing.
            self.assertIn("beta", table)
            self.assertIn("missing", table)
            # A scene present in both runs still gets a normal comparison row.
            self.assertIn("alpha", table)
            self.assertIn("60 → 90", table)
            # The renderer string is not a scene and must not be tabulated.
            self.assertNotIn("renderer", table)


class CompareCoverageTests(unittest.TestCase):
    BASE = {"8": {"renderer": "x", "village": _scene(), "forest": _scene()}}
    AFTER = {"16": {"renderer": "x", "mountain": _scene()}, "8": {"renderer": "x", "village": _scene(90.0), "ocean": _scene()}}

    def rows(self, before, after):
        """compare()'s table rows: (distance, scene, average FPS or what is missing)."""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            reports = root / "benchmarks" / "graphics"
            reports.mkdir(parents=True)
            for label, distances in (("base", before), ("after", after)):
                (reports / f"{label}.json").write_text(json.dumps({"distances": distances}))
            with mock.patch.object(gb, "ROOT", root), contextlib.redirect_stdout(io.StringIO()) as out:
                gb.compare("base", "after")
        return [tuple(cell.strip() for cell in line.split("|")[1:4]) for line in out.getvalue().splitlines()[2:]]

    def test_a_scene_or_distance_only_the_new_run_has_is_named(self):
        self.assertEqual(self.rows(self.BASE, self.AFTER), [
            ("8", "village", "60 \u2192 90"),
            ("8", "forest", "missing in after"),
            ("8", "ocean", "missing in base"),
            ("16", "mountain", "missing in base"),
        ])

    def test_a_scene_or_distance_only_the_baseline_has_is_named(self):
        self.assertEqual(self.rows(self.AFTER, self.BASE), [
            ("8", "village", "90 \u2192 60"),
            ("8", "ocean", "missing in after"),
            ("8", "forest", "missing in base"),
            ("16", "mountain", "missing in after"),
        ])

    def test_two_runs_of_the_same_scenes_have_nothing_missing(self):
        self.assertEqual(self.rows(self.BASE, self.BASE), [
            ("8", "village", "60 \u2192 60"), ("8", "forest", "60 \u2192 60")])


class TimingDisplayTests(unittest.TestCase):
    def test_comparison_distinguishes_unavailable_timings_from_zero(self):
        before = {
            "village": {**_scene(), "cpu": None},
            "forest": {**_scene(), "gpu": {"avg_ms": 0.0}},
        }
        after = {
            "village": {**_scene(), "cpu": {"avg_ms": 0.0}, "gpu": None},
            "forest": {**_scene(), "cpu": {"avg_ms": None}, "gpu": {}},
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            reports = root / "benchmarks" / "graphics"
            reports.mkdir(parents=True)
            for label, scenes in (("before", before), ("after", after)):
                report = {"distances": {"8": scenes}}
                (reports / f"{label}.json").write_text(json.dumps(report), encoding="utf-8")
            with mock.patch.object(gb, "ROOT", root), contextlib.redirect_stdout(io.StringIO()) as out:
                gb.compare("before", "after")
        self.assertIn("| n/a \u2192 0.0 | 7.00 \u2192 n/a |", out.getvalue())
        self.assertIn("| 5.0 \u2192 n/a | 0.00 \u2192 n/a |", out.getvalue())

    def test_live_reporting_distinguishes_unavailable_timings_from_zero(self):
        args = SimpleNamespace(resources="unused", offscreen=True, scenes="village", settle=0, seconds=1)
        summary = {**_scene(), "cpu": {"avg_ms": 0.0}, "gpu": None}

        def reply(command, *args, **kwargs):
            return summary if command == "fly" else {}

        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(gb, "Game") as game, \
                contextlib.redirect_stdout(io.StringIO()) as out:
            game.return_value.run.side_effect = reply
            gb.run_distance(args, None, {}, Path(tmp), 8)
        self.assertRegex(out.getvalue(), r"cpu\s+0\.00 ms\s+gpu\s+n/a\s+\[")


if __name__ == "__main__":
    unittest.main()
