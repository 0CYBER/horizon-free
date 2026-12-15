import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tools import upgrade_world


class UpgradeWorldTest(unittest.TestCase):
    def test_pending_conversion_is_rejected_before_vanilla_runs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source, dest = root / 'source', root / 'dest'
            source.mkdir()
            (source / 'level.dat').touch()
            (source / '.chunk-convert-world').write_text('native\n', encoding='utf-8')
            with patch.object(sys, 'argv', ['upgrade_world.py', str(source), str(dest)]), \
                    patch.object(upgrade_world.subprocess, 'Popen') as vanilla:
                with self.assertRaisesRegex(SystemExit, 'unfinished chunk storage conversion'):
                    upgrade_world.main()
            vanilla.assert_not_called()
            self.assertFalse(dest.exists())

    def test_native_dimension_is_rejected_before_vanilla_runs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source, dest = root / 'source', root / 'dest'
            store = source / 'dimensions/test/custom/nested/chunks.horizon'
            store.mkdir(parents=True)
            (store / 'commit.sec').touch()
            (source / 'level.dat').touch()
            with patch.object(sys, 'argv', ['upgrade_world.py', str(source), str(dest)]), \
                    patch.object(upgrade_world.subprocess, 'Popen') as vanilla:
                with self.assertRaisesRegex(SystemExit, 'uses native Horizon chunk storage'):
                    upgrade_world.main()
            vanilla.assert_not_called()
            self.assertFalse(dest.exists())

    def test_anvil_dimension_and_native_backup_do_not_block_upgrade(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            dimension = root / 'dimensions/test/custom'
            (dimension / 'chunks.horizon/region').mkdir(parents=True)
            (root / 'dimensions/test/nested/chunks.horizon/leaf/region').mkdir(parents=True)
            (dimension / 'chunks.horizon.backup/chunks.horizon').mkdir(parents=True)
            (dimension / '.chunk-convert-staging-test/chunks.horizon').mkdir(parents=True)
            self.assertFalse(upgrade_world.uses_native_storage(root))

    def test_native_dimension_under_backup_like_namespace_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            store = root / 'dimensions/chunks.horizon.backup/custom/chunks.horizon'
            store.mkdir(parents=True)
            (store / 'r.0.0.sr').touch()
            self.assertTrue(upgrade_world.uses_native_storage(root))

    def test_empty_dimension_named_like_native_store_does_not_block_upgrade(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'dimensions/test/a/region').mkdir(parents=True)
            empty = root / 'dimensions/test/a/chunks.horizon'
            empty.mkdir()
            self.assertFalse(upgrade_world.uses_native_storage(root))
            (empty / 'commit.sec').touch()
            self.assertTrue(upgrade_world.uses_native_storage(root))
