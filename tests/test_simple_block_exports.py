"""Run the real parity shim against a small stand-in for the block exporter."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from tests.environment import patched_environment
from tools import test_simple_block_parity as blocks


@unittest.skipIf(os.name == "nt", "the parity runner uses Java shims only on Unix")
class BlockExports(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(blocks.lab, "LOCAL", self.root))
        self.enterContext(patch.object(blocks.parity_shim, "RUNTIME_MEMO", self.root / "memo"))
        for directory in ("bin", "shim", "lib/server"):
            (self.root / directory).mkdir(parents=True)
        for file in ("lib/server/libjvm.so", "lib/modules", "release", "Oracle.java", "library.jar"):
            (self.root / file).write_text("1")
        self.paths = [self.root / "Oracle.java", self.root / "library.jar"]
        launcher = self.root / "bin/java"
        launcher.write_text(f"""#!{sys.executable}
from pathlib import Path
import os, sys
if sys.argv[1:] == ['-version']:
    sys.exit(0)
root = Path(__file__).parents[1]
classes, library = map(Path, sys.argv[2].split(os.pathsep))
dest = Path(sys.argv[-1])
data = ''.join(p.read_text() for p in (classes/'Oracle.class', library, root/'lib/modules'))
for name in ['facts.json', 'data.nbt']:
    (dest / name).write_text(data)
