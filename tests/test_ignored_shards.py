"""The ignored-tests matrix names every leg of a split package, and only those."""
import json
import os
import subprocess
import sys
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

    def test_embedded_documentation_selects_the_same_matrix_as_its_rust_owners(self):
        embedded = "docs/parity/random-chance-seeded.jsonl"
        embedders = ("crates/horizon-client/src/advancements/tests.rs",
                     "crates/horizon-client/src/game/interface/advancements/mod.rs")
        unrelated = "docs/unrelated.md"
        launcher_asset = "docs/media/nether.webp"
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            # Ignore Git's inherited location, index and config overrides: both
            # the fixture commits and the selector's Git reads belong here.
            git_env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
            git_env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")

            def git(*args):
                return subprocess.run(["git", "-c", "user.name=Shard Test", "-c", "user.email=test@example.com",
                                       "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args],
                                      cwd=root, env=git_env, check=True, capture_output=True, text=True).stdout.strip()

            git("init", "-q")
            for path in (embedded, *embedders, unrelated, launcher_asset, "Cargo.lock"):
                file = root / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text("before\n")
            git("add", ".")
            git("commit", "-qm", "fixture")

            def matrix(*paths):
                base = git("rev-parse", "HEAD")
                for path in paths:
                    (root / path).write_text("after\n")
                git("add", *paths)
                git("commit", "-qm", "change")
                head = git("rev-parse", "HEAD")
                result = subprocess.run([sys.executable, str(ignored_shards.ROOT / "tools/ci/ignored_shards.py"),
                                         "--matrix", base, head], cwd=root, env=git_env, check=True,
                                        capture_output=True, text=True)
                self.assertTrue(result.stdout.startswith("matrix="), result.stdout)
                return json.loads(result.stdout.removeprefix("matrix="))["shard"]

            client = ["horizon-client#1of2", "horizon-client#2of2", "horizon-client-lib"]
            all_shards = [*client, "horizon-client-render", "horizon-world", "horizon-items",
                          "horizon-chunk-store#1of3", "horizon-chunk-store#2of3", "horizon-chunk-store#3of3"]
            for paths, want in [(embedders, client), ((embedded,), client), ((unrelated,), []),
                                ((launcher_asset,), []), (("Cargo.lock",), all_shards)]:
                with self.subTest(paths=paths):
                    self.assertEqual(matrix(*paths), want)


class ModdingExamplesSelection(unittest.TestCase):
    def test_the_modding_examples_under_docs_select_every_shard(self):
        # A workspace member under docs/, owned by no shard crate: the unowned-path rule runs everything,
        # where the docs skip used to select nothing at all.
        for path in ["docs/modding/examples/src/lib.rs", "docs/modding/examples/Cargo.toml",
                     "docs/modding/examples/build.rs", "docs/modding/examples/wasm-hello/src/lib.rs",
                     "docs/modding/examples/wasm-widgets/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertEqual(ignored_shards.select([path], {}), list(ignored_shards.SHARDS))
        self.assertEqual(ignored_shards.select(["docs/setup.md", "docs/modding/src/introduction.md"], {}), [])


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
