"""Regression for parity_shard.label()'s output-directory name when PARITY_SHARD is empty or unset."""
import os
import unittest

from tools import parity_shard
from tests.environment import patched_environment


class LabelTest(unittest.TestCase):
    def test_empty_shard_spec_labels_all(self):
        # PARITY_SHARD="" is a common way to leave sharding disabled: shard() runs the whole corpus,
        # so label() must give the same full-run name instead of a falsy, colliding directory name.
        with patched_environment({"PARITY_SHARD": ""}):
            self.assertEqual(parity_shard.shard(["a", "b", "c"]), ["a", "b", "c"])
            self.assertEqual(parity_shard.label(), "all")

    def test_unset_shard_spec_labels_all(self):
        with patched_environment():
            os.environ.pop("PARITY_SHARD", None)
            self.assertEqual(parity_shard.label(), "all")

    def test_named_shard_label_unchanged(self):
        with patched_environment({"PARITY_SHARD": "2/4"}):
            self.assertEqual(parity_shard.label(), "2-4")


if __name__ == "__main__":
    unittest.main()
