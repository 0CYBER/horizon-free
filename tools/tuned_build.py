#!/usr/bin/env python3
"""A tuned release build: Rust compiles the game with a recording of how it runs (profile-guided optimisation).

    rustup component add llvm-tools
    python3 tools/tuned_build.py                  # the release's four programs, in target/tuned/<platform>/release
    python3 tools/tuned_build.py --recording F    # the same with an earlier recording, without steps 1 and 2

1. Builds the release's programs so that they count what they do (target/tuned/recording).
2. Plays them for a few minutes with Horizon's own benchmarks: bots on a server that explore, build and stand among
   mobs, then flights and the many-entity scenes in the game, drawn offscreen.
3. Builds the programs again with the counts. The settings are the release's own, so nothing else differs.

An earlier recording first gets the names that the functions have now (recording_fit.py). What it gains then, and how long
it lasts: docs/tuned-build.md.

Run it once at a time in a checkout and target folder, and not beside server_bench.py: they share folders.

Needs the prepared game files (docs/parity-workflow.md) and time for two release builds. The counts name Horizon's
functions and nothing of Minecraft's. A function that this play never reaches is compiled for size, not for speed:
extend SERVER, FLIGHTS or SCENES when something that players do often is missing. What it gains: docs/tuned-build.md.
"""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

try:
    from . import graphics_bench, lab, recording_fit, stress_scenes
except ImportError:
    import graphics_bench
    import lab
    import recording_fit
    import stress_scenes

PROGRAMS = ("horizon-official", "horizon-ctl", "horizon-prepare", "horizon-server")
PASSES = ("explore", "build", "walk")
# Another seed than server_bench.py's default, so that measuring with that one is a fair test.
SERVER = ("--servers", "horizon", "--bots", "10", "--behaviour", ",".join(PASSES), "--seed", "424242",
          "--entities", "200,20,300", "--difficulty", "hard", "--join-every", "0.5", "--warmup", "10", "--seconds", "40")
FLIGHTS = ("village", "forest", "mountain")
FLIGHT_DISTANCE = 8
SCENES = ("stress_mob_ai", "stress_held", "stress_frames", "stress_chests", "stress_signs", "stress_particles")
# Below it, the game leaves out entities that the scenes hold in view (stress_scenes.py).
SCENE_DISTANCE = 16
SECONDS = 6
# A machine without a graphics card draws on its processor: a small picture runs the game's own code just the same.
PICTURE = ("--width", "320", "--height", "180")
START_SECONDS = 300
# No optimisation across crates in the programs that only count: with it, their build needed more than 16 GB. Compiler flags
# and not cargo's setting, because cargo's settings are part of every function's name, by which the counts are found again.
COUNTING = ("-Clinker-plugin-lto=no", "-Clto=off")
# LLVM ran out of rustc's usual stack on horizon-mod-vocab while it added the counters.
STACK = str(128 << 20)


def release(target: Path, *extra: str) -> tuple[list, dict[str, str]]:
    """The release workflow's cargo command for the programs, with `extra` compiler flags, and its environment."""
    # The caller's own flags stay: Windows releases link the C runtime in. Cargo prefers the encoded ones too, and only
    # they can hold a path with a space. Flags of a cargo config are replaced, as in the other release builds
    # (.cargo/config.toml).
    encoded = os.environ.get("CARGO_ENCODED_RUSTFLAGS")
    own = os.environ.get("RUSTFLAGS", "").split() if encoded is None else [flag for flag in encoded.split("\x1f") if flag]
    environment = {**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_ENCODED_RUSTFLAGS": "\x1f".join([*own, *extra]),
                   "RUST_MIN_STACK": STACK}
    # With a target named, the flags stay off build scripts and macros: they only run during the build.
    command = ["cargo", "build", "--release", "--locked", "--target", host()]
    for program in PROGRAMS:
        command += ["-p", program]
    return command, environment


def build(target: Path, *extra: str, apart: bool = False) -> Path:
    """Build the programs; the folder they are in. `apart` compiles the game's second largest crate before the largest one:
    slower, but both at once need much more memory."""
    command, environment = release(target, *extra)
    if apart:
        # Any program of horizon-client-lib will do. The others are named too, or the crates would get other features.
        subprocess.run([*command, "-p", "horizon-client-lib", "--bin", "chunk_install_bench"], cwd=lab.ROOT, env=environment,
                       check=True)
    for program in PROGRAMS:
        command += ["--bin", program]
    subprocess.run(command, cwd=lab.ROOT, env=environment, check=True)
    folder = target / host() / "release"
    # Players, the server and the benchmarks know the official game by this name (.github/workflows/game-build.yml).
    shutil.copy2(lab.binary(folder, "horizon-official"), lab.binary(folder, "horizon-client"))
    return folder


