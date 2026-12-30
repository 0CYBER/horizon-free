# Shader API

Horizon has its own shader packs: WGSL written against stages of Horizon's renderer, checked before it runs. This
page is the **Horizon shader API**. A separate clean-room loader reads the existing `shaders/` pack format (its own
spec, not part of this API); both sit on the same renderer hooks. The earlier implementation was removed on
2026-10-24; this API was written from scratch after it.

## Overview: what a shader author will be able to do

Write WGSL against documented stages of Horizon's renderer, with typed inputs, options the player can change, a
reload as soon as a file is saved and an overlay that shows what each pass costs and draws. The renderer keeps
everything that makes it fast (culling, batching, LOD, the mesher); a pack changes how surfaces and light look, not
how the world is fed to the GPU.

## The design

- **A pack** is a folder or a zip with `horizon-shaders.toml` (id, name, version, the `api` line, the stages it
  uses, its options) and WGSL files. No preprocessor and no other shading language: WGSL is what wgpu validates and
  compiles for Vulkan, Metal and DirectX 12.
- **Stages, not pipelines.** A stage is a function with a fixed signature that the renderer calls inside its own pass,
  for example a terrain material (`fn material(input: TerrainInput) -> Surface`), the lighting of the visible
  surfaces, the sky, an optional shadow pass, and a chain of full-screen post passes ending in the frame. A pack
  that leaves a stage out gets vanilla's look for it.
- **Typed inputs.** Each stage receives structs (the frame: time, camera, sun and moon, weather, fog; the surface:
  position, normal, block and its light) whose WGSL is generated from the Rust types the renderer uploads. The
  generated reference lists every field with its unit and range, and a test fails when it drifts.
- **Options are WGSL `override` constants.** The manifest declares each option (on/off, a number in a range, a choice)
  with its default; the game shows them on the pack's settings screen and sets them when it builds the pipeline. No
  text substitution, and every option combination is validated the same way.
- **Hot reload.** The game watches the pack's folder. A saved file is validated with naga and the stage rebuilt; on an
  error the last good version keeps drawing and the error, with its file and line, is shown in the overlay.
- **Debug overlay.** GPU time per stage and pass (timestamp queries), the targets each pass writes (show any of them
  full-screen), the pack's options and its compile errors.
- **Budgets.** A pack declares the targets and passes it needs; the renderer refuses more than its limits, and the
  benchmark ([benchmark-report.md](../benchmark-report.md)) records the pack and its cost, so "fast" stays measured.
- **Off by default.** Without a pack the renderer is vanilla's look, and no pack code runs.

## The pack format (schema 1)

A pack is a folder, or the same files zipped as a `.hshader`, with `horizon-shaders.toml` at its root
(crate `horizon-shader-api`; the sample with every key is
`crates/horizon-shader-api/tests/samples/schema-1/`):

```toml
schema = 1                 # the manifest's format; a reader refuses schemas newer than it knows
id = "soft_light"          # [a-z0-9_]{1,64}: the settings key and the registry id
name = "Soft Light"
version = "1.0.0"
api = "0.2"                # the shader API line the WGSL is written for
post_opaque = true         # optional, let post passes read the world before translucent terrain
blocks = true              # optional, needs [[post]] or [[before_world]]: `block_at`, the blocks around the camera, in the passes that name it
description = "..."        # optional, like authors and license
shared = ["common.wgsl"]   # optional: WGSL put before every stage's file, in order

[sky]                      # each stage is optional, but a pack has at least one
file = "sky.wgsl"
clouds = true              # optional: false, an option id (on while non-zero), or { option = "clouds", values = [1] }
end_sky = false            # true to draw this sky in place of the End's tiled box; the sky setting still applies
sun = true                 # optional: false when the pack draws its own sun
moon = true                # optional: false when the pack draws its own moon
stars = true               # optional: false when the pack draws its own stars
sun_path_rotation = 0.0           # optional: the sun's and moon's path tilted by this many degrees (-90 to 90), as
                                  # `sunPathRotation`: sun_direction, moon_direction, light_direction, the shadow
                                  # camera and Minecraft's sun, moon and stars turn with it
sun_path_rotation_option = "tilt" # optional: an int or choice-of-numbers option whose value (-90 to 90) replaces sun_path_rotation
moon_period = 8.0                 # optional: days (1 to 1000) the moon takes to fall a whole turn behind the sun
                                  # (full at noon of day 0, new at noon of day moon_period / 2); moves moon_direction,
                                  # light_direction by night and the shadow camera
moon_period_option = "moon_orbit" # optional: an option moon_period holds while it is non-zero (needs moon_period)
scale = 1.0                       # optional: 1, 0.5 or 0.25 (1 when absent): draw the sky stage at that share of
                                  # the world's size and stretch it over the world; Minecraft's sun, moon and stars
                                  # stay sharp over it

[material]
file = "material.wgsl"
files = ["pbr.wgsl"]       # optional, on any stage: WGSL put after `shared`, before this stage's file

[vertex]                   # needs [material]: where corners of terrain are drawn, for the world and the shadow map; shares the material's module
file = "vertex.wgsl"
# VertexInput.quad_uv_center.xy is the mean of the four original UVs where .z is 1
# (solid section pages and displacement grids). Direct vertex buffers, including
# translucent terrain, have .z = 0. Keep the original position or use a fallback there.
# VertexInput.block_emission gives the emitted block light level divided by 15.
# VertexInput.block_center.xyz points to the owning centre when .w is 1.

[frame]                    # optional
fog = "pack"               # optional: the pack fogs what its stages draw itself (Horizon does under "engine", the default)

[weather]                  # the colour of rain and snow streaks
file = "weather.wgsl"

[shadow]                   # optional, needs [material] or [[post]] (0.2: or [entity]): a shadow map from the sun (the moon by night)
resolution = 2048          # its side in texels, 256 to 8192
distance = 128.0           # half the side of the square it covers, in blocks, 32 to 512
solid_materials = [10]     # optional: [[materials]] ids drawn into the map whole, cutouts ignored
option = "shadows"         # optional: drawn while this option is not 0 (else always); off, there is no shadow pass
resolution_option = "shadow_resolution"   # optional: an int, or a choice of numbers, whose value replaces resolution
distance_option = "shadow_distance"       # optional: the same for distance
entities_option = "mob_shadows"           # optional: a bool option entities cast into the map while it is on (else always); off, they keep vanilla's round shadows
# With the Shadow Cache option on and neither [vertex] nor [displacement], the terrain's map is kept while the light,
# the scene and the camera hold still, and only entities draw again; frame.light_direction and shadow_view_proj then
# move in steps of 0.25 degrees of the sky's angle, so a running day keeps it for about 0.8 s at a time.

[[post]]                   # full-screen passes, in the order they run (12 at most)
file = "post/grade.wgsl"
name = "Colour grade"      # optional: the GPU time overlay's label
output = "bloom"           # optional, not on the last pass: writes this target, read by name in later passes
scale = 0.5                # optional, with output: 1, 0.5 or 0.25 of the world's size
option = "bloom_on"          # optional, not on the last pass: runs only while this option is not 0

[[options]]                # 64 at most; `id` is the WGSL `override` it sets
id = "saturation"
name = "Saturation"
type = "float"             # bool, float (min, max, step), int (min, max), choice (values)
default = 1.1
min = 0.0
max = 2.0
step = 0.05

[[materials]]              # 1024 at most: MaterialInput.material (and RayHit.material), the first entry that matches
id = 10                    # 1 to 65535; 0 is a sprite no entry names
sprites = ["block/*_leaves"]   # sprite names, any number of * each
blocks = ["oak_log", "#logs", "grass_block:snowy=true"]   # optional: the sprites these blocks' (or #block_tags') models draw with, where no entry's sprites name them
translucent = false        # optional: this id's sprites draw in the translucent pass, clear texels and all

[[pages]]                  # optional: the options page's layout, the first the one it opens on
id = "main"
name = "Sample"
items = ["page:colour", ""]   # a button opening a page, an empty slot (or an option's id)

[[pages]]
id = "colour"
name = "Colour"            # the page's title and its button's label
description = "How colourful the picture is."   # optional: the button's tooltip
columns = 1                # optional: 1 or 2 (default) buttons a row
items = ["saturation"]

[[textures]]               # 8 at most: a PNG every stage reads as noise and noise_sampler
id = "noise"
file = "noise.png"
filter = "linear"          # optional: linear (default) or nearest
wrap = "repeat"            # optional: repeat (default) or clamp
# depth = 32               # optional: a texture_3d<f32> of 32 slices stacked top to bottom in the PNG

[[textures]]               # or block sprites of the player's resource packs: a texture_2d_array<f32>
id = "glass_sprites"
sprites = ["block/ice", "block/slime_block", "block/honey_block_top"]   # layer i is the i-th name; 1 to 64

[[lights]]                 # 256 at most: block_light_color's colour, the first entry that matches
color = [0.3, 0.7, 1.0]    # each channel 0 to 4
blocks = ["soul_*"]        # block names, any number of * each

[[particle_lights]]        # 32 at most: these particles join the frame's coloured lights
particles = ["firefly"]    # names, `firefly` or `minecraft:firefly`; the first entry naming one wins
color = [0.8, 0.9, 0.4]    # each channel 0 to 1; the particle's alpha is its intensity
reach = 4.0                # blocks, 0.25 to 16; the 16 nearest lights shine, read by MaterialInput.colored_light

[[biomes]]                 # frame.biome_key: the first entry naming the camera's biome wins
key = 1                    # 1 to 65535; 0 when no entry names the biome or its chunk isn't loaded
biomes = ["swamp", "*_peaks"]   # biome names (`minecraft:` by default), any number of * each

[[tags]]                   # 32 at most: bit i of MaterialInput.tags (and RayHit.tags) is the i-th tag
id = "glass"
sprites = ["block/glass", "block/*_stained_glass"]   # sprite names, at most one * each

[budget]
gpu_ms = 1.5               # optional: the GPU time the pack aims to add (0 to 16 ms)

[reflection]               # optional, needs [material]: when the water mirror (`reflection`) is drawn
option = "reflections"     # optional: drawn while this option is not 0 (else whenever the material reads it)
scale = 0.5                # optional: 1 or 0.5 (0.5 when absent): share of the world's size (half capped at 1920; full capped at device limit)
scale_option = "hi_mirror" # optional: a bool (false = 0.5, true = 1) or choice of scales (1 or 0.5) that replaces `scale`

[displacement]             # optional, needs [material]: relief as geometry near the camera
distance = 12.0            # optional: how far, in blocks (4 to 32); eases out over the last quarter
cells = 16                 # optional: grid cells along a face's side (4 to 64)
option = "displacement_on" # optional: a bool option that turns it on (else always on)
cells_option = "cells"     # optional: a choice option of cell counts that replaces `cells`
steps_option = "steps"     # optional: a bool option: each cell a flat step with walls while it's on
```

