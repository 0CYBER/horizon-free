"""An empty Cargo --timings unit list is a parseable report and must still summarise."""
import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("cargo_timings_empty", ROOT / "tools/ci/cargo_timings.py")
cargo_timings = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cargo_timings)


class CargoTimingsEmptyReportTests(unittest.TestCase):
    def test_empty_unit_data_returns_a_zero_count_summary(self):
        html = "const UNIT_DATA = [];\n"
        data = cargo_timings.units(html)
        self.assertEqual(data, [])
        self.assertEqual(cargo_timings.summary(data, 25), ["units=0 wall=0.0s summed=0.0s"])

    def test_unit_data_at_eof_without_a_trailing_newline_parses(self):
        html = 'const UNIT_DATA = [{"name": "a", "target": "lib", "mode": "build", "start": 0, "duration": 1}];'
        self.assertEqual(cargo_timings.units(html)[0]["name"], "a")


if __name__ == "__main__":
    unittest.main()
