"""tools/tuned_build.py: its two builds must name every function alike, and an incomplete play must not become a recording."""
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tests.environment import patched_environment
from tools import tuned_build


class TunedBuildTests(unittest.TestCase):
    def setUp(self):
        # Its space must reach the compiler inside one flag.
        self.folder = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="tuned build ")))

    def test_both_builds_differ_only_in_compiler_flags(self):
        calls, recordings = [], [b"first recording", b"second recording"]
        tuned = self.folder / "tuned"

        def run(command, **kwargs):
            if command[0] == "cargo" and "--release" in command:
                environment = dict(kwargs["env"])
                flags = environment.pop("CARGO_ENCODED_RUSTFLAGS").split("\x1f")
                target = Path(environment.pop("CARGO_TARGET_DIR"))
                calls.append((command, environment, flags, target))
                programs = target / "fixture-host/release"
                programs.mkdir(parents=True, exist_ok=True)
                for name in ("horizon-official", "horizon-ctl", "horizon-server"):
                    tuned_build.lab.binary(programs, name).write_text(name)
            elif command[1:2] == ["merge"]:
                Path(command[3]).write_bytes(recordings.pop(0))
            return subprocess.CompletedProcess(command, 0, "", "")

        with patch.object(tuned_build.subprocess, "run", side_effect=run), \
             patch.object(tuned_build, "host", return_value="fixture-host"), \
             patch.object(tuned_build, "profdata", return_value=Path("llvm-profdata")), \
             patch.object(tuned_build.lab, "ROOT", self.folder), patch.object(tuned_build.lab, "RESOURCES", self.folder), \
             patch.object(tuned_build.lab, "cargo_target", return_value=self.folder), \
             patch.object(tuned_build, "play_server"), patch.object(tuned_build, "play_game"), \
             patch.object(tuned_build.sys, "argv", ["tuned_build.py"]), \
             patched_environment(RUSTFLAGS="-Ctarget-feature=+crt-static"):
            tuned_build.os.environ.pop("CARGO_ENCODED_RUSTFLAGS", None)
            tuned_build.main()
            tuned_build.main()
        apart, counting, final, _, _, second = calls
        # What the first build compiles alone is used by the second only when all settings are the same.
        self.assertEqual(apart[1:], counting[1:])
        # It must leave the game to the second one: both crates at once need too much memory.
        self.assertEqual([word for before, word in zip(apart[0], apart[0][1:]) if before == "--bin"], ["chunk_install_bench"])
        # Nor may another option choose programs, such as `--bins`.
        choosing = ("--bin", "--all", "--workspace", "--example", "--test", "--bench")
        self.assertEqual([word for word in apart[0] if word.startswith(choosing)], ["--bin"])
        # Cargo makes a function's name from its own command and settings: one that differed would lose the counts.
        self.assertEqual(counting[:2], final[:2])
        own = "-Ctarget-feature=+crt-static"
        self.assertEqual(counting[2], [own, f"-Cprofile-generate={tuned / 'counts'}", *tuned_build.COUNTING])
        self.assertEqual(final[2][0], own)
        self.assertEqual([flag.split("=")[0] for flag in final[2][1:]], ["-Cprofile-use"])
        # Another recording is another flag, or Cargo could take the first build for up to date.
        self.assertNotEqual(final[2], second[2])
        self.assertEqual(Path(second[2][1].split("=", 1)[1]).read_bytes(), b"second recording")
        self.assertEqual(len(list((tuned / "used").glob("*.profdata"))), 1)
        self.assertNotEqual(counting[3], final[3])
        client = tuned_build.lab.binary(tuned / "fixture-host/release", "horizon-client")
        self.assertEqual(client.read_text(), "horizon-official")

    def test_only_a_complete_server_run_is_a_recording(self):
        report, raw = self.folder / "server.json", self.folder / "counts"
        runs = [{"behaviour": name, "bots": 10, "bots_joined": 10, "bots_failed": []} for name in ("explore", "build", "walk")]
        # Two programs, each run twice in each of the three passes.
        counts = [f"server-{program}_0-{process}.profraw" for program in (11, 22) for process in range(6)]

        def play(runs, counts, platform="linux"):
            shutil.rmtree(raw, ignore_errors=True)
            raw.mkdir()
            for name in counts:
                (raw / name).touch()
            report.write_text(json.dumps({"runs": runs}))
            with patch.object(tuned_build.subprocess, "run"), patch.object(tuned_build.sys, "platform", platform):
                tuned_build.play_server(Path("programs"), Path("bots"), report, raw)

        play(runs, counts)
        for wrong in ({"error": "the server exited"}, {"problems": {"panicked": 1}}, {"killed": True},
                      {"bots_joined": None}, {"bots_failed": [{"error": "kicked"}]}):
            with self.subTest(wrong), self.assertRaises(SystemExit):
                play([*runs[:2], {**runs[2], **wrong}], counts)
        for some in ([], runs[:2]):
            with self.subTest(runs=len(some)), self.assertRaises(SystemExit):
                play(some, counts)
        for some in (counts[:-1], counts[:6], []):
            with self.subTest(counts=len(some)), self.assertRaises(SystemExit):
                play(runs, some)
        # On Windows the game's `--help` writes no counts.
        play(runs, counts[3:], "win32")
        for some in (counts, counts[4:], counts[3:-1]):
            with self.subTest(windows=len(some)), self.assertRaises(SystemExit):
                play(runs, some, "win32")


if __name__ == "__main__":
    unittest.main()