def fitted(recording: Path, folder: Path, merge: Path) -> Path:
    """`recording`, of an earlier commit, with the names that Rust gives the functions now."""
    # Cargo goes through the whole build in a folder of its own, with a program in place of rustc that compiles nothing.
    numbers = folder / "numbers"
    shutil.rmtree(numbers, ignore_errors=True)
    numbers.mkdir(parents=True)
    wrapper = lab.binary(numbers, "crate_numbers")
    subprocess.run(["rustc", "-O", "--edition", "2024", "-o", wrapper, lab.ROOT / "tools/crate_numbers.rs"], cwd=lab.ROOT,
                   check=True)
    command, environment = release(numbers / "build")
    for program in PROGRAMS:
        command += ["--bin", program]
    subprocess.run(command, cwd=lab.ROOT, check=True,
                   env={**environment, "RUSTC_WRAPPER": str(wrapper), "CRATE_NUMBERS": str(numbers)})
    result = folder / "fitted.profdata"
    recording_fit.fit(recording, result, merge, numbers, merge.parent.parent / "lib")
    shutil.rmtree(numbers)
    return result


def rustc(*arguments: str) -> str:
    return subprocess.run(["rustc", *arguments], cwd=lab.ROOT, check=True, capture_output=True, text=True).stdout.strip()


def host() -> str:
    return rustc("--print", "host-tuple")


def profdata() -> Path:
    """llvm-profdata of the compiler in use: only a tool of the same LLVM reads its counts."""
    tool = lab.binary(Path(rustc("--print", "sysroot")) / "lib/rustlib" / host() / "bin", "llvm-profdata")
    if not tool.is_file():
        raise SystemExit("llvm-profdata is missing: rustup component add llvm-tools")
    return tool


def play_server(programs: Path, bots: Path, out: Path, raw: Path) -> None:
    """Bots explore new land, build and walk among mobs on a dedicated server."""
    # A file for each process (%p) of each program (%m).
    environment = lab.game_env(HORIZON_BENCH_BIN=programs, LLVM_PROFILE_FILE=raw / "server-%m-%p.profraw")
    subprocess.run([sys.executable, lab.ROOT / "tools/server_bench.py", *SERVER, "--bots-bin", bots, "--out", out],
                   cwd=lab.ROOT, env=environment, check=True)
    # server_bench.py notes a run that failed in its report and ends well.
    runs = json.loads(out.read_text(encoding="utf-8"))["runs"]
    if sorted(run["behaviour"] for run in runs) != sorted(PASSES):
        raise SystemExit(f"the server's recording is incomplete, it needs the passes {', '.join(PASSES)}. Report: {out}")
    for run in runs:
        wrong = {key: run[key] for key in ("error", "problems", "killed", "bots_failed") if run.get(key)}
        if wrong or run.get("bots_joined") != run["bots"]:
            raise SystemExit(f"the server's recording is incomplete ({run['behaviour']}, {run.get('bots_joined')} of "
                             f"{run['bots']} bots joined): {wrong}. Report: {out}")
    # In each pass horizon-server runs twice, to import the settings and to play, and so does the game: `--help`, to see
    # that it starts, and to play. A process that crashed, even while it was stopping, wrote no counts. Nor does the game's
    # `--help` on Windows: it ends with std::process::exit, which skips the writing there.
    game = len(PASSES) if sys.platform == "win32" else 2 * len(PASSES)
    written = Counter(file.name.split("-")[1] for file in raw.glob("server-*.profraw"))
    if sorted(written.values()) != [game, 2 * len(PASSES)]:
        raise SystemExit(f"the game should have written counts {game} times to {raw} and horizon-server {2 * len(PASSES)} "
                         f"times, not {sorted(written.values())}")


def write_scenes(world: Path) -> None:
    """Each scene's Minecraft commands as functions of a data pack. The game runs one command a tick when it is told each,
    and the 2,000 of all scenes took most of the play: two minutes, and half an hour where pictures are drawn slowly."""
    functions = world / "datapacks/tuned/data/tuned/function"
    functions.mkdir(parents=True)
    # From data packs of format 101 on, for any later version of the game.
    (world / "datapacks/tuned/pack.mcmeta").write_text(
        json.dumps({"pack": {"description": "scenes", "min_format": 101, "max_format": 999999}}), encoding="utf-8")
    for name in SCENES:
        for step, lines in (("setup", stress_scenes.setup(name, first=name == SCENES[0])), ("cleanup", stress_scenes.cleanup(name))):
            # The last line answers: the function ran to its end. One with a line that the game can't read isn't there at all.
            # A command that finds nothing to do says nothing, as before with one command at a time.
            (functions / f"{name}_{step}.mcfunction").write_text("\n".join([*lines, f'tellraw @a "{name} {step} done"']) + "\n",
                                                                 encoding="utf-8")


def run_scene(game: graphics_bench.Game, name: str, step: str) -> None:
    reply = game.run("command", f"function tuned:{name}_{step}")
    if f"{name} {step} done" not in reply.get("chat", ()):
        raise SystemExit(f"the {step} of the scene {name} didn't run: {reply}")


