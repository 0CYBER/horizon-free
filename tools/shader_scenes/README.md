# Shader-pack scene suite

Photographs Horizon in the same fixed scenes every time, so a shader pack's
pictures can be compared with reference pictures (from Iris, or another
renderer) and with each other.

This repository doesn't run Iris: its LGPL licence keeps it out
([CONTRIBUTING.md](../../CONTRIBUTING.md)). Reference pictures are made wherever
you run Iris and dropped into `reference/` (or any folder you name); this tool
only reads them.

It needs a GPU and a built game, so it is a manual developer tool, not a CI job.
The pure parts (scene files, the camera check, picture comparison) have unit
tests in `tests/test_shader_scenes.py` and run without a GPU.

## Quick start

For the native End sky opt-in regression, see
[`end_sky.py`](end_sky.py). It generates four packs' source directories
and checks the eight captured frames, including the vanilla fallback.

```sh
# once: generate the shared world beside the scene file
python3 tools/shader_scenes/scenes.py pregen tools/shader_scenes/scenes.json

# photograph a pack (a zip or a folder); OUT holds <scene>.png
python3 tools/shader_scenes/scenes.py run tools/shader_scenes/scenes.json tools/shader_scenes/out/bsl path/to/BSL.zip

# what a run needs, without starting anything
python3 tools/shader_scenes/scenes.py check tools/shader_scenes/example.json

# compare with reference pictures dropped into reference/
python3 tools/shader_scenes/compare.py tools/shader_scenes/out/bsl --out tools/shader_scenes/out/bsl-report --sheets
```

`run` uses `target/fast/{horizon-client,horizon-ctl}` (or `--game`, `--ctl`,
`$HZ_GAME`, `$HZ_CTL`), horizon-ctl's own resources (or `--resources`,
`$HORIZON_TEST_RESOURCES`). It always renders
offscreen; `--visible` shows the window. On Linux without `DISPLAY` it starts an
Xvfb of its own (`--displays 96-99` picks its range, for lanes running in
parallel); with no display and no Xvfb it stops with a message saying what to
install. Every run gets throwaway game folders under `$HZ_SCRATCH` (or the
system temporary folder), removed afterwards; only the pictures and the report
are kept. A pack can also come from `$HORIZON_SCENE_SHADER_PACK`.

## Scene files

`scenes.json` is the standard suite (16 views: ground at noon, sunset, night and
in rain; bird's-eye; mobs; a dark cave and the same cave lit; a lush cave; under
water; the five Nether biomes; the End island). `example.json` is one scene to
copy.

```json
{
  "version": 1,
  "seed": "5",
  "resolution": [1280, 720],
  "options": { "renderDistance": 12, "fov": 70, "gamma": 0.5 },
  "gamerules": { "advance_time": false, "advance_weather": false, "spawn_mobs": false },
  "settle_seconds": 3,
  "scenes": [
    {
      "name": "ow_ground_noon",
      "dimension": "minecraft:overworld",
      "pos": [13.5, 68.0, -13.5],
      "yaw": 90.0,
      "pitch": 0.0,
      "time": 6000,
      "weather": "clear",
      "setup": ["setblock 10 67 -16 minecraft:torch"]
    }
  ]
}
```

| Key | Meaning |
| --- | --- |
| `version` | `1` |
| `seed` | The world seed, a number or a string |
| `resolution` | Window size; screenshots are exactly this |
| `options` | `options.txt` values, applied through `horizon-ctl options-set` (`fov` in degrees) |
| `gamerules` | Set before the first scene |
| `settle_seconds` | Default wait after a scene is placed (a scene's own value wins) |
| `world_from` | Optional: another spec whose pregenerated world this one uses |
| `scenes` | The views, in order; `setup` commands accumulate forward |

`pos` is the camera's feet (the eye is 1.62 above, spectator), and yaw/pitch
follow Minecraft: yaw 0 looks south (+Z), 90 west (-X); pitch 90 looks down.

## One shared world

`pregen` generates the terrain around every scene once and saves it beside the
spec as `scenes.world`; every `run` starts from a copy. Two fresh worlds on one
seed don't place trees identically (feature placement depends on worker-thread
timing), so comparing fresh worlds would measure world generation, not shaders.
The world is the player's own generated data and is never committed.

Each run applies the gamerules, then for each scene: setup commands, spectator
mode, teleport, time, weather, wait for chunks and the weather fade, the settle
time, F1, screenshot. Afterwards it reads the camera back (`state`) and warns
when the position, angles or an open screen differ from the scene;
`cameras.json` keeps what it saw.

## Reference pictures

Put one `<scene>.png` per scene in `reference/` (or pass another folder to
`compare.py`). They are not committed (see `.gitignore`) and shouldn't be
shared: pictures of the game hold its textures. A folder of another pack's
pictures works too, so two packs can be compared with each other.

`compare.py` downscales both pictures to 64x36 (box average, so animated water
and clouds count for little), then reports the mean absolute difference per
scene (0 identical, 255 black against white), ranked, and flags black,
washed-out or flat pictures. `--spec` compares exactly the scenes of a scene
file; `--sheets` writes a side-by-side PNG per scene.

## Files

| File | What it is |
| --- | --- |
| `scenes.py` | Horizon runner: `check`, `pregen`, `run`, `shell` |
| `compare.py` | The per-scene diff report (Horizon against reference pictures) |
| `scenes.json` | The standard 16-scene suite |
| `example.json` | One example scene |
| `reference/` | Drop-in folder for reference pictures |

Driving the game by hand: [docs/horizon-ctl-commands.md](../../docs/horizon-ctl-commands.md).