Under `[displacement]` the faces of solid terrain whose textures have LabPBR heights (the normal map's alpha) are
cut into a grid near the camera, and each corner moves along the face's normal by the material stage's
`fn displacement(input: DisplacementInput) -> f32`: relief that is geometry, which hides itself, writes its
depth and is lit where it is. `MaterialInput.displaced` says how much of the relief a point already got that way,
so a parallax effect fades out where the geometry took over.

An option's `override` has the type of its kind: `bool`, `f32`, `i32`, or `u32` for a choice (the index of the
value). The pack holds only the manifest, the `.wgsl` files it names (each used, UTF-8, 256 KiB at most),
`README.md`, `LICENSE` (`.md`, `.txt`) and `icon.png`, under plain paths, 8 MiB in all, and the `.bin` files its
`[[resource]]` entries name, 64 MiB more. A folder may nest at most 16 subfolder levels (a `.hshader` has no such
limit). A `.hshader` is built the same way every time (files in path order, fixed dates), so a pack's SHA-256
depends only on its files.

Native selections are saved as `horizon:<id>`; option values live in
`shaderpacks/.horizon-options/<id>.txt`. Updates and file renames keep both. Existing filename
selections and sidecars are imported without deleting the originals; after an update has removed
the old file, migration recognizes the launcher's `<id>-<version>.hshader` names. An arbitrary
removed filename cannot be mapped back to an ID. If several installed packs share an ID, the first
filename in lexical order is used and listed. The `HORIZON_SHADER_PACK` development override still
names an exact filesystem path; `shaders/` packs still use filenames.

<a id="shader-api-02-experimental"></a>

## Shader API 0.2

0.2 is the line this build serves, the line for linear light and HDR
([hdr-linear-light.md](../design/hdr-linear-light.md)): `horizon-shader check` and `pack` take it, the game draws it
and the registry lists it. A pack for another line is refused (`needs shader API 0.1; this Horizon serves 0.2`).
The launcher goes by the game it installed, not by its own build: it asks that game for its lines
(`--launch-api`, `content.shader.api`) and offers and installs a registry pack made for one of them.
A pack draws the world
into a float frame where the device can (else the 8-bit one): the frame follows the picked pack,
rebuilding the renderer and remeshing the world when needed. A refused or missing pack, or one whose owner mod is off,
uses the no-pack frame; a running pack whose new version fails in a stage keeps its frame, and its last good version
keeps drawing. What a pack works with:

- **Linear light.** Every colour a stage reads or returns is linear light, 1.0 at paper white and more brighter. Horizon
  decodes vanilla's values with a 2.2 power and encodes the results the frame stores. Depth, normals, light levels,
  `emission`, the LabPBR maps and `[[textures]]` stay data. `[[lights]]` and `[[particle_lights]]` colours are still
  written in vanilla's gamma, and Horizon decodes them. Alpha is coverage only, and a post pass's alpha is ignored
  unless the pass has an `output`, whose target keeps it.
- **The display in `Frame`:** `hdr`, `headroom`, `paper_white`, `peak` and `black_level`, after `shadow_center_texel`.
  With HDR on, where the device keeps the HUD on a layer of its own, they are the display's, and the pack's picture is
  shown in HDR, with the HUD laid over it as without a pack. Otherwise they are SDR's (`hdr` 0, `headroom` 1,
  `paper_white` and `peak` 80, `black_level` 0), and the picture ends on an 8-bit frame before the camera overlays
  and the HUD. Horizon lifts the shadows onto `black_level` after `[tonemap]`.
- **`[tonemap]`**, `fn tonemap(input: TonemapInput) -> vec3<f32>`: the post chain's picture in, the picture for the
  display out, from 0 to `frame.headroom`, once per pixel of the window. Without it a pack gets Horizon's curve, the
  one HDR uses without a pack; one or the other runs, never both.
- **`[frame] blend`**: `"gamma"` (the default) or `"linear"`, what the frame stores and so how see-through draws
  blend. Under `"linear"` the frame holds linear light: the stages' results are stored as they are and Horizon's own
  draws are decoded, so glass, water and smoke blend as light does and solid surfaces look as under `"gamma"`. A stage
  sees the same values either way. Where the device can't draw a float frame the pack draws on an 8-bit one, in
  gamma. Resource packs' `core/sky`, `core/stars` and `core/rendertype_lines` shaders write gamma, so under
  `"linear"` Horizon's own sky, stars and block outline draw in their place.
- **`[entity]`**, `fn entity(input: EntityInput) -> Surface`: the lit colour of what is no block terrain (entities,
  block entities, dropped and framed items, particles; `input.kind` says which), from its texture, tint, vanilla's
  shade and hurt flash, its light and a normal, with the material stage's shadow maps and coloured lights. It returns
  the material stage's `Surface`, so a pack lights both with one function. The game draws every
  `kind` through it (0 to 4), the hand under `blend = "gamma"` (or into the world picture before post stages under
  `hand = "scene"`). Engine TAA and frame generation keep the hand in the overlay. The reference lists what stays Horizon's.
- **`[frame] primaries`**: `"bt709"` (the default) or `"bt2020"`, the primaries of every colour a stage reads or
  returns. BT.2020 holds colours outside sRGB, which HDR displays show. It needs `blend = "linear"`. `Frame` says
  which in `primaries`, with that space's luminance weights in `luminance`, after `black_level`. `"bt2020"` passes
  the check, but the game doesn't serve it yet.
- **`[motion]`** (no keys, needs `[[post]]`): every post pass gets `fn motion_at(texel: vec2<i32>) -> MotionData`, how
  each pixel's surface moved since last frame, for temporal passes.
- **`[material] coverage`**: `"engine"` (the default) or `"pack"`, whose alpha decides which points of terrain are
  drawn. Under `"engine"` solid and cutout terrain keep Horizon's alpha test on the texture's alpha and ignore the
  returned alpha, translucent terrain is cut on the texture's alpha too and takes the returned alpha as its opacity,
  and the check refuses a `discard` reachable from `material`. Under `"pack"` the returned alpha drives the alpha
  test and the stage may `discard`.
- **`[material] translucent_coverage`**: `"engine"` or `"pack"`, `coverage` for translucent terrain only; when absent
  it is `coverage`. `coverage = "engine"` with `translucent_coverage = "pack"` keeps solid terrain on the engine's
  alpha test and depth pre-pass while the stage cuts holes in translucent terrain.
- **`[entity] coverage`**: the same for the entity stage. Under `"engine"` (the default) an entity keeps Horizon's
  coverage: the texture's alpha times the layer's opacity is cut below 0.1 and blends, the returned alpha is ignored,
  and the check refuses a `discard` reachable from `entity`. Under `"pack"` the returned alpha is cut and blends, and
  the stage may `discard`. Dissolve masks and culling are Horizon's under either.