def play_game(programs: Path, raw: Path) -> None:
    """Fly over new land, then stand in front of mobs, frames, chests, signs and particles. Not with perf_bench.py: it
    waits until no chunk is meshed any more, which a game drawn in software may never reach."""
    with lab.temp_folder("tuned-build-") as scratch:
        folder = Path(scratch)
        (folder / "options.txt").write_text(graphics_bench.OPTIONS.format(distance=FLIGHT_DISTANCE), encoding="utf-8")
        socket = folder / "control.sock"
        # A file for each program (%m): horizon-ctl runs too often for one each time.
        environment = lab.game_env(LLVM_PROFILE_FILE=raw / "game-%m.profraw")
        game = graphics_bench.Game(lab.binary(programs, "horizon-ctl"), socket, environment, folder)
        # Started here and not by horizon-ctl: the counts are only complete once the process has ended.
        process = subprocess.Popen(
            [lab.binary(programs, "horizon-client"), "--control-socket", socket, "--world", "Tuned", "--seed", graphics_bench.SEED,
             "--creative", "--render-distance", str(FLIGHT_DISTANCE), "--resources", lab.RESOURCES, "--no-pause", "--weather",
             "clear", "--time", "6000", "--offscreen", *PICTURE], cwd=folder, env=environment, stdin=subprocess.DEVNULL)
        try:
            for _ in range(START_SECONDS):
                if process.poll() is not None or "error" not in game.run("status", check=False):
                    break
                time.sleep(1)
            game.run("wait-ready", 300)
            write_scenes(folder / "saves/Tuned")
            game.run("command", "reload")
            scenes = [scene for scene in graphics_bench.SCENES if scene[0] in FLIGHTS] + list(map(stress_scenes.scene, SCENES))
            for name, start, end, pitch in scenes:
                print(f"recording {name}", flush=True)
                if name == SCENES[0]:
                    game.run("render-distance", SCENE_DISTANCE)
                game.run("tp", *start)
                game.run("wait-ready", 300)
                if name in SCENES:
                    run_scene(game, name, "setup")
                game.run("fly", *start, *end, SECONDS, pitch)
                if name in SCENES:
                    run_scene(game, name, "cleanup")
            game.run("quit")
            if process.wait(timeout=300):
                raise SystemExit(f"the game ended with {process.returncode}")
        finally:
            process.kill()
            process.wait()
    if len(list(raw.glob("game-*.profraw"))) != 2:
        raise SystemExit(f"not both the game and horizon-ctl wrote their counts to {raw}")


def record(folder: Path, merge: Path) -> Path:
    """Build the counting programs, play them, and merge what they counted into one recording."""
    raw = folder / "counts"
    # Counts of an earlier run belong to other code.
    if raw.exists():
        shutil.rmtree(raw)
    bots = folder / "bots"
    subprocess.run(["cargo", "build", "--profile", "fast", "--locked", "--target", host(), "-p", "horizon-bots"],
                   cwd=lab.ROOT, check=True, env={**os.environ, "CARGO_TARGET_DIR": str(bots)})
    built = build(folder / "recording", f"-Cprofile-generate={raw}", *COUNTING, apart=True)
    # The server looks for the game files a few folders above itself, and the build's folder is too deep for that.
    programs = lab.ROOT / ".local/tuned-build"
    programs.mkdir(parents=True, exist_ok=True)
    for name in ("horizon-client", "horizon-ctl", "horizon-server"):
        shutil.copy2(lab.binary(built, name), programs)
    play_server(programs, lab.binary(bots / host() / "fast", "horizon-bots"), folder / "server.json", raw)
    play_game(programs, raw)
    counts = sorted(raw.glob("*.profraw"))
    recording = folder / "play.profdata"
    subprocess.run([merge, "merge", "-o", recording, *counts], check=True)
    return recording


def named(recording: Path, folder: Path) -> Path:
    """A copy of the recording that is named after what it holds: Cargo compiles again when a flag changes, and is not
    known to when only a file that a flag names does."""
    folder.mkdir(parents=True, exist_ok=True)
    copy = folder / f"{hashlib.sha256(recording.read_bytes()).hexdigest()[:16]}.profdata"
    if not copy.exists():
        # Under its name only when it is whole.
        os.replace(shutil.copy2(recording, folder / "copying"), copy)
    return copy


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--recording", type=Path, help="use this recording, of this commit or an earlier one, instead of making one")
    args = parser.parse_args()
    folder = lab.cargo_target() / "tuned"
    # Asked for now, not after half an hour of building.
    merge = profdata()
    if args.recording:
        recording = args.recording.resolve()
        if not recording.is_file():
            parser.error(f"{recording}: no such recording")
        recording = fitted(recording, folder, merge)
    else:
        if not lab.RESOURCES.is_dir():
            parser.error(f"{lab.RESOURCES}: the game files aren't prepared (docs/parity-workflow.md)")
        recording = record(folder, merge)
    used = named(recording, folder / "used")
    programs = build(folder, f"-Cprofile-use={used}")
    # Only now: had the build failed, the recording of the last good one would be gone.
    for old in used.parent.glob("*.profdata"):
        if old != used:
            old.unlink()
    print(programs)
    return 0


if __name__ == "__main__":
    sys.exit(main())
