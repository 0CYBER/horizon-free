# Tuned release build

`tools/tuned_build.py` builds the release's four programs with a recording of how they run (profile-guided
optimisation). Rust then knows which code runs often and which never does, and compiles each accordingly. The code and
the release profile stay the same, and so does the world the game makes. The release workflow doesn't use it.

```sh
rustup component add llvm-tools
python3 tools/tuned_build.py
```

On Linux without a screen, put `xvfb-run -a` in front. The programs are in `target/tuned/<platform>/release`, or in
`$CARGO_TARGET_DIR/tuned/<platform>/release` when that is set. Run it once at a time in a checkout and target
folder, and not beside `tools/server_bench.py`: they share folders. It needs the prepared game files
([parity workflow](parity-workflow.md)), as it plays the real game:

1. It builds the programs with counters in them.
2. It plays them: 10 bots explore, build and walk among mobs on a server, then the game flies over three landscapes and
   looks at mobs, frames, chests, signs and particles. It stops when a part of this is missing. The recording holds Horizon's function names and counts,
   nothing of Minecraft's.
3. It builds the programs again with the recording. Only this step counts for players, and it is shorter than a normal
   release build, since code that never ran gets less work.

Make the recording on the system the build is for. Rust names functions differently on Windows than on Linux, so a
recording from one doesn't fit the other as it is. A Linux recording with its names translated gained
less on Windows than one made there.

`--recording target/tuned/play.profdata` (in the same `tuned` folder as above) skips the first two steps. The build uses a
copy in `used`, named after its content, so another recording always compiles again.

A recording finds a function by its name, and Cargo changes the names in a crate when its version, features, dependencies or profile
change, or the Rust version does. Those crates are then compiled as if there were no recording for them, without an error.

## What it gains

Linux x64, 4 cores and 16 GB, Rust 1.99.1, commit `dc8643a492`, on 2026-12-27. Each build was timed once. The two games
took turns.

| | Release build | Tuned build |
| --- | --- | --- |
| Build time (tuned: step 3 only) | 17 min 18 s | 14 min 37 s |
| Peak memory of the build | 11.9 GB | 9.2 GB |
| Game file | 278 MB | 230 MB |
| `/pregen` 71x71, chunks per second, 6 runs | 873 | 911 |
| Peak memory of that server | 464 MB | 383 MB |
| 800 cows and villagers, ms per tick, 4 runs | 6.8 (5.0 to 8.1) | 5.8 (4.6 to 6.8) |

A second tuned build, made by the whole tool in one go, was 5% faster than the release build at `/pregen` (3 runs) and
used 8% less memory there.

All of 3,249 chunks from one seed had the same blocks and biomes. Things that the recording doesn't play were no slower:
the Nether, an explosion of 3,072 TNT, zombies fighting iron golems, flowing water. The frame rate was the same, but the
test machine draws in software, so a real graphics card may show something else.

The recording costs more than it saves once: step 1 takes about 19 minutes and step 2 about 8. Step 1 compiles the game's
two largest crates one after the other. Both at once took 15 minutes, but 17.4 GB. The whole tool now needs about 10 GB
(commit `5bec7ec909`).

### On Windows

Windows x64 on GitHub's `windows-latest` (4 cores), Rust 1.99.1, commit `5bec7ec909`, on 2026-12-27, with a recording made
on Windows. Each build was timed once. The two games took turns, on two machines. Speeds are the middle of 5 runs.

| | Release build | Tuned build |
| --- | --- | --- |
| Build time (tuned: step 3 only) | 41 min | 36 min |
| Peak memory of the build | 15.9 GB | 15.4 GB |
| Game file | 238 MB | 202 MB |
| `/pregen` 71x71, chunks per second, machine 1 | 799 | 859 |
| The same on machine 2 | 447 | 475 |
| 10 bots among mobs, ms per tick, machine 1 | 10.6 (8.6 to 11.8) | 8.7 (7.6 to 10.0) |
| The same on machine 2 | 14.4 (12.3 to 17.8) | 12.5 (10.7 to 12.7) |

In six such comparisons `/pregen` was 5 to 10% faster. All of 5,929 chunks from one seed had the same blocks and biomes.
The frame rate wasn't measured, as these machines have no graphics card.

The whole tool took 1 hour 47 minutes there: step 1 about 35 minutes, step 2 about 41, step 3 about 31. It used up to
14.5 GB.

## What it can cost

- Code that the recording never reached is compiled for size. When players do something often that is missing there, add
  it in the tool: to `SERVER` (options of `server_bench.py`), to `FLIGHTS` (a flight in `SCENES` of
  `graphics_bench.py`) or to `SCENES` (a scene in `STRESS` of `stress_scenes.py`).
- Native mods run on the SDK's build of the game ([native mods](native-mods.md)), which this tool doesn't build.
- Measured on Linux x64 and Windows x64 only.
