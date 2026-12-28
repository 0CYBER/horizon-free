import json
import shutil
import tempfile
import unittest
from pathlib import Path

from tools import validate_worldgen_preset_packs as packs

ROOT = Path(__file__).resolve().parents[1] / "tools/fixtures/worldgen_preset_packs"


class WorldgenPresetPacksTest(unittest.TestCase):
    def test_pristine_catalog_passes(self):
        self.assertEqual(packs.validate_catalog(ROOT), [])

    def test_catalog_is_twelve_json_files(self):
        files = [p for p in ROOT.rglob("*.json") if p.is_file()]
        self.assertEqual(len(files), 12, sorted(str(p) for p in files))

    def test_aligned_noise_range_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            copied = Path(tmp) / "drowned_ridges"
            shutil.copytree(ROOT / copied.name, copied)
            path = copied / "data/minecraft/worldgen/noise_settings/overworld.json"
            obj = json.loads(path.read_text())
            obj["noise"].update(min_y=-48, height=368)
            path.write_text(json.dumps(obj))
            self.assertEqual(packs.validate_pack(copied), [])

    def test_mutation_self_test_catches_every_mutation(self):
        results = packs.self_test(ROOT)
        self.assertEqual(len(results), 42)
        for name, caught in results:
            with self.subTest(mutation=name):
                self.assertTrue(caught, "mutation not caught: " + name)


if __name__ == "__main__":
    unittest.main()