""")
        launcher.chmod(0o755)
        (self.root / "shim/java").symlink_to(blocks.parity_shim.__file__)
        (self.root / "shim/python3").symlink_to(sys.executable)
        self.decisions = self.root / "decisions"
        self.enterContext(patched_environment(
            clear=True, PATH=str(self.root / "shim"), PARITY_SHIM_REAL_PATH=str(self.root / "bin"),
            GITHUB_WORKFLOW="parity-hosted", HARNESSES="a b",
            PARITY_SHIM_HARNESS="a", PARITY_SHIM_RUN="first", PARITY_SHIM_CACHE=str(self.root / "cache"),
            PARITY_SHIM_DECISIONS=str(self.decisions)))
        self.enterContext(patch.object(blocks, "EXPORT_FILES", {"facts.json", "data.nbt"}))

    def java(self, side, mode, path, classes):
        cp = os.pathsep.join(map(str, (classes, self.paths[1])))
        subprocess.run(["java", "-cp", cp, "Oracle", mode, path], check=True, stdin=subprocess.DEVNULL)

    def export(self, driver, compiled="a", java=None):
        build = self.root / driver
        initial = blocks.export_inputs(self.paths)
        classes = build / "classes"
        cold = not classes.exists()
        classes.mkdir(parents=True, exist_ok=True)
        (classes / "Oracle.class").write_text(compiled)
        blocks.export_definitions(build, classes, java or self.java, self.paths, initial, cold)
        return (build / "server-definitions/facts.json").read_text()

    def hits(self):
        return [json.loads(line)["reason"] == "hit" for line in self.decisions.read_text().splitlines()]

    def test_standalone_and_local_calls_keep_private_replays_in_a_later_group(self):
        for driver, env in [("a", {"HARNESSES": "a"}), ("b", {"GITHUB_WORKFLOW": ""})]:
            with patched_environment(env):
                self.assertEqual(self.export(driver), "a11")
            self.assertEqual(self.export(driver), "a11")
        self.assertEqual(self.hits(), [False, False, True, True] * 2)
        self.assertFalse((self.root / ".simple-block-exports").exists())

    def test_simultaneous_drivers_replay_both_sides_and_keep_private_files(self):
        with ThreadPoolExecutor(max_workers=2) as pool:
            self.assertEqual(list(pool.map(self.export, ["a", "b"])), ["a11", "a11"])
        self.assertEqual(self.hits(), [False, False, True, True])
        (self.root / "a/server-definitions/facts.json").write_text("bad")
        self.assertEqual((self.root / "b/server-definitions/facts.json").read_text(), "a11")
        self.assertEqual(self.export("c"), "a11")
        self.assertEqual(self.hits()[-2:], [True, True])

    def test_class_source_library_and_runtime_changes_invalidate(self):
        self.export("a")
        self.assertEqual(self.export("b", "b"), "b11")
        for path, want in [(self.paths[0], "b11"), (self.paths[1], "b21"), (self.root / "lib/modules", "b22")]:
            stamp = path.stat().st_mtime_ns
            path.write_text("2")
            os.utime(path, ns=(stamp, stamp))
            self.assertEqual(self.export(path.name + "-case", "b"), want)
        self.assertFalse(any(self.hits()))
        self.paths[0].unlink()
        with self.assertRaises(FileNotFoundError):
            self.export("e")

    def test_only_matching_warm_classes_can_replay_and_never_seed_another_driver(self):
        self.export("a")
        os.environ["PARITY_SHIM_RUN"] = "second"
        self.assertEqual(self.export("a"), "a11")
        self.assertEqual(self.export("a", "b"), "b11")
        self.assertEqual(self.export("b"), "a11")
        self.assertEqual(self.hits(), [False, False, True, True, False, False, True, True])

    def test_missing_and_same_stamp_corruption_of_both_sides_are_repaired(self):
        self.export("a")
        for partial in (True, False):
            for path in self.root.glob(".simple-block-exports/work-*/*-definitions/data.nbt"):
                if partial:
                    path.unlink()
                else:
                    stamp = path.stat().st_mtime_ns
                    path.write_text("bad")
                    os.utime(path, ns=(stamp, stamp))
            driver = "b" if partial else "c"
            self.export(driver)
            self.assertEqual((self.root / driver / "client-definitions/data.nbt").read_text(), "a11")
            self.assertEqual(self.hits()[-2:], [False, False])

    def test_interrupted_pair_is_never_replayed(self):
        def interrupt(side, mode, path, classes):
            self.java(side, mode, path, classes)
            if side == "client":
                raise InterruptedError
        self.export("a")
        with self.assertRaises(InterruptedError):
            self.export("b", java=interrupt)
        self.assertEqual(self.export("c"), "a11")
        self.assertEqual(self.hits()[-2:], [False, False])

    def test_changes_during_export_are_rejected(self):
        def edit(side, mode, path, classes):
            self.java(side, mode, path, classes)
            self.paths[0].write_text("changed")
        with self.assertRaisesRegex(RuntimeError, "changed during export"):
            self.export("a", java=edit)
        self.assertEqual(self.export("b"), "a11")
        self.assertFalse(any(self.hits()))

    def test_incomplete_or_disagreeing_outputs_rejected(self):
        for partial in (True, False):
            def disagree(side, mode, path, classes):
                self.java(side, mode, path, classes)
                if side == "server":
                    file = path / "data.nbt"
                    if partial:
                        file.unlink()
                    else:
                        file.write_text("bad")
            with self.assertRaises(ValueError):
                self.export("a" if partial else "b", java=disagree)

    def test_contention_falls_back_to_private_exports(self):
        self.export("a")
        with (self.root / ".simple-block-exports/export.lock").open("a+b") as lock, \
                patch.object(blocks, "EXPORT_LOCK_WAIT", 0):
            blocks.file_lock.lock(lock)
            self.assertEqual(self.export("b", "b"), "b11")
        self.assertEqual(self.export("c"), "a11")
        self.assertEqual(self.hits()[-2:], [True, True])

    def test_no_shared_workspace_for_unkeyed_or_nonstandard_invocations(self):
        for env in ({"PARITY_SHIM_RUN": ""}, {"PARITY_SHIM_REAL_PATH": ""}, {"PARITY_SHIM_HARNESS": "a~2"},
                    {"PARITY_JAVA_CACHE": "0"}, {"JAVA_TOOL_OPTIONS": "-Xmx1G"}, {"PATH": str(self.root / "bin")}):
            with self.subTest(env=env), patched_environment(env):
                self.assertIsNone(blocks.export_inputs(self.paths))
        (self.root / "lib/modules").unlink()
        self.assertIsNone(blocks.export_inputs(self.paths))
