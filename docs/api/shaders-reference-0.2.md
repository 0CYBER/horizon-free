# Shader API reference (0.2)

Generated from `crates/horizon-shader-api` (`HORIZON_WRITE_DOCS=1 cargo test -p horizon-shader-api --test it reference::`
rewrites it; the test fails when it drifts). The API's design and pack format: [shaders.md](shaders.md).

**Preview** ([stability.md](stability.md)), final: `horizon-shader check` takes 0.2 packs, the registry lists them and
the game draws them. The game alone refuses one key for now, which a later Horizon draws: `[frame] primaries =
"bt2020"`. What this page says stays; a change that breaks a 0.2 pack only comes with a new line
(0.3), after a deprecation.
The design: [hdr-linear-light.md](../design/hdr-linear-light.md).

## Colour

Every colour a 0.2 stage reads or returns is **linear light**: BT.709 (sRGB) primaries by default, scene-referred,
1.0 is vanilla's white at paper white, more is brighter. A pack may ask for BT.2020 primaries, which hold colours
outside sRGB, with `[frame] primaries` (below). Horizon decodes vanilla's values with a 2.2 power (vanilla's, not
the piecewise sRGB curve), replacing negatives and NaN with 0 first, and encodes a stage's result the same way where
the frame stores gamma (`[frame] blend`, below).

- **Linear:** `MaterialInput` `albedo`, `tint`, `lightmap` and `colored_light`; `VertexInput.tint`; `SkyInput.color`;
  `WeatherInput.color`; `Frame` `sky_color` and `fog_color`; `block_texture`, `block_texture_level` and
  `block_light_color`; `RayHit` `albedo` and `tint`; every colour texture a stage samples (`scene_color`, `previous`,
  the pack's targets and kept resources, `opaque_color`, `reflection`, `shadow_color`).
- **Data:** depth, normals, `light` levels, `emission`, every channel of the LabPBR maps, and the pack's
  `[[textures]]`.
- **`[[lights]]` and `[[particle_lights]]` colours** are written in vanilla's gamma, and Horizon decodes
  them: `block_light_color` and `colored_light` are linear. `block_light_colors` holds them as written; read it through
  `block_light_color`.
- **Alpha is coverage only**, never light: brightness is in rgb alone. A post pass's alpha is ignored, but for one with
  an `output`: its target keeps the alpha, so a pack can keep data there (a target of the pack's own is
  `rgba16float`; a kept texture keeps the channels its format has, none of them alpha in `r32float`).

## Room to grow

`Frame`, the stage inputs (`SkyInput`, `VertexInput`, `MaterialInput`, `DisplacementInput`, `WeatherInput`,
`PostInput`, `TonemapInput`, `EntityInput`), `surface_at`'s `SurfaceData`, `trace`'s `RayHit` and `trace_step`'s
`RayCandidate` may gain fields in later releases. Read their fields and pass them along, but don't construct them:
`horizon-shader check` refuses `PostInput(...)` and the like. `Surface` is yours to construct and keeps its one field;
later material outputs come as helpers.

**New names reach a stage only if the pack asked for them.** A later release puts a new name before your files (a
helper, a struct, a resource, a constant) only under a manifest key the pack sets, or in a stage added later, whose
prelude is its own. A stage a pack has today keeps the names it has today, so a name of your own that is free now
stays yours: an addition doesn't break a pack that didn't ask for it. Names starting with `horizon_` are Horizon's
already, and new fields can't collide, since you don't construct those structs.

## The display

`frame.hdr`, `headroom`, `paper_white`, `peak` and `black_level` describe the display, read again every frame. With HDR
on, where the device keeps the HUD on a layer of its own, a 0.2 pack sees the display's: `hdr` 1, `paper_white` and
`peak` in nits, `headroom` the peak over paper white (at least 1) and `black_level` the display's black in nits.
Otherwise it sees SDR: `hdr` 0, `headroom` 1, `paper_white` and `peak` 80, `black_level` 0, and its picture ends on an
8-bit frame, clipped at white, before the camera overlays and the HUD draw. Horizon lifts the shadows onto
`black_level` after `[tonemap]`: read it, but don't apply it.

## `[frame] blend`

`blend = "gamma"` (the default) keeps the frame in vanilla's gamma, values above 1 kept: Horizon encodes the material,
sky and weather stages' results before they are stored and blended, so glass, water, clouds and particles blend as
vanilla's. `blend = "linear"` stores linear light, so see-through draws blend as light does: Horizon stores those
stages' results as they are and decodes its own draws (entities, particles, clouds, weather, the stages a pack leaves
out), so a solid surface looks as under `"gamma"`. A stage sees the same values either way. Where the device can't
draw a float frame the pack draws on an 8-bit one, in gamma. Under `"linear"` resource packs' `core/sky`,
`core/stars` and `core/rendertype_lines` shaders, which write gamma, give way to Horizon's own sky, stars and block
outline.

## `[frame] primaries`

`primaries = "bt709"` (the default) is the rule above. With `primaries = "bt2020"` every colour a stage reads or
returns is in BT.2020 primaries instead (D65 white, 1.0 still vanilla's white at paper white, values never negative).
It needs `blend = "linear"`, since a change of primaries is only right in linear light. `frame.primaries` says which
space the pack's colours are in, and `frame.luminance` holds that space's luminance weights: compute luminance as
`dot(color, frame.luminance)` and it is right in either. `"bt2020"` passes the check; the game doesn't serve it yet.

## `[frame] fog`

`fog = "engine"` (the default): Horizon mixes vanilla's fog over what the material and entity stages return. With
`fog = "pack"` the pack fogs what its stages draw: Horizon skips its fog there, and scales the enchantment glint it
adds after `entity` by `1 - vanilla_fog(position)`, as vanilla's fog over it would. What Horizon draws itself keeps
vanilla's fog: clouds, the sun and moon, block outlines, beams, the water mirror's terrain, the fade of newly loaded
terrain toward `frame.fog_color`, and, without an `[entity]` stage, items, particles and the hand. The sky, weather and post stages get no fog from Horizon
either way. Every pack has `frame.fog_environment` and `frame.fog_render` (below) in every stage; a pack with the key
also has, in every stage:

- `fn vanilla_fog(position: vec3<f32>) -> f32`: how much of `frame.fog_color` vanilla mixes over a surface at the
  camera-relative `position`, 0..1, under water, lava, powder snow, blindness and darkness too: the larger of
  the environment's fog along `length(position)` and the render distance's along
  `max(length(position.xz), abs(position.y))`, each 0 before its start, 1 from its end and linear between. With the
  Fog option off it is 0, except under water, lava, powder snow, those effects and a boss's fog.

Vanilla mixes in its gamma, under either `[frame] blend`:
`pow(mix(pow(c, vec3(1.0 / 2.2)), pow(frame.fog_color, vec3(1.0 / 2.2)), vanilla_fog(input.position)), vec3(2.2))` on
the lit rgb, alpha kept. Horizon's own takes the distance at each corner and interpolates it, `vanilla_fog` at each
point, so a pack's copy may round a step apart on large faces. Mixing the linear values instead is fog as light
scatters, a little denser in the middle tones. A post pass fogs what the stages don't draw from `scene_depth`
(`vanilla_fog(view_position(uv, depth))`), and traced hits from `hit.position`, which Horizon never fogs.
`[material] fog`, from before, is gone: the check refuses it and names `[frame] fog`.

## `[frame] jitter`

`jitter = false` (the default): while the pack's `[[post]]` chain draws the frame, the world's projection stands still
(Anti-aliasing, below). With `jitter = true` Horizon moves it every frame by TAA's sub-pixel offset, a Halton (2, 3)
sequence over 8 frames at the size the world draws at, and says it in `frame.jitter` and `frame.previous_jitter`, so
that a temporal pass in `[[post]]` gathers what falls between pixels. `jitter = "<option>"` does that while the option
is not 0 (a bool on, a number other than 0), so the offset stops with the pack's own pass. Horizon adds no resolve,
history or upscaling of its own: a pack that turns it on without a pass that undoes it shows the world shaking by half
a pixel. Rebuild points from `scene_depth` with `vec4<f32>(ndc.xy - frame.jitter, depth, 1.0)` (the post prelude's
`view_position` leaves the offset in, half a pixel at most), and reproject with `frame.previous_jitter`. Motion vectors
stay unjittered. Under a pack the renderer resolves (no `[[post]]`, gamma light) the key changes nothing: the player's
TAA jitters the world already.

## `[frame] option`

`option = "<id>"` names an option that switches the whole pack: while its value is 0 (a bool off) the pack doesn't
run, and the picture is the game's own, HDR lighting included, as with no pack picked. The pick and the options stay.
A strength slider wants it: a pass that hands its input back at 0 still draws in a pack's frame, without Horizon's HDR
light.

## `[frame] antialiasing`

`antialiasing = "engine"`, only beside `[[post]]` (the check refuses it otherwise): the player's TAA resolves the
picture the last `[[post]]` pass draws, as it resolves the world of a pack without a chain. With `taa` on, the world
and the whole chain draw at the `upscaling` ratio's share of the scaled window, jittered by TAA's offset
(`frame.jitter`), which `view_position` leaves in; the last pass draws at that size too, and TAA, or an upscaler a
native mod hooked, rebuilds its picture at the scaled window's size before the `[tonemap]` reads it as `previous`. Its
input is the chain's linear light, blended by a tone-mapped weight. Upscaled, the picture is not sharpened. With
`taa` off the last pass draws the picture at the window's size, as without the key. So neither that pass nor a
`[tonemap]` that reads `previous` may assume its size: work in `input.uv` or `input.color`.

A pack with the key must not move the picture in a `[[post]]` pass (lens distortion, a wobble, a screen shake, a zoom):
TAA and a mod's upscaler find each pixel's last place from the world's depth and motion, which stay where the world
drew them. Such an effect goes in the `[tonemap]`, which runs after the resolve. Negative and NaN colours reach TAA as
black.

Without the key the engine anti-aliases nothing under a chain, for a pack that does it itself. That is the default in
0.2; the next API version's is `"engine"`. The design's `"spatial"` and `"temporal"`
(docs/design/shader-api-frame.md) are not read yet.

A stage is a function your WGSL defines, with the signature below; Horizon puts the prelude (these structs, the
resources and helpers) before your files and calls the function from its own pass. Your files declare no
bindings and no entry points, and no names starting with `horizon_`.

## `[material] coverage`

Which points of terrain are drawn is the engine's unless the pack says otherwise. Under `coverage = "engine"` (the
default) solid and cutout terrain keep Horizon's alpha test on the texture's own alpha (cut below 0.5, except the
leaves Horizon draws opaque), and the alpha `material` returns is ignored there; translucent terrain is cut where the
texture's alpha is below 0.01, and the returned alpha is its opacity, so water and glass still set how see-through
they are. `material`, and every function it calls, may not `discard`: the check refuses it. A pack that cuts its own
holes sets `coverage = "pack"`: the returned alpha then drives the alpha test (below 0.5 on solid and cutout
terrain, below 0.01 on translucent) and the stage may `discard`. Normal and parallax shading that keeps the
silhouette needs no `"pack"`, and neither do `[vertex]` and `[displacement]`, which move geometry, not coverage.
A pack that only needs translucent terrain (such as alpha-0 glass) to reach `material` and decide its own opacity
sets `translucent_coverage = "pack"` beside `coverage = "engine"`: translucent terrain skips the engine's
alpha pre-cut and cuts on the returned alpha (below 0.01), while solid terrain keeps the engine's coverage and its
depth pre-pass (so `discard` stays disallowed while `coverage = "engine"`). Horizon times that pre-pass on the
player's GPU and leaves it out where the frame is clearly faster without it; the picture is the same either way.
The stage writes no depth of its own either way.

## `[entity] coverage`

