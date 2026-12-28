"""Regression: seeding must never write through a symlinked destination."""
import shutil
import tempfile
import unittest
from pathlib import Path

from tests.symlinks import symlink_or_skip
from tools.ci.seed_prepared_extras import seed


REL = Path("assets/minecraft/sounds/s.ogg")


class SeedPreparedExtrasTest(unittest.TestCase):
    def _tree(self, scratch, with_target_file=b"OLD"):
        root = Path(scratch)
        source, target = root / "src", root / "dst"
        (source / REL.parent).mkdir(parents=True)
        (source / REL).write_bytes(b"NEW")
        (target / REL.parent).mkdir(parents=True)
        if with_target_file is not None:
            (target / REL).write_bytes(with_target_file)
        return root, source, target

    def test_dangling_symlink_destination_is_refused(self):
        """A dangling symlink looks absent to exists() but must never be written through."""
        with tempfile.TemporaryDirectory() as scratch:
            root, source, target = self._tree(scratch, with_target_file=None)
            outside = root / "private" / "s.ogg"
            outside.parent.mkdir()
            link = target / REL
            symlink_or_skip(link, outside)

            self.assertTrue(link.is_symlink())
            self.assertFalse(link.exists())  # dangling: exists() follows the link
            with self.assertRaisesRegex(ValueError, "symlink destination"):
                seed(source, target)
            self.assertFalse(outside.exists(), "file was created outside the target tree")
            self.assertFalse(link.exists(), "symlink target must stay untouched")

    def test_live_symlink_destination_is_refused(self):
        """Even a symlink to an existing file must not be overwritten."""
        with tempfile.TemporaryDirectory() as scratch:
            root, source, target = self._tree(scratch, with_target_file=None)
            outside = root / "private" / "s.ogg"
            outside.parent.mkdir()
            outside.write_bytes(b"SECRET")
            link = target / REL
            symlink_or_skip(link, outside)

            with self.assertRaisesRegex(ValueError, "symlink destination"):
                seed(source, target)
            self.assertEqual(outside.read_bytes(), b"SECRET")

    def test_symlinked_parent_directory_is_refused(self):
        """A symlinked intermediate directory (e.g. target/assets) must not be written through: the leaf is a
        regular path, but mkdir/copyfile would still escape the target tree through the linked parent."""
        with tempfile.TemporaryDirectory() as scratch:
            root, source, target = self._tree(scratch, with_target_file=None)
            outside = root / "private" / "sounds"
            outside.mkdir(parents=True)
            # Replace target/assets (created by _tree) with a symlink to an outside dir.
            shutil.rmtree(target / "assets")
            link = target / "assets"
            symlink_or_skip(link, outside, target_is_directory=True)

            self.assertTrue(link.is_symlink())
            with self.assertRaisesRegex(ValueError, "symlink destination"):
                seed(source, target)
            self.assertFalse((outside / "minecraft/sounds/s.ogg").exists(),
                             "file was created outside the target tree through a linked parent")

    def test_symlinked_parent_directory_pointing_inside_target_is_refused(self):
        """Any symlinked parent is refused, even one that happens to point back inside the target tree."""
        with tempfile.TemporaryDirectory() as scratch:
            root, source, target = self._tree(scratch, with_target_file=None)
            inside = target / "elsewhere" / "sounds"
            inside.mkdir(parents=True)
            shutil.rmtree(target / "assets")
            symlink_or_skip(target / "assets", inside, target_is_directory=True)

            with self.assertRaisesRegex(ValueError, "symlink destination"):
                seed(source, target)
            self.assertFalse((inside / "minecraft/sounds/s.ogg").exists())

    def test_symlinked_target_root_is_refused(self):
        """The target tree itself being a link sends every write outside, wherever the link points."""
        for exists in (True, False):
            with self.subTest(exists=exists), tempfile.TemporaryDirectory() as scratch:
                root, source, _ = self._tree(scratch, with_target_file=None)
                outside = root / "private"
                if exists:
                    outside.mkdir()
                link = root / "linked"
                symlink_or_skip(link, outside, target_is_directory=True)

                with self.assertRaisesRegex(ValueError, "symlink destination"):
                    seed(source, link)
                self.assertEqual(list(outside.rglob("*")), [])

    def test_missing_target_root_is_created(self):
        with tempfile.TemporaryDirectory() as scratch:
            root, source, _ = self._tree(scratch, with_target_file=None)
            seed(source, root / "new")
            self.assertEqual((root / "new" / REL).read_bytes(), b"NEW")

    def test_directory_destination_is_an_error(self):
        """A folder where the extra belongs must not pass for the extra."""
        for name in (None, "kept"):
            with self.subTest(holds=name), tempfile.TemporaryDirectory() as scratch:
                _, source, target = self._tree(scratch, with_target_file=None)
                (target / REL).mkdir()
                if name:
                    (target / REL / name).write_bytes(b"OLD")
                with self.assertRaisesRegex(ValueError, "no regular file"):
                    seed(source, target)
                self.assertTrue((target / REL).is_dir())

    def test_a_refusal_copies_nothing(self):
        """The extras beside a refused one are not copied, whichever the walk meets first."""
        extras = (REL, "asset-index.json", "assets/minecraft/sounds/s.ogg")
        for refused in extras:
            with self.subTest(refused=refused), tempfile.TemporaryDirectory() as scratch:
                _, source, target = self._tree(scratch, with_target_file=None)
                for extra in extras:
                    (source / extra).parent.mkdir(parents=True, exist_ok=True)
                    (source / extra).write_bytes(b"NEW")
                (target / refused).mkdir(parents=True)
                before = sorted(target.rglob("*"))
                with self.assertRaisesRegex(ValueError, "no regular file"):
                    seed(source, target)
                self.assertEqual(sorted(target.rglob("*")), before)

    def test_regular_destination_is_seeded_unchanged(self):
        """Normal copies still work: a missing launcher extra is created as before."""
        with tempfile.TemporaryDirectory() as scratch:
            _, source, target = self._tree(scratch, with_target_file=None)
            seed(source, target)
            self.assertEqual((target / REL).read_bytes(), b"NEW")

    def test_existing_regular_destination_wins(self):
        """An existing non-symlink file is still skipped, not refused with an error."""
        with tempfile.TemporaryDirectory() as scratch:
            _, source, target = self._tree(scratch, with_target_file=b"OLD")
            seed(source, target)
            self.assertEqual((target / REL).read_bytes(), b"OLD")

    def test_non_extra_symlink_destination_is_ignored(self):
        """A symlink at a non-launcher-extra path is not our business and is skipped."""
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            source, target = root / "src", root / "dst"
            rel = Path("generated.json")
            (source / rel.parent).mkdir(parents=True, exist_ok=True)
            (source / rel).write_bytes(b"NEW")
            (target / rel.parent).mkdir(parents=True, exist_ok=True)
            outside = root / "private.json"
            outside.parent.mkdir(exist_ok=True)
            symlink_or_skip(target / rel, outside)

            seed(source, target)  # no error for non-extra paths
            self.assertFalse(outside.exists())


if __name__ == "__main__":
    unittest.main()
