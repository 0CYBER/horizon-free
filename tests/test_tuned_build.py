"""tools/tuned_build.py: its two builds must name every function alike, and an incomplete play must not become a recording."""
import json
import shutil
import subprocess
import tempfile
import types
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
            elif command[0] == "cargo":
                bots = Path(kwargs["env"]["CARGO_TARGET_DIR"]) / "fixture-host/fast"
                bots.mkdir(parents=True, exist_ok=True)
                tuned_build.lab.binary(bots, "horizon-bots").touch()
            elif command[1:2] == ["merge"]:
                Path(command[3]).write_bytes(recordings.pop(0))
            elif command[1:2] == ["show"]:
                return subprocess.CompletedProcess(command, 0, "    Block counts: [1]\n", "")
            return subprocess.CompletedProcess(command, 0, "", "")

        def play_server(programs, bots, out, raw):
            (raw / "server-1_0-1.profraw").touch()

        def play_game(programs, raw, session, main=False):
            (raw / f"{'main' if main else f'extra-{session.api}-{session.name}'}-1_0.profraw").touch()

        with patch.object(tuned_build.subprocess, "run", side_effect=run), \
             patch.object(tuned_build, "host", return_value="fixture-host"), \
             patch.object(tuned_build, "profdata", return_value=Path("llvm-profdata")), \
             patch.object(tuned_build.lab, "ROOT", self.folder), patch.object(tuned_build.lab, "RESOURCES", self.folder), \
             patch.object(tuned_build.lab, "cargo_target", return_value=self.folder), \
             patch.object(tuned_build, "play_server", play_server), \
             patch.object(tuned_build, "play_game", play_game), \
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

    def test_a_recording_without_one_of_its_parts_stops(self):
        counts = self.folder / "counts"
        counts.mkdir()
        # Sessions of any system will do, so the same ones on each.
        played = [tuned_build.Session("flat", "opengl"), tuned_build.Session("mesh", "vulkan")]
        names = ["server", "main", "extra-opengl-flat", "extra-vulkan-mesh"]
        for name in names:
            (counts / f"{name}-1_0.profraw").touch()
        with patch.object(tuned_build.subprocess, "run") as run:
            tuned_build.merged(self.folder, Path("llvm-profdata"), played)
            self.assertEqual(sum(word.startswith("--weighted-input=") for word in map(str, run.call_args.args[0])), len(names))
            for name in ("server", "main", "extra-opengl-flat"):
                with self.subTest(name), self.assertRaisesRegex(SystemExit, name):
                    file = counts / f"{name}-1_0.profraw"
                    file.unlink()
                    try:
                        tuned_build.merged(self.folder, Path("llvm-profdata"), played)
                    finally:
                        file.touch()

    def test_nothing_of_a_crashed_attempt_is_merged(self):
        counts = self.folder / "counts"
        counts.mkdir()
        for name in ("server", "main", "extra-vulkan-traced_lights"):
            (counts / f"{name}-1_0.profraw").touch()
        lights, water = (tuned_build.Session(name, "vulkan", attempts=3) for name in ("traced_lights", "traced_water"))
        controller, game = (counts / f"extra-vulkan-traced_water-{program}_0.profraw" for program in ("ctl", "game"))
        # What each of the three attempts leaves before it crashes, or `None` where it ends well.
        for attempts, merged in (([[controller]] * 3, 3), ([[]] * 3, 3), ([[controller], None], 5)):
            left = iter(attempts)

            def play_game(programs, raw, session):
                self.assertFalse(controller.exists(), "an attempt starts without the counts of the last one")
                files = next(left)
                for file in (controller, game) if files is None else files:
                    file.touch()
                if files is not None:
                    raise tuned_build.Crashed("crashed")

            with self.subTest(attempts=attempts), patch.object(tuned_build, "play_game", play_game), \
                 patch.object(tuned_build.subprocess, "run") as run:
                played = [lights, *([water] if tuned_build.play_session(Path(), counts, water) else [])]
                tuned_build.merged(self.folder, Path("llvm-profdata"), played)
                inputs = [word for word in map(str, run.call_args.args[0]) if word.startswith("--weighted-input=")]
                self.assertEqual(len(inputs), merged)

    def test_a_session_that_never_draws_its_own_way_stops(self):
        for name in tuned_build.DRAWS:
            (self.folder / f"extra-vulkan-{name}-1_0.profraw").touch()
        for counts, stops in (("[0, 12, 3]", False), ("[0, 0]", True), (None, True)):
            shown = "Counters:\n" + (f"  name:\n    Counters: 3\n    Block counts: {counts}\n" if counts else "") + "Total functions: 9\n"
            with self.subTest(counts), patch.object(tuned_build, "APIS", ("vulkan",)), \
                 patch.object(tuned_build.subprocess, "run", return_value=types.SimpleNamespace(stdout=shown)):
                if stops:
                    with self.assertRaisesRegex(SystemExit, "never ran"):
                        tuned_build.check_draws(self.folder, Path("llvm-profdata"))
                else:
                    tuned_build.check_draws(self.folder, Path("llvm-profdata"))

    def test_a_game_that_draws_with_another_graphics_api_stops(self):
        vulkan = tuned_build.Session("main", "vulkan")
        tuned_build.check_renderer("", vulkan, {"renderer": {"gpu": "llvmpipe", "backend": "Vulkan"}})
        # What the Windows recording of #30786 did: no Vulkan driver, so DirectX 12.
        for renderer in ({"backend": "Dx12"}, {"backend": "Gl"}, None):
            with self.subTest(renderer), self.assertRaisesRegex(SystemExit, "vulkan"):
                tuned_build.check_renderer("", vulkan, {"renderer": renderer})

    def test_a_refused_shader_pack_stops(self):
        tuned_build.check_pack("", "golden_hour", "shader pack golden_hour 1.0.0: Colour grade in 12 ms")
        classic = "shader pack classic_passes: 5 programs (final composite) in 80 ms"
        tuned_build.check_pack("", "classic_passes", classic)
        loading = "shader pack classic_passes: mc_Entity for 3 of 9 block states in 2 ms"
        for pack, log in (("golden_hour", ""),
                          ("golden_hour", "shader pack golden_hour 1.0.0: Colour grade in 12 ms\nshader pack golden_hour refused: post.wgsl: Validation Error"),
                          ("classic_passes", loading),
                          ("classic_passes", f"{classic}\nshader pack classic_passes: turned off: out of memory")):
            with self.subTest(log), self.assertRaisesRegex(SystemExit, pack):
                tuned_build.check_pack("", pack, log)

    def test_a_crash_ends_the_recording_unless_the_session_has_more_attempts(self):
        for attempts, crashes, played in ((3, 2, True), (3, 3, False), (1, 0, True), (1, 1, None)):
            with self.subTest(attempts=attempts, crashes=crashes), \
                 patch.object(tuned_build, "play_game", side_effect=[tuned_build.Crashed("crashed")] * crashes + [None]) as play:
                session = tuned_build.Session("traced", "vulkan", attempts=attempts)
                if played is None:
                    with self.assertRaises(RuntimeError):
                        tuned_build.play_session(Path(), Path(), session)
                else:
                    self.assertEqual(tuned_build.play_session(Path(), Path(), session), played)
                    self.assertEqual(play.call_count, min(crashes + 1, attempts))
        # A command that fails in a running game is no crash of the driver.
        with patch.object(tuned_build, "play_game", side_effect=RuntimeError("wait-ready: timed out")) as play:
            with self.assertRaises(RuntimeError):
                tuned_build.play_session(Path(), Path(), tuned_build.Session("traced", "vulkan", attempts=3))
            self.assertEqual(play.call_count, 1)


if __name__ == "__main__":
    unittest.main()