The same rule for what the entity stage draws, without translucent terrain's exception. Under `coverage = "engine"`
(the default) Horizon keeps its own coverage of each entity: the texture's alpha times the layer's opacity (the
vertex alpha: a mob's translucent layer, a fading warden) is cut below 0.1 and is the alpha the layer blends by;
dissolve masks, back-face culling and the rest of Horizon's cuts stay Horizon's. The alpha `entity` returns is
ignored, and `entity`, and every function it calls, may not `discard`: the check refuses it. A pack that cuts or
fades entities itself sets `coverage = "pack"`: the returned alpha is then cut below 0.1 and blends, and the stage
may `discard`. Horizon's own cuts run under either.

## `[entity] surface`

What the post stage's `surface_at` reads is solid terrain's alone unless the pack asks for entities too. Under
`surface = true` the entity stage gets `set_surface` (the same helper as `material`'s), and every point of an entity
the stage draws stores the normal, smoothness and data it last set there, or the normal its triangle faces and 0, 0
where it set none; `surface_at` then reads that point as `present` where it is the frontmost thing, like terrain. A
translucent entity stores its frontmost point; the quads Horizon draws itself (beacon beams, End portals) and the
models mods prepare store none. In a frame where a mod draws prepared models, Horizon draws the other entities and
the moving block entities with its own pipeline too (the entity stage doesn't run for them), so of all that only the
block entities at rest that the block entity cache keeps store a surface. Without the key (the default) nothing
changes: `set_surface` isn't in the entity prelude and entities read as not `present`.

## `[entity] hand`

Where the first-person hand and what it holds are drawn: `"overlay"` (the default) draws them over the finished
frame after the post stages, with their own depth, so post effects, `[tonemap]` and `scene_depth` don't see them.
Under `hand = "scene"` Horizon draws them into the world picture before the post stages, with their own projection
and a dedicated depth buffer so `scene_depth` stays the world's depth; post effects and `[tonemap]` run over them,
including under HDR output and `[frame] blend = "linear"`. When Horizon's TAA or frame generation runs, the hand
falls back to the overlay to keep it out of the world's history. A pack with `[[post]]` replaces Horizon's TAA,
so it still gets the scene hand. Raster and compute `[[post]]` passes also get `hand_mask` (a `texture_2d<f32>`
at binding 64, `R8Unorm`): `1.0` where the hand drew and `0.0` elsewhere, so temporal passes can leave it out of
history while it has no motion vectors. Under `[entity] hand = "scene"` and `[entity] surface = true`, the hand
still writes no surface target. Without the key nothing changes: `hand_mask` isn't in any prelude.

## `[material] surface_material`

`surface_material = true` packs the surface target's 128 bits: x the normal as two `snorm16` values, y `smoothness`,
`reflectance`, `porosity` and `emission` as four `unorm8` values, z `data` as a bfloat16 style value and a 16 bit
material id, and w the fragment depth. The material stage gets `set_surface_material`; `set_surface` preserves the
other packed fields. `surface_at` exposes the packed fields through `SurfaceData`; without the key the existing full
float layout remains and those fields are zero. Entity surfaces use the same packed layout when both surface features
apply.

## `[material] surface_albedo`

`surface_albedo = true` adds an `Rg32Uint` target. Its x word stores albedo RGB and ambient occlusion, and its y word
stores block light, sky light and a presence marker. The material stage gets `set_surface_albedo`; post and compute
stages get `AlbedoData`, `albedo_at` and `scene_albedo` at binding 12. Traced post and compute LabPBR maps use bindings
82 and 83. Terrain is single sampled while this feature is enabled because 4 times MSAA is not guaranteed for `Rg32Uint`.

## `[material] translucent_surface`

`translucent_surface = true` gives the frontmost translucent terrain (water, stained glass, ice) a surface layer of its
own, in a second target the size of the world with the layout of `scene_surface` (and `surface_material`'s packed one
under that key). Each translucent fragment the material stage draws stores what `set_surface` set there, or the
normal its face points along and 0, 0 where it set none, and its own depth, as solid terrain does. Where translucent
terrain overlaps, the frontmost fragment is the one stored, whatever order it is drawn in; a fragment that `discard`s
stores nothing and hides nothing. Post and compute stages get `scene_translucent_surface` at binding 84 and
`fn translucent_surface_at(texel: vec2<i32>) -> SurfaceData`, which decodes it exactly as `surface_at` does.

Its `present` is true where translucent terrain is the frontmost thing in `scene_depth`: anything drawn nearer after
it, an entity or a particle, hides it, and `surface_at` is not `present` there either. The layer has no depth of its
own: where it is `present`, `scene_depth` holds its depth, and with `post_opaque = true` `opaque_depth` holds what
lies behind it. Improved Transparency does not run while a pack runs, so translucent terrain is always drawn the
classic way and the layer holds its nearest fragment. A device without independent blending (wgpu's
`INDEPENDENT_BLEND`: the colour target blends and the surface target does not) refuses a pack that sets the key.
Without the key (the default) nothing changes: no new name, no world-sized texture, and the translucent terrain
draws into the world's colour alone.

## Stages

| Stage | In `horizon-shaders.toml` | Your function |
| --- | --- | --- |
| sky | `[sky]` | `fn sky(input: SkyInput) -> vec4<f32>` |
| vertex | `[vertex]` | `fn vertex(input: VertexInput) -> vec3<f32>` |
| material | `[material]` | `fn material(input: MaterialInput) -> Surface` |
| weather | `[weather]` | `fn weather(input: WeatherInput) -> vec4<f32>` |
| post | `[[post]]` | `fn post(input: PostInput) -> vec4<f32>` |
| tonemap | `[tonemap]` | `fn tonemap(input: TonemapInput) -> vec3<f32>` |
| entity | `[entity]` | `fn entity(input: EntityInput) -> Surface` |

## sky

`fn sky(input: SkyInput) -> vec4<f32>`

### `SkyInput`

One direction of the sky, for `fn sky(input: SkyInput) -> vec4<f32>`. The sun, moon, stars and clouds are drawn over the result.

| Field | Type | Meaning |
| --- | --- | --- |
| `direction` | `vec3<f32>` | Unit view ray, camera-relative world axes. |
| `color` | `vec4<f32>` | Vanilla's sky colour along the ray (sky, fog and sunrise). |

Resources (bind group 3):

| Binding | Declaration | Meaning |
| --- | --- | --- |
| 0 | `var<uniform> frame: Frame` | The frame (`Frame`). |

## vertex

`fn vertex(input: VertexInput) -> vec3<f32>`

### `VertexInput`

One corner of a block's surface, for `fn vertex(input: VertexInput) -> vec3<f32>`, which returns where it is drawn (camera-relative, in blocks; `input.position` where it stays).

| Field | Type | Meaning |
| --- | --- | --- |
| `position` | `vec3<f32>` | The corner, camera-relative, in blocks (`+ frame.camera_position` for the world's). |
| `uv` | `vec2<f32>` | The texture coordinate inside the block's sprite. |
| `material` | `u32` | The `[[materials]]` id of the block's sprite (0 when none matches). |
| `light` | `vec2<f32>` | Block and sky light, 0..1. |
| `tint` | `vec4<f32>` | As `MaterialInput.tint`: the colour vanilla multiplies the texture by (biome tint, a model's colour), without the shade and ambient occlusion; alpha 1. |
| `shade` | `f32` | As `MaterialInput.shade`. |
| `ao` | `f32` | As `MaterialInput.ao`, at this corner. |
| `face` | `u32` | As `MaterialInput.face`. |
| `fluid` | `u32` | As `MaterialInput.fluid`: 0 not a fluid, 1 water, 2 lava. |
| `shaded_tint` | `vec4<f32>` | Only in a pack whose files name `shaded_tint`: the colour vanilla multiplies the texture by with the face's shade and ambient occlusion in it, `tint.rgb * shade * ao` as vanilla's vertex carries it (vanilla multiplies them at each corner in 8-bit integers, so it is within two steps of 255 of that product); alpha 1. Draw vanilla's colour with it; `tint`, `shade` and `ao` are for lighting faces yourself, and reading them from `MaterialInput` or `VertexInput` makes the world load again when the pack starts and terrain take a third again its memory. For the cost of reading those fields on a terrain hit, see `RayHit`. On `RayHit` it is linear light. Terrain hits interpolate the baked vertex colour, entity hits use `tint.rgb * shade` and keep their `tint`'s alpha, and misses return 0. |
| `translucent` | `bool` | With `[vertex]`, whether this is the translucent terrain pass, including when drawing its shadow. True for stained glass and ice as well as water. |
| `section_visibility` | `f32` | With `[vertex]`, the section's fade-in progress, 0..1, before the near-camera adjustment. 1 where no section is fading. The renderer still applies the usual fade. |
| `quad_uv_center` | `vec3<f32>` | With `[vertex]`, xy is the average of the four original corner UVs, in the units of `uv`, and z is 1 when known. Available for solid terrain drawn from section pages and displacement grids, including their shadows. Direct vertex-buffer draws (including translucent terrain) have z = 0 and xy = 0. Test z before using xy. |
| `block_emission` | `f32` | With `[vertex]`, the light level the block or fluid gives off divided by 15, as in `MaterialInput.emission`. This is independent of received block light (`light.x`). |
| `block_center` | `vec4<f32>` | With `[vertex]`, xyz is the owning block centre minus the original position in blocks. The w component is 1 when the mesher verified a unique source and 0 otherwise. Check w first. Available on tagged solid section pages and displacement grids, including shadows. Direct vertex buffers, merged quads and unsupported geometry return zero. |

Resources (bind group 3):

| Binding | Declaration | Meaning |
| --- | --- | --- |
| 0 | `var<uniform> frame: Frame` | The frame (`Frame`). |

Helpers:

- `fn shadow_position(position: vec3<f32>) -> vec3<f32>`: where the camera-relative point `position` is
  stored in the shadow map, for `textureSampleCompareLevel`.
- `fn shadow_distort(xy: vec2<f32>) -> vec2<f32>`: the map's distortion of a point at shadow clip `xy`.

## material

`fn material(input: MaterialInput) -> Surface`

### `MaterialInput`

One point of a block's surface, for `fn material(input: MaterialInput) -> Surface`.

| Field | Type | Meaning |
| --- | --- | --- |
| `albedo` | `vec4<f32>` | The block texture's colour here (alpha 0..1). |
| `tint` | `vec4<f32>` | The colour vanilla multiplies the block's texture by: the biome's tint (grass, leaves, water), a model's own colour, else white; alpha 1. Without the face's shade and ambient occlusion (`shade`, `ao`). |
| `shade` | `f32` | Vanilla's directional shade for this face as a factor on linear light, 0..1 (vanilla's value decoded with the 2.2 power, as `EntityInput.shade`): the shade the face was given, 1 on top, 0.8 north and south, 0.6 east and west, 0.5 below, 0.9 above and below in the Nether. A face with `shade_direction_override` is shaded as that face (a torch is 1 all round, 0.9 in the Nether), one vanilla doesn't shade (a model element with `"shade": false`) is 1, and a fluid's side has the side's shade times the top's. |
| `ao` | `f32` | Vanilla's ambient occlusion here as a factor on linear light, 0..1 (decoded with the 2.2 power), smoothed over the face: how much the blocks around each corner darken it. 1 where vanilla applies none: Smooth Lighting off, a block that gives off light, a model without ambient occlusion, fluids, distant terrain. |
| `light` | `vec2<f32>` | Block and sky light, 0..1, smoothed over the face: vanilla's smooth light, without ambient occlusion (`ao`), and Horizon's dynamic block light. |
| `lightmap` | `vec3<f32>` | Vanilla's light colour for that light this frame. |
| `position` | `vec3<f32>` | The point, camera-relative, in blocks. |
| `uv` | `vec2<f32>` | The texture coordinate inside the block atlas. |
| `translucent` | `bool` | Drawn in the translucent pass (water, stained glass, ice). |
| `tags` | `u32` | The pack's sprite tags this surface's sprite has: bit i for the manifest's i-th `[[tags]]`. |
| `material` | `u32` | The `[[materials]]` id of this surface's sprite (0 when no entry names it). |
| `screen` | `vec2<f32>` | Where the point is on the screen, 0..1 from the top left (`opaque_depth` and `opaque_color` at `screen * frame.resolution`). |
| `face` | `u32` | Which way the surface faces, `Direction` order: 0 down, 1 up, 2 north, 3 south, 4 west, 5 east (a model face's own direction; a fluid's face of its block). |
| `fluid` | `u32` | 0 not a fluid, 1 water, 2 lava. |
| `emission` | `f32` | How much light the surface gives off, 0..1: its block's light level over 15 (a torch 14/15; a lantern, glowstone, a froglight or lava 1; a redstone torch or glow lichen 7/15; one lit candle 3/15), 0 for a block that gives none. The same on every face of the block: a model face's own light level (`light_emission`, as the open eyeblossom's petals) doesn't count: it raises that face's block light in `light` (and `lightmap` with it), as vanilla does. A fluid's surface has the fluid's own (lava 1, water 0, also around a waterlogged lantern). It says how much light the block gives, not which of its texels glow: the resource packs' LabPBR maps say that where they ship (`block_specular_map(uv).a`). |
| `normal` | `vec3<f32>` | The surface's geometric normal, a unit vector in world axes, facing the camera. A normal within about 3.6 degrees of an axis is that axis exactly, so distant block faces do not shimmer; flowing water's slopes are steeper and keep theirs. |
| `tangent` | `vec4<f32>` | The surface's tangent: xyz the unit direction in world axes along which `uv.x` grows, w the sign (1 or -1) that makes `cross(normal, tangent.xyz) * tangent.w` the direction `uv.y` grows along (down the texture). With `normal` it turns a normal map's normals into world axes. |
| `colored_light` | `vec3<f32>` | The frame's coloured lights at this point (`[[particle_lights]]`, held and dropped items in their `[[lights]]` colour while dynamic lights are on, and mods' visual lights), 0..1, to light the surface with as the pack likes; 0 where none reaches. |
| `displaced` | `f32` | How much of the relief `[displacement]` gave this point as geometry, 0..1: 1 near the camera, where the surface already lies where `displacement` put it (`position` is that point; a parallax effect would count its depth twice), easing to 0 at `[displacement] distance`; always 0 without `[displacement]`. |
| `light_source_tier` | `u32` | Only in a pack whose files name `light_source_tier`, `light_source_whole` or `light_source_threshold`: how Horizon's own HDR look ranks the surface's block as a light source: 0 none, 1 low (magma, a redstone torch, candles, froglights), 2 incandescent (torches, lanterns, fire, lava), 3 bright (glowstone, a beacon, campfires), 4 very bright (the sun and lightning; no block has it). It comes from the block, which `emission` doesn't tell (glow lichen gives light and is 0, a froglight gives 15 and is 1), the same on every face except a model face that gives its own light, which ranks at least by that light (an open eyeblossom's petals are 2); a fluid's surface has the fluid's (lava 2), and distant terrain keeps its block's (with `light_source_whole`), so far glowstone is 3. |
| `light_source_whole` | `bool` | Only in a pack whose files name `light_source_tier`, `light_source_whole` or `light_source_threshold`: the whole sprite shines in Horizon's look (froglights, fire, lava, campfires), whatever a texel's brightness; otherwise only its texels as bright as `light_source_threshold` do (a torch's flame, not its handle). False where `light_source_tier` is 0. |
| `light_source_threshold` | `f32` | Only in a pack whose files name `light_source_tier`, `light_source_whole` or `light_source_threshold`: the brightness a texel of the surface's sprite reaches where Horizon's look lets it shine (unless `light_source_whole`), 0..1. A texel's brightness is the mean of the luminance and the brightest channel of its colour in linear light: of `c = albedo.rgb`, `0.5 * (dot(c, vec3(0.2126, 0.7152, 0.0722)) + max(c.r, max(c.g, c.b)))`. It is measured from the sprite itself, a set share of the way from its darkest to its brightest opaque texel, when HDR output turns on: 0 for every sprite until the renderer drawing it has measured it (every texel passes), so a renderer made while HDR output is off, as turning it off makes one, reads 0; and 1 for a sprite without an opaque texel. |
| `lit_tint` | `vec3<f32>` | Only in a pack whose files name `lit_tint`: vanilla's lit vertex colour, `shaded_tint.rgb * lightmap` multiplied at each corner and then smoothed over the face, as Horizon's own terrain draws blocks, with the frame's coloured lights added under the vertex colour at each corner (`min(shaded_tint.rgb * (lightmap + colored_light), 1)` there, wherever any reaches). Those products are taken in vanilla's gamma at each corner, on the corner's own values; the smoothed result is then decoded with the 2.2 power, as `shaded_tint` and `lightmap` are, so the formula doesn't hold for the decoded fields a stage gets. So `albedo.rgb * lit_tint` is vanilla's lit colour, where multiplying `shaded_tint` by `lightmap`, each smoothed apart, differs from it where both change across a face (an occluded corner beside a torch). `[displacement]`'s grid has it at each of its points between the face's four corners' products, as it has the vertex colour, each lit where the mesh puts the corner (before `[vertex]` moves it). |
| `shaded_tint` | `vec4<f32>` | Only in a pack whose files name `shaded_tint`: the colour vanilla multiplies the texture by with the face's shade and ambient occlusion in it, `tint.rgb * shade * ao` as vanilla's vertex carries it (vanilla multiplies them at each corner in 8-bit integers, so it is within two steps of 255 of that product); alpha 1. Draw vanilla's colour with it; `tint`, `shade` and `ao` are for lighting faces yourself, and reading them from `MaterialInput` or `VertexInput` makes the world load again when the pack starts and terrain take a third again its memory. For the cost of reading those fields on a terrain hit, see `RayHit`. On `RayHit` it is linear light. Terrain hits interpolate the baked vertex colour, entity hits use `tint.rgb * shade` and keep their `tint`'s alpha, and misses return 0. |

### `Surface`

What `material` returns. Vanilla's own is `albedo * vec4(lit_tint, 1.0)`, its vertex colour lit at each corner; `albedo * vec4(shaded_tint.rgb * lightmap, 1.0)` costs nothing and is close, but smooths colour and light apart, so it differs where both change across a face (an occluded corner beside a torch). Horizon then applies the alpha test (cutout and translucent; on the texture's alpha unless `[material] coverage = "pack"`) and fog (unless `[frame] fog = "pack"`).

| Field | Type | Meaning |
| --- | --- | --- |
| `color` | `vec4<f32>` | The lit colour: rgb linear light, 0 or more and unbounded (more than 1 is brighter than white); alpha translucent terrain's opacity, and what the alpha test reads under `[material] coverage = "pack"`. |

Under `[displacement]` the stage also defines `fn displacement(input: DisplacementInput) -> f32`, called for each corner of the grid the faces near the camera are cut into; the corner moves along the face's normal by the depth it gives at the point's height less the depth at the texture's mean height, pinned at the face's edges and easing out over the last quarter of the distance.

### `DisplacementInput`

One corner of the grid a block face near the camera is cut into, for `fn displacement(input: DisplacementInput) -> f32` (`[displacement]`), which returns how deep below the face, in blocks, the surface lies at `height`.

| Field | Type | Meaning |
| --- | --- | --- |
| `position` | `vec3<f32>` | The corner on the flat face, camera-relative, in blocks. |
| `normal` | `vec3<f32>` | The face's normal, a unit vector in world axes. |
| `uv` | `vec2<f32>` | The texture coordinate inside the block's sprite (as `MaterialInput.uv`). |
| `material` | `u32` | The `[[materials]]` id of the block texture (0 when none matches). |
| `height` | `f32` | A LabPBR height, 0..1 (1 the top of the relief): the normal map's alpha here, or the texture's average height (what the face's edges are pinned to). |

Resources (bind group 3):

| Binding | Declaration | Meaning |
| --- | --- | --- |
| 0 | `var<uniform> frame: Frame` | The frame (`Frame`). |
| 1 | `var reflection: texture_2d<f32>` | The water mirror: the world as a camera mirrored about the horizontal water plane around the camera (`frame.water_plane`) sees it, at half resolution by default (or full resolution under `[reflection] scale = 1`), mapped like the world's picture, so water samples it at `input.screen`. Solid terrain, cut away below the plane, over the vanilla sky gradient: not the pack's `sky` stage, nor the sun, moon and stars. Alpha is 1 where terrain shows and 0 where only sky shows, so a pack may put its own sky there; the colour is the same either way. Drawn only for a pack whose material reads it, while `frame.has_reflection` is 1; else a 1×1 blank. |
| 2 | `var reflection_sampler: sampler` | Bilinear filtering, clamped to the edges. |
| 3 | `var shadow_map: texture_depth_2d` | This frame's shadow map: the depth of the solid terrain and entities the light sees, 0 at the light, 1 away from it (and where nothing is), stored at `shadow_position`'s mapping. Valid while `frame.has_shadow` is 1 (the pack asks for it with `[shadow]`), else a 1×1 map that lights everything. |
| 4 | `var shadow_sampler: sampler_comparison` | Depth comparison, bilinear (2×2 percentage-closer filtering): `textureSampleCompareLevel(shadow_map, shadow_sampler, p.xy, p.z)` is 1 where the point is lit, 0 in shadow. |
| 7 | `var shadow_map_translucent: texture_depth_2d` | `shadow_map` with the translucent terrain (water, stained glass, ice) the light passes through drawn in too, read with `shadow_sampler` the same way: a point lit in `shadow_map` but not here lies under such a surface, which `shadow_color` gives the colour of. |
| 8 | `var shadow_color: texture_2d<f32>` | The texture colour times the vertex colour (rgb: the tint, the face's directional shade and ambient occlusion) of the nearest translucent surface the light passes through at each texel of `shadow_map_translucent`, white where there is none; alpha is 1 on a fluid (water) and the texture's alpha, at most 0.99, on anything else. Read it with `textureLoad` at `shadow_position`'s xy times `textureDimensions(shadow_color)`. |
| 6 | `var opaque_depth: texture_depth_2d` | The world's depth before translucent terrain (reversed, like `scene_depth`), for the translucent pass: `textureLoad(opaque_depth, vec2<i32>(input.screen * frame.resolution), 0)` is what lies behind water or glass. Stale while solid terrain draws. |
| 9 | `var block_light_colors: texture_3d<f32>` | The colour of the block light around the camera, from the `[[lights]]` of the light sources nearby: rgb their colours averaged by how near each is, over 4; a how strongly they reach the cell. Read it through `block_light_color`. |
| 10 | `var<uniform> block_light_grid: vec4<f32>` | Where `block_light_colors` lies: xyz its corner, camera-relative, w the side of one of its cells in blocks. |
| 11 | `var opaque_color: texture_2d<f32>` | The world's picture before translucent terrain (sky, solid terrain, entities), the size of `opaque_depth`, for the translucent pass: what a surface refracts. Read it with `textureLoad`. Stale while solid terrain draws; black when the world draws straight to the window (a pack without `[[post]]` passes, at full resolution). |

Helpers:

- `fn block_texture(uv: vec2<f32>) -> vec4<f32>`: the surface's block texture at `uv`, anywhere on the sprite, without the tint.
- `fn block_texture_level(uv: vec2<f32>, lod: f32) -> vec4<f32>`: the same at mip level `lod`.
- `fn block_texture_size() -> vec2<f32>`: its size in texels.
- `fn block_texture_lod() -> f32`: the mip level `block_texture` reads at this point.
- `fn block_pbr_maps() -> bool`: whether the resource packs ship LabPBR maps (`_n`, `_s`).
- `fn block_normal_map(uv: vec2<f32>) -> vec4<f32>`: the surface's LabPBR normal map at `uv` (rg the normal along `input.tangent` and down the texture, b ambient occlusion, a height); (0.5, 0.5, 1, 1) without one.
- `fn block_specular_map(uv: vec2<f32>) -> vec4<f32>`: its LabPBR specular map (r smoothness, g F0 or a metal, b porosity or subsurface, a emission, 1 none); (0, 0, 0, 0) without one.
- `fn block_normal_map_level(uv: vec2<f32>, lod: f32) -> vec4<f32>`, `fn block_specular_map_level(uv: vec2<f32>, lod: f32) -> vec4<f32>`: the same at the block texture's mip level `lod`.
- `fn block_pbr_size() -> vec2<f32>`: the LabPBR maps' size in texels.
- `fn set_surface(normal: vec3<f32>, smoothness: f32, data: f32)`: what the post stage's `surface_at` reads for this point of solid terrain (`data` the pack's own; the face's normal and 0, 0 unset).
- `fn shadow_position(position: vec3<f32>) -> vec3<f32>`: where the camera-relative point `position` is
  stored in the shadow map, for `textureSampleCompareLevel`.
- `fn shadow_distort(xy: vec2<f32>) -> vec2<f32>`: the map's distortion of a point at shadow clip `xy`.

## weather

`fn weather(input: WeatherInput) -> vec4<f32>`

### `WeatherInput`

One point of a rain or snow streak, for `fn weather(input: WeatherInput) -> vec4<f32>`, which returns the colour blended over the world (alpha its opacity).

| Field | Type | Meaning |
| --- | --- | --- |
| `color` | `vec4<f32>` | The rain or snow texture's colour here times the streak's vertex colour (alpha 0.1..1). |
| `light` | `vec2<f32>` | Block and sky light, 0..1. |
| `position` | `vec3<f32>` | The point, camera-relative, in blocks. |
| `snow` | `bool` | A snow streak (rain otherwise). |

Resources (bind group 3):

| Binding | Declaration | Meaning |
| --- | --- | --- |
| 0 | `var<uniform> frame: Frame` | The frame (`Frame`). |

Helpers:

- `fn shadow_position(position: vec3<f32>) -> vec3<f32>`: where the camera-relative point `position` is
  stored in the shadow map, for `textureSampleCompareLevel`.
- `fn shadow_distort(xy: vec2<f32>) -> vec2<f32>`: the map's distortion of a point at shadow clip `xy`.

## post

`fn post(input: PostInput) -> vec4<f32>`

### `PostInput`

One pixel of the picture, for `fn post(input: PostInput) -> vec4<f32>`.

| Field | Type | Meaning |
| --- | --- | --- |
| `uv` | `vec2<f32>` | Where the pixel is, 0..1 from the top left. |
| `pixel` | `vec2<f32>` | The pixel's centre, in pixels from the top left of what the pass draws (the world's size; the window's for the last pass, but the world's under `[frame] antialiasing = "engine"` on a frame TAA resolves). |
| `color` | `vec4<f32>` | The previous pass's colour here (the world's picture for the first pass). |
| `depth` | `f32` | The world's depth here, reversed: 0 is the sky. |

Resources (bind group 3):

| Binding | Declaration | Meaning |
| --- | --- | --- |
| 0 | `var<uniform> frame: Frame` | The frame (`Frame`). |
| 1 | `var scene_color: texture_2d<f32>` | The world's picture before any pass. |
| 2 | `var scene_depth: texture_depth_2d` | The world's depth, reversed (1 near, 0 far and sky). |
| 3 | `var previous: texture_2d<f32>` | The previous pass's output (`scene_color` for the first pass). |
| 4 | `var linear_sampler: sampler` | Bilinear filtering, clamped to the edges. |
| 5 | `var nearest_sampler: sampler` | Nearest texel, clamped to the edges. |
| 6 | `var shadow_map: texture_depth_2d` | This frame's shadow map: the depth of the solid terrain and entities the light sees, 0 at the light, 1 away from it (and where nothing is), stored at `shadow_position`'s mapping. Valid while `frame.has_shadow` is 1 (the pack asks for it with `[shadow]`), else a 1×1 map that lights everything. |
| 7 | `var shadow_sampler: sampler_comparison` | Depth comparison, bilinear (2×2 percentage-closer filtering): `textureSampleCompareLevel(shadow_map, shadow_sampler, p.xy, p.z)` is 1 where the point is lit, 0 in shadow. |
| 9 | `var shadow_map_translucent: texture_depth_2d` | `shadow_map` with the translucent terrain (water, stained glass, ice) the light passes through drawn in too, read with `shadow_sampler` the same way: a point lit in `shadow_map` but not here lies under such a surface, which `shadow_color` gives the colour of. |
| 10 | `var shadow_color: texture_2d<f32>` | The texture colour times the vertex colour (rgb: the tint, the face's directional shade and ambient occlusion) of the nearest translucent surface the light passes through at each texel of `shadow_map_translucent`, white where there is none; alpha is 1 on a fluid (water) and the texture's alpha, at most 0.99, on anything else. Read it with `textureLoad` at `shadow_position`'s xy times `textureDimensions(shadow_color)`. |
| 11 | `var scene_surface: texture_2d<u32>` | What the material stage's `set_surface` stored for the solid terrain at each pixel (and under `[entity] surface = true` the entity stage's for entities), unfiltered (`textureLoad`; its texels are the bits of floats, so `bitcast<vec4<f32>>` them): read it through the prelude's `surface_at`, which knows its layout and where it no longer shows. Blank without a material stage that calls `set_surface` or `[entity] surface = true`. |

Helpers:

- `fn depth_at(uv: vec2<f32>) -> f32`: the world's depth at `uv`.
- `fn horizon_view_direction(uv: vec2<f32>) -> vec3<f32>`: the outward unit ray through `uv`, in
  world axes, including view rotations but not their translations. It works at sky pixels and
  doesn't sample depth. No conflict with a pack's own `view_direction`.
- `fn view_position(uv: vec2<f32>, depth: f32) -> vec3<f32>`: the camera-relative position, in blocks, of
  the point at `uv` and `depth`. With view bob or nausea spin active, the ray through this point need not
  pass through `(0, 0, 0)`. Get its direction from two positions at the same `uv` and different depths;
  for example, `normalize(view_position(uv, depth_far) - view_position(uv, depth_near))`, where
  `depth_far < depth_near` because depth is reversed.

  For a perspective projection's finite optical origin, column 2 of `frame.projection_inverse` gives
  that origin as a homogeneous view-space point. Transform it to camera-relative world axes:

  ```wgsl
  let optical_h = frame.projection_inverse[2];
  if optical_h.w != 0.0 {
    let optical_view = optical_h.xyz / optical_h.w;
    let optical_origin = (frame.view_inverse * vec4<f32>(optical_view, 0.0)).xyz;
  }
  ```

  An orthographic projection has no finite optical origin (`optical_h.w == 0.0`); do not divide by zero.
- `fn surface_at(texel: vec2<i32>) -> SurfaceData`: the solid terrain's surface at a pixel, as the material stage's `set_surface` left it, and under `[entity] surface = true` an entity's, as the entity stage's left it: `present` (false where the sky, water, glass, a particle or an entity without the key shows instead), `normal` (world axes), `smoothness` and `data`.
- `fn shadow_position(position: vec3<f32>) -> vec3<f32>`: where the camera-relative point `position` is
  stored in the shadow map, for `textureSampleCompareLevel`.
- `fn shadow_distort(xy: vec2<f32>) -> vec2<f32>`: the map's distortion of a point at shadow clip `xy`.

A `[[post]]` entry with `output = "<name>"` writes a target of the pack's own, at its `scale` of the
world's size (1 through 1/128 in powers of two), instead of the next pass's `previous`; the prelude of every pass declares
`var <name>: texture_2d<f32>` (group 3 from binding 32), which holds last frame's until written again (a
pass reads a blank one in place of the target it writes).

With `post_opaque = true` at the manifest root, raster and compute `[[post]]` passes may also read:

- `opaque_depth` (binding 8), a `texture_depth_2d`: reversed depth before translucent terrain.
- `opaque_color` (binding 15), a `texture_2d<f32>`: the sky and opaque scene at the same point, in linear light.

Both are at the world's render size. Use the pass's UV and the texture's dimensions when the pass runs
at a different size. The engine captures them only when a stage reads them. `scene_color` and
`scene_depth` still contain the scene after translucency.

With `sprite = true` in `[shadow]`, raster and compute post passes can also read `horizon_shadow_sprite` (binding 87,
`texture_2d<f32>`). While `frame.has_shadow` is 1, it holds the nearest translucent terrain sprite sample
before vertex tint, colour conversion and fluid alpha encoding, or transparent black where none passed.
Use the same texel as `shadow_color`. The additional map costs 8 bytes per shadow texel.

### Ray tracing

With `[ray_tracing]` in the manifest (it needs a `[[post]]` pass, a `[[before_world]]` pass, a `[material]` or an
`[entity]` stage; its keys, `lights` and `step`, are below), post passes get `RayHit` and the functions and
constants below. So do the material, entity, compute and `[[before_world]]` stages whose files name one of the four
trace functions (or, with `lights = true`, a light one, with `step = true` one of the step's). Every stage of the
pack has `frame.has_ray_tracing` and `frame.ray_distance`. A pack without the key has none of these. A material,
entity, compute or `[[before_world]]` stage that names no trace function (nor, with those keys, a light or a step
name) is built as without it.

The game traces for the pack picked when it starts: only then, and only for a pack with `[ray_tracing]`, does it
ask the GPU for hardware ray queries, where the GPU and graphics API have them. In a game started without them a
pack picked while it runs traces from the next start, and the shader pack screen says so. `HORIZON_RAY_TRACING=1`
asks for ray queries and keeps the scene with any pack or none; any other value of it turns ray tracing off.

- `fn trace(origin: vec3<f32>, direction: vec3<f32>, max_distance: f32) -> RayHit`: the nearest solid surface
  from `origin` (camera-relative, in blocks, as `view_position` gives it) along the unit vector `direction`, within
  `max_distance` blocks.
- `fn trace_any(origin: vec3<f32>, direction: vec3<f32>, max_distance: f32) -> bool`: whether any solid surface
  is in the way: a shadow ray, which stops at the first it finds and reads nothing of it.
- `const RAY_SOLID: u32`, `const RAY_TRANSLUCENT: u32`: the scene's two layers, bits to OR together. Solid
  terrain, with cut-outs (leaves, plants) and lava; and what the translucent pass draws: water, glass, stained
  glass, ice, slime and honey blocks, any block whose texture has partly see-through texels.
- `const RAY_ENTITY: u32`: a third layer, only in a pack whose files name it, anywhere outside a comment (dead
  code too): the entities within the scene's reach, in view or not (behind the camera, hidden), which are mobs,
  players, armour stands, item frames, vehicles, projectiles, falling blocks, block displays, the block entities
  at rest that the block entity cache keeps (on in every graphics preset: closed chests, shulker boxes, bells,
  decorated pots, banners, within vanilla's 64 blocks) in view or not, and the other block entities the camera
  draws (a chest while it opens). Such a pack's `RayHit` also has `entity`. Not in it: particles, text, the hand,
  the camera's own body in first person, translucent items, additive glows, beams and portals, and other block
  entities out of view. `trace` and `trace_any` never read it.
- `fn trace_layers(origin: vec3<f32>, direction: vec3<f32>, max_distance: f32, layers: u32) -> RayHit` and
  `fn trace_any_layers(origin: vec3<f32>, direction: vec3<f32>, max_distance: f32, layers: u32) -> bool`: `trace`
  and `trace_any` over the layers `layers` names; `trace(o, d, m)` is `trace_layers(o, d, m, RAY_SOLID)`. With no
  layer named every ray misses. Several layers cost one traversal: the layers are the ray query's mask, not a
  query each.
- `fn hit_normal_map(hit: RayHit) -> vec4<f32>`, `fn hit_specular_map(hit: RayHit) -> vec4<f32>`: the resource
  packs' LabPBR maps at the hit, its sprite's texel at `hit.uv` at full size, as `block_normal_map_level(uv, 0.0)`
  and `block_specular_map_level(uv, 0.0)` read a drawn surface's; their defaults without maps, and on a miss.
- In the post, entity, compute and `[[before_world]]` stages, `fn block_pbr_maps() -> bool`: whether the resource packs
  ship LabPBR maps, as the material stage's.
- The light sources, only with `lights = true` under `[ray_tracing]` (off by default: without it these five names
  are free for the pack's own), and only in a stage whose files name one of them outside a comment, which alone
  binds them. `struct RayLight`: `position: vec3<f32>`, the centre of its block, camera-relative from the player's
  camera (`frame.camera_position`) in every pass, as `trace`'s `origin` and `view_position` are (the water mirror
  is drawn by Horizon's own terrain shader, and the shadow map with the vertex stage, which can't reach the light
  functions: no pass reads them from another camera); `level: f32`,
  vanilla's light level of the block, 1 to 15 (a terrain hit's `RayHit.emission` times 15); `color: vec3<f32>`,
  its `[[lights]]` colour decoded to linear as `block_light_color`'s is, white for a block the pack gives none;
  `material: u32`, its `[[materials]]` id, the one `RayHit.material` reports on the first face of its model whose
  sprite has one, 0 where none does; it is taken from one fixed model of the block state, so where a resource pack
  gives the state weighted models with different materials it can differ from the `RayHit.material` of that
  block. `fn ray_light_count() -> u32` and `fn ray_light(i: u32) -> RayLight`: the blocks that give off light
  in the sections the grid or 15 blocks around it touch (so up to a section past where their light reaches it),
  the nearest the camera first, at most 1024; `ray_light` gives level 0 past the count.
  Fluids are left out: lava is not listed, so lava lakes don't light through `ray_lights_near` (they would fill
  every cell nearby and push the torches out; a ray meets the lava's surface anyway, with its `emission`).
  `fn ray_lights_near(position: vec3<f32>) -> vec2<u32>`: the sources whose light reaches some part of the cell of
  a camera-relative point, as the first and the count of the indices `fn ray_light_at(i: u32) -> u32` reads;
  none outside the grid. `ray_light_at` gives `0xffffffffu`, which `ray_light` reads as level 0, for an `i` past
  its cell's count. Both are candidate sets, not a verdict: a source listed may not reach the point itself, so
  the pack's own falloff (and a trace) decides what each gives. A cell's order is its strength at the cell's
  nearest point, not at the point: a pass that tests only its first few shows the cells' edges. The list is
  the data, and the grid a convenience built from it with fixed choices (8-block cells, 16 a side around the
  camera, at most 24 a cell, ranked by vanilla's falloff, level minus distance, at the cell's nearest point): a
  pack that wants others reads the list and builds its own grid into a kept buffer in a compute or
  `[[before_world]]` pass. Both are rebuilt off the render thread when the camera crosses a 16-block step, and
  at most every 100 ms when a source block changes, and reach the passes a frame or two later; their positions
  stay relative to the current camera meanwhile. The list only says where sources are: trace towards one (`trace_any`) to know whether
  its light gets through. A full glowing cube (glowstone, a sea lantern) is in the scene itself, so a ray aimed
  at its centre is stopped by the source: end the ray where it enters the source's block (as
  `packs/traced_lights` does), or take a hit within the block as the source.
- The candidate step, only with `step = true` under `[ray_tracing]` (off by default: without it its names are free
  for the pack's own), and only in a stage whose files name one of them outside a comment: `trace_step`,
  `RayCandidate`, the six `candidate_` functions, `RAY_PASS`, `RAY_STOP`, `RAY_END`. Such a stage defines its own
  state type, `struct RayState` (or an `alias`; any type, a spectral pack's array of bands too), and its own step,
  `fn ray_step(c: RayCandidate, state: ptr<function, RayState>) -> u32`. `fn trace_step(origin: vec3<f32>,
  direction: vec3<f32>, max_distance: f32, layers: u32, state: ptr<function, RayState>) -> RayHit` makes one ray
  query over `layers`, as `trace_layers` does, and calls `ray_step` with `state` for every surface the ray crosses,
  clear texels and all. The step returns what to do with it, bits to OR together: `RAY_PASS` (0) goes on past it,
  `RAY_STOP` (1) keeps it as the nearest hit so far, which shortens the ray to it, `RAY_END` (2) ends the query now,
  the hit being the nearest kept by then. The result is that nearest candidate, as `trace_layers` gives a hit;
  `distance` is negative where a step kept none. `struct RayCandidate`: `distance: f32`, along the ray in blocks, and `layer: u32`, `RAY_SOLID`,
  `RAY_TRANSLUCENT` or `RAY_ENTITY`; its other fields are Horizon's. Functions read the rest, paid for only where
  called, each the `RayHit` field of its name as if the candidate were the hit: `fn candidate_albedo(c:
  RayCandidate) -> vec4<f32>`, `candidate_tint` (a `vec4<f32>`; calling it binds the scene's looks, as reading
  `RayHit.tint` does), `candidate_material`, `candidate_tags` and `candidate_fluid` (each a `u32`). And `fn
  candidate_stops(c: RayCandidate) -> bool`: whether the candidate stops a ray of `trace_layers`, by the rule below.
  So `trace_layers` is `trace_step` with a step that returns `RAY_STOP` where `candidate_stops` is true, and
  `trace_any_layers` the same with `RAY_STOP | RAY_END`. Candidates come in no set order, not nearest first: one
  beyond the hit kept in the end may have been stepped before a nearer one was kept, so a step that adds or
  multiplies keeps none (everything out to `max_distance` counts) or records each contribution's `c.distance` and
  drops those past the result's `distance`. A stage has one `ray_step` and one `RayState`, shared by every
  `trace_step` call in it. A surface may reach the step more than once in one query: the graphics APIs allow it unless the
  scene's geometry forbids it, which Horizon's doesn't yet. A step that only keeps, ends, or takes a minimum or a
  maximum is unaffected; one that multiplies (light through glass) can count a pane more than once. Without the scene
  there is no candidate: every ray misses and `state` stays as passed. The check refuses a stage without `RayState` or
  with another `ray_step`, a `ray_step` that reaches a trace function (`trace_step` too), and a pack that
  constructs a `RayCandidate`.

A ray starts at `origin` itself, so move a point off its own surface before tracing from it. What stops it is what
the surface's own pass draws. In the solid layer it passes through the clear texels of a cut-out texture (leaves,
plants), as terrain's alpha test does: a texel stops it from alpha 0.5 up. In the translucent layer every texel
stops it, however faint, except a clear one (alpha below 0.01), which the translucent pass doesn't draw either;
the hit's `albedo.a` is the texel's alpha and its `translucent` is true. In the entity layer a texel stops it where
vanilla's entity alpha test keeps the pixel, `(texel * tint).a` 0.1 or more (on the dying dragon's dissolve,
vanilla's mask decides), from either side of the face. A ray over several layers stops at the nearest surface of
any: to go on through a translucent one, trace again from just behind the hit. No face is culled, and
`hit.normal` is turned toward the ray's origin; `hit.back` says the ray met the face from behind (see it for faces
drawn on both sides): a ray that starts inside a full block hits that block's drawn faces from behind. The
scene is Horizon's: the terrain around the camera, out to `frame.ray_distance` at least, without particles, clouds or distant terrain,
and with entities only in `RAY_ENTITY`. While
the game doesn't trace (`frame.has_ray_tracing` is 0) the pack is built and runs all the same, and every ray
misses. Your files name no ray query of their own (`ray_query`, `acceleration_structure`, `RayDesc`,
`RayIntersection`, a `rayQuery` function, `enable wgpu_ray_query`): the check refuses them, and an `output`
named as one of these functions.

In the material stage only `material` traces: `displacement` and the vertex stage's `vertex`, whose files share
its module, run in vertex shaders, and the check refuses a pack where either reaches a trace function.
A ray in `material` is paid for every terrain fragment drawn, overdraw included; a ray in a post pass once a
pixel. But a post pass knows only the solid terrain's surface (`surface_at` isn't `present` behind water or
glass, nor on entities without `[entity] surface = true`; `[material] translucent_surface` adds the frontmost
water or glass as `translucent_surface_at`) and has no albedo, so direct light that must be
right there is traced in `material`. With
`[material] reads`, a pack can also trace in a compute or `[[before_world]]` pass and apply the result in
`material`.

In the entity stage `entity` traces as `material` does, in the world's colour pass only (the shadow map's
entities don't run the stage). A ray it casts with `RAY_ENTITY` in its layers can hit the entity it starts on:
move its origin off the surface, as from terrain.

### `RayHit`

The nearest surface along a ray, from `trace` or `trace_layers`. Its `albedo`, `uv`, `material`, `tags`, `fluid`, `translucent` and `tangent` are what `MaterialInput` gives for the same point. Its `light` excludes dynamic light. On a terrain hit with a look record, `tint`, `shade` and `ao` follow `MaterialInput` in API 0.2. Terrain `emission` comes from the vertex and gives the block's light level over 15. A stage that reads a hit's `tint`, `shade` or `ao` has the scene keep its terrain's looks, eight bytes a face in video memory for the faces within its reach and as many in memory for every loaded section, from each section's next mesh on: when a pack starts reading these fields, loaded sections are queued for remeshing. With no usable record, including while the replacement mesh or GPU allocation is pending, hits use the baked vertex colour for `tint` and 1 for `shade` and `ao`. The scene holds the faces flat: under `[displacement]` a fragment shades from its displaced point, a hit from the face. `shaded_tint` stays the baked vertex colour on terrain and uses `tint.rgb * shade` on entity hits. On a miss, and in every stage while the scene isn't there (`frame.has_ray_tracing` 0), `distance` is negative and every other field is 0 (the `bool`s false).

| Field | Type | Meaning |
| --- | --- | --- |
| `distance` | `f32` | How far along the ray the surface is, in blocks; negative on a miss. |
| `position` | `vec3<f32>` | The point, camera-relative, in blocks (as `view_position`). |
| `normal` | `vec3<f32>` | The face's normal, a unit vector in world axes, turned toward the ray's origin. |
| `uv` | `vec2<f32>` | The texture coordinate inside the block's sprite (as `MaterialInput.uv`). |
| `albedo` | `vec4<f32>` | The block texture's colour at the point, at full size (mip level 0), linear light; alpha the texture's. |
| `tint` | `vec4<f32>` | The colour vanilla multiplies the texture by, linear light; alpha 1. On a terrain hit with a look record, as `MaterialInput.tint`: without the face's shade and ambient occlusion (`shade`, `ao`). Without a record, the baked vertex colour. An entity hit's is its vertices' (`entity`). |
| `shade` | `f32` | The face's directional shade, linear: `MaterialInput.shade` on a terrain hit with a look record, 1 without one, and vanilla's entity shade on an entity hit (`entity`). |
| `ao` | `f32` | Ambient occlusion at the point, linear: `MaterialInput.ao` smoothed over a terrain face with a look record, and 1 on other hits. |
| `light` | `vec2<f32>` | Block and sky light, 0..1, smoothed over the face, as the world stores it: without the dynamic light (a held torch, a burning entity) that `MaterialInput.light` adds. |
| `material` | `u32` | The `[[materials]]` id of the surface's sprite (0 when no entry names it). |
| `tags` | `u32` | The pack's sprite tags the surface's sprite has: bit i for the manifest's i-th `[[tags]]`. |
| `emission` | `f32` | How much light the surface gives off, as `MaterialInput.emission`: its block's light level over 15 (a lantern or lava 1, one lit candle 3/15), 0 for a block that gives none. |
| `fluid` | `u32` | 0 not a fluid, 1 water, 2 lava (as `MaterialInput.fluid`). Water is in the `RAY_TRANSLUCENT` layer, lava in `RAY_SOLID`. |
| `translucent` | `bool` | A surface of the translucent pass (water, stained glass, ice), as `MaterialInput.translucent`: a hit in the `RAY_TRANSLUCENT` layer, so false for every hit of `trace`. |
| `back` | `bool` | The ray met the face from behind, against the way it faces (its normal before `normal` is turned toward the ray's origin): every hit from inside a full block, none from outside. A face drawn on both sides, as a cross-model plant's, is two quads in one place facing opposite ways, met at the same distance; which one a ray takes is the GPU's choice, so `back` there says nothing of the side (on the GPUs tried it takes the same quad from both sides, and one of the two directions reads back). |
| `entity` | `bool` | Only in a pack whose files name `RAY_ENTITY`: a hit in that layer, an entity's surface. Its `albedo` is the entity texture's texel and `tint`, `light` and `uv` are its vertices' (the colour vanilla multiplies in, alpha included; the atlas position); `shade` is vanilla's entity shade for the face's normal (as `EntityInput.shade`), `ao` 1; `material`, `tags`, `emission` and `fluid` are 0, `hit_normal_map` and `hit_specular_map` give their defaults. |
| `tangent` | `vec4<f32>` | The surface's tangent, as `MaterialInput.tangent`: xyz the unit direction in world axes along which `uv.x` grows, w the sign (1 or -1) that makes `cross(normal, tangent.xyz) * tangent.w` the direction `uv.y` grows along (down the texture). It follows `normal`, which faces the ray's origin. With `normal` it turns `hit_normal_map`'s normals into world axes. |
| `horizon_sprite` | `u32` | Horizon's own: where the hit's sprite is kept, for `hit_normal_map` and `hit_specular_map`. Not for packs to read; it changes with the renderer. |
| `shaded_tint` | `vec4<f32>` | Only in a pack whose files name `shaded_tint`: the colour vanilla multiplies the texture by with the face's shade and ambient occlusion in it, `tint.rgb * shade * ao` as vanilla's vertex carries it (vanilla multiplies them at each corner in 8-bit integers, so it is within two steps of 255 of that product); alpha 1. Draw vanilla's colour with it; `tint`, `shade` and `ao` are for lighting faces yourself, and reading them from `MaterialInput` or `VertexInput` makes the world load again when the pack starts and terrain take a third again its memory. For the cost of reading those fields on a terrain hit, see `RayHit`. On `RayHit` it is linear light. Terrain hits interpolate the baked vertex colour, entity hits use `tint.rgb * shade` and keep their `tint`'s alpha, and misses return 0. |

Bindings 48 to 59 of group 3 hold the scene while the game traces (60 to
63 the entity layer, for a pack that names it, 80 the light sources, for a pass that
names them under `lights = true`), and in a post, compute or `[[before_world]]` pass bindings
82 and 83 the LabPBR maps (the material and entity stages have them at bindings 12 and 13).
Binding 81 holds terrain hit looks for a stage that reads `RayHit.tint`, `shade` or `ao` from its entry point,
or calls `candidate_tint` from it.
These bindings are Horizon's, as their `horizon_` names say, and change with the renderer.

## Kept resources and compute passes

- `[[resource]]`: `name`; `buffer` (bytes) with `element` (`u32`, `atomic<u32>`, `f32`, `atomic<f32>`, `vec4<u32>`, `vec4<f32>`), or `format`
  (`rgba16float`, `r32float`, `rgba32float`, `rgba32uint`, `r32uint`) with `size = [w, h]` texels or `scale` (1, 0.5 or 0.25 of the render size); `keep`, `"view"`
  (screen history) or `"world"` (a cache, fixed `size` only, which needs `[kept] reach`: a teleport further, in
  blocks, clears it). A texture has this frame's version, `<name>`, and last frame's, `<name>_previous`; a buffer
  has one. Both names are free WGSL names, as an `output`'s, and no word WGSL reserves. A buffer's `file`, a
  `.bin` path in the pack holding exactly `buffer` bytes (raw, little-endian as WGSL reads them), is what it
  holds when it is made and again whenever `keep` clears it, in place of zeros: a noise volume, a star catalogue
  or a lookup table shipped with the pack.
- `[[before_world]]`: a compute pass once a frame, before the world draws: `file`, `dispatch` (`[x, y, z]`
  cells, or `"pixels"`, one per texel of the render size), `workgroup = [x, y, z]`, `reads` and `writes`.
- `[[post]]` with `compute = true` and the same keys: a dispatch in the chain where it stands. It has no `output`
  or `scale`, isn't the last entry and doesn't advance `previous`. An ordinary pass lists what it `reads`, and its
  `output` may name a kept texture, which it draws at that texture's size.
- An option's `resets = "view"` clears the view's kept resources when the player changes it, `"world"` all
  of them.
- `option = "<option>"` on `[[post]]`, `[[before_world]]` and `[[resource]]`: the entry runs only while that
  option is not 0. A raster `[[post]]` pass left out is omitted from the chain and its `output` stays zeroed; a
  compute or `[[before_world]]` pass left out is skipped before pipeline creation. A disabled resource
  has no GPU allocation. Passes that read, write or use a gated resource as their output must use the
  same option. The last `[[post]]` entry cannot have `option`. The option needs no WGSL `override`.

A pass lists every resource it uses: in `reads` this frame's `x` or last frame's `x_previous`, in `writes` (a
compute pass's) `x`, once. An `output` is its pass's write. Its prelude declares only what it lists, so a name
it doesn't list is the file's own, and using such a resource is refused as unlisted. The check also refuses a
compute pass that writes a texture and reads it back (read `_previous`, or a buffer), and a pass that reads its
own `output`.

A compute file defines `fn compute(input: ComputeInput)`, and Horizon adds the `@compute` entry with the pass's
workgroup size. Every invocation of every workgroup runs it, so `var<workgroup>` and `workgroupBarrier()`
reductions stay uniform: one beyond the dispatch has `in_bounds` false and touches no resource. WGSL's
`storageBarrier()` is allowed too: it orders one workgroup's accesses to its kept buffers, as
`workgroupBarrier()` does `var<workgroup>`; neither orders different workgroups, and the next pass sees all of a
pass's writes. A compute
`[[post]]` pass's prelude is the post stage's with `ComputeInput` for `PostInput`; a `[[before_world]]` pass has
the frame, the samplers and the shadow maps (bindings below) with `shadow_position`. Under `[ray_tracing]` either
may trace (see Ray tracing); a `[[before_world]]` pass traces this frame's scene, built before it runs.

`[material] reads` lists the kept resources the terrain reads (no `writes`): `x` for this frame's version of a
texture a `[[before_world]]` pass writes, which the terrain sees in the same frame, `x_previous` for last
frame's, and a buffer as it is. A texture only `[[post]]` passes write is written after the terrain draws, so
the check refuses its `x` there: read `x_previous`. Its declarations are in the material's module at the same
bindings, for `material`'s fragments only: the check refuses `displacement` reaching one, and the `[vertex]`
file naming one, as both also draw the shadow map, which gets no kept resources. On a frame that clears a
resource the terrain reads zeros (a buffer's `file`, for one with a `file`), or what a `[[before_world]]` pass
wrote since.

`[entity] reads` and `[sky] reads` follow the same rules: the entities and the sky draw after `[[before_world]]`
and before `[[post]]`, as the terrain does, and read the same versions. Their declarations are in the stage's
module, for its fragments only; the shadow map's entities are Horizon's own draw and read none.

### `ComputeInput`

One invocation of a dispatch, for `fn compute(input: ComputeInput)`.

| Field | Type | Meaning |
| --- | --- | --- |
| `cell` | `vec3<u32>` | The invocation's cell: where it is in the whole dispatch. |
| `local` | `u32` | Its index in its workgroup, from 0 to the workgroup's invocations less 1. |
| `size` | `vec3<u32>` | The dispatch's cells: its `dispatch`, or the render size and 1 for `"pixels"`. |
| `in_bounds` | `bool` | Whether `cell` is within `size`. Every invocation of every workgroup runs: one beyond `size` touches no resource, but still reaches every `workgroupBarrier()`. |

A pass's prelude declares the resources it lists, the pack's resource i at binding 96 + 2i of group
3 and its `_previous` at 97 + 2i: a buffer `var<storage, read_write> x: array<element>` where written,
`var<storage, read>` where only read (an `atomic<u32>` buffer then reads as `array<u32>`, an
`atomic<f32>` one as `array<f32>`); a texture
`texture_storage_2d<format, write>` where written, else `texture_2d<f32>` (`texture_2d<u32>` for
`rgba32uint` and `r32uint`, which only a compute pass writes). An `r32float`, `rgba32float`, `rgba32uint` or
`r32uint` texture is read with `textureLoad` only: the check refuses sampling or gathering one, also through a function's argument. Data is data: Horizon doesn't decode, clamp or force the alpha of a kept resource.

A pass that writes an `atomic<f32>` buffer `x` has three functions instead of the array, since not every GPU
has atomics on floats: `x_add(i: u32, value: f32)` adds to element i, however many invocations add to it at
once, `x_load(i: u32) -> f32` reads it and `x_store(i: u32, value: f32)` sets it. An `i` past the end changes
nothing and reads 0. `frame.has_float_atomics` is 1 where an add is one instruction of the GPU's; where it is
0 (always on DirectX 12 and OpenGL) it is a compare-and-swap loop, which retries while other invocations
change the element. The sum is the same but for the order of the adds, which floats round by.

`[[before_world]]` resources (bind group 3):

| Binding | Declaration | Meaning |
| --- | --- | --- |
| 0 | `var<uniform> frame: Frame` | The frame (`Frame`). |
| 4 | `var linear_sampler: sampler` | Bilinear filtering, clamped to the edges. |
| 5 | `var nearest_sampler: sampler` | Nearest texel, clamped to the edges. |
| 6 | `var shadow_map: texture_depth_2d` | This frame's shadow map: the depth of the solid terrain and entities the light sees, 0 at the light, 1 away from it (and where nothing is), stored at `shadow_position`'s mapping. Valid while `frame.has_shadow` is 1 (the pack asks for it with `[shadow]`), else a 1×1 map that lights everything. |
| 7 | `var shadow_sampler: sampler_comparison` | Depth comparison, bilinear (2×2 percentage-closer filtering): `textureSampleCompareLevel(shadow_map, shadow_sampler, p.xy, p.z)` is 1 where the point is lit, 0 in shadow. |
| 9 | `var shadow_map_translucent: texture_depth_2d` | `shadow_map` with the translucent terrain (water, stained glass, ice) the light passes through drawn in too, read with `shadow_sampler` the same way: a point lit in `shadow_map` but not here lies under such a surface, which `shadow_color` gives the colour of. |
| 10 | `var shadow_color: texture_2d<f32>` | The texture colour times the vertex colour (rgb: the tint, the face's directional shade and ambient occlusion) of the nearest translucent surface the light passes through at each texel of `shadow_map_translucent`, white where there is none; alpha is 1 on a fluid (water) and the texture's alpha, at most 0.99, on anything else. Read it with `textureLoad` at `shadow_position`'s xy times `textureDimensions(shadow_color)`. |

A kept resource starts as zeros and is zeros again when cleared (a buffer with a `file` starts as the
file and is the file again; it takes its size twice in video memory, the second for the copy it is
cleared from): a `keep = "view"` one when
`frame.view_epoch` changes, every one when `frame.world_epoch` does (never 0, so a cleared value never
matches). Both change before the frame that sees them draws, and `frame.reset_reasons` has a bit for each
reason, a `const` of the prelude (`frame.reset_reasons & REASON_TELEPORT`); only a pack with `[[resource]]`
has these fields and constants. A world cache keyed by `world_epoch` survives a camera cut. Nothing else
says the world changed, not the camera's distance or `frame_index`.

| Reason | Bit | Clears | When |
| --- | --- | --- | --- |
| `REASON_LOAD` | 1 | both | The pack was loaded or reloaded: its first frame. |
| `REASON_RESET` | 2 | both | Horizon restarted the pack's history (a screenshot sequence's first shot). |
| `REASON_WORLD` | 4 | both | Another world or dimension, or its meshes were rebuilt (a render setting). |
| `REASON_TELEPORT` | 8 | both | The camera moved further than `[kept] reach` since last frame. |
| `REASON_PAUSE` | 16 | view | A gap since last frame of at least half a second and at least four recent frame times, as `delta_time` 0: a renderer slower than 8 fps keeps its own frames' real `delta_time`. |
| `REASON_SIZE` | 32 | view | The render size or the window's changed. |
| `REASON_DISPLAY` | 64 | view | The output turned HDR or SDR. |
| `REASON_OPTION` | 128 | its `resets` | The player changed an option marked `resets`. |

Limits: 32 resources, 8 `[[before_world]]` entries, 8 compute
`[[post]]` entries; 256 MiB of buffers and 32 MiB of fixed-size textures, both versions counted; each R-relative
kept texture takes its two versions' size of the post targets' budget (Limits); a workgroup of up to [256, 256, 64] and
256 invocations; 33554432 invocations a dispatch and 67108864 a frame over every
compute pass, `[[before_world]]` and `[[post]]` together, counted as whole workgroups, a `"pixels"` dispatch as 3840×2160 (R isn't known at load).

### Blocks around the camera

With `blocks = true` at the manifest root (it needs a `[[post]]` or `[[before_world]]` pass), the post, compute
and `[[before_world]]` stages whose files name one of the names below get them all; the others, and a pack
without the key, have none of them, and pay nothing for the grid. The default is 128³ blocks.
At the root, `block_grid_size = [192, 96, 192]` sets width, height and depth. Each must be a multiple of
32 from 32 to 256, with at most 4,194,304 cells in all. Use `textureDimensions(block_ids)` for the size.
Each cell holds one block. The grid moves in steps of 16 blocks with the camera near its middle. The game
builds it off the render thread when the camera moves on to another step and, at most every 100 ms, when blocks
change or chunks load, and uploads the 16-block slices that changed; the grid can lag a frame or two behind an
edit.

- `var block_ids: texture_3d<u32>` (binding 85): one `r32uint` texel a block; read it through
  `block_at`.
- `var<uniform> block_grid: vec4<f32>` (binding 86): xyz the grid's corner, camera-relative, in
  blocks; w the side of a cell, 1, or 0 while the grid holds no blocks of the current world yet (after a world
  change, until its first rebuild lands), when `block_at` reads air everywhere.
- `struct GridBlock { material: u32, fluid: u32, fluid_level: u32, filled: bool }`: the pack's `[[materials]]`
  id of the block's model, as `RayHit.material` and `RayLight.material` report it (from one fixed model of the
  state, its first face whose sprite has an id), 0 for none; the fluid in it, a waterlogged block's included
  (`BLOCK_FLUID_NONE`, `BLOCK_FLUID_WATER`, `BLOCK_FLUID_LAVA`, `BLOCK_FLUID_OTHER` for a mod's); the fluid's
  amount, 1 to 8 (8 a source or a falling column), 0 without one; and whether the block is anything but air.
- `fn block_cell(position: vec3<f32>) -> vec3<i32>`: the cell holding a camera-relative point (it may lie
  outside the grid).
- `fn block_corner(cell: vec3<i32>) -> vec3<f32>`: a cell's camera-relative corner, its lowest x, y and z.
- `fn block_at(cell: vec3<i32>) -> GridBlock`: the block in a cell; air (every field 0) outside the grid and in
  chunks not loaded.

### Motion guide

How each pixel's surface moved since last frame, for temporal passes (TAA, denoisers, light caches) that reproject a
kept resource of their own (`<name>_previous`). With `[motion]` in the manifest (it has no keys, and needs a
`[[post]]` pass) every post pass's prelude also has the names below; a pack without the key has none of them, and no
other stage does. The game draws it for a native pack's post passes; until it matches entities posed on the GPU,
a pack with `[motion]` has its entities posed on the CPU.

- `var scene_motion: texture_2d<f32>` (binding 14): the engine's objects (z 1 matched, xy the delta; w 1
  nothing to match), and at depth 0 the sky's motion (xy; w 1 behind last frame's view or without a last frame). Read it through `motion_at`.
- `fn motion_at(texel: vec2<i32>) -> MotionData`: the motion at a pixel of the world's picture, as `scene_depth` holds it.
- `struct MotionData { delta: vec2<f32>, kind: u32 }`. `delta` is where the surface was last frame less where it is
  now, in top-left UV of the world's picture (`frame.resolution`): `uv + delta` is its place in last frame's picture.
  `kind` says how far to trust it:
  - `MOTION_CAMERA` (0): everything that isn't one of the engine's objects (terrain, still block entities, the sky),
    moved by the camera alone, through `scene_depth`, `frame.previous_view_projection` and `frame.camera_motion`. The
    sky (depth 0) has no depth to rebuild a point from, so Horizon writes its motion into `scene_motion` itself, from
    the views it is drawn with. It assumes still geometry: terrain a `[vertex]` stage animates, drifting clouds and
    moving water are wrong here. Mark such surfaces with `set_surface`'s `data` and treat them as reactive.
  - `MOTION_OBJECT` (1): one of the engine's objects matched to last frame's, vertex by vertex, limbs and spin
    included: mobs, dropped items, boats, carts, item frames and their items, armour stands, piston blocks, animated
    block entities, the player in third person.
  - `MOTION_NEW` (2): one of the engine's objects with no usable last frame (new, changed shape, or unmarked, such as
    an opaque particle). `delta` is 0: reject history there.
  - `MOTION_NO_HISTORY` (3): every pixel on the first frame and after a gap (`frame.delta_time` 0), and a point last
    frame's camera had behind it. `delta` is 0.
- The vectors come from the unjittered projections, so they line up with `scene_depth`.
- Not covered: the first-person hand (no vectors of its own), translucent surfaces that write no depth
  (translucent items, most particles, weather), and terrain moved by a `[vertex]` stage, whose last place Horizon
  doesn't know.

## tonemap

`fn tonemap(input: TonemapInput) -> vec3<f32>`

### `TonemapInput`

One pixel of an output (the window), for `fn tonemap(input: TonemapInput) -> vec3<f32>`, which returns its colour for the output `frame` describes: linear light, 1.0 at paper white, from 0 to `frame.headroom` (Horizon clamps it there).

| Field | Type | Meaning |
| --- | --- | --- |
| `uv` | `vec2<f32>` | Where the pixel is, 0..1 from the top left. |
| `pixel` | `vec2<f32>` | The pixel's centre, in pixels from the top left of the output (the window). |
| `color` | `vec3<f32>` | The post chain's picture here (the world's without one), linear light, never negative or NaN. |

Resources (bind group 3):

| Binding | Declaration | Meaning |
| --- | --- | --- |
| 0 | `var<uniform> frame: Frame` | The frame (`Frame`). |
| 3 | `var previous: texture_2d<f32>` | The post chain's picture at the window's size (without a post chain, the world's at the world's size: a tonemap that reads it keeps TAA from upscaling the world), linear light: what `input.color` samples, for a curve that reads around the pixel. |
| 4 | `var linear_sampler: sampler` | Bilinear filtering, clamped to the edges. |
| 5 | `var nearest_sampler: sampler` | Nearest texel, clamped to the edges. |

It is a pure mapping from the scene's light to the output its `frame` describes, run once per pixel of
each output, after the post chain and before the camera overlays and the HUD. Today the display is the
only output; Horizon may add others for the same frame, such as an SDR screenshot or icon, where `frame`'s
display fields describe SDR (`hdr` 0, `headroom` 1, `paper_white` and `peak` 80, `black_level` 0). Its
only output is the colour it returns, so nothing carries from one call to the next. A pack without it gets
Horizon's: a clip at white in SDR, and in HDR the curve Horizon uses without a pack, which keeps light up
to 60% of the peak as it is and rolls it off into the peak above. Either runs once: Horizon doesn't map a pack's
result again. Horizon holds the result to 0 to `frame.headroom`, then lifts the shadows onto
`frame.black_level`.

## entity

`fn entity(input: EntityInput) -> Surface`

### `EntityInput`

One point of the surface of an entity, a block entity, an item or a particle, for `fn entity(input: EntityInput) -> Surface`.

| Field | Type | Meaning |
| --- | --- | --- |
| `albedo` | `vec4<f32>` | The texture's colour here. |
| `tint` | `vec4<f32>` | The vertex colour without vanilla's directional shade (dyes, particle colours, fades). A block drawn as an entity (a falling block, a block in a minecart, a block display, a block item) keeps its faces' shade in it, and will: its `shade` is 1. |
| `overlay` | `vec4<f32>` | The flash vanilla lays over the surface (hurt, TNT, a creeper's swelling): rgb its colour, alpha how much of the surface it replaces. Alpha 0 without one. |
| `lightmap` | `vec3<f32>` | Vanilla's light colour for `light` this frame. |
| `shade` | `f32` | Vanilla's directional shade for this face as a factor on linear light, 0..1 (vanilla's value decoded with the 2.2 power, as every 0.2 colour is). 1 where vanilla applies none. |
| `position` | `vec3<f32>` | The point, camera-relative, in blocks. |
| `full_light` | `bool` | The surface's light is full, block and sky light both 15 as the vertices carry them (before dynamic light): so are the layers vanilla draws at full brightness (spider and enderman eyes, the warden's glow), and any surface standing in full block and sky light (a blaze in daylight). There `lightmap` is full light; `shade` stays vanilla's, which shades the warden's glow and not the eyes. Ender chests and other block entities have no terrain `emission`. |
| `normal` | `vec3<f32>` | The surface's geometric normal, a unit vector in world axes, facing the camera, from the position's screen derivatives (as `MaterialInput.normal`, without its snap to the axes). |
| `kind` | `u32` | What is drawn: 0 an entity (mobs, players, armour, vehicles), 1 a block entity (chests, banners, bells, shulker boxes), 2 a dropped or framed item, 3 the first-person hand and what it holds, 4 a particle. |
| `colored_light` | `vec3<f32>` | As `MaterialInput.colored_light`: the frame's coloured lights at this point, 0..1; 0 where none reaches. |
| `translucent` | `bool` | Drawn with blending. |
| `light` | `vec2<f32>` | Block and sky light, 0..1. |
| `uv` | `vec2<f32>` | The texture coordinate. |
| `screen` | `vec2<f32>` | Where the point is on the screen, 0..1 from the top left (as `MaterialInput.screen`). |
| `entity_material` | `u32` | Only in a pack whose files name `entity_material`: the `id` of the pack's first `[[entity_materials]]` entry naming what is drawn (an entity by its type, a block entity by its block, or an item by its id), 1..65535; 0 where none does. |
| `light_source_tier` | `u32` | Only in a pack whose files name `light_source_tier`, `light_source_whole` or `light_source_threshold`: how Horizon's own HDR look ranks the surface as a light source, 0..4 as `MaterialInput.light_source_tier` (a blaze, spider and enderman eyes 3; a magma cube, a glow squid, glowing sign text 1). Horizon's look has no threshold or whole sprite for these: every texel shines by its own brightness, `albedo * tint`. |

