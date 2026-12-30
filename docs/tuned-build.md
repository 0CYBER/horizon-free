# Tuned release build

`tools/tuned_build.py` builds the release's four programs with a recording of how they run (profile-guided
optimisation). Rust then knows which code runs often and which never does, and compiles each accordingly. The code and
the release profile stay the same, and so does the world the game makes. The Nightlies for Linux x64 and Windows x64 use it
when a recording is stored ([below](#in-the-nightlies)).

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
   looks at mobs, frames, chests, signs and particles. After this main part come
   [shorter flights](#graphics-apis-and-settings) with the other graphics APIs and settings. It stops when a part of this
   is missing. The recording holds Horizon's function names and counts, nothing of Minecraft's.
3. It builds the programs again with the recording. Only this step counts for players, and it is shorter than a normal
   release build, since code that never ran gets less work.

Make the recording on the system the build is for. Rust names functions differently on Windows than on Linux, so a
recording from one doesn't fit the other as it is. A Linux recording with its names translated gained
less on Windows than one made there.

### Graphics APIs and settings

A tuned build doesn't trade one graphics API for another: each has its own code, and what a recording says about one takes
nothing from the others. But code that a recording never reaches is compiled for size. The first recordings played one API
with the default settings, and the Windows one ran DirectX 12, as its machine had no Vulkan driver: 6 of Vulkan's 613
functions had counts, and Vulkan is what players on Windows get first.

So the game is played with every API of the system (Vulkan and OpenGL, on Windows DirectX 12 too), and with each:

- all five presets, and the larger settings one after the other: anti-aliasing, upscaling, frame generation, resolution
  scale, Improved Transparency, leaf culling, GPU culling, reduced far terrain, Simplify Chunks Past and Simplify Mobs Past;
- mesh shaders, indirect draws and flat draws, and HDR;
- a classic shader pack, and Horizon's own packs, traced ones included. OpenGL refuses Horizon's own.

Not every combination of them: code only has to run to count as used, and two settings at once run the code of both. The
server and the main game, on the API that most players get, weigh 8 times as much as each of these flights.

It needs a driver for each API, and Mesa's software ones will do: `mesa-vulkan-drivers`, `libegl1` and `libgl1-mesa-dri`
on Linux; on Windows, what `recordings.yml` downloads. When the game draws with another API than asked for, or refuses a
pack, the tool stops. It also stops when mesh shaders, flat draws or GPU culling never drew on Vulkan: the game leaves them
out without a word when a limit of the driver rules them out. Only a traced pack that crashes the driver three times is left
out, with a warning: traced water does that with Ubuntu 24.04's Mesa 25.2, and runs with 26.3 on Windows.

The game leaves out on a software adapter what only pays off on a graphics card (mesh shaders, occlusion culling, GPU
clouds); the tool sets `HORIZON_SOFTWARE_AS_CARD=1`, which turns it on there. Flat draws, on which mesh shaders build, then
also accept the 128 MiB buffers of Mesa's software driver. Windows' own DirectX 12 one has no mesh shaders.

### With a stored recording

`--recording F` skips the first two steps, so the tuned build takes about as long as a normal one. `F` is the `play.profdata`
(in the same `tuned` folder as above) of this commit or an earlier one. Keep it somewhere and use it for the next builds.

A recording finds a function by its name and the shape of its code. Cargo changes the names in a crate when its version,
features, dependencies or profile change, and in every crate that uses it. After 12 hours and 123 commits only 38% of the
functions that ran still had their counts. So the tool first corrects the names (`tools/recording_fit.py`), and then 95% had
them. For that, Cargo goes through the build once without compiling anything: 15 seconds on 4 cores.

A function whose code changed is compiled as in a normal build, so a recording gains less with time. The functions that run
most change most too:

| Age of the recording, Linux | Functions that ran and still had counts | Their share of all counts |
| --- | --- | --- |
| 12 hours, 123 commits | 95% | 82% |
| 6 days, 2,111 commits | 80% | 51% |
| 1 day, but from before the largest crates were built in 16 units | 41% | 53% |
| 7 days, and from before that change | 35% | 33% |

With the last one, `/pregen` was as fast as in a normal build, where the first one took 3 to 5% less processor time (commit
`8833746f2c`, two machines, 5 runs each). Neither was slower on average. So make a new recording about every week, after a
change of the release profile, and always for a new version of Rust: the tool stops when the recording is from another
version, or from another system. The build uses a copy in `used`, named after its content, so another recording always
compiles again.

Measured with a recording 104 commits old, on GitHub's machines with 4 cores, commit `8cd4cdeea1`, on 2026-12-28. Both builds
ran one after the other on the same machine. The build time is for the whole tool, the correction included. These
builds had counts for 93% of the functions: a mistake in the correction was fixed after them.

| | Release build | Tuned build with a stored recording |
| --- | --- | --- |
| Build time, Linux, two machines | 25 min 11 s, 22 min 11 s | 22 min 9 s, 19 min 57 s |
| Build time, Windows, two machines | 48 min 0 s, 53 min 7 s | 42 min 24 s, 45 min 52 s |
| Game file, Linux and Windows | 280 MB, 239 MB | 239 MB, 207 MB |
| `/pregen` 71x71, processor ms per chunk, Linux, two machines | 8.5, 5.9 | 7.7, 5.7 |
| The same on Windows, two machines | 8.6, 8.8 | 7.9, 8.0 |
| 10 bots among mobs, ms per tick, Linux, two machines | 11.3, 9.3 | 11.0, 8.3 |
| The same on Windows, two machines | 13.6, 16.0 | 11.7, 14.2 |

Speeds are the mean of 5 runs, and the two games took turns. The runs of the mobs overlap on all four machines, so take
them as a hint. All of 5,929 chunks from one seed had the same blocks and biomes.

### In the Nightlies

`game-build.yml` builds Linux x64 and Windows x64 with the recordings that `tools/ci/recordings.json` names. They are files
of the release `recordings` of [horizon-recordings](https://github.com/horizon-rust/horizon-recordings), and the build only
uses one with the right SHA-256. It makes a normal build, and says why in a warning, when none is stored, when it is from
another version of Rust, when it doesn't download or can't be read, or when the tuned build fails, takes too long or makes a
program that a release check refuses. So a recording can never stop a Nightly. To go back to normal builds, take the entry
out.

`recordings.yml` makes new ones on main each Monday, or by hand (`gh workflow run recordings.yml`): it uploads both and opens
the pull request that changes `recordings.json`. To make them for a commit off main, push it to a `dry-run/recordings-*`
branch: they are then artifacts of that run only. It uses the secret `RECORDINGS_TOKEN`, a
fine-grained token for horizon-recordings and horizon that can write contents and pull requests.

To store one by hand, on each of the two systems:

1. Run `python3 tools/tuned_build.py` on an up to date main.
2. Run `python3 tools/ci/recording.py pack linux target/tuned/play.profdata` (or `pack windows`). It packs the recording and
   changes `recordings.json`.
3. Upload the packed file to the release `recordings` of horizon-recordings, and open a pull request with the change of
   `recordings.json`.

A new one is due about every week, after a change of the release profile, and for each new version of Rust. The build warns when the
recording is over 7 days old. A recording holds function names and counts. It decides how Rust compiles the code and not what
the code does.

The other systems, the Linux server archive and the SDK that native mods run on are still normal builds.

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

The recording costs more than it saves once: step 1 takes about 19 minutes and step 2 about 5. Step 1 compiles the game's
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
14.5 GB. That was before the scenes of step 2 ran as functions of a data pack: its game part now takes 3 minutes there, not 37.

## What it can cost

- Code that the recording never reached is compiled for size. When players do something often that is missing there, add
  it in the tool: to `SERVER` (options of `server_bench.py`), to `FLIGHTS` (a flight in `SCENES` of
  `graphics_bench.py`), to `SCENES` (a scene in `STRESS` of `stress_scenes.py`), or to `SETTINGS` or `sessions` (a
  graphics setting).
- Native mods run on the SDK's build of the game ([native mods](native-mods.md)), which this tool doesn't build.
- Measured on Linux x64 and Windows x64 only.
