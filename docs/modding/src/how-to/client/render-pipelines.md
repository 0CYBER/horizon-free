# Drawing with your own render pipeline

Draw world quads with your own fragment shader. Register a `RenderPipeline`, resolve
its handle, and submit quads through a `WorldDrawContext`. This is the restricted
counterpart of NeoForge's `RegisterRenderPipelinesEvent`: you supply the fragment
stage; the game fixes the vertex stage, primitive type and bindings.

## 1. Write the shader

Put a WGSL file at `assets/<namespace>/shaders/pipeline/<path>.wgsl`. It defines one function:

```wgsl
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let pulse = 1.0 + sin(frame.time * 4.0);
    return vec4(input.color.rgb * pulse, input.color.a * (1.0 - input.uv.y));
}
```

The game puts this before your file:

| Name | Type | Meaning |
| --- | --- | --- |
| `input.uv` | `vec2<f32>` | The quad's texture coordinate at this fragment, as its corners gave it. |
| `input.color` | `vec4<f32>` | The quad's colour in linear light; alpha is coverage. |
| `input.position` | `vec3<f32>` | This point in blocks, relative to the camera. |
| `input.pixel` | `vec2<f32>` | This fragment's pixel in the world picture, from the top left; a pixel's centre is at `.5`. |
| `input.screen` | `vec2<f32>` | This fragment's place in the view: -1 to 1 from left to right and from bottom to top. |
| `input.front_facing` | `bool` | Whether this is the quad's front: its corners run top left, bottom left, bottom right, top right as seen. |
| `frame.time` | `f32` | Seconds of game time, smooth between ticks, wrapping to 0 every hour. |
| `frame.viewport` | `vec2<f32>` | The world picture's size in pixels. |
| `frame.eye` | `vec3<f32>` | Where the view's rays start, in blocks relative to the camera: the camera, moved a little by the view bob. A fragment's ray runs from here through `input.position`. |

The function reads and returns linear light: 1.0 is paper white, and more is brighter where the frame can hold it. The
alpha you return is coverage. The game supplies the vertex stage, the bindings and the conversion
to the frame, so a file that declares a binding or an entry point is refused. Names that start with
`horizon_` belong to the game.

## 2. Register the pipeline

```rust,ignore
fn register_render_pipelines(
    &self,
    _context: &RegistrationContext,
    event: &mut RegisterRenderPipelinesEvent<'_>,
) {
    event.pipelines.push(RenderPipeline::new(
        Identifier::parse("example:glow").unwrap(), // the pipeline's id
        Identifier::parse("example:glow").unwrap(), // assets/example/shaders/pipeline/glow.wgsl
        PipelineBlend::Additive,
        WorldDepth::Tested,
    ));
}
```

