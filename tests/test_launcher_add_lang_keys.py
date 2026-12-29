import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest

from tools import launcher_add_lang_keys as lang


class LangKeys(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def write(self, **catalogs):
        for name, text in catalogs.items():
            (self.folder / f"{name}.json").write_text(text, encoding="utf-8")

    def run_on(self, *arguments):
        lang.main(arguments, self.folder)

    def refused(self, message, *arguments):
        before = {path.name: path.read_bytes() for path in self.folder.iterdir()}
        errors = io.StringIO()
        with contextlib.redirect_stderr(errors), self.assertRaises(SystemExit) as stop:
            self.run_on(*arguments)
        self.assertNotIn(stop.exception.code, (None, 0))
        self.assertIn(message, f"{stop.exception.code} {errors.getvalue()}")
        self.assertEqual({path.name: path.read_bytes() for path in self.folder.iterdir()}, before)

    def test_keys_are_added_and_removed_and_translations_stay(self):
        self.write(de='{"Hello": "Hallo", "Old": "Alt"}', fr='{"Hello": "Bonjour", "New": "Nouveau"}')
        self.run_on("New", "--remove", "Old")
        table = {path.stem: json.loads(path.read_text(encoding="utf-8")) for path in self.folder.iterdir()}
        self.assertEqual(table, {"de": {"Hello": "Hallo", "New": "New"}, "fr": {"Hello": "Bonjour", "New": "Nouveau"}})

    def test_keys_can_be_removed_without_adding_new_keys(self):
        self.write(de='{"Hello": "Hallo", "Old": "Alt", "Other": "Andere"}',
                   fr='{"Hello": "Bonjour", "Old": "Ancien"}')
        self.run_on("--remove", "Old", "--remove", "Other")
        table = {path.stem: json.loads(path.read_text(encoding="utf-8")) for path in self.folder.iterdir()}
        self.assertEqual(table, {"de": {"Hello": "Hallo"}, "fr": {"Hello": "Bonjour"}})

    def test_no_keys_to_add_or_remove_is_an_error(self):
        self.write(de='{"Hello": "Hallo"}')
        self.refused("at least one key to add or remove")

    def test_nothing_is_written_unless_every_catalog_can_be_read(self):
        for broken, message in [('{"Hello": "Bonjour", "Hello": "Salut"}', "'Hello' is there twice"),
                                ('{"Hello": ', "fr.json"), ('["Hello"]', "not a table")]:
            with self.subTest(broken=broken):
                self.write(de='{"Hello": "Hallo"}', fr=broken)
                self.refused(message, "New")
                self.refused(message, "--remove", "Hello")

    def test_a_folder_without_catalogs_is_an_error(self):
        self.refused("no catalogs here", "New")

    def test_a_key_cannot_be_added_and_removed_at_once(self):
        self.write(de='{"Hello": "Hallo"}')
        self.refused("both added and removed", "Hello", "--remove", "Hello")

    def test_the_real_catalogs_can_be_read(self):
        paths = list(lang.LANG.glob("*.json"))
        self.assertTrue(paths)
        for path in paths:
            with self.subTest(path.name):
                self.assertTrue(lang.read(path.read_text(encoding="utf-8")))


if __name__ == "__main__":
    unittest.main()
