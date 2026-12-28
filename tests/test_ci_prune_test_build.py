import json
from pathlib import Path
import tempfile
import unittest

from tools.ci.prune_test_build import prune


class TestBuildProducts(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.deps = self.root / "debug/deps"
        self.deps.mkdir(parents=True)
        self.old = self.deps / "libworld-0123456789abcdef.rlib"
        self.old.touch()
        self.current = self.deps / "libworld-123456789abcdef0.rlib"
        self.current.touch()
        self.artifact = json.dumps({"reason": "compiler-artifact", "filenames": [str(self.current)]})
        self.done = json.dumps({"reason": "build-finished", "success": True})

    def test_only_disused_products_go_in_both_layouts(self):
        old = self.root / "debug/build/client/aaaaaaaaaaaaaaaa/out/client-aaaaaaaaaaaaaaaa"
        old.parent.mkdir(parents=True)
        old.touch()
        current = self.root / "debug/build/client/bbbbbbbbbbbbbbbb/out/client-bbbbbbbbbbbbbbbb"
        current.parent.mkdir(parents=True)
        current.touch()
        keep = [self.current, current, self.current.with_suffix(".rmeta"), old.parent / "data.bin",
                old.parent / "other-0000000000000000", self.deps / "alive"]
        for path in keep:
            path.touch()
        binary = json.dumps({"reason": "compiler-artifact", "filenames": [], "executable": str(current)})
        self.assertEqual(prune(self.root, [self.artifact, binary, self.done]), 2)
        self.assertFalse(old.exists())
        self.assertFalse(self.old.exists())
        for path in keep:
            self.assertTrue(path.exists(), path)

    def test_partial_or_failed_stream_never_prunes(self):
        failed = json.dumps({"reason": "build-finished", "success": False})
        for records in ([self.artifact], [self.done], [self.artifact, failed], [self.artifact, self.done, self.artifact]):
            with self.assertRaises(ValueError):
                prune(self.root, records)
            self.assertTrue(self.old.exists())
            self.assertTrue(self.current.exists())