`PipelineBlend::Translucent` lays the result over the frame by its alpha, and `Additive` adds it,
scaled by its alpha. `WorldDepth::Tested` hides the quads behind nearer world surfaces, and
`ThroughWalls` draws them over everything. A pipeline writes depth only when it asks to
([Writing depth](#writing-depth)).

Append to `event.pipelines` without changing earlier registrations. Changing or removing one
invalidates your batch. Each new id must be in a namespace your mod owns. There is no per-mod
pipeline count cap. A registration with an unowned namespace or a duplicate id is logged with
the mod's id and dropped.

### Required or optional

A pipeline is required unless you register it with `.optional()`, as NeoForge's `registerPipeline`
and `registerOptionalPipeline` are:

```rust,ignore
event.pipelines.push(
    RenderPipeline::new(id, fragment, PipelineBlend::Translucent, WorldDepth::Tested).optional(),
);
```

| Policy | When a resource load cannot build it |
| --- | --- |
| Required (`RenderPipeline::new`) | The load fails with a message naming each required pipeline and why. At startup the game does not start. A resource reload fails and keeps the previous resources, so handles from before it still draw; then, as vanilla does with any failed reload, the selected resource packs are dropped and the reload runs again. |
| Optional (`.optional()`) | The log has one line naming the pipeline and why. It resolves to `RenderPipelineError::Invalid`, and every other pipeline builds and draws. |

A load cannot build a pipeline when its shader file is missing, the file is refused, or the GPU
rejects the shader. The game never panics over a pipeline's shader.

## 3. Resolve and draw

```rust,ignore
fn client_setup(&self, host: &mut dyn ClientHost, _event: &mut ClientSetupEvent) {
    let id = Identifier::parse("example:glow").unwrap();
    *self.glow.lock().unwrap() = host.render_assets().render_pipeline(&id).ok();
}

fn submit_custom_geometry(&self, _host: &dyn ClientHost, event: &mut SubmitCustomGeometryEvent<'_>) {
    let Some(glow) = *self.glow.lock().unwrap() else { return };
    let quad = PipelineQuad::spanning(corners, 0xFFFF_C040);
    if let Err(error) = event.draw.pipeline_quads(glow, &[quad]) {
        log::warn!("glow not drawn: {error:?}");
    }
}
```

Resolve again in `client_resources_reloaded`: every resource reload builds the pipelines again
from the new resources, so a resource pack can replace your shader, and a handle from before the
reload answers `Stale`.

| Error | When |
| --- | --- |
| `RenderPipelineError::Unknown` | No mod registered that id. |
| `RenderPipelineError::Invalid` | The pipeline is optional and its shader file is missing, was refused or was rejected by the GPU. The log has a line `render pipeline <id> from mod <owner> refused: <file>: <reason>`, with the file's line number for a syntax or type error, or `render pipeline <id> from mod <owner> refused by the GPU: <reason>`. |
| `RenderPipelineError::Stale` | The handle is from before a resource reload. |
| `PipelineDrawError::NonFinite` | A corner or texture coordinate is not finite, or a camera-relative coordinate overflows `f32`. |
| `PipelineDrawError::CapacityExceeded` | The view's 4,096 quads, shared with `WorldDrawContext::quads`, are used up; or a buffer write would pass what the view may write into it ([Your own data](#your-own-data)). |
| `PipelineDrawError::BufferRange` | A buffer write names no buffer, reaches past its end, or has an offset or length that isn't a multiple of 4. |

A refused batch draws nothing. An `Invalid` pipeline never stops the game from starting; a required
pipeline that cannot be built does.

## What a pipeline draws, and when

`pipeline_quads` and `pipeline_screen` work wherever a `WorldDrawContext` is given:
`submit_custom_geometry` and each `render_level_stage`. In a direct draw, pipeline quads follow
that stage's plain quads and lines, in the order submitted. Under a `shaders/` pack that draws
into blendable `colortex0` with scene depth, a linked program draws at its pack slot. Unlinked
WGSL quads draw at their stage into the same targets. `AfterLevel` draws over the finished pack
picture instead.

## Depth bias for decals

A decal on a block face can flicker or disappear as its depth rounds to the far side of the
face. A small polygon offset keeps the vertices in place.

```rust,ignore
let decal = RenderPipeline::new(id, fragment, PipelineBlend::Translucent, WorldDepth::Tested)
    .depth_bias(PipelineDepthBias::new(-1.0, -10).unwrap());
```

Use OpenGL `glPolygonOffset(factor, units)` order and conventional depth (near = 0).
`factor` multiplies the maximum absolute depth slope per pixel. `units` adds a whole number
of device-dependent depth steps. Negative pulls toward the camera, positive pushes
away. Horizon reverses both signs on reversed-depth targets, so this example corresponds to
vanilla's reversed-depth `DepthStencilState` scale `1.0` and constant `10`. The constructor
returns `None` for a non-finite factor or `i32::MIN` units, which cannot be reversed.

Omit the call to keep the selected program's offset. Most programs have none. A linked
`gbuffers_damagedblock` pulls forward. `.depth_bias(PipelineDepthBias::default())` explicitly
sets both values to zero, overriding even that offset. Bias applies to rasterized depth before the
test. The comparison and depth write setting stay the same. A shader that returns an explicit
depth (including `PipelineSurface`) replaces that rasterized depth.

## Drawing over the whole view

For an effect that covers the view (fog, a sky layer, a cloud or volume the shader marches through),
draw the pipeline once over the whole view in place of placing quads:

```rust,ignore
event.draw.pipeline_screen(clouds)?;
```

It draws at the current stage, in the order submitted among that stage's pipeline quads, and
counts as one quad of the view's 4,096. The quad lies just past the view's near plane: the far plane never
cuts it, however far the shader reaches, and it is in front of everything the world draws, so it passes
`WorldDepth::Tested`'s test and the shader decides where the world stops it. Only a depth-writing
pipeline's surface nearer than that, within a thousandth of the near plane's 0.05 blocks, would
hide it; a pipeline registered `WorldDepth::ThroughWalls` draws over every pixel. Its
`pipeline_fragment` gets:

| Field | Value |
| --- | --- |
| `position` | A point on the pixel's ray just past the near plane, in blocks relative to the camera: `normalize(input.position - frame.eye)` is the ray's direction. |
| `uv` | 0 to 1 across the view, from the top left. |
| `color` | White. |
| `pixel`, `screen` | As for a quad. |

```wgsl
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let ray = normalize(input.position - frame.eye);
    // A cloud layer at 6000 blocks up, stopped by the terrain in front of it.
    let along = (6000.0 - camera_height - frame.eye.y) / ray.y; // the mod's own camera height, from a buffer
    if ray.y <= 0.0 || along > pipeline_scene_distance(input) {
        discard;
    }
    return vec4(vec3(1.0), 0.6);
}
```

With [`reads_scene_depth`](#reading-the-scene-depth) the shader stops its rays at the terrain. A
pipeline that [writes depth](#writing-depth) can draw over the view too; the point it returns must
still lie within the view's depth range, or that fragment draws nothing.

## Shading the hand

A pipeline can also shade vanilla's own first-person geometry. In `render_hand`, name it for the hand
the hook is asked about:

```rust,ignore
fn render_hand(&self, _host: &dyn ClientHost, event: &mut RenderHandEvent<'_, '_>) -> Flow {
    if let Some(tint) = *self.tint.lock().unwrap()
        && let Err(error) = event.draw.shade_hand(tint)
    {
        log::warn!("hand not shaded: {error:?}");
    }
    Flow::Continue
}
```

```wgsl
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4(input.color.rgb * vec3(1.0, 0.35, 0.35), input.color.a);
}
```

It shades that hand's default arm, item and map, not what a mod draws with the same context. The
function is given `color` (vanilla's colour, with its tint, light and glint), `texel` and `light`, and
its result takes vanilla's colour's place. The hand keeps its own depth and blending, whatever the
pipeline registered, and there is no `position` (zero) or `frame.eye`. The pipeline must be a WGSL one
with no texture, scene depth, buffers or depth writes; otherwise the call answers `Invalid`, as it does
outside `render_hand`. The last call in a hook wins, and the hook names it again each frame.

A `discard` here cuts a real hole: that fragment leaves no depth either, so a later part of the hand
behind it can show through.

**Under a shader pack** the call is accepted and not applied: the pack shades the hand itself, so the
hand looks as it would without the mod.

## Your own data

A pipeline can read buffers of the mod's own data: the shapes a ray marcher traces, a grid of
densities, the state of each thing it draws. Name each buffer and give its size in bytes when you
register the pipeline:

```rust,ignore
event.pipelines.push(
    RenderPipeline::new(id.clone(), id, PipelineBlend::Translucent, WorldDepth::Tested)
        .reads_buffer("blasts", 256)
        .optional(),
);
```

The shader reads it by that name as an `array<vec4<f32>>`; `bitcast` a component for integers:

```wgsl
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let blast = blasts[0];
    let count = bitcast<u32>(blasts[arrayLength(&blasts) - 1u].w);
    return vec4(blast.rgb, f32(count) * 0.1);
}
```

Write it from any hook that is given a `WorldDrawContext`, by the buffer's place among the
pipeline's (the first is 0) and a byte offset:

```rust,ignore
let data: [[f32; 4]; 4] = blasts_this_frame();
draw.write_pipeline_buffer(pipeline, 0, 0, bytemuck::cast_slice(&data))?;
```

A buffer starts as zeros and keeps what you wrote, across frames and resource reloads: write only
what changes. Every write of a frame lands before its first draw, in the order written.

| Limit | Value |
| --- | --- |
| Buffers per pipeline | 4 |
| Size of one buffer | 16 bytes to 16 MiB, in steps of 16 |
| A mod's buffers together | 64 MiB |
| Written into one buffer per view | its size |
| Offset and length of a write | multiples of 4 |

A buffer's name starts with a letter and has only letters, digits and `_`; `frame` and names
starting with `horizon_`, `pipeline_` or `Pipeline` are the game's. A registration past these
limits is logged with its mod and dropped. A write is refused whole: `PipelineDrawError::BufferRange`
for no buffer at that place, a range past its end or an offset or length that isn't a multiple of
4, and `PipelineDrawError::CapacityExceeded` past what the view may write into it.

Some GPUs, old ones through OpenGL, can't read buffers in a fragment shader. There a pipeline with
buffers is refused as the GPU refuses a shader, so register it `.optional()` unless the mod can't
run without it.

## Reading the scene depth

A pipeline can read how far the opaque world is at its pixel: for shapes it traces itself (a ray
marched cloud or volume, a surface found inside a proxy box) and for decals laid on the terrain.
Ask for it when you register the pipeline:

```rust,ignore
event.pipelines.push(
    RenderPipeline::new(id.clone(), id, PipelineBlend::Translucent, WorldDepth::Tested)
        .reads_scene_depth(),
);
```

The shader then has three more functions, each reading the scene behind the fragment it is given
(`input`):

| Function | Returns |
| --- | --- |
| `pipeline_scene_depth(input)` | The depth buffer's value there: reversed, so nearer is greater, and `0.0` where nothing opaque is (the sky). |
| `pipeline_scene_position(input)` | The opaque surface there, in blocks relative to the camera. Over the sky, the point where the view's depth range ends. |
| `pipeline_scene_distance(input)` | How far that surface is along the fragment's ray from `frame.eye`, in blocks, and `3.0e38` over the sky. |

```wgsl
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    // How much of the ray through this fragment runs before the terrain stops it.
    let to_terrain = pipeline_scene_distance(input) - distance(input.position, frame.eye);
    return vec4(input.color.rgb, input.color.a * clamp(to_terrain / 8.0, 0.0, 1.0));
}
```

The depth is the opaque world only: solid and cutout terrain, as the frame holds it after them
(`AfterOpaqueBlocks`). The game copies it once a frame at that point, and only when a pipeline that
reads it has quads queued. Pipeline quads at `AfterSky` read sky everywhere; from
`AfterOpaqueBlocks` on, every stage reads the same copy, so neither translucent terrain, entities,
particles nor pipeline quads from `AfterOpaqueBlocks` on are in it. The one exception is a pipeline
that [writes depth](#writing-depth) at `AfterSky`: what it wrote is part of the world's depth before
the terrain draws, so the copy holds it. Under a shader pack that draws the terrain itself, there is
no such point in the frame and the depth reads as sky. On a frame where the GPU has no room for the
copy, the depth also reads as sky everywhere, and the game tries again on the next frame.

The depth is read at the fragment's own pixel, at the world's draw resolution, and the position
and distance come from the same jittered projection the world is drawn with, so a traced surface
meets the terrain without a seam under any render scale or anti-aliasing.

## Your own data

A pipeline can read buffers of the mod's own data: the shapes a ray marcher traces, a grid of
densities, the state of each thing it draws. Name each buffer and give its size in bytes when you
register the pipeline:

```rust,ignore
event.pipelines.push(
    RenderPipeline::new(id.clone(), id, PipelineBlend::Translucent, WorldDepth::Tested)
        .reads_buffer("blasts", 256)
        .optional(),
);
```

The shader reads it by that name as an `array<vec4<f32>>`; `bitcast` a component for integers:

```wgsl
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let blast = blasts[0];
    let count = bitcast<u32>(blasts[arrayLength(&blasts) - 1u].w);
    return vec4(blast.rgb, f32(count) * 0.1);
}
```

Write it from any hook that is given a `WorldDrawContext`, by the buffer's place among the
pipeline's (the first is 0) and a byte offset:

```rust,ignore
let data: [[f32; 4]; 4] = blasts_this_frame();
draw.write_pipeline_buffer(pipeline, 0, 0, bytemuck::cast_slice(&data))?;
```

A buffer starts as zeros and keeps what you wrote, across frames and resource reloads: write only
what changes. Every write of a frame lands before its first draw, in the order written.

| Limit | Value |
| --- | --- |
| Buffers per pipeline | 4 |
| Size of one buffer | 16 bytes to 16 MiB, in steps of 16 |
| A mod's buffers together | 64 MiB |
| Written into one buffer per view | its size |
| Offset and length of a write | multiples of 4 |

A buffer's name starts with a letter and has only letters, digits and `_`; `frame` and names
starting with `horizon_`, `pipeline_` or `Pipeline` are the game's. A registration past these
limits is logged with its mod and dropped. A write is refused whole: `PipelineDrawError::BufferRange`
for no buffer at that place, a range past its end or an offset or length that isn't a multiple of
4, and `PipelineDrawError::CapacityExceeded` past what the view may write into it.

Some GPUs, old ones through OpenGL, can't read buffers in a fragment shader. There a pipeline with
buffers is refused as the GPU refuses a shader, so register it `.optional()` unless the mod can't
run without it.

## Reading the scene depth

A pipeline can read how far the opaque world is at its pixel: for shapes it traces itself (a ray
marched cloud or volume, a surface found inside a proxy box) and for decals laid on the terrain.
Ask for it when you register the pipeline:

```rust,ignore
event.pipelines.push(
    RenderPipeline::new(id.clone(), id, PipelineBlend::Translucent, WorldDepth::Tested)
        .reads_scene_depth(),
);
```

The shader then has three more functions, each reading the scene behind the fragment it is given
(`input`):

| Function | Returns |
| --- | --- |
| `pipeline_scene_depth(input)` | The depth buffer's value there: reversed, so nearer is greater, and `0.0` where nothing opaque is (the sky). |
| `pipeline_scene_position(input)` | The opaque surface there, in blocks relative to the camera. Over the sky, the point where the view's depth range ends. |
| `pipeline_scene_distance(input)` | How far that surface is along the fragment's ray from `frame.eye`, in blocks, and `3.0e38` over the sky. |

```wgsl
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    // How much of the ray through this fragment runs before the terrain stops it.
    let to_terrain = pipeline_scene_distance(input) - distance(input.position, frame.eye);
    return vec4(input.color.rgb, input.color.a * clamp(to_terrain / 8.0, 0.0, 1.0));
}
```

The depth is the opaque world only: solid and cutout terrain, as the frame holds it after them
(`AfterOpaqueBlocks`). The game copies it once a frame at that point, and only when a pipeline that
reads it has quads queued. Pipeline quads at `AfterSky` read sky everywhere; from
`AfterOpaqueBlocks` on, every stage reads the same copy, so neither translucent terrain, entities,
particles nor pipeline quads from `AfterOpaqueBlocks` on are in it. The one exception is a pipeline
that [writes depth](#writing-depth) at `AfterSky`: what it wrote is part of the world's depth before
the terrain draws, so the copy holds it. Under a shader pack that draws the terrain itself, there is
no such point in the frame and the depth reads as sky. On a frame where the GPU has no room for the
copy, the depth also reads as sky everywhere, and the game tries again on the next frame.

The depth is read at the fragment's own pixel, at the world's draw resolution, and the position
and distance come from the same jittered projection the world is drawn with, so a traced surface
meets the terrain without a seam under any render scale or anti-aliasing.

## Sampling a texture

A pipeline can sample one texture (vanilla's `Sampler0`). Name it when you register the pipeline:

```rust,ignore
event.pipelines.push(
    RenderPipeline::new(id.clone(), id, PipelineBlend::Additive, WorldDepth::Tested)
        .textured(PipelineTexture::Sprite(Identifier::parse("example:block/charge").unwrap())),
);
```

`PipelineTexture::Sprite(id)` names a sprite of the block or item atlas by its texture id:
`example:block/charge` is `assets/example/textures/block/charge.png` as the `minecraft:blocks`
atlas holds it, `minecraft:item/diamond` an item sprite. An animated sprite animates. A pipeline
always samples a rectangle of the atlas, never a texture of its own. A texture file of your mod's
own, packed into the runtime atlas's slot pool (arismoko/horizon#4438) and drawn the same way, follows once that
pool exists.

The shader then has one more function:

```wgsl
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    // The texture in linear light, tinted by the quad's colour, as vanilla's position_tex_color does.
    return pipeline_texture(input.uv) * input.color;
}
```

`pipeline_texture(uv)` maps the fraction of `uv` into the sprite's own rectangle (`uv` 0 to 1
spans it once; beyond that, negative values too, it repeats) and loads one texel by integer
coordinates at mip level 0: nearest, unfiltered, so no texel of a neighbouring sprite can enter,
even at the far edge. It returns the texel in linear light with its alpha. `input.uv` is still
what the quad's corners gave, so the quads you already draw keep their coordinates.

A texture is part of the pipeline, so it is checked when the pipeline is built, at startup and on
each reload. A refused texture is named by `PipelineTextureError` and refuses the pipeline as a
missing shader does: a required one fails the load, and an optional one is logged with the named
cause and resolves to `Invalid`:

| Cause | When |
| --- | --- |
| `NoSuchSprite` | Neither the block nor the item atlas has the sprite (`… refused by the GPU: its texture sprite <name>: NoSuchSprite: …`) |
| `NotASpriteKey` | The id names a file (a `textures/` path or a `.png` name), not a sprite key |
| `NoSuchTextureFile`, `OverCap`, `Undecodable`, `NoSlot` | Texture files, once the slot pool exists: missing, over 1024 x 1024, not an image, or no slot within the mod's budget of 16 images and 4 MiB |

A pipeline without `.textured(…)` has no `pipeline_texture`: its file is refused with a note
naming `RenderPipeline::textured`.

A pipeline cannot take values of its own from the mod, sample more than one texture, or replace the
vertex stage.

## Writing depth

A pipeline can write depth as solid geometry does, so what draws after it (entities, translucent
terrain, particles, weather) is hidden behind it or blends over it. This is for a surface the
shader finds itself: a ray marched shape, a voxel or organic surface traced inside a proxy box.
Ask for it when you register the pipeline, which must test depth:

```rust,ignore
event.pipelines.push(
    RenderPipeline::new(id.clone(), id, PipelineBlend::Translucent, WorldDepth::Tested)
        .writes_depth()
        .reads_scene_depth(),
);
```

Its `pipeline_fragment` then returns a `PipelineSurface` in place of a colour:

| Field | Type | Meaning |
| --- | --- | --- |
| `color` | `vec4<f32>` | The surface's colour in linear light; alpha is coverage. |
| `position` | `vec3<f32>` | Where the surface is, in blocks relative to the camera. |

```wgsl
fn pipeline_fragment(input: PipelineInput) -> PipelineSurface {
    // The fragment's ray, from where the view's rays start.
    let ray = normalize(input.position - frame.eye);
    let hit = trace(frame.eye, ray, pipeline_scene_distance(input)); // the mod's own: < 0 for a miss
    if hit < 0.0 {
        discard;
    }
    let surface = frame.eye + ray * hit;
    return PipelineSurface(vec4(shade(surface), 1.0), surface);
}
```

The game writes the depth of `position` as the world's own view projects it, with its jitter, so
the surface meets the terrain and later draws without a seam; a mod never handles the depth
buffer's reversed values. A fragment whose `position` is behind the camera, nearer than the view's
near plane or not finite draws nothing, and `discard` draws nothing too. The depth is tested
against what is already drawn, then written: two traced surfaces hide each other as solid blocks
do. Writing depth turns off the GPU's early depth test for the pipeline's fragments, so keep its
quads to the parts of the view the surface can cover.

The scene depth a pipeline reads is copied before any pipeline draws at `AfterOpaqueBlocks`, so it
holds no depth written from that stage on (what a pipeline wrote at `AfterSky` is in it, under
the terrain). A registration with `writes_depth` and
`WorldDepth::ThroughWalls` is logged with its mod and dropped, and a file whose
`pipeline_fragment` returns a colour is refused with a note naming `PipelineSurface`.

## Frame generation

A native mod can make the frames shown between two real ones, with a vendor's library or shaders of its
own. Horizon keeps the window, the pace and the count; the mod only fills pictures. It replaces two
functions of `mod_render::render`, both or neither:

- `native_frame_generation_request` runs at the start of each frame. `FrameGenerationRequest::make(n)`
  asks for `n` frames before this one, up to `MAX_MADE_FRAMES`; the count may change from frame to frame.
  Not calling it (or `make(0)`) costs nothing: the frame goes to the window directly, and the player's own
  Frame Generation setting applies as without the mod.
- `native_frame_generation` runs once the frame is drawn, hand and HUD included. It writes every one of
  `NativeFrameGeneration::made`, in the order they are shown, then calls `mark_handled()`.

Where a mod asks for frames, Horizon's own generator neither runs nor allocates anything. Without the
video memory for them, the mod is not asked again until the window's size or output changes, and the
player's own setting applies meanwhile.

| `NativeFrameGeneration` | |
| --- | --- |
| `frame`, `world` | the finished frame, and the same before the hand, screen effects and HUD; `size`, 8 bits, gamma-encoded |
| `depth`, `motion` | the world's depth (reversed-Z) and per-pixel motion to the last frame, entities included; `render_size` |
| `made` | the pictures to write, as many as asked for; storage textures where the device can |
| `projection`, `view_proj`, `reproject`, `camera`, `near`, `far`, `fov_y` | the camera, without jitter |
| `jitter_clip` | the jitter this frame was drawn with, zero without TAA |
| `reset` | nothing links this frame to the last: start a new history; what is made is not shown |

Record commands into `encoder`. Raw backend commands go in an encoder of the mod's own, handed over with
`insert`; never call `queue.submit`. The views stay alive until the graphics card is done with the frame.
Nothing is asked on the title screen, over a menu that blurs the world, under a `shaders/` pack's own
post passes, with HDR output, or while a mod bends the world.

```rust,ignore
fn request(ask: &mut FrameGenerationRequest<'_>) {
    ask.make(1);
}

fn generate(frame: &mut NativeFrameGeneration<'_>) {
    // The simplest generator: the finished frame, shown twice.
    frame.encoder.copy_texture_to_texture(
        frame.frame.texture().as_image_copy(),
        frame.made[0].texture().as_image_copy(),
        frame.made[0].texture().size(),
    );
    frame.mark_handled();
}
```

`HORIZON_FRAMEGEN_DEBUG=generated` shows and screenshots only the made frames. F3 adds the frames reaching
the screen to its first line, and `horizon-ctl` GPU times include the mod's work.

## Celestial sky geometry

Native mods can inject into `mod_render::render::celestial_sky` to add a backdrop such as a nebula
without replacing the vanilla sun, moon or stars. The layer draws in the main Overworld-style sky
after the disc, sunrise and resource-pack sky layers, but before the celestial bodies and terrain.
It does not run when the sky is hidden, on the title screen, in the End sky, or when a shader pack
owns the sky or its celestial pass.

`CelestialSky` supplies the camera-relative `view_proj` (including view effects and jitter) and
`star_angle_degrees`, even when stars are too dim to draw. Positions are camera-relative world
offsets, without subtracting the camera. To follow the stars, rotate offsets first with
`star_rotation()` (`Y(-90°) × X(star_angle)`).

`draw_triangles(sprite, vertices)` takes triangles in either winding, with UVs in `0..=1` across
one `AtlasRegion`. Resolve it from `gui_sprite` at `texture_atlas_stitched` and refresh it on GUI
atlas reload. RGB tint is unlit vanilla gamma (`0..=16`, with 1 at paper white); alpha is coverage
(`0..=1`). The renderer multiplies the texture by the interpolated tint, converts to the frame's
encoding, and blends without writing depth. Float frames retain light above white without applying
the stock sun's HDR lift to the backdrop.

Submissions share 4,096 triangles per frame. An incomplete triangle, an invalid atlas region, or
nonfinite/out-of-range coordinates, UVs or colors refuse the entire submission. Each coordinate
must be in `-512..=512`. The hook exposes neither GPU handles nor a WebAssembly wire form.
