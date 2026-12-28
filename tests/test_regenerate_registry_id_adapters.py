"""Regeneration covers the shipped tables and check mode cannot rewrite them."""
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from tools import generate_registry_id_adapter as generator
from tools import regenerate_registry_id_adapters as regenerate


class RegistryRegeneration(unittest.TestCase):
    def test_every_shipped_release_has_a_regeneration_recipe(self):
        shipped = {p.stem[1:-4].replace("_", ".")
                   for p in (regenerate.ROOT / regenerate.ADAPTER).glob("v*_ids.rs")}
        self.assertEqual(shipped, set(regenerate.RELEASES))

    def test_check_reports_drift_without_writing_existing_or_missing_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            target = root / regenerate.ADAPTER
            target.mkdir(parents=True)
            generated = root / "generated.rs"
            generated.write_text("fresh\n")
            with patch.object(regenerate, "ROOT", root), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(regenerate.sync_generated([generated], check=True), 1)
                self.assertFalse((target / generated.name).exists())
                (target / generated.name).write_text("previous\n")
                self.assertEqual(regenerate.sync_generated([generated], check=True), 1)
                self.assertEqual((target / generated.name).read_text(), "previous\n")
                with contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(regenerate.sync_generated([generated], check=False), 0)
                    self.assertEqual(regenerate.sync_generated([generated], check=True), 0)
                self.assertEqual((target / generated.name).read_text(), "fresh\n")

    def generate(self, root, *options, legacy=None, missing=False):
        for version in ("old", "new", "inherited"):
            prepared = root / version
            (prepared / "jars").mkdir(parents=True, exist_ok=True)
            version_id = legacy if legacy and version == "old" else version
            with zipfile.ZipFile(prepared / "jars/client.jar", "w") as archive:
                archive.writestr("version.json", json.dumps({"id": version_id, "name": version}))
            reports = prepared / "datagen/reports"
            reports.mkdir(parents=True, exist_ok=True)
            name = "minecraft:new" if version == "new" else "minecraft:old"
            registries = {key: {"entries": {name: {"protocol_id": 0}}} for key in generator.REGISTRIES}
            if legacy and version == "old":
                del registries["minecraft:data_component_type"]
            if missing:
                del registries["minecraft:item"]
            (reports / "registries.json").write_text(json.dumps(registries))
            (reports / "blocks.json").write_text(json.dumps({name: {"states": [{"id": 0}]}}))
        output = root / "ids.rs"
        args = ["generate_registry_id_adapter.py", "--old", str(root / "old"),
                "--new", str(root / "new"), "--inherit", str(root / "inherited"), "--out", str(output)]
        with patch("sys.argv", args + list(options)), contextlib.redirect_stdout(io.StringIO()):
            generator.main()
        return output.read_text()

    def test_legacy_nbt_release_keeps_inherited_components_and_substitutes(self):
        for version in ("1.20.3", "1.20.4"):
            with self.subTest(version=version), tempfile.TemporaryDirectory() as temporary:
                text = self.generate(Path(temporary), legacy=version)
                self.assertNotIn("DROPPED_COMPONENTS", text)
                self.assertNotIn("substitutes:", text)
                self.assertIn("..super::vinherited_ids::IDS", text)

    def test_rename_overrides_inherited_registry_and_block_states(self):
        with tempfile.TemporaryDirectory() as temporary:
            text = self.generate(Path(temporary), "--rename", "minecraft:block:minecraft:old=minecraft:new")
            for table in ("BLOCK", "BLOCK_STATE"):
                for direction in ("UP", "DOWN"):
                    self.assertIn(f"{table}_{direction}: &[(u16, u16, u16)] = &[\n    (0, 0, 1)", text)

    def test_missing_registries_cannot_be_identity(self):
        with tempfile.TemporaryDirectory() as temporary, self.assertRaisesRegex(ValueError, "minecraft:item"):
            self.generate(Path(temporary), missing=True)

    def test_empty_pinned_registry_cannot_emit_an_empty_module(self):
        with self.assertRaisesRegex(ValueError, "minecraft:item"):
            generator.pinned_constants({"minecraft:item": {"entries": {}}}, {"item": None})

    def test_invalid_assignments_cannot_silently_drop_entries(self):
        valid = "minecraft:item:minecraft:old=minecraft:new"
        with tempfile.TemporaryDirectory() as temporary, contextlib.redirect_stderr(io.StringIO()):
            for args in (("--rename", valid.replace("old", "typo")),
                         ("--reassign", valid.replace("new", "typo")),
                         ("--rename", valid, "--rename", valid),
                         ("--rename", valid, "--reassign", valid)):
                with self.subTest(args=args), self.assertRaises(SystemExit):
                    self.generate(Path(temporary), *args)


if __name__ == "__main__":
    unittest.main()