- **`[frame] jitter`**: `false` (the default), `true`, or an option's id (on while it isn't 0). While the pack's
  `[[post]]` chain draws the frame, Horizon moves the world's projection every frame by TAA's Halton offset and says
  it in `frame.jitter` and `frame.previous_jitter`, for a temporal pass of the pack's own; Horizon adds no resolve,
  history or upscaling for it. Under a pack the renderer resolves it changes nothing
  ([reference](shaders-reference-0.2.md#frame-jitter)).
- **`option = "<option>"`**: on `[[post]]`, `[[before_world]]` and `[[resource]]` entries, the entry runs only while
  that option is not 0 (a bool on, a number other than 0). The option does not need a WGSL `override`, and the last
  `[[post]]` entry cannot have one. A raster post pass left out is omitted from the chain and its `output` stays
  zeroed. A disabled compute or `[[before_world]]` pass creates no pipeline, and a disabled resource has no GPU
  allocation. Passes that read, write or use a gated resource as their output must use the same option. Changing
  the option rebuilds the pack.
- **`[frame] antialiasing`**: `"engine"`, or no key (the default), only beside `[[post]]`: the player's TAA and
  upscaling resolve the picture the last post pass draws, before the `[tonemap]`
  ([reference](shaders-reference-0.2.md#frame-antialiasing)).
- **`[frame] fog`**: `"engine"` (the default) or `"pack"`, which fogs what its stages draw itself. Under `"pack"`
  Horizon skips its fog on what `material` and `entity` return, and every stage gets `vanilla_fog(position)`,
  vanilla's fog at a point, with the frame's two fog distances it reads (`fog_environment`, `fog_render`), so a pack
  can start from vanilla's fog and change it. What Horizon draws itself (items, particles, clouds, the hand) keeps
  vanilla's fog.

```toml
[tonemap]                  # optional: the pack's own tone curve
file = "tonemap.wgsl"

[material]
file = "material.wgsl"
coverage = "engine"        # optional: engine (default) or pack, when the material cuts its own holes
translucent_coverage = "engine"  # optional: engine or pack, for translucent terrain only; the default is coverage's value
surface_material = true    # optional, default false: `set_surface` packs smoothness, reflectance, porosity, emission, data and the id into the surface target, and the stage gets `set_surface_material`
surface_albedo = true      # optional, default false: terrain (and, under `[entity] surface`, entities) writes the albedo/light/ao target the post's `albedo_at` reads; terrain draws single-sampled
translucent_surface = true # optional, default false: the frontmost translucent terrain (water, glass, ice) also writes a surface layer, which post and compute passes read through `translucent_surface_at`

[entity]                   # optional: the colour of entities, block entities, items and particles
file = "entity.wgsl"
coverage = "engine"        # optional: engine (default) or pack, when the stage cuts or fades entities itself
surface = true             # optional, default false: the stage gets `set_surface`, and `surface_at` reads entities too
hand = "overlay"           # optional: overlay (default) or scene, to draw the first-person hand before post stages and bind `hand_mask`

[frame]
blend = "gamma"            # optional: gamma (default) or linear
primaries = "bt709"        # optional: bt709 (default) or bt2020, which needs blend = "linear"
fog = "engine"             # optional: engine (default) or pack, when the pack fogs what its stages draw
jitter = false             # optional: true (or an option's id) moves the world by TAA's offset under the pack's [[post]] chain

[ray_tracing]              # optional, needs [[post]], [[before_world]], [material] or [entity]: the post stage gets `trace` and `trace_any`, other supported stages get them where they call them
lights = true              # optional, default false: the light sources (`ray_lights_near`, `ray_light`) in the stages that name them
step = true                # optional, default false: `trace_step`, a ray query whose per-surface rule is the pack's `ray_step`, in the stages that name it
[motion]                   # optional, needs [[post]]: the post stage's motion guide
```

API 0.1, the gamma line before it, is retired. To move a pack over, set `api = "0.2"` and treat every colour as
linear light: decode a constant written for display values with a 2.2 power, compute luminance with
`frame.luminance`, and stop returning `input.color.a` from post passes (their alpha is ignored, but for one with an `output`). The example pack,
`crates/horizon-shader-api/packs/golden_hour`, was moved this way. `packs/traced_shadows` and
`packs/traced_water` are the smallest packs that trace rays, from a post pass and from the material stage
([the guide](../shaders.md#ray-tracing)); `packs/traced_lights` lights a post pass with the block light sources. `packs/horizon_hdr` is Horizon's own HDR look as a pack, from the look file
the renderer's own shaders start with: it reads the light-source fields, `frame.full_lightmap` and `lit_tint`
(changelog, 2026-11-19), and its README lists what a pack can't draw of the look yet.

A 0.2 pack from before 2026-11-16 moves to the terrain's own inputs so: where it drew vanilla's colour with
`input.tint` or `hit.tint`, it reads `shaded_tint` (the old value, the shade and ambient occlusion in it), or lights
with `tint`, `shade` and `ao` apart; `[material] fog = false` becomes `[frame] fog = "pack"`; `frame.fog_start` and
`fog_end` become `fog_environment` and `fog_render`; the post stage's `history` becomes a
`[[resource]]` with `keep = "view"` that a pass writes as its `output` and reads as `<name>_previous` next frame; and
`EntityInput.emission` is `full_light`. A terrain hit's `emission` is the block's light level over 15 from
2026-11-18, as `input.emission`, no longer its brightness class. `shaded_tint` and `MaterialInput.emission` take no
look storage, and reading them triggers no remesh (a pack's LabPBR maps still can, the first time one starts); reading `tint`, `shade`, `ao` or `face` makes the world
load again when the pack starts and terrain take a third again its memory.

## Testing a pack frame by frame

`horizon-ctl screenshot-sequence FRAMES STEP_MS PATH`, under `HORIZON_STILL`, starts the running pack over and draws
its first FRAMES frames on a set clock: frame n has `frame_index` n, `time` (n - 1) × STEP_MS / 1000 and `delta_time`
STEP_MS / 1000 (0 on frame 1; STEP_MS may be a decimal, `16.666667` for 60 fps), and the eased values start as in
a pack just loaded. The last frame is written as a PNG, the same bytes every run on the same build, GPU
and driver. Packs in the `shaders/` format get the same (`frameCounter`, `frameTimeCounter`, `frameTime`). How to use
it: [the guide](../shaders.md#testing-a-pack-frame-by-frame).

## Guide, reference and examples

- [shaders-reference-0.2.md](shaders-reference-0.2.md): every stage's signature, input and output structs, resources
  and helpers, the frame's fields with their units, option types and limits, generated from
  `crates/horizon-shader-api`.
- [The guide](../shaders.md): making a pack with `horizon-shader new`, `check` and `pack`; the templates and the
  example pack (`crates/horizon-shader-api/packs/golden_hour`).

## Stability

API 0.2 is final, at the preview level of [stability.md](stability.md): #17834 was its last breaking change. What
the reference says stays: additions and fixes toward it go on in 0.2, and a change that breaks a 0.2 pack only comes
with a new line, 0.3, after a deprecation while the game still serves 0.2. API 0.1 has ended: it is refused since #15886,
when 0.2 went on by default ([hdr-linear-light.md](../design/hdr-linear-light.md), step 5).

## Not there yet

An overlay showing what each pass draws (F3 already shows what each costs).

## Changelog

- 2026-12-22: API 0.2 (addition, experimental; an older 0.2 build refuses a pack that uses it): a `[[textures]]` entry
  may list block sprites instead of naming a PNG: `sprites = ["block/ice", "block/slime_block"]` makes a
  `texture_2d_array<f32>` (with its `<id>_sampler`) whose layer i is the i-th name's sprite in the active resource
  packs, as the game stores it, with every mip level it holds (#25412). 1 to 64 names, `minecraft:` by default, no
  `*`, none twice; an entry has `file` or `sprites`, and `depth` goes with `file` only. It counts as one of the 8
  `[[textures]]` and takes one binding, in every stage that reads them. A name no sprite has gives a transparent black
  layer and a warning in the log. An animated sprite gives the one frame its layer shows when the pack is built.
  On OpenGL one name or a multiple of six gives one more, empty layer, so count the names, not `textureNumLayers`.
  `filter = "linear"` also blends mip levels (a PNG has one). Packs without such an entry are unchanged.
- 2026-12-21: API 0.2 (addition, experimental): `[material] translucent_coverage`.
- 2026-12-21: API 0.2 (addition, experimental): `[material] translucent_surface = true` (off by default) adds a
  surface layer for the frontmost translucent terrain (water, stained glass, ice): the material's translucent
  fragments also store their `set_surface` values and depth, laid out as the solid terrain's are. Post and compute
  passes read it through `translucent_surface_at(texel)` (`scene_translucent_surface`, binding 84), `present` where
  translucent terrain is the frontmost thing in `scene_depth`, which then holds its depth. So a post pass can light
  and denoise water and glass once, where the material pays for every overlapping layer. A device without
  independent blending refuses a pack that sets the key; a pack without it is built as before (#25549).
- 2026-12-20: API 0.2 (change, experimental; an older 0.2 build refuses a pack past 128 options): a pack may declare
  1024 options (was 128), room for a port of a full Iris ray-traced pack, whose camera and lens presets, colour
  grading and cloud styles take about 810 (#25547). Every pack that passed still passes, unchanged; the 32 option
  pages of up to 64 items each still bound what the menu lists.
- 2026-12-20: API 0.2 (addition, experimental; an older 0.2 build refuses the key): a `[[resource]]` buffer may name
  a `file`, a `.bin` path in the pack of exactly `buffer` bytes, raw and little-endian as WGSL reads them. The buffer
  holds it when it is made and again whenever its `keep` clears it, in place of zeros, so a pack ships a noise volume,
  a star catalogue or a lookup table instead of generating it. A pack's `.bin` files may take 64 MiB together,
  besides the 8 MiB of the rest (#25550).
- 2026-12-20: API 0.2 (addition, experimental): `blocks = true` at the manifest root gives the post, compute and
  `[[before_world]]` passes whose files name them the blocks around the camera: `block_at(cell)` returns a
  `GridBlock` with the block's `[[materials]]` id (as `RayHit.material` reports it), its fluid and the fluid's amount,
  and whether it isn't air, over a 128³ grid moved in 16-block steps (`block_cell`, `block_corner`, `block_grid`,
  bindings 85 and 86). For packs that voxelize the world: caustics, water depth, flood-fill light (#25548). The
  names are taken only in the passes that name one, and a pack without the key, or whose files name none, binds
  nothing and builds no grid. An older 0.2 build refuses a pack with the key.
- 2026-12-20: API 0.2 (addition, experimental; an older 0.2 build refuses a pack that uses it): a kept buffer's
  `element` may be `"atomic<f32>"`, for light splatted by many invocations at once (#25315). A compute pass that writes
  such a buffer `x` gets `x_add(i, value)`, `x_load(i)` and `x_store(i, value)` in place of the array, and a stage that
  reads it has `array<f32>`. The add is the GPU's own where it has one (Vulkan and Metal), and a compare-and-swap loop
  where it doesn't, as on DirectX 12: the pack's WGSL is the same on both, and `frame.has_float_atomics` tells them
  apart. A pack without such a buffer is built from the same WGSL as before, a test holds.
- 2026-12-19: API 0.2 (addition): `[sky] clouds` now also accepts an option id (`clouds = "<option>"`,
  keeping Minecraft's clouds while the option is non-zero) or a table (`clouds = { option = "<option>", values = [1] }`,
  keeping them when an `int` or `choice` option matches one of the listed values) (#25321). Boolean `true` and
  `false` keep their existing behavior, and an option referenced only by `[sky] clouds` needs no `override`.
- 2026-12-19: API 0.2 (change, experimental; an older 0.2 build refuses a pack past 16 `[[resource]]` entries, 4
  `[[before_world]]` entries or 32 MiB of buffers): a pack may declare 32 `[[resource]]` entries (was 16), still from
  binding 96 of group 3, two bindings each, now up to 159; 8 `[[before_world]]` entries (was 4), as many as compute
  `[[post]]` entries; and keep 256 MiB of buffers together (was 32 MiB), room for a ray-traced pack's caustics,
  generated noise and the tables each effect with history keeps, without merging unrelated jobs into one pass
  (#25315). Every pack that passed still passes, unchanged; fixed-size textures stay at 32 MiB and the frame's compute
  invocations at their cap. The device still bounds each pass: the game refuses at load a buffer past the device's
  largest storage binding, resources that don't fit in video memory, or a pass binding more than the device takes.
- 2026-12-19: API 0.2 (addition): `[entity] hand = "scene"` (`"overlay"` by default) draws the first-person hand
  and what it holds into the world picture before the post stages with its own projection and dedicated depth
  (leaving `scene_depth` intact), including under HDR output and `[frame] blend = "linear"`. Engine TAA and frame
  generation keep the overlay. Raster and compute `[[post]]` passes get `hand_mask` (`texture_2d<f32>`, binding 64,
  `R8Unorm`): `1.0` where the hand drew and `0.0` elsewhere. Without the key nothing changes (#25322).
- 2026-12-16: API 0.2 (fix): block entities kept on the GPU (chests, signs, banners, shulker boxes and the
  other cached ones) cast into a pack's `shadow_map` like the rest of the entities, in view or not (#24899, step 5 of #14583).
  No WGSL name changes.
- 2026-12-16: API 0.2 (addition): `[shadow] entities_option`: a bool option entities cast into the shadow map
  while it is on (#24891). While it is off the map holds the terrain alone and entities draw vanilla's round
  shadows, as without a map. Like the size options it needs no `override`.
- 2026-12-15: API 0.2 (addition, experimental): `frame.held_item` (`vec2<u32>`) holds the
  `[[entity_materials]]` ids of the items in the main hand (x) and off hand (y), 1..65535, from
  the pack's first entry whose `items` name them; 0 where a hand is empty or no entry names its
  item. Only a pack whose files name `held_item` has the field (#21385).
- 2026-12-14: API 0.2 (addition, experimental): `[[biomes]]` tables give a pack `frame.biome_key`: the `key`
  (1..65535) of the first entry naming the camera's biome (names default to the `minecraft` namespace, `*`
  matches any run of characters), 0 when none matches or the camera's chunk isn't loaded. A pack without
  `[[biomes]]` doesn't get the field.
- 2026-12-14: API 0.2 (addition, experimental): `option = "<option>"` on `[[post]]`, `[[before_world]]` and `[[resource]]`
  entries skips the entry at build time while the option is 0: a raster post pass is left out of the chain (its
  `output` stays zeroed), compute and before-world passes create no pipeline, and disabled resources have no GPU
  allocation. Passes using a gated resource must use the same option. The option needs no `override`, and the last
  `[[post]]` entry cannot be conditional (#21394).
- 2026-12-14: API 0.2 (addition, experimental): `Frame` gets the player's state for screen effects (#21389):
  `health`, `food`, `air`, `armor` (0..1, -1 in creative and spectator), `max_health` (-1 in creative and
  spectator), `mood` (cave mood, 0..1), and the `u32` flags `is_hurt`, `is_burning`, `is_sneaking`,
  `is_sprinting`, `is_swimming`, `is_gliding`, `is_spectator`, `is_invisible`, `is_riding`, `is_on_ground`,
  `right_handed` and `first_person`. Only a pack whose files name one of them gets the group.
- 2026-12-14: API 0.2 (addition, experimental): `frame.dynamic_lights` holds the 16 nearest light-giving items
  held or dropped and burning entities while Horizon's dynamic lights are on: xyz camera-relative position, w the
  light's level 1..15, nearest first. `frame.dynamic_light_count` is how many entries are set (0..16, and 0
  while dynamic lights are off). A pack that names either field gets both.
- 2026-12-14: API 0.2 (addition, experimental): `frame.boss_battle` (`u32`) reports which boss bar shows:
  0 none, 1 the ender dragon, 2 the Wither, 3 a raid, 4 another, mapped from Horizon's boss bar classification
  (`BossOverlay::boss_battle`). Only a pack whose files name `boss_battle` has the field (#21391).
- 2026-12-13: API 0.2 (addition, experimental): `frame.selected_block.xyz` is the selected block's corner
  relative to the camera, in world axes. `w` is 1 when a block is selected. `frame.selected_block_material` is
  the pack's material ID for that block's particle sprite. Both fields clear to zero when there is no selection.
- 2026-12-12: API 0.2 (addition, experimental): `frame.lightning.xyz` is the nearest active lightning bolt's foot
  relative to the camera, in world axes. `frame.lightning.w` is 1 while a bolt is present. All components are
  zero when there are no bolts. Packs that name the field can use it to light surfaces facing the bolt.
- 2026-12-11: API 0.2 (addition, experimental): `frame.end_flash` is the End sky flash's strength (0 to 1).
  `frame.end_flash_direction` is a unit world-space vector toward the flash, for lighting surfaces that face it.
  Both are zero while no flash is visible. A pack that names either field gets both. Horizon's existing sky and
  lightmap effects still apply.
- 2026-12-11: API 0.2 (change, experimental): with the Shadow Cache option on, a pack with `[shadow]` and neither
  `[vertex]` nor `[displacement]` keeps its terrain's shadow map between frames while the light, the scene and the
  camera hold still, and draws only entities again. Its `frame.light_direction` and `shadow_view_proj` then move in
  steps of 0.25° of the sky's angle. With the option off (the default), or for other packs, nothing changes (#21374).
- 2026-12-19: API 0.2 (addition, experimental): `[reflection] scale`, 1 or 0.5 (0.5 when absent), and
  `scale_option` (a bool where false is 0.5 and true is 1, or a choice whose values are all 1 or 0.5,
  needing no WGSL `override`): at 0.5 the water mirror stays at half resolution with its longer side at most
  1920; at 1 it renders at the world's full size up to the device's `max_texture_dimension_2d`. A pack without
  the keys is unchanged.
- 2026-12-10: API 0.2 (addition, experimental): `[sky] scale`, 1, 0.5 or 0.25 (1 when absent): the pack's sky stage
  is drawn at that share of the world's size and stretched over the world, at the frame's own format, so a float
  frame keeps its values; Minecraft's sun, moon and stars stay sharp over it (#21385). A pack without the key is
  unchanged. Older 0.2 builds refuse unknown `[sky]` keys, so a pack that sets it doesn't load there.
- 2026-12-15: API 0.2 (addition, experimental): `[material] surface_material = true` (off by default) packs the
  surface target's 128 bits: x the normal as before, y smoothness, reflectance, porosity and emission as 4 × unorm8,
  z `data` as bfloat16 and the pack's 16-bit id, w the fragment's depth. `set_surface` keeps its signature, the
  material gets `set_surface_material(reflectance, porosity, emission, id)`, and each keeps what the other wrote.
  `surface_at`'s `SurfaceData` reads them as `reflectance`, `porosity`, `emission` and `id` (0 without the key), and
  under `[entity] surface` entities write the same packed layout with those four 0. `[material] surface_albedo = true`
  (off by default) adds a 64-bit `Rg32Uint` albedo target: `set_surface_albedo(albedo, light, ao)` in the material,
  and `scene_albedo` (binding 12) with `albedo_at` in post and compute passes (texture colour times tint, block and
  sky light, ambient occlusion; under `[entity] surface` entities write theirs too, with `ao` 1). Traced post and
  compute LabPBR maps use bindings 82 and 83, leaving binding 12 for albedo. Terrain draws single-sampled under
  `surface_albedo`, as under `[displacement]`. A pack without the keys allocates no world-sized target,
  and its WGSL and names are as before (#21393).
- 2026-12-10: API 0.2 (addition, experimental): `Frame` gets `camera_block` and `camera_fraction` (the camera's
  block as integers and its place in it, for world-anchored noise far from the origin), `has_skylight`,
  `has_ceiling`, `min_y`, `world_height` and `logical_height`, and `darkness_factor`, the Darkness effect's
  strength without its pulse, times the Darkness Effect option (#21385). Only a pack whose files name them has
  them, so other packs' `Frame` is unchanged.
- 2026-12-10: API 0.2 (addition, experimental): `[[materials]] blocks` take block tags, `#name` or
  `#namespace:name` (`#logs`, `#c:ores`), resolved against the world's tags, a server's when connected. The first
  entry that matches wins, a tag's blocks where the tag stands. A pack that names a tag is built again when the
  world's tags change, one still building too. A tag that isn't a name (`#`, `##logs`, `#:logs`) refuses the pack
  (#21380).
- 2026-12-09: API 0.2 (change, experimental): a pack's `[entity]` stage now lights the first-person hand and what it
  holds (`kind` 3), each held item with its `[[entity_materials]] items` id and the arm with 0. The hand is still
  drawn over the finished frame, after the post stages, with the stage's colour-only pipeline; `scene_depth` and the
  post stages don't see it. Under `[frame] blend = "linear"`, HDR output or frame generation Horizon lights it itself.
  A pack without `[entity]` is drawn as before.
- 2026-12-09: API 0.2 (change, experimental): a pack's `[entity]` stage now lights particles (`kind` 4), opaque and
  translucent. Translucent ones set `input.translucent`, and under `[entity] surface = true` they write the colour
  alone. Particles stay out of the ray scene's entity layer. Additive glows (a resource pack's glowing particles, the
  dragon's death rays) stay Horizon's. A pack without `[entity]` is drawn as before.
- 2026-12-09: API 0.2 (addition, experimental): `[[textures]] depth = N` (2 to 256) makes the entry a
  `texture_3d<f32>` of N slices, its PNG holding them stacked top to bottom, slice 0 first, so its height is N slices
  of equal height. Its width and slice height are each at most 256 and its texels at most 16 MiB of RGBA8;
  `horizon-shader check` refuses one that is not. The sampler wraps or clamps all three coordinates. Without `depth`
  an entry is a `texture_2d<f32>` as before.
- 2026-12-09: API 0.2 (change, experimental): a pack may declare 16 `[[resource]]` entries (was 8), and they now sit
  at group 3 from binding 96 (was 64), two bindings each up to 127: 16 from 64 would have run into the ray scene's
  lights and looks at 80 and 81. Passes name resources, not bindings, so a pack's WGSL is unchanged; the device's own
  limits (sampled textures and storage per stage) still apply, and a pack over them is refused at load as before.
- 2026-12-09: API 0.2 (change, experimental): a pack's `[entity]` stage now lights items too (`kind` 2): dropped
  items, those in item frames and item displays, and translucent items (stained glass, ice, a slime block, also one a
  mob holds, with the mob's `kind`) blended as before. `[[entity_materials]] items` names reach them. Under
  `[entity] surface = true` the translucent items write the colour alone. Items stay out of the ray scene's entity
  layer. A pack without `[entity]` is drawn as before.
- 2026-12-07: API 0.2 (fix, experimental): `frame.dimension` is where the camera is, as documented: 2 in a
  dimension a data pack or a mod adds, and 1 in the End with Horizon's sky off. Before, it followed which sky and
  lighting Horizon drew: 1 under an End sky, -1 under the Nether's lighting and 0 otherwise, so a mod's
  dimension read as whichever it drew and the End with Horizon's sky off as the Overworld (#21385).
- 2026-12-07: API 0.2 (fix, experimental): a resource pack's LabPBR maps past the device's layers per array (2048)
  now reach `block_normal_map`, `block_specular_map`, `hit_normal_map` and `[displacement]`. The engine stacks the
  arrays into one texture per map for Horizon packs the first time one needs them. Before, every layer past the
  first array read the defaults, which hit packs with connected-texture variants (#21385).
- 2026-12-07: API 0.2 (game, experimental): the game draws `[motion]`'s guide for a native pack's post passes
  instead of refusing the pack; its entities are then posed on the CPU.
- 2026-12-24: API 0.2 (addition, experimental): `[frame] antialiasing = "engine"` (only beside `[[post]]`):
  the player's TAA, and its upscaling, resolve the picture the pack's last post pass draws, before its `[tonemap]`
  (#16126 steps 6 and 7, after NikitaMGrimm's plan). A pack without the key is unchanged. Older 0.2 builds refuse
  unknown `[frame]` keys.
- 2026-11-24: API 0.2 (addition, experimental): `[frame] jitter` (off by default), `true` or an option's id: under
  the pack's own `[[post]]` chain the world moves by TAA's sub-pixel offset every frame, read in `frame.jitter` and
  `frame.previous_jitter`, so a temporal pass has sub-pixel detail to gather (#20296). A pack without the key is
  unchanged. Older 0.2 builds refuse unknown `[frame]` keys, so a pack that sets it doesn't load there.
- 2026-11-24: API 0.2 (fix, experimental): a post pass with an `output`, a target of the pack's own or a kept
  texture, keeps the alpha it returns; before, only a kept texture's did (#20563).
- API 0.2 (addition): `post_opaque = true` lets native post passes read the pre-translucent
  color and depth. They reuse the material stage's capture, and only packs that read it request
  that capture (#3734).
- 2026-11-22: API 0.2 (addition, preview; first build: Nightly `TBD`): `[entity] surface = true` (off by default)
  gives the entity stage `set_surface`, the material stage's, and the entities it lights write the surface target the
  post stage's `surface_at` and `scene_surface` read: where an entity shows, `present` is true and holds its normal
  (the triangle's where `entity` leaves it unset), smoothness and `data`, so traced light, denoisers and probes can
  treat entities like solid terrain. Translucent entities store their frontmost point; quads Horizon draws itself
  (beacon beams, End portals) and mods' prepared models store none. A pack without the key is drawn and checked as
  before, its prelude has no new name, and the surface target stays 1x1 unless its material calls `set_surface`.
- 2026-11-22: API 0.2 (change, preview; first build: Nightly `TBD`; an older 0.2 build refuses a pack past 12
  post passes, 64 options or 20 000 expressions): a pack may chain 40 post passes (was 12), declare 128 options (was
  64), and a stage may hold 24 000 naga expressions (was 20 000), room for a traced GI chain (ReSTIR, a temporal
  denoise, light probes, each with its kept copy) and the options of a full ray-traced pack. Every pack that passed
  still passes, unchanged; `budget.gpu_ms` and the post target memory are as they were. The device still bounds the
  `output`s a pass reads (its sampled textures a stage): the game refuses a chain it cannot bind (Limits).

- 2026-11-22: API 0.2 (addition, preview): `[sky] sun_path_rotation`, degrees from -90 to 90 (0 when absent): the
  tilt of the sun's and moon's path, as `shaders/` packs' `sunPathRotation`. It turns `sun_direction`,
  `moon_direction`, `light_direction`, the shadow camera and the sun, moon and stars Minecraft draws over the pack's
  sky (nothing turns under the End sky). A pack without the key is unchanged.
- 2026-11-21: API 0.2 (additions, preview; first build: Nightly `TBD`): the candidate step, under `[ray_tracing]`
  with its second key, `step = true` (off by default). A stage whose files name `trace_step`, `RayCandidate`, a
  `candidate_` function or a `RAY_PASS`/`RAY_STOP`/`RAY_END` action defines `struct RayState` and `fn ray_step(c:
  RayCandidate, state: ptr<function, RayState>) -> u32`, and `trace_step` hands it every surface of one ray query, in
  no set order ([the guide](../shaders.md#candidate-steps)); `trace_light` of #19249 is a step of a few lines. A pack
  without the key sees the same prelude as before, and its own names stay its own.
- 2026-11-20: API 0.2 (additions, preview): the light sources, under `[ray_tracing]` with its first key,
  `lights = true` (off by default). A stage whose files name `ray_lights_near`, `ray_light`, `ray_light_at`,
  `ray_light_count` or `RayLight` gets the light-giving blocks around the camera (`RayLight`: `position`, `level`,
  `color`, `material`; up to 1024, nearest first; fluids left out) and a grid of 8-block cells listing the sources that
  reach each, so a pass aims shadow rays at a few sources ([the guide](../shaders.md#light-sources)); only such a pass
  binds them (binding 80). A pack without the key sees the same prelude as before, and its own names stay its own.
- 2026-11-19: API 0.2 (change, preview): under a pack without `[[post]]` whose frame holds gamma light and whose
  `[tonemap]`, if it has one, never reads `previous`, TAA upscaling and its sharpening apply too (#16126 step 7): the
  world draws smaller, `frame.resolution` stays its size, `input.color` samples the picture TAA rebuilt, and the
  sharpening runs before the decode and the tone curve. A `[tonemap]` that reads `previous` keeps TAA at the world's
  size. With TAA or upscaling off, upscaling and sharpening change nothing. Under every pack, TAA or not,
  `frame.projection` is now the lens the world is drawn with, of the window's aspect, where it was made again from the world's rounded size: at a resolution scale that rounds unevenly,
  a position rebuilt from depth no longer drifts sideways.
- 2026-11-19: API 0.2 (change, preview): a pack without `[[post]]` whose frame holds gamma light also gets the
  player's TAA, at the world's size (#16126 step 7); `frame.jitter` and `frame.previous_jitter` then carry its offset.
  TAA upscaling and its sharpening stay off, and under any other pack TAA is off. With TAA off nothing changes. A pack
  must never write an infinite value into the world's frame: TAA's history would carry it.
- 2026-11-19: API 0.2 (additions, preview): `frame.jitter`, the world's sub-pixel offset this frame in clip space,
  which `frame.projection` leaves out, and `frame.previous_jitter`, last frame's, declared only for a pack whose files
  name either, at the end of `Frame`. Both are `(0, 0)` while the world isn't jittered, today in every pack's frame. A
  pack that names neither sees the same prelude as before, and its picture is unchanged.
- 2026-11-19: API 0.2 (addition, preview): a pack without `[[post]]` whose frame holds gamma light (not
  `blend = "linear"` on the float frame) gets the player's FXAA, at the world's size, before its `[tonemap]` (#16126
  step 6). TAA and upscaling stay off under every pack, and a pack with a post chain is unchanged. With FXAA off
  nothing changes.
- 2026-11-19: API 0.2 (addition, preview): `MaterialInput.lit_tint`, vanilla's lit vertex colour as Horizon's terrain
  draws it: `shaded_tint` times the lightmap (coloured lights added under it) at each corner, then smoothed over the
  face, so `albedo * lit_tint` is vanilla's lit colour where multiplying the two smoothed apart is not (6.6 steps of
  255 off at an occluded corner beside a torch). Decoded as `shaded_tint` is, declared after the light-source fields
  and before `shaded_tint` only for a pack whose files name it. It takes one varying, the terrain's last on the weakest
  GPUs, and no look storage; a pack that doesn't name it sees the same prelude and entry points as before, and its
  picture is unchanged. `packs/horizon_hdr` draws its blocks with it.
- 2026-11-19: API 0.2 (additions, preview): what Horizon's own HDR look reads of light sources, for a pack that
  draws it. `MaterialInput.light_source_tier` (0 none, 1 low to 4 very bright), `light_source_whole` (the whole sprite
  shines) and `light_source_threshold` (the brightness a texel of the sprite must reach to shine), and
  `EntityInput.light_source_tier`, declared after their other fields (before `shaded_tint`) only for a pack whose
  files name one of the three; and `frame.full_lightmap`, the lightmap at full block and sky light, declared only for
  a pack whose files name it, at the end of `Frame`. The vertex, the sprite and the lightmap already hold them: they
  cost no vertex data, no look storage and no reload. A pack that names none of them sees the same prelude and entry
  points as before, and its picture is unchanged.
- 2026-11-18: API 0.2 (terrain ray-hit fix): a terrain hit's `tint`, `shade` and `ao` match
  `MaterialInput` when a usable look record is available. Reading any of them queues fresh meshes for
  loaded sections and costs eight bytes per face in CPU memory for loaded sections and in video
  memory within the ray scene's reach. Without a usable record, `tint` uses the baked vertex
  colour, with `shade` and `ao` both 1. `shaded_tint` and `emission` come from the vertex.
- 2026-11-18: API 0.2 (preview), a fix toward the reference: a terrain hit's `RayHit.emission` is its block's light
  level over 15, as `MaterialInput.emission` (one candle 3/15, a lantern 1), no longer its brightness class (7/15,
  14/15 or 1); an entity hit's stays 0. `MaterialInput.emission` comes with the vertex, as `shaded_tint` does: of
  the terrain's inputs only `tint`, `shade`, `ao` and `face` turn on terrain look storage, which can make the world
  load again when a pack starts and needs a vertex stage that reads storage buffers. A pack that reads `emission` and
  none of them pays none of that, and terrain takes a third again its memory for them, not half. No WGSL name
  changes.
- 2026-11-18: API 0.2 is final (preview): #17834 was the last change that breaks a 0.2 pack. A breaking change now
  starts 0.3, after a deprecation. No WGSL or manifest change.
- 2026-11-17: API 0.2 (experimental, #18023): an R-relative kept texture takes its two versions at their size of the
  post targets' budget, `2 × scale² × bytes a texel / 8` render-size `rgba16float` textures, instead of 2 at any
  format and scale: `rgba16float` at scale 0.5 takes 0.5, `r32uint` at scale 1 takes 1. Packs that keep small
  textures fit where they were refused. A `rgba32float` or `rgba32uint` one at scale 1 takes 4 where it took 2, so a
  pack whose post targets took more than 4 with one of those, or two of them, is now refused; no WGSL name changes.
- 2026-11-16: API 0.2 (**breaking**, experimental): the terrain's own inputs. `MaterialInput` and `VertexInput` have
  the quad's `tint` without its shade and ambient occlusion, the face's `shade`, the corner's `ao` and its `face`;
  `MaterialInput.emission` is the block state's light level over 15 (one candle 3/15, four 12/15); `VertexInput.fluid`
  is 2 for lava. A pack whose material or vertex stage reads `tint`, `shade`, `ao`, `face` or `emission` makes the
  world load again when it starts, and terrain takes half again its memory; a device whose vertex stage reads no
  storage buffers refuses it. A pack that names `shaded_tint` gets the old `tint` last in `MaterialInput`,
  `VertexInput` and `RayHit`, free (on an entity hit, its `tint` times its `shade`). `RayHit` gains `shade`, `ao` and
  `back` and is ordered as the reference lists it; an entity hit has vanilla's entity shade, the Nether's in the
  Nether. A terrain hit's `tint`, `shade` and `ao` change value, not type, in a later version (to what
  `MaterialInput` gives), without a source break; its `shaded_tint` stays their product. `EntityInput.emission` is
  `full_light: bool`. Gone: the post stage's `history`, `[material] fog` (a check error naming `[frame] fog`), and
  `frame.fog_start` and `fog_end`; the fog's fields are declared for every pack. [Moving a
  pack](#shader-api-02-experimental) says what to read instead. A pack that reads none of these is built and draws as
  before.
- 2026-11-16: API 0.2 (additions, experimental): `[sky] moon = false` leaves out Minecraft's moon, as `sun = false`
  its sun, for a sky that draws its own; and `frame.moon_phase`, the phase of the moon Horizon draws (0 full to 7
  waxing gibbous), declared only for a pack whose files name `moon_phase`, at the end of `Frame`. A pack that sets
  neither is built from the same WGSL and drawn as before.
- 2026-11-16: API 0.2 (additions, experimental): `[entity] reads` and `[sky] reads` (#16011 item 4): the entity and
  sky stages read kept resources by `[material] reads`' rules: `x` for this frame's version of a texture a
  `[[before_world]]` pass writes, `x_previous` for last frame's, and buffers, in their fragments only. The check
  refuses `x` of a texture only `[[post]]` passes write, and `writes` on either stage. An entity or sky stage without
  `reads` composes and draws as before, a test holds. The reference now says that a compute pass may call
  `storageBarrier()`.
- 2026-11-15: API 0.2 (additions, experimental): `[material] reads` (#16011 item 4): the terrain reads kept
  resources, `x` for this frame's version of a texture a `[[before_world]]` pass writes (in the same frame),
  `x_previous` for last frame's, and buffers; their declarations join the material's module at the passes'
  bindings. The check refuses `x` of a texture only `[[post]]` passes write (they run after the terrain draws),
  `writes` on `[material]`, `reads` on the other stages, and `displacement` or a `[vertex]` file reaching a kept
  resource, as both also draw the shadow map. The kept resources' frame (the versions' swap and the clears) now starts
  before the world draws in every pack that keeps them. A material without `reads` composes as before, a test holds.
- 2026-11-15: API 0.2 (addition, experimental): `[frame] fog = "pack"` turns Horizon's fog off on what the material
  and entity stages return, and gives every stage `fn vanilla_fog(position: vec3<f32>) -> f32` and the frame's
  `fog_environment` and `fog_render`, the two distances vanilla's fog takes the larger of, which `fog_start` and
  `fog_end` merge. The enchantment glint Horizon adds after `entity` fades by `vanilla_fog`. A pack without the key
  is drawn and checked as before, and `[material] fog = false` stays as it was; a manifest sets one of the two.
- 2026-11-15: API 0.2 (experimental): `frame.light_direction` is the sun by day and the moon by night also for a pack
  without a `[shadow]` stage, where it now equals the frame's `sun_direction` or `moon_direction`; it read straight up
  (0, 1, 0) at every time of day until now, so a pack that traced its shadows along it got them straight down. Packs
  with `[shadow]` see the same value as before. A fix of a value; no WGSL name changes.
- 2026-11-14: API 0.2 (**breaking**, experimental): the entity stage keeps the engine's coverage unless the pack
  declares it, with `[entity] coverage`, `"engine"` (the default) or `"pack"`. Under `"engine"` the texture's alpha
  times the layer's opacity is cut and blends, not the returned alpha, and `horizon-shader check` refuses a `discard`
  that `entity` can reach. An entity stage that cuts or fades entities itself sets `coverage = "pack"`, which keeps
  the old behaviour.
- 2026-11-14: API 0.2 (additions, experimental): under `[ray_tracing]` the entity stage gets `RayHit`, the trace
  functions, `hit_normal_map`, `hit_specular_map` and `block_pbr_maps` too, as the material stage has them, where its
  files name a trace function; an entity stage that names none is built from the same WGSL as before, a test holds.
  `[ray_tracing]` needs a `[[post]]` pass, a `[[before_world]]` pass, a `[material]` or an `[entity]` stage. The game binds the scene to the
  entities' draw in the world's colour pass.
- 2026-11-14: API 0.2 (experimental): `RAY_ENTITY` also holds the block entities at rest that the block entity cache
  keeps (on in every graphics preset: closed chests, shulker boxes, bells, decorated pots, banners), in view or not,
  so they cast traced shadows and show in reflections as the mobs do. A hit on one is an entity hit like any other.
- **2026-11-13: API 0.1 removed (breaking, #15886).** Use shader API 0.2 instead. The game, `horizon-shader` and
  the registry refuse a 0.1 pack with `needs shader API 0.1; this Horizon serves 0.2`; the game draws without it.
  [Moving a pack to 0.2](#shader-api-02-experimental) is described above; Golden Hour 2.0.0 is the moved example. The
  0.1 reference is gone, and the templates of `horizon-shader new` are 0.2 packs. API 0.2 is unchanged.
- 2026-11-15: API 0.2 (additions, experimental): compute `[[post]]` and `[[before_world]]` files trace under
  `[ray_tracing]`. One that calls a trace function gets `RayHit`, `trace`, `trace_any`, `trace_layers`,
  `trace_any_layers`, `RAY_SOLID`, `RAY_TRANSLUCENT`, `hit_normal_map`, `hit_specular_map` and `block_pbr_maps`, as
  a post pass does; one that calls none, and every pack without the key, composes as before. A `[[before_world]]`
  pass traces this frame's scene. `[ray_tracing]` also takes a `[[before_world]]` pass as what traces. The game runs
  kept resources and compute passes beside `[ray_tracing]`.
- 2026-11-15: API 0.2 (experimental): the game runs kept resources, compute `[[post]]` entries and
  `[[before_world]]` passes (#16011 item 4), which it refused until now. The API is unchanged.
- 2026-11-15: API 0.2 (additions, experimental): fixed-size kept textures (`[[resource]]` with a `size`) may take
  32 MiB together, both versions counted, as much as kept buffers; it was 1 MiB, one 256×256 `rgba16float` texture.
  A camera-centred trail or height map, a light cache or a lookup table can now be a texture rather than a buffer
  indexed by hand: a 1024×1024 `rgba16float` one takes 16 MiB. The device still refuses a side longer than its
  largest texture when the pack loads. Every pack the old budget took passes; no WGSL name changes, so every pack
  builds from the same WGSL as before.
- 2026-11-15: API 0.2 (additions, experimental): post targets are counted by memory. `[[post]] output`s and
  R-relative kept textures together may take 6 render-size `rgba16float` textures, an `output` its `scale`² (1, 0.25
  or 0.0625), an R-relative kept texture 2 as before, with at most 16 `output`s; it was 4 targets, an `output` 1. Two
  kept histories now leave room for a half- and quarter-size bloom pyramid and a full-size target. Every pack the
  count of 4 took passes; no WGSL name changes, so every pack builds from the same WGSL as before.
- 2026-11-14: API 0.2 (additions, experimental): `[motion]`: the post stage of a pack that sets it gets the motion
  guide, `scene_motion` (binding 14), `fn motion_at(texel: vec2<i32>) -> MotionData` and the `MOTION_CAMERA`,
  `MOTION_OBJECT`, `MOTION_NEW` and `MOTION_NO_HISTORY` kinds: how each pixel's surface moved since last frame, for
  temporal passes. `horizon-shader check` takes it; the game refuses a pack with `[motion]` until it draws the guide.
  A pack without the key is built from the same WGSL as before, a test holds; API 0.1 is unchanged.
- 2026-11-14: API 0.2 (experimental): `RAY_ENTITY` also holds the entities within the scene's reach that the camera
  doesn't draw (behind or beside it, or hidden behind terrain), so they cast traced shadows and show in reflections,
  and turning the camera doesn't change the layer. Block entities out of view are not in it yet.
- 2026-11-14: API 0.2 (additions, experimental): under `[ray_tracing]` the scene holds the entities the camera draws in
  a third layer, only for a pack whose files name its constant, `RAY_ENTITY` (outside a comment; dead code counts).
  Such a pack's `trace_layers` and `trace_any_layers` take it, its `RayHit` gains `entity`, and on an entity hit
  `hit_normal_map` and `hit_specular_map` give their defaults; a ray stops where vanilla's entity alpha test keeps the
  pixel. `trace` and `trace_any` keep reading solid terrain alone. The check refuses a pack's own `RAY_ENTITY` or post
  `output` by that name there, and a `displacement` or `vertex` that reaches the layer. Packs that don't name it are
  built from the same WGSL as before, a test holds.
- 2026-11-13: API 0.2 (change, experimental): the game draws entities and block entities through the `[entity]`
  stage (`EntityInput.kind` 0 and 1) instead of refusing a pack that has it, with the stage's shadow maps and coloured
  lights, under either `[frame] blend`. Dropped and framed items, particles and the first-person hand keep Horizon's
  lighting; the reference lists them, and says where `shade` is still 1 with vanilla's shade in `tint`. The stage's
  list of names is held from now on, like the other stages'. No name or field was added. A pack without `[entity]` is
  unchanged.
- 2026-11-13: API 0.2 (additions, experimental, not run yet): `[[before_world]]` (#16011 item 4): compute passes
  once a frame before the world draws, with the keys of a compute `[[post]]` entry, at most 4. Their prelude has the
  frame, the samplers and the shadow maps. Their invocations count toward the 2^26 a frame with the compute
  `[[post]]` entries'. The game refuses a pack with one until a later Horizon runs it.
- 2026-11-13: API 0.2 (additions, experimental, not run yet): compute passes (#16011 item 4). `[[post]]`
  entries with `compute = true` are dispatches in the chain, with `dispatch` (`[x, y, z]` cells or `"pixels"`),
  `workgroup`, `reads` and `writes`, at most 8; an ordinary pass lists the kept resources it `reads`. A compute file
  defines `fn compute(input: ComputeInput)`, and Horizon adds the `@compute` entry with the pass's workgroup size,
  every invocation running and `in_bounds` false past the dispatch. Each pass's prelude declares only the resources it
  lists, at group 3 from binding 64. `horizon-shader check` builds compute files as it builds post passes, refuses a
  file that uses a resource its pass doesn't list, and refuses sampling or gathering an `r32float` or `rgba32float`
  texture (`textureLoad` only). Compute work is capped at 2^25 invocations a dispatch and 2^26 a frame over every
  compute pass, counted as whole workgroups, a `"pixels"` dispatch as 3840×2160. Compute files don't get `trace` yet, and `[material]` can't read kept resources yet:
  both come in later steps. The game refuses a pack with a compute pass until a later Horizon runs it. Packs without
  them are built from the same WGSL as before, a test holds.
- 2026-11-13: API 0.2 (additions, experimental, not run yet): kept resources (#16011 item 4). `[[resource]]`
  declares a buffer (`buffer` bytes of an `element`: `u32`, `atomic<u32>`, `f32`, `vec4<u32>` or `vec4<f32>`) or a
  texture (`format`: `rgba16float`, `r32float`, `rgba32float` or `rgba32uint`, the last read as `texture_2d<u32>` and
  written by compute passes only, never an `output`; a fixed `size` or a `scale` of the render size) a
  pack keeps between frames, `keep = "view"` or `"world"`, the latter fixed in size and with `[kept] reach`. A
  `[[post]] output` may name a kept texture; an option may say what it `resets`. `horizon-shader check` takes them,
  with their names, counts and memory checked (at most 8 resources, 32 MiB of buffers, 1 MiB of fixed textures, and
  R-relative textures two each of the 4 post targets); the game refuses a pack that declares one until a later
  Horizon runs them. Compute passes and the WGSL that reads the resources come next.
- 2026-11-13: API 0.2 (additions, experimental): under `[ray_tracing]` the scene holds translucent terrain (water,
  stained glass, ice) in a second layer. Where `trace` is, the prelude gets
  `fn trace_layers(origin, direction, max_distance, layers) -> RayHit`, `fn trace_any_layers(...) -> bool` and the
  constants `RAY_SOLID` and `RAY_TRANSLUCENT` to name the layers with; `trace` and `trace_any` keep reading solid
  terrain alone, so a picture made with them doesn't change. A hit in the translucent layer has `translucent` true
  and `fluid` 1 on water; a ray stops there at any texel but a clear one (alpha below 0.01), as the translucent pass
  draws. The check refuses a pack's own function, constant or post `output` by the four names there, and a
  `displacement` or `vertex` that reaches the new functions, as `trace`'s. Packs without `[ray_tracing]` are built
  from the same WGSL as before, a test holds.
- 2026-11-13: API 0.2 (**breaking**, experimental): the material stage keeps the engine's coverage unless the pack
  declares it, with `[material] coverage`, `"engine"` (the default) or `"pack"`. Under `"engine"` solid and cutout
  terrain's alpha test reads the texture's alpha, not the returned one, translucent terrain is cut on the texture's
  alpha and blends by the returned alpha, and `horizon-shader check` refuses a `discard` that `material` can reach,
  through its helpers too. A 0.2 material that cuts its own holes sets `coverage = "pack"`, which keeps the old
  behaviour. API 0.1 is unchanged, and refuses the key.
- 2026-11-13: API 0.2 (fix, experimental): `MaterialInput.tangent.xyz` now points where `uv.x` grows, as the
  reference says; it pointed the other way, so a normal map turned into world axes by the reference's rule had both
  in-plane components negated. `w` is unchanged. A 0.2 pack that negated the tangent to make up for it must stop.
  API 0.1 keeps the old direction: its WGSL is frozen.
- 2026-11-13: API 0.2 (additions, experimental): under `[ray_tracing]` `RayHit` gains `emission`, `fluid`,
  `translucent` (false for every hit: the scene holds no translucent terrain yet) and `tangent`, as `MaterialInput` has
  them, and `horizon_sprite`, Horizon's own. Where `trace` is, the prelude gets `hit_normal_map(hit)` and
  `hit_specular_map(hit)`, the resource packs' LabPBR maps at a hit, and a traced post stage gets `block_pbr_maps()`;
  the check refuses a pack's own function or post `output` by those names there, as `trace`'s. Packs without
  `[ray_tracing]` are built from the same WGSL as before, a test holds.
- 2026-11-13: API 0.2 (additions, experimental): under `[ray_tracing]` the material stage gets `RayHit`, `trace` and
  `trace_any` too, the post stage's own, where its files name either function; a material stage that names neither is
  built from the same WGSL as before, a test holds. `[ray_tracing]` needs a `[[post]]` pass or a `[material]` stage.
  `horizon-shader check` builds such a material stage both ways and refuses a pack whose `displacement` or `vertex`
  (both run in vertex shaders) reaches `trace` or `trace_any`.
- 2026-11-12: API 0.2 (additions, experimental): `[ray_tracing]`: the post stage of a pack that sets it gets
  `fn trace(origin, direction, max_distance) -> RayHit` and `fn trace_any(...) -> bool`, which read the terrain around
  the camera where the game traces rays (`HORIZON_RAY_TRACING=1` on a GPU with ray queries) and miss where it doesn't,
  and its `Frame` gets `has_ray_tracing` and `ray_distance`, in what was a gap before `luminance`. `horizon-shader
  check` builds such a post stage both ways and refuses a pack that names a ray query itself. `[[tags]]` and
  `[[materials]]` need no `[material]` stage in such a pack: `RayHit.tags` and `RayHit.material` read them. A pack
  without the key is built from the same WGSL as before, a test holds; API 0.1 is unchanged.
- 2026-11-10: API 0.2 (additions, experimental): the `[entity]` stage, `fn entity(input: EntityInput) -> Surface`,
  for entities, block entities, items and particles, with the material stage's shadow maps and coloured lights. The
  reference gives vanilla's own as the stage's function. `horizon-shader check` takes it; the game refuses a pack
  that has it until it draws the stage. `[shadow]`, `[[lights]]` and `[[particle_lights]]` take `[entity]` as the
  stage that reads them. A pack without `[entity]` is unchanged, and so is API 0.1.
- 2026-11-10: API 0.2 (additions, experimental): `[frame] primaries`, `"bt709"` (the default) or `"bt2020"`, and
  `Frame.primaries` and `luminance` after `black_level`. `horizon-shader check` takes `"bt2020"` with
  `blend = "linear"` only, and the game refuses it for now. The reference's "Room to grow" gains the rule for new
  names: a later release adds a name to a stage's prelude only under a manifest key the pack sets or in a new stage,
  and a test holds each prelude to its list of names. API 0.1 is unchanged: the uploaded `Frame` buffer grows by 16
  bytes after the fields 0.1 declares.
- 2026-11-13: API 0.2 (change, experimental): the game draws 0.2 packs without `HORIZON_HDR_FRAME=float`; the
  switch is gone, and setting it does nothing. HDR is offered only where the device draws the float frame and keeps
  the HUD on a layer of its own. API 0.1 is unchanged: with HDR on, a 0.1 pack keeps the frame it had.
- 2026-11-09: API 0.2 (change, experimental): the game draws `[frame] blend = "linear"` packs instead of refusing
  them: the frame holds linear light, so see-through draws blend as light does, and a stage sees the same values
  as under `"gamma"`. API 0.1 is unchanged.
- 2026-11-08: API 0.2 (change, experimental): with `HORIZON_HDR_FRAME=float` and HDR on, where the device keeps the
  HUD on a layer of its own, a 0.2 pack is shown in HDR: `Frame`'s display fields are the display's, its `[tonemap]`
  or else Horizon's no-pack curve maps the light once, the HUD is laid over it as without a pack, and F2 writes the
  same SDR screenshot and `-hdr.png` as without one. With HDR off or no HUD layer the fields stay SDR's and the
  picture ends on an 8-bit frame before the camera overlays and the HUD. The reference says Horizon lifts the shadows
  onto `black_level` after `[tonemap]`. API 0.1 is unchanged.
- 2026-11-08: API 0.2 (change, experimental): `horizon-shader check` refuses a 0.2 pack that constructs `Frame`, a
  stage input (`PostInput(...)`) or `SurfaceData`, which may gain fields; reading and passing them along are
  unchanged, and `Surface` is still constructed. The reference says `[tonemap]` runs once per pixel per output. API
  0.1 is unchanged.
- 2026-11-08: API 0.2 (fix, experimental): the world a post pass reads holds coverage in its alpha, as the
  reference says, instead of Horizon's light-source marks. API 0.1 is unchanged.
- 2026-11-07: API 0.2 (change, experimental): with `HORIZON_HDR_FRAME=float`, a 0.2 pack picked or dropped gets its
  frame at once instead of at the next start. API 0.1 is unchanged.
- 2026-11-05: API 0.2 (change, experimental): the game draws 0.2 packs with `HORIZON_HDR_FRAME=float` set, on a
  float frame where the device can; `[frame] blend = "linear"` is still refused. API 0.1 is unchanged.
- 2026-11-05: API 0.2 (new line, experimental): linear light, `Frame`'s display fields, `[tonemap]` and
  `[frame] blend`, with its own reference. `horizon-shader` checks and packs it; the game and the registry refuse it
  for now. API 0.1 is unchanged: the uploaded `Frame` buffer grows by 32 bytes after the fields 0.1 declares.
- 2026-11-04: API 0.1 (change, experimental): the post stage's `scene_surface` is `texture_2d<u32>`, the bits of
  the stored floats (RGBA32F is not renderable on OpenGL). Read it through `surface_at`, or
  `bitcast<vec4<f32>>(textureLoad(scene_surface, p, 0))`; a `textureLoad` as `vec4<f32>` no longer validates.
- 2026-11-03: API 0.1 (no change to packs): float and int `[[options]]` are sliders on the options page, on their
  `step`; the value is saved, and the pack rebuilt, when the slider is let go.
- 2026-11-03: API 0.1 (additions): `[shadow] option`, `resolution_option` and `distance_option`: a pack's
  options can turn its shadow map off (no map, no shadow pass, `has_shadow` 0) and pick its size, so
  one pack offers its own quality levels. The options sizing the map need no `override`.
- 2026-11-03: API 0.1 (additions): with `[shadow]`, `[displacement]`'s grid casts into the shadow map in
  the flat faces' place, so the relief shadows itself.
- 2026-11-03: API 0.1 (additions): `[displacement]` draws: near the camera the faces with LabPBR relief are a
  grid moved by `displacement`, and `MaterialInput.displaced` says how much of it a point has.
- 2026-11-03: API 0.1 (additions): the manifest's `[displacement]`, the material stage's
  `fn displacement(input: DisplacementInput) -> f32` and `MaterialInput.displaced`.
- 2026-11-02: API 0.1 (additions): with dynamic lights on, held and dropped items light
  `MaterialInput.colored_light` in their block's `[[lights]]` colour.
- 2026-11-02: API 0.1 (additions): `[[particle_lights]]` and `MaterialInput.colored_light`.
- 2026-11-01: API 0.1 (additions): `[[materials]]` and `MaterialInput.material`, an id by sprite,
  and `[shadow] solid_materials`.
- 2026-11-01: API 0.1 (additions): entities cast into `shadow_map`, the player's own model in first person too, and the round
  blob under entities is left out in the Overworld while a pack draws a shadow map, so under a
  roof they have no shadow but what the pack gives them. Only entities the camera's culling keeps
  cast: one off screen or behind a wall leaves the map, and its shadow with it.
- 2026-11-01: API 0.1 (additions): `[sky] clouds`, `sun` and `stars`: a sky can replace Minecraft's.
- 2026-11-01: API 0.1 (additions): `[[pages]]`, the layout of a pack's options page.
- 2026-11-01: API 0.1 (additions): the `[weather]` stage
  (`fn weather(input: WeatherInput) -> vec4<f32>`) colours rain and snow streaks.
- 2026-11-01: API 0.1 (additions): `[[textures]]`, PNGs bound for every stage.
- 2026-11-01: API 0.1 (additions): `[[lights]]` and the material stage's `block_light_color`.
- 2026-10-31: API 0.1 (additions): translucent terrain in the shadow pass: `shadow_map_translucent`
  and `shadow_color`, so a pack can tint the light that passes through water and stained glass.
- 2026-10-31: API 0.1 (additions): `Frame.mods`, eight `vec4<f32>` a native mod hands the pack it bundles each
  frame (`native_shader_params` in docs/modding/src/how-to/native-mods.md), all 0 when no mod sets them.
- 2026-10-31: API 0.1 (additions): `[shadow]`: the engine draws the solid terrain the light sees
  into a distorted depth map each frame, which the material and post stages read as `shadow_map`
  with `shadow_sampler` and the prelude's `shadow_position`; the frame's `light_direction`,
  `has_shadow`, `shadow_view_proj`, `shadow_distance`, `shadow_distortion`, `shadow_resolution`
  and `shadow_center_texel`.
- 2026-10-30: API 0.1 (additions): the manifest's `[reflection] option`, which draws the water
  mirror only while that option is on, and the mirror's own eye in facing culling.
- 2026-10-30: API 0.1 (additions): the material stage's `reflection` and
  `reflection_sampler`, the world mirrored about the water plane around the camera, drawn
  only for a pack whose material reads it; `Frame.water_plane`, `has_reflection` and
  `reflection_resolution`.
- 2026-10-30: API 0.1 (additions): `MaterialInput.face`, `fluid`, `emission`, `normal` and
  `tangent`: which fluid and face a point is on, how strongly its block shines, and the
  surface's frame for normal maps and lighting.
- 2026-10-30: API 0.1 (additions): the post stage's `history`, last frame's input to the last
  pass, so a temporal pass second to last reads its own previous output (TAA, denoising).
- 2026-10-30: API 0.1 (additions): `Frame.previous_view_projection`, `camera_motion` and
  `delta_time` for temporal passes (reprojection, motion blur); `eye_light_smooth`, `in_water`
  and `in_lava`, eased so exposure and underwater fog fade instead of stepping.
- 2026-10-30: sprite tags (`[[tags]]`, `MaterialInput.tags`) and the frame's `precipitation`, `temperature`,
  `downfall` and `wetness`.
- 2026-10-30: API 0.1 (additions): the material stage's `MaterialInput.screen` and its
  `opaque_depth` and `opaque_color`, the world as it was before translucent terrain drew, so
  water and glass can see what lies behind them (depth under water, refraction).
- 2026-10-26: the material stage in the game: terrain's surfaces through the pack's `material`.
- 2026-10-26: the sky stage in the game: the pack's `sky` gets vanilla's colour along each ray.
- 2026-10-26: the post stage in the game (`HORIZON_SHADER_PACK`, hot reload with the last good pack kept).
- 2026-10-25: `horizon-shader` (`new`, `check`, `pack`), three templates, the example pack and the guide.
- 2026-10-25: the check (naga validation, signatures, options, budgets, SPIR-V/Metal/HLSL translation).
- 2026-10-25: the stages of API 0.1 (sky, material, post), their inputs and the generated reference.
- 2026-10-25: the pack format, schema 1: `horizon-shaders.toml` and the `.hshader` package.
- 2026-10-24: the earlier shader pack code was removed; this API is designed from scratch.
- 2026-11-01: API 0.1 (additions): a stage's `files`.
- 2026-11-01: API 0.1 (additions): `[material] fog`.
- 2026-11-01: API 0.1 (additions): the material stage reads the resource packs' LabPBR maps (`_n`, `_s`): `block_pbr_maps`, `block_normal_map`, `block_specular_map`, their `_level` forms and `block_pbr_size`. The maps load only while a native pack is picked: without one they cost nothing, and the first pick reloads the resources once.
- 2026-11-01: API 0.1 (additions): `[[post]] output` and `scale`, targets of a pack's own at the world's size, half or a quarter of it.
- 2026-11-01: API 0.1 (additions): the material stage's `block_texture`, `block_texture_level`, `block_texture_size` and `block_texture_lod`, the surface's own sprite anywhere on it. The LabPBR `_level` functions now count the block texture's mip levels, the same footprint where a map is smaller.
- 2026-11-01: API 0.1 (additions): the material stage's `set_surface` and the post stage's `surface_at` and `scene_surface`: a normal, a smoothness and a value of the pack's own per pixel of solid terrain. Only a material stage that calls `set_surface` pays for the target.
- 2026-11-01: API 0.1 (additions): `[[materials]] blocks`, ids by block, and `translucent`, moving an id's sprites into the translucent pass. `sprites` may be left out when `blocks` is there.
- 2026-11-01: API 0.1 (additions): the `[vertex]` stage, `fn vertex(input: VertexInput) -> vec3<f32>`: waving plants and rolling water, in the world and the shadow map.

## Temporary world effects from native mods

A client mod can request a resource-defined post chain for the current world frame through
`Hooks::mod_post_effects`. This works with the player's selected shader pack and with
shaders turned off. The world and its existing post effects render first, then the mod
effects in qualified ID order, then the HUD. The hook runs again next frame. Leaving
the request out stops the effect.

Put the chain at `assets/<namespace>/post_effect/<path>.json` in your package and use
an ID in a namespace the package owns. Each translated pass can read four floats
private to that chain with `layout(std140) uniform HorizonModEffect { vec4 Cue; };`.
The hook supplies this reserved block each frame, even if the pass JSON declares
values under `uniforms.HorizonModEffect`.
Sample the scene from `minecraft:main`, draw to an intermediate target, then blit back
to main. This keeps every effect's output available to the next one.

```rust,ignore
fn mod_post_effects(&self, _: &dyn ClientHost, event: &mut ModPostEffectsEvent<'_>) {
    let strength = self.recovery_strength() * event.distortion_scale;
    if strength > 0.0 {
        event.effects.push(ModPostEffect {
            id: Identifier::parse("example:focus").unwrap(),
            params: [strength, 0.0, 0.0, 0.0],
        });
    }
}
```