`entity` lights what is no block terrain: `input.kind` says which. It returns the same `Surface` as `material` (rgb
linear light, 0 or more and unbounded; its alpha read only under `[entity] coverage = "pack"`), so a pack writes
its lighting once and calls it from both stages. Around it Horizon keeps vanilla's order: the alpha test (on the
texture and the layer's opacity, or under `"pack"` on the returned alpha), then the enchantment glint added on top,
then fog (the pack's own under `[frame] fog = "pack"`). A pack without `[entity]` is drawn as before, and sees
none of this stage's names; the rule for new names holds for the stage as for the others.

**What the game draws through the stage so far: entities, block entities, items, the hand and particles**
(`kind` 0 to 4): dropped items and those in item frames and item displays, the first-person hand and what it holds
(`kind` 3), particles, and translucent ones (stained glass, ice, a slime block; spell and cloud particles) blended as
Horizon blends them (Improved Transparency doesn't run under a Horizon pack). Under `[entity] surface = true` the
translucent ones and the hand write the colour alone, not the surface. Until a later release brings them in, Horizon
lights the rest itself, exactly as without the stage: what a block shows of an item (a campfire's food, a shelf's
items), what flies as its item (a snowball, a potion, a fireball, an eye of ender), firework rockets, the fire on a
burning entity, a guardian's beam, a lead's rope, name tags and text. Some draws stay Horizon's for good: beacon
beams, the beams of End crystals, End portals and gateways, breaking cracks, energy swirls, lightning and other
additive glows (a resource pack's glowing particles, the dragon's death rays).

By default (`[entity] hand = "overlay"`), the first-person hand is drawn where Horizon draws it, over the finished
frame after the post stages, with its own projection and a depth of its own: `scene_depth` and the post stages don't
see it, and temporal passes and upscaling leave it alone. With `[entity] hand = "scene"`, it is drawn into the
world picture before the post stages (with its own projection and dedicated depth, leaving `scene_depth` intact),
and `hand_mask` marks its pixels for raster and compute `[[post]]` passes. When Horizon runs TAA or frame generation,
it draws the hand over the finished frame instead.
What it holds has its item's `entity_material`, the arm 0. Under `hand = "overlay"`, where the frame isn't in the
world's format and gamma (`[frame] blend = "linear"`), and with HDR output or frame generation, Horizon lights the
hand itself, as without the stage.

An item an entity holds or wears as its model (a sword in a hand, a block on a head) reaches the stage with the
entity, unless its texture has see-through pixels (stained glass, ice, a slime block): that one is drawn with the
translucent items, still with the entity's `kind` and `entity_material`. A block drawn as an entity (a falling
block, primed TNT, a block display) or as a block entity (a block a piston moves) reaches the stage too. These have
vanilla's shade already in `tint`, and `shade` 1: their vertices carry the two as one colour so far. A sign's board
and a bed are block terrain, the material stage's.

Vanilla's own, the picture a pack without the stage gets:

```wgsl
fn entity(input: EntityInput) -> Surface {
    let base = input.albedo.rgb * input.tint.rgb * input.shade;
    // Vanilla lays the flash over the surface in its gamma (the 2.2 power), before the light.
    let gamma = vec3<f32>(1.0 / 2.2);
    let flashed = pow(mix(pow(base, gamma), pow(input.overlay.rgb, gamma), input.overlay.a), vec3<f32>(2.2));
    return Surface(vec4<f32>(flashed * input.lightmap, input.albedo.a * input.tint.a));
}
```

Without a flash (`overlay.a` 0) that is `albedo * tint * shade * lightmap`. In linear light alone,
`mix(base, input.overlay.rgb, input.overlay.a) * input.lightmap` is the same flash a little brighter. The shade and
the light act on rgb only. `lightmap` holds no coloured light: where `colored_light` is above 0, Horizon's own draw
adds it to the light colour, and the expression above leaves it out.

Resources (bind group 3):

| Binding | Declaration | Meaning |
| --- | --- | --- |
| 0 | `var<uniform> frame: Frame` | The frame (`Frame`). |
| 2 | `var block_light_sampler: sampler` | Bilinear filtering, clamped to the edges: what `block_light_color` reads `block_light_colors` with. |
| 3 | `var shadow_map: texture_depth_2d` | This frame's shadow map: the depth of the solid terrain and entities the light sees, 0 at the light, 1 away from it (and where nothing is), stored at `shadow_position`'s mapping. Valid while `frame.has_shadow` is 1 (the pack asks for it with `[shadow]`), else a 1×1 map that lights everything. |
| 4 | `var shadow_sampler: sampler_comparison` | Depth comparison, bilinear (2×2 percentage-closer filtering): `textureSampleCompareLevel(shadow_map, shadow_sampler, p.xy, p.z)` is 1 where the point is lit, 0 in shadow. |
| 7 | `var shadow_map_translucent: texture_depth_2d` | `shadow_map` with the translucent terrain (water, stained glass, ice) the light passes through drawn in too, read with `shadow_sampler` the same way: a point lit in `shadow_map` but not here lies under such a surface, which `shadow_color` gives the colour of. |
| 8 | `var shadow_color: texture_2d<f32>` | The texture colour times the vertex colour (rgb: the tint, the face's directional shade and ambient occlusion) of the nearest translucent surface the light passes through at each texel of `shadow_map_translucent`, white where there is none; alpha is 1 on a fluid (water) and the texture's alpha, at most 0.99, on anything else. Read it with `textureLoad` at `shadow_position`'s xy times `textureDimensions(shadow_color)`. |
| 9 | `var block_light_colors: texture_3d<f32>` | The colour of the block light around the camera, from the `[[lights]]` of the light sources nearby: rgb their colours averaged by how near each is, over 4; a how strongly they reach the cell. Read it through `block_light_color`. |
| 10 | `var<uniform> block_light_grid: vec4<f32>` | Where `block_light_colors` lies: xyz its corner, camera-relative, w the side of one of its cells in blocks. |

Helpers:

- `fn block_light_color(position: vec3<f32>) -> vec4<f32>`: the colour of the block light at the camera-relative `position` (rgb) and how strongly it reaches it (a), as the material stage's.
- `fn set_surface(normal: vec3<f32>, smoothness: f32, data: f32)`, under `[entity] surface = true` only: what the post stage's `surface_at` reads for this point of an entity, as the material stage's (`data` the pack's own; the normal the triangle faces and 0, 0 unset). Its translucent entities store their frontmost point; the quads Horizon draws itself (beacon beams, End portals) store none.
- `fn entity_normal_map(uv: vec2<f32>) -> vec4<f32>`, `fn entity_specular_map(uv: vec2<f32>) -> vec4<f32>`, under `[entity] entity_maps = true` only: the resource packs' LabPBR maps (`_n`, `_s`) beside the texture at `input.uv`, one texel, nearest, laid out as `block_normal_map` and `block_specular_map` read terrain's; (0.5, 0.5, 1, 1) and (0, 0, 0, 0) where the texture has none. A pack with the key binds the maps at bindings 82 and 83, two more sampled textures in every stage.
- `fn shadow_position(position: vec3<f32>) -> vec3<f32>`: where the camera-relative point `position` is
  stored in the shadow map, for `textureSampleCompareLevel`.
- `fn shadow_distort(xy: vec2<f32>) -> vec2<f32>`: the map's distortion of a point at shadow clip `xy`.

## Terrain shadow fragments

A `file` under `[shadow]` supplies `fn shadow(input: ShadowInput) -> vec4<f32>`.
Use `discard` to reject the fragment. Otherwise it writes depth. For translucent terrain its return value also
writes `shadow_color` (linear RGB and pack-defined alpha). For solid and cutout terrain the value is ignored.
Entity shadows and which displaced grid owns a point stay with the renderer.

`ShadowInput` provides `sprite` (sampled RGBA), `tint` (vertex RGB), `uv` (sprite coordinates), `material`
(the pack's u32 material ID or zero), `translucent` and `fluid` (bool), `covered` (the engine's usual coverage,
including forced opaque leaves and solid materials), and `transmission` (the usual shadow colour).
`sprite.rgb` and `tint` are in vanilla's gamma. The engine decodes their product with a power of 2.2
to obtain `transmission.rgb`. Return linear RGB. Alpha needs no colour conversion.
The file can also declare helper functions and named WGSL overrides matching pack options.
`input.time` is `frame.time` in seconds, wrapping every hour. Reading it disables terrain shadow caching.
No shared files, resource bindings, module variables, numeric override IDs or extra entry points.
Omit `file` for the engine rules. Older 0.2 builds reject the key.

With `extra_outputs = 1` or `2` under `[shadow]`, return `ShadowOutput(transmission, extra_0)`
or `ShadowOutput(transmission, extra_0, extra_1)` instead. All arguments are `vec4<f32>`.
Raster and compute post passes after the world can read `horizon_shadow_extra_0` and, for two,
`horizon_shadow_extra_1` (group 3, bindings 88 and 89) when `frame.has_shadow != 0u`.
Each is an RGBA16Float texture cleared to zero, costing 32 MiB at 2048². The nearest surviving
translucent fragment writes all colours together. Solid casters only write depth.

## The frame

### `Frame`

The frame, as `frame` in every stage. Positions and directions are in world axes relative to the camera (x east, y up, z south), so they stay precise far from the world's origin; depth is reversed (1 near, 0 at the far plane and in the sky).

| Field | Type | Offset | Meaning |
| --- | --- | --- | --- |
| `view` | `mat4x4<f32>` | 0 | Camera-relative world to view space: yaw and pitch rotation only; excludes view bob and nausea spin. |
| `projection` | `mat4x4<f32>` | 64 | View to clip space (reversed depth, wgpu's clip space: z 0..1), including view bob and nausea spin when active. The pose's translation is in it, so the camera-relative point a clip position unprojects to is not on the camera's ray (it moves with the bob); a direction takes two depths at one `uv` (`normalize(view_position(uv, depth_far) - view_position(uv, depth_near))`, depth reversed). |
| `view_inverse` | `mat4x4<f32>` | 128 | View to camera-relative world space. |
| `projection_inverse` | `mat4x4<f32>` | 192 | Clip to view space, with the pose `projection` carries (view bob and nausea spin, translation included). |
| `camera_position` | `vec3<f32>` | 256 | The camera's world position, in blocks (about a millimetre of precision 10 000 blocks out). |
| `time` | `f32` | 268 | Seconds since the pack was loaded, wrapping to 0 every hour. |
| `sun_direction` | `vec3<f32>` | 272 | Unit vector toward the sun (below the horizon at night). |
| `day_time` | `f32` | 284 | The time of day, 0..1: 0 sunrise, 0.25 noon, 0.5 sunset, 0.75 midnight. |
| `moon_direction` | `vec3<f32>` | 288 | Unit vector toward the moon: Minecraft's, opposite the sun, or the pack's own on `[sky] moon_period`. |
| `game_time` | `f32` | 300 | Vanilla's GameTime: (game time % 24000 + partial tick) / 24000, 0..1. |
| `sky_color` | `vec3<f32>` | 304 | Vanilla's sky colour this frame, 0..1. |
| `rain` | `f32` | 316 | Rain strength, 0..1. |
| `fog_color` | `vec3<f32>` | 320 | Vanilla's fog colour this frame (also the clear colour), 0..1. |
| `thunder` | `f32` | 332 | Thunder strength, 0..1. |
| `resolution` | `vec2<f32>` | 336 | The size of the world's picture, in pixels (the resolution scale applied). |
| `eye_light` | `vec2<f32>` | 344 | Block and sky light at the camera, 0..1 (level / 15). |
| `render_distance` | `f32` | 360 | The render distance, in blocks. |
| `far` | `f32` | 364 | The far plane, in blocks. |
| `night_vision` | `f32` | 368 | Night vision strength, 0..1. |
| `blindness` | `f32` | 372 | Blindness strength, 0..1. |
| `darkness` | `f32` | 376 | The darkness effect's strength, 0..1. |
| `brightness` | `f32` | 380 | The Brightness option, 0..1 (Moody to Bright). |
| `eye_in` | `u32` | 384 | What the camera is in: 0 air, 1 water, 2 lava, 3 powder snow. |
| `dimension` | `i32` | 388 | 0 the Overworld, -1 the Nether, 1 the End, 2 any other dimension. |
| `frame_index` | `u32` | 392 | Frames drawn since the pack was loaded (wraps). |
| `hide_gui` | `u32` | 396 | 1 while F1 hides the HUD, else 0. |
| `precipitation` | `u32` | 400 | What falls in the biome at the camera while it rains: 0 nothing, 1 rain, 2 snow. |
| `temperature` | `f32` | 404 | The biome at the camera's temperature (vanilla's, -0.7..2.0; it snows below 0.15). |
| `downfall` | `f32` | 408 | The biome at the camera's downfall, 0..1. |
| `wetness` | `f32` | 412 | `rain`, smoothed: rises over about 30 seconds and dries over about 10, 0..1. |
| `previous_view_projection` | `mat4x4<f32>` | 416 | Last frame's camera-relative world to clip space (its `projection * view`); a point at camera-relative `p` now was at `p + camera_motion` relative to last frame's camera. This frame's on the first frame and after a pause or a world load (a gap of at least half a second and at least four recent frame times), when last frame's camera says nothing about this one. |
| `camera_motion` | `vec3<f32>` | 480 | How far the camera moved since last frame, in blocks (0 after such a gap). |
| `delta_time` | `f32` | 492 | Seconds since last frame (0 on the first and after such a gap). |
| `eye_light_smooth` | `vec2<f32>` | 496 | `eye_light` eased with a half-life of 2 seconds: it follows the light levels' steps without stepping itself (for exposure and indoor fog). |
| `in_water` | `f32` | 504 | 1 while the camera is in water (`eye_in` 1), eased with a half-life of a quarter second in and out. |
| `in_lava` | `f32` | 508 | The same for lava (`eye_in` 2). |
| `water_plane` | `f32` | 512 | The y of the horizontal water plane `reflection` mirrors the world about, in world blocks, while `has_reflection` is 1. |
| `has_reflection` | `u32` | 516 | 1 while the material stage's `reflection` holds this frame's water mirror, else 0. |
| `reflection_resolution` | `vec2<f32>` | 520 | The size of `reflection`, in pixels: half the world's picture with its longer side at most 1920 by default, or the full world's picture up to the device's texture limit under `[reflection] scale = 1`. |
| `mods` | `array<vec4<f32>, 8>` | 528 | Eight values a native mod hands its own pack each frame (`native_shader_params`, docs/modding/src/how-to/native-mods.md): what they mean is that mod's, such as where and when something happened in the world. All 0 when no mod sets them. |
| `light_direction` | `vec3<f32>` | 656 | Unit vector toward the body casting this frame's shadows: the sun by day, the moon by night, as `sun_direction` and `moon_direction` have them, also without a `[shadow]` stage. With the Shadow Cache option on, a pack with `[shadow]` and neither `[vertex]` nor `[displacement]` sees it move in steps of 0.25° of the sky's angle. |
| `has_shadow` | `u32` | 668 | 1 while `shadow_map` holds this frame's shadow map, else 0. |
| `shadow_view_proj` | `mat4x4<f32>` | 672 | Camera-relative world to the shadow camera's clip space, before the distortion (orthographic, looking along `-light_direction`; z 0 at the light, 1 away from it). It steps with `light_direction` under the Shadow Cache. |
| `shadow_distance` | `f32` | 736 | Half the side of the square the shadow map covers, in blocks (the manifest's `[shadow] distance`); 0 without a shadow map. |
| `shadow_distortion` | `f32` | 740 | How strongly the shadow map is distorted toward its centre, 0..1: a point at shadow clip `xy` is stored at `xy / (length(xy) * k + 1 - k)`, so texels near the camera cover less ground (`shadow_position` applies it). |
| `shadow_resolution` | `f32` | 744 | The shadow map's side, in texels; 0 without a shadow map. |
| `shadow_center_texel` | `f32` | 748 | The ground one shadow texel covers at the map's centre, in blocks (for a bias that scales with it); 0 without a shadow map. |
| `hdr` | `u32` | 752 | 1 while the output is HDR, else 0. |
| `headroom` | `f32` | 756 | The peak over paper white: the brightest value the display shows (Apple's EDR headroom, Android's HDR/SDR ratio). 1 in SDR. It changes while the game runs (the system's SDR white, a calibration, another display), so read it every frame. |
| `paper_white` | `f32` | 760 | Paper white in nits; a nominal 80 in SDR. |
| `peak` | `f32` | 764 | The peak brightness in nits; a nominal 80 in SDR, as `paper_white`. |
| `black_level` | `f32` | 768 | The display's black in nits (HDR's Black Level); 0 in SDR. |
| `primaries` | `u32` | 772 | The primaries of this pack's colours (`[frame] primaries`): 0 BT.709, 1 BT.2020. |
| `has_ray_tracing` | `u32` | 776 | 1 while `trace` and `trace_any` read this frame's scene, else 0 (a GPU without ray queries, ray tracing off, no world): every ray then misses. Only a pack with `[ray_tracing]` has this field. |
| `ray_distance` | `f32` | 780 | How far from the camera along x and along z, in blocks, the scene is sure to reach; 0 while `has_ray_tracing` is 0. Only a pack with `[ray_tracing]` has this field. |
| `luminance` | `vec3<f32>` | 784 | The weights that give a colour's luminance in those primaries, `dot(c, frame.luminance)`: (0.2126, 0.7152, 0.0722) for BT.709, (0.2627, 0.6780, 0.0593) for BT.2020. |
| `view_epoch` | `u32` | 796 | Changes when the pack's `keep = "view"` resources are cleared, to zeros (`reset_reasons` says why), and is never 0. Only a pack with `[[resource]]` has this field. |
| `world_epoch` | `u32` | 800 | The same for its `keep = "world"` resources. `view_epoch` changes with it: what clears the world's clears the view's too. Only a pack with `[[resource]]` has this field. |
| `reset_reasons` | `u32` | 804 | Why an epoch changed this frame: the prelude's `REASON_*` bits ("Kept resources"); 0 when neither did. Only a pack with `[[resource]]` has this field. |
| `fog_environment` | `vec2<f32>` | 808 | Where the fog of where the camera is starts and where it is full (x, y), in blocks along the straight line from the camera: the dimension's and the biome's, thickened by rain, or that of water, lava, powder snow, blindness, darkness or a boss. |
| `fog_render` | `vec2<f32>` | 816 | Where the render distance's fog starts and where it is full (x, y), in blocks along the larger of the horizontal distance and the height difference from the camera. Vanilla's fog is the larger of the two (`vanilla_fog`, under `[frame] fog = "pack"`). |
| `moon_phase` | `u32` | 824 | The moon's phase, as Horizon draws the moon: 0 full, 1 waning gibbous, 2 third quarter, 3 waning crescent, 4 new, 5 waxing crescent, 6 first quarter, 7 waxing gibbous. It moves on by one each day. Only a pack whose files name `moon_phase` or `day_count` has this field. |
| `day_count` | `u32` | 828 | Whole days since the world began: its day time over 24000, as vanilla's day count (0 before day time 0). It saturates at `u32::MAX` (4294967295) instead of wrapping. Only a pack whose files name `moon_phase` or `day_count` has this field. |
| `full_lightmap` | `vec3<f32>` | 832 | Vanilla's light colour at full block and sky light (15 and 15) this frame, linear: what `MaterialInput.lightmap` and `EntityInput.lightmap` are where light is full. Its brightest channel is 1 unless a boss's bar darkens the world (a wither's). The Darkness effect leaves it at 1: vanilla takes its pulse off the light and clamps, so full light stays full; `darkness` has the pulse. Only a pack whose files name `full_lightmap` or `darkness_factor` has this field. |
| `darkness_factor` | `f32` | 844 | The Darkness effect's own strength, 0..1, without its pulse: it fades in and out with the effect and holds while the effect lasts, as vanilla's fog does, times the Darkness Effect accessibility option (`darkness` is the pulsing light factor, which is 0 for half of each beat). Only a pack whose files name `full_lightmap` or `darkness_factor` has this field. |
| `jitter` | `vec2<f32>` | 848 | This frame's sub-pixel offset of the world, added to clip `xy / w` (y up): the offset `projection` leaves out. Rebuilding a point from the depth subtracts it before `projection_inverse` (`vec4<f32>(ndc.xy - frame.jitter, depth, 1.0)`); projecting a point to sample what the world drew this frame adds it to `xy / w` after `projection`. `(0, 0)` while the world isn't jittered. Only a pack whose files name `jitter` or `previous_jitter` has this field. |
| `previous_jitter` | `vec2<f32>` | 856 | Last frame's `jitter`: reprojecting a `keep = "view"` resource adds it to `xy / w` after `previous_view_projection`. `(0, 0)` where `previous_view_projection` is this frame's (the first frame, after a pause or a reset) and while the world isn't jittered. Only a pack whose files name `jitter` or `previous_jitter` has this field. |
| `camera_block` | `vec3<i32>` | 864 | The block the camera is in: `floor(camera_position)` as integers, exact at any distance from the origin. World-anchored noise takes `camera_block` and `camera_fraction` apart (wrapping the block by the noise's period first) instead of `camera_position`, whose float loses steps far out. Only a pack whose files name one of `camera_block`, `camera_fraction`, `has_skylight`, `has_ceiling`, `min_y`, `world_height` or `logical_height` has them. |
| `has_skylight` | `u32` | 876 | 1 when the dimension has sky light (the Overworld's), else 0 (the Nether's or the End's). |
| `camera_fraction` | `vec3<f32>` | 880 | The camera's place in its block, 0..1 each (`camera_position - floor(camera_position)`). |
| `has_ceiling` | `u32` | 892 | 1 when the dimension has a bedrock ceiling (the Nether's), else 0. |
| `min_y` | `i32` | 896 | The dimension's lowest block y. |
| `world_height` | `i32` | 900 | How many blocks tall the dimension is, from `min_y`. |
| `logical_height` | `i32` | 904 | How tall the dimension is for portals and chorus fruit (vanilla's `logical_height`). |
| `end_flash_direction` | `vec3<f32>` | 912 | Unit world-space direction toward the End flash, or zero while there is no flash. |
| `end_flash` | `f32` | 924 | The End flash's strength, from 0 to 1. Zero while there is no flash. |
| `lightning` | `vec4<f32>` | 928 | The nearest active lightning bolt's foot relative to the camera, in world axes. `w` is 1 while a bolt is present. All four components are zero without a bolt. |
| `dynamic_lights` | `array<vec4<f32>, 16>` | 944 | The light-giving items held or dropped and the burning entities nearest the camera while Horizon's dynamic lights are on: xyz the light's camera-relative position in blocks, w its level 1..15 (the light falls off one level per block), nearest first. Entries from `dynamic_light_count` on are zero; all are zero while dynamic lights are off. Only a pack whose files name `dynamic_lights` or `dynamic_light_count` has this field. |
| `dynamic_light_count` | `u32` | 1200 | How many entries of `dynamic_lights` are set, 0..16. Only a pack whose files name `dynamic_lights` or `dynamic_light_count` has this field. |
| `boss_battle` | `u32` | 1216 | Which boss bar shows: 0 none, 1 the ender dragon, 2 the Wither, 3 a raid, 4 another. Mapped from Horizon's boss bar classification (`BossOverlay::boss_battle`: dragon over wither over raid over other). Only a pack whose files name `boss_battle` has this field. |
| `health` | `f32` | 1232 | The player's health over `max_health`, 0..1; -1 in creative and spectator. Only a pack whose files name one of the player state fields (`PLAYER_FIELDS`) has them. |
| `max_health` | `f32` | 1236 | The player's maximum health (vanilla's `minecraft:max_health` attribute); -1 in creative and spectator. |
| `food` | `f32` | 1240 | The player's food level over 20, 0..1; -1 in creative and spectator. |
| `air` | `f32` | 1244 | The player's air supply over 300 ticks, 0..1; -1 in creative and spectator. |
| `armor` | `f32` | 1248 | The player's armor over 50 points, 0..1; -1 in creative and spectator. |
| `mood` | `f32` | 1252 | The player's cave mood, 0..1 (`BiomeAmbientSoundsHandler`'s moodiness). |
| `is_hurt` | `u32` | 1256 | 1 while the player's hurt animation is playing, else 0. |
| `is_burning` | `u32` | 1260 | 1 while the player is on fire (and not a spectator), else 0. |
| `is_sneaking` | `u32` | 1264 | 1 while the player is crouching, else 0. |
| `is_sprinting` | `u32` | 1268 | 1 while the player is sprinting, else 0. |
| `is_swimming` | `u32` | 1272 | 1 while the player is in the swimming animation, else 0. |
| `is_gliding` | `u32` | 1276 | 1 while the player is gliding with elytra, else 0. |
| `is_spectator` | `u32` | 1280 | 1 while the player is in spectator mode, else 0. |
| `is_invisible` | `u32` | 1284 | 1 while the player is invisible (spectators count as invisible), else 0. |
| `is_riding` | `u32` | 1288 | 1 while the player is riding an entity, else 0. |
| `is_on_ground` | `u32` | 1292 | 1 while the player is on the ground, else 0. |
| `right_handed` | `u32` | 1296 | 1 when the Main Hand option is right, else 0. |
| `first_person` | `u32` | 1300 | 1 in the first-person camera view, else 0. |
| `held_item` | `vec2<u32>` | 1312 | The `[[entity_materials]]` ids of the items held in the main hand (x) and off hand (y), 1..65535, from the pack's first entry whose `items` name them; 0 where a hand is empty or no entry names its item. Only a pack whose files name `held_item` has this field. |
| `selected_block` | `vec4<f32>` | 1328 | The selected block's corner relative to the camera, in world axes. `w` is 1 when a block is selected, and the entire vector is zero otherwise. |
| `selected_block_material` | `u32` | 1344 | The pack's material ID for the selected block's particle sprite, or 0 if unassigned or no block is selected. |
| `biome_key` | `u32` | 1360 | The pack's key for the biome at the camera (`[[biomes]]`): the `key` of the first entry naming that biome, 0 when none matches or the camera's chunk isn't loaded. Only a pack with `[[biomes]]` has this field. |
| `has_float_atomics` | `u32` | 1364 | 1 where the GPU adds to an `atomic<f32>` buffer in one instruction (Vulkan and Metal, where the GPU has it), 0 where `<name>_add` is a compare-and-swap loop, slow where many invocations add to one element. Only a pack with an `atomic<f32>` buffer has this field. |
| `held_light` | `vec2<u32>` | 1368 | Light levels of the main-hand (x) and off-hand (y) items, 0..15. Empty hands and unlit items give 0. Independent of dynamic lights and material mappings. Only a pack whose files name `held_light` has this field. |
| `camera_minus_eye` | `vec3<f32>` | 1376 | Camera position minus the view entity's eye position in world axes, in blocks. Declared when a pack names `camera_minus_eye` or `cloud_height`. |
| `cloud_height` | `f32` | 1388 | The dimension's cloud height at the camera, in blocks, even without visible clouds. Declared when a pack names `camera_minus_eye` or `cloud_height`. |

## Anti-aliasing

While a pack's `[[post]]` chain draws the frame, the player's anti-aliasing settings do not run: `taa`, `fxaa`
and `upscaling` in `horizon-graphics.txt` have no effect, and the frame's projection is not jittered unless the
pack asks (`[frame] jitter`), because the last post pass draws the picture itself and Horizon's own resolve, which
does TAA, FXAA and TAA upscaling, is the step it replaces. The world is still rendered at `resolutionScale` before the pack reads it.
A pack that asks for it with `[frame] antialiasing = "engine"` gets the player's TAA and upscaling back, after its chain.

A pack that wants smooth edges draws them itself, in a post pass: a spatial filter (FXAA, SMAA and the like) works on
`previous` as it is. A temporal pass cannot do what TAA does here, even though a kept resource and
`frame.previous_view_projection` give it the last frame: nothing moves the camera by a fraction of a texel from one
frame to the next, so a still camera gives it the same picture twice and there is no sub-pixel detail to gather.
`[frame] jitter` gives it that motion: TAA's offset, in `frame.jitter`.

A pack without `[[post]]` whose frame holds gamma light (not `blend = "linear"` on the float frame) gets the
player's FXAA or TAA: with `fxaa` or `taa` on, Horizon anti-aliases the world, FXAA at its size, in the frame's
encoding, before the pack's `[tonemap]` (or Horizon's curve) reads it. TAA jitters the world's projection by
`frame.jitter`, and its history starts over when the pack is loaded or rebuilt and when the display's values
change. Where the pack has no `[tonemap]`, or one that never reads `previous`, TAA upscaling applies too: the world
draws at the `upscaling` ratio's share of the scaled window, and TAA rebuilds it at the scaled window's size, then
sharpens it there, in the frame's encoding, before the decode and the tone curve. `frame.resolution` stays the size
the world draws at, and the tonemap's `input.color` samples the picture TAA rebuilt. A `[tonemap]` that reads
`previous` keeps the picture at the world's size: TAA runs for it without its upscaling and sharpening. Either way
`resolutionScale` still reaches the window through the tone curve's read. Under any other pack TAA is off.

A pack must never write an infinite value into the world's frame: TAA's history would carry it.

Without a pack the settings apply as the player set them.

## Options

Each `[[options]]` entry sets the WGSL `override` of the same name when the pipelines are built:

| `type` | Keys | The `override` |
| --- | --- | --- |
| `bool` | `default` | `override <id>: bool` |
| `float` | `default`, `min`, `max`, `step` | `override <id>: f32` |
| `int` | `default`, `min`, `max` | `override <id>: i32` |
| `choice` | `values`, `default` (one of them) | `override <id>: u32`, the value's index |

## Limits

- 40 post passes, 1024 options, `budget.gpu_ms` up to 16.
- Post targets: 16 `output`s, and 6 render-size `rgba16float` textures of memory with the
  R-relative kept textures: an `output` takes its `scale`², an R-relative kept texture its two
  versions at their size, `2 × scale² × bytes a texel / 8` (`rgba16float` at scale 0.5 takes 0.5, `r32uint` at
  scale 1 takes 1, `rgba32float` at scale 1 takes 4).
- The device: each pass binds the earlier `output`s beside the frame's textures, so a device's sampled textures a
  stage can refuse a chain the check passes (sixteen `output`s and the final pass take 23 where a device may give
  16); the game then refuses the pack with the device's error.
- 256 KiB per WGSL file, 8 MiB per pack, besides 64 MiB of `[[resource]]` files.
- Per stage: 24000 naga expressions over all its functions, 64 texture reads (samples,
  gathers and loads, the prelude's included).
- The stage limits count the written shader. `horizon-shader check` also estimates work per pack function after
  expanding calls and loops. It warns when that estimate exceeds the same counts or a loop has no proven bound.
  Warnings appear separately in `--json` output and do not prevent loading or publishing an API 0.2 pack.
  Sequential loops add, nested loops multiply and branches count the more expensive path. The estimate counts
  one pass through Horizon's device-dependent ray traversal and atomic retry loops.

## The check

A pack runs only after it passes `horizon_shader_api::check` (the game when it loads a pack, the launcher before it
installs one, the registry's CI): each stage is parsed and validated by naga, checked against its signature and
the rules above, and translated for Vulkan (SPIR-V), Metal and DirectX 12 (HLSL) with its options at their
defaults, minimums and maximums. Every option must be an `override` of its type in some stage unless it is read by
`[shadow]`'s `resolution_option`, `distance_option` or `entities_option`, `[reflection]`'s `scale_option`,
`[sky]`'s `moon_period_option` or `sun_path_rotation_option`, or the `option` of a `[[post]]`, `[[before_world]]`
or `[[resource]]` entry.
An `override` without a matching option needs a default.

A compute pass that writes an `atomic<f32>` buffer is parsed and validated once more as built on the GPU's float
atomics. The check doesn't translate that build: only `x_add`, `x_load` and `x_store`, which are Horizon's, differ
from the one it translates.

## Tables and constants

On Vulkan, a read of a module-level `const` array with an index known only at run time first stores the whole array
to a temporary, again on each turn of a loop, which can cost milliseconds a frame. Declare such a table
`var<private> NAME: array<T, N> = array<T, N>(...);`, above all where a loop reads it; a constant index avoids the
store either way.

In a material, vertex or entity stage, the game can refuse some uses of a `let` bound to a constant vector, matrix or
struct whose components a later statement reads (`let named = TABLE[1];`, then `max(named.x, named.y)`) when it builds
the pipeline ("... can't be introduced - it's already in scope"). It is a naga limitation (gfx-rs/wgpu#7793, #9002)
that may go away. Write `const named = TABLE[1];` or `var named = TABLE[1];` instead, or read `TABLE[1].x` in place.

## Written ray calls

On Vulkan, a driver can build the ray traversal anew for every place a stage's code calls a function that traces
(`trace` and its kin, or a function of yours that calls them), and each such place can then cost time on every
pixel, whether the pixel takes it or not. On an RTX 5070 Ti at 2560x1440, twelve more written calls that no
pixel took added 0.6 to 1.5 ms a frame, more the more the called function traces (0.05 to 0.13 ms a call), and
putting the one ray call inside a loop that ran once added 0.3 to 0.5 ms over the bare call. Write the call once
and choose its arguments before it (the origin, the direction, the layers, the distance) instead of writing it
in each branch.
