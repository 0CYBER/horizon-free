"""The ignored-tests matrix names every leg of a split package, and only those."""
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools.ci import ignored_shards


class ShardMatrix(unittest.TestCase):
    def test_a_split_package_becomes_one_entry_per_leg(self):
        self.assertEqual(
            ignored_shards.expand(["horizon-client", "horizon-world"]),
            ["horizon-client#1of2", "horizon-client#2of2", "horizon-world"],
        )

    def test_every_shard_is_covered_by_the_full_matrix(self):
        entries = ignored_shards.expand(ignored_shards.SHARDS)
        for package in ignored_shards.SHARDS:
            legs = ignored_shards.LEGS.get(package, 1)
            owned = [entry for entry in entries if entry.split("#")[0] == package]
            self.assertEqual(len(owned), legs)

    def test_a_package_without_legs_keeps_its_plain_name(self):
        self.assertEqual(ignored_shards.expand(["horizon-items"]), ["horizon-items"])


class BuildDependencySelection(unittest.TestCase):
    @staticmethod
    def crate(name, extra=""):
        return f'[package]\nname = "{name}"\nversion = "0.0.0"\n{extra}'

    def graph_and_selection(self, manifests, changed=(), root_manifest=None):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            if root_manifest is not None:
                (root / "Cargo.toml").write_text(root_manifest)
            for name, manifest in manifests.items():
                crate = root / "crates" / name
                crate.mkdir(parents=True)
                (crate / "Cargo.toml").write_text(manifest)
            with mock.patch.object(ignored_shards, "ROOT", root), \
                    mock.patch.object(ignored_shards, "SHARDS", ["shard"]):
                dependencies = ignored_shards.workspace_dependencies()
                selected = {
                    name: ignored_shards.select([f"crates/{name}/src/lib.rs"], dependencies)
                    for name in changed
                }
        return dependencies, selected

    def test_a_change_to_a_build_only_helper_selects_the_shard_that_uses_it(self):
        dependencies, selected = self.graph_and_selection(
            {
                "shard": self.crate("shard", '\n[build-dependencies]\nhelper = { path = "../helper" }\n'),
                "helper": self.crate("helper"),
            },
            changed=("helper",),
        )
        self.assertEqual(dependencies["shard"], {"helper"})
        self.assertEqual(selected["helper"], ["shard"])

    def test_a_target_scoped_build_dependency_selects_the_shard_that_uses_it(self):
        dependencies, selected = self.graph_and_selection(
            {
                "shard": self.crate(
                    "shard",
                    "\n[target.'cfg(unix)'.build-dependencies]\nhelper = { path = \"../helper\" }\n",
                ),
                "helper": self.crate("helper"),
            },
            changed=("helper",),
        )
        self.assertEqual(dependencies["shard"], {"helper"})
        self.assertEqual(selected["helper"], ["shard"])

    def test_target_scoped_dependencies_and_dev_dependencies_select_the_shard(self):
        dependencies, selected = self.graph_and_selection(
            {
                "shard": self.crate(
                    "shard",
                    "\n[target.'cfg(windows)'.dependencies]\nlibhelper = { path = \"../libhelper\" }\n"
                    "\n[target.'cfg(unix)'.dev-dependencies]\ndevhelper = { path = \"../devhelper\" }\n",
                ),
                "libhelper": self.crate("libhelper"),
                "devhelper": self.crate("devhelper"),
            },
            changed=("libhelper", "devhelper"),
        )
        self.assertEqual(dependencies["shard"], {"libhelper", "devhelper"})
        self.assertEqual(selected, {"libhelper": ["shard"], "devhelper": ["shard"]})

    def test_a_renamed_dependency_records_the_package_it_builds(self):
        dependencies, selected = self.graph_and_selection(
            {
                "shard": self.crate(
                    "shard",
                    '\n[dependencies]\nrenamed = { package = "real", path = "../real" }\n'
                    'inherited_alias = { workspace = true }\n'
                    "\n[target.'cfg(unix)'.build-dependencies]\n"
                    'target_alias = { package = "target_real", path = "../target_real" }\n',
                ),
                "real": self.crate("real"),
                "target_real": self.crate("target_real"),
                "inherited_real": self.crate("inherited_real"),
            },
            changed=("real", "target_real", "inherited_real"),
            root_manifest='[workspace.dependencies]\n'
                          'inherited_alias = { package = "inherited_real", path = "crates/inherited_real" }\n',
        )
        self.assertEqual(dependencies["shard"], {"real", "inherited_real", "target_real"})
        self.assertEqual(
            selected,
            {"real": ["shard"], "target_real": ["shard"], "inherited_real": ["shard"]},
        )


if __name__ == "__main__":
    unittest.main()
