import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from tools.ci.platform_cache import bound
from tests.environment import workflow_bash
from tests.test_cache_saves import WORKFLOWS, yaml


class PlatformCacheTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("cargo"), "needs cargo")
    def test_only_workspace_products_are_dropped_above_budget(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch).resolve()
            for member in ("app", "helper"):
                folder = root / member
                (folder / "src").mkdir(parents=True)
                (folder / "src/lib.rs").write_text("pub use helper::value;\n" if member == "app" else
                                                    "pub fn value() -> u8 { 1 }\n")
                manifest = f'[package]\nname="{member}"\nversion="0.1.0"\nedition="2021"\n'
                if member == "app":
                    manifest += '[dependencies]\nhelper={path="../helper"}\n'
                (folder / "Cargo.toml").write_text(manifest)
            (root / "Cargo.toml").write_text('[workspace]\nmembers=["app"]\nexclude=["helper"]\nresolver="2"\n')
            target = root / "target"
            output = subprocess.check_output(["cargo", "check", "--offline", "--target-dir", str(target),
                                              "--message-format=json"], cwd=root, text=True)
            artifacts = [json.loads(line) for line in output.splitlines()]
            paths = {m["target"]["name"]: [Path(name) for name in m["filenames"]]
                     for m in artifacts if m["reason"] == "compiler-artifact"}
            snapshot = root / "sources.json"
            snapshot.write_text("{}")
            products = paths["app"]
            self.assertTrue(products)
            bound(target, None, snapshot)
            self.assertTrue(snapshot.exists())
            self.assertTrue(all(path.exists() for path in products))
            bound(target, None, snapshot, 0)
            self.assertFalse(snapshot.exists())
            self.assertFalse(any(path.exists() for path in products))
            self.assertTrue(paths["helper"])
            self.assertTrue(all(path.exists() for path in paths["helper"]))

class PlatformCacheWorkflowTests(unittest.TestCase):
    def steps(self, workflow, job):
        return yaml.safe_load((WORKFLOWS / workflow).read_text())["jobs"][job]["steps"]

    def cache(self, steps):
        return next(s for s in steps if s.get("uses", "").startswith("Swatinem/rust-cache@"))["with"]

    def test_workspace_layout_has_a_distinct_key_without_changing_the_writer_gate(self):
        windows = self.cache(self.steps("ci.yml", "native-clippy"))
        android = self.cache(self.steps("android-arm64.yml", "compile"))
        # The former dependency-only key remains on macOS, where the layout didn't change.
        self.assertEqual(windows["shared-key"],
                         "${{ runner.os == 'Windows' && 'native-clippy-workspace-v1' || 'native-clippy' }}")
        self.assertEqual(android["shared-key"], "android-arm64-workspace-v1")
        self.assertEqual(windows["cache-workspace-crates"], "${{ runner.os == 'Windows' }}")
        self.assertIs(android["cache-workspace-crates"], True)
        for cache in (windows, android):
            self.assertEqual(cache["save-if"], "${{ github.event_name == 'push' && "
                             "github.ref == 'refs/heads/main' && steps.daily.outputs.save == 'true' }}")

    @unittest.skipUnless(workflow_bash(), "needs bash")
    def test_both_android_setup_paths_share_the_cache_environment(self):
        steps = self.steps("android-arm64.yml", "compile")
        setup = next(s for s in steps if s.get("name") == "Select the pinned Android cache environment")
        cache_step = next(s for s in steps if s.get("uses", "").startswith("Swatinem/rust-cache@"))
        install = next(s for s in steps if s.get("uses", "").startswith("dtolnay/rust-toolchain@"))
        self.assertLess(steps.index(install), steps.index(setup))
        self.assertLess(steps.index(setup), steps.index(cache_step))
        self.assertNotIn("if", setup)
        root = WORKFLOWS.parents[1]
        version = (root / "tools/ci/rust-version").read_text().strip()
        names = ("CARGO_HOME", "CARGO_INCREMENTAL", "CARGO_TERM_COLOR", "RUSTUP_TOOLCHAIN")
        base = {k: v for k, v in os.environ.items() if k not in names}
        with tempfile.TemporaryDirectory() as d:
            # Git's bash respells a home in the temporary folder (`/tmp/...`).
            home = subprocess.check_output([workflow_bash(), "-c", 'printf %s "$HOME"'], text=True,
                                           env={**base, "HOME": Path(d).as_posix()})
            defaults = {"CARGO_HOME": f"{home}/.cargo", "CARGO_INCREMENTAL": "0",
                        "CARGO_TERM_COLOR": "always"}
            expected = {**defaults, "RUSTUP_TOOLCHAIN": version}
            for start in ({}, defaults, {"CARGO_HOME": f"{home}/custom",
                          "CARGO_INCREMENTAL": "", "CARGO_TERM_COLOR": "never"}):
                with self.subTest(start=start):
                    output = Path(d) / "github-env"
                    output.write_text("")
                    subprocess.run([workflow_bash(), "-e", "-c", setup["run"]], cwd=root,
                                   env={**base, "HOME": home, "GITHUB_ENV": output.as_posix(), **start},
                                   check=True)
                    exports = dict(line.split("=", 1) for line in output.read_text().splitlines())
                    self.assertEqual({**start, **exports}, {**expected, **start})
