//! Render pipelines mods register (`Hooks::register_render_pipelines`, NeoForge's
//! `RegisterRenderPipelinesEvent`): the registrations, kept once at start, and what each
//! resource load makes of them. A load reads every registered pipeline's fragment file
//! (`assets/<namespace>/shaders/pipeline/<path>.wgsl`), puts Horizon's prelude before it and its
//! entry points after it, and checks the whole shader, so the renderer (`gfx::mod_pipelines`) is
//! only ever handed WGSL that compiles. A required pipeline the load cannot build fails the load;
//! an optional one is logged and left out. A frame reads none of this by name.
//!
//! Colour follows the mod render colour rule (docs/design/mod-api/mod-render-colour.md):
//! the mod's function reads and returns linear light, and the generated entry points convert
//! from the quad's vanilla-space colour and to the frame, which stores vanilla's 2.2 encoding
//! in every format the renderer draws today.
use mod_api::{
    Identifier, PackBinding, PackPassSlot, PackUniformType, PipelineBlend, PipelineBuffer,
    PipelineGeometryClass, PipelineTexture, PipelineTextureError, RenderPipeline,
    RenderPipelineError, RenderPipelineRef, WorldDepth,
};
use naga::valid::{Capabilities, ValidationFlags, Validator};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The folder under each namespace's `shaders` the WGSL fragment files are read from.
const FOLDER: &str = "shaders/pipeline";

/// The folder under each namespace's `shaders` the GLSL core shaders are read from.
const CORE_FOLDER: &str = "shaders/core";

/// Built-in GLSL include for textured mod pipelines (`#include <horizon:pipeline_sprite.glsl>`).
const PIPELINE_SPRITE_INCLUDE: &str = "horizon:shaders/include/pipeline_sprite.glsl";

/// Helper for sampling the pipeline's bound sprite rect inside `Sampler0` (same repeating
/// integer-texel arithmetic as WGSL's `pipeline_texture`).
const PIPELINE_SPRITE_GLSL: &str = "\
#ifndef HORIZON_PIPELINE_SPRITE_GLSL
#define HORIZON_PIPELINE_SPRITE_GLSL
layout(std140) uniform SpriteRect {
    vec4 HorizonSpriteRect;
};
vec4 sampleSprite(vec2 uv) {
    vec2 size = vec2(textureSize(Sampler0, 0));
    vec2 origin = round(HorizonSpriteRect.xy * size);
    vec2 extent = max(round(HorizonSpriteRect.zw * size) - origin, vec2(1.0));
    vec2 local = clamp(floor(fract(uv) * extent), vec2(0.0), extent - vec2(1.0));
    vec4 texel = texelFetch(Sampler0, ivec2(origin + local), 0);
    return vec4(pow(max(texel.rgb, vec3(0.0)), vec3(2.2)), texel.a);
}
#endif
";

/// Vertex glue for vanilla-style GLSL core shaders drawing [`mod_api::PipelineVertexFormat::PositionTexColor`].
const GLSL_GLUE: crate::core_shader::Glue<'static> = crate::core_shader::Glue {
    inputs: &[("Position", "vec3"), ("UV0", "vec2"), ("Color", "vec4")],
    prelude: "layout(location = 0) in vec3 hz_pos;\n\
              layout(location = 1) in vec2 hz_uv;\n\
              layout(location = 2) in vec4 hz_color;",
    setup: "Position = hz_pos; UV0 = hz_uv; Color = vec4(pow(max(hz_color.rgb, vec3(0.0)), vec3(2.2)), hz_color.a);",
    // Horizon's ProjMat already carries wgpu's reversed 0..1 depth (zZeroToOne).
    finish: "",
    vertex_id: "int(gl_VertexIndex)",
};

/// Sanitizes GLSL fragment output for HDR float frames (no negative, NaN or > 65504 colour,
/// coverage clamped to [0, 1]) while keeping light above 1.0 intact (docs/hdr-passes.md).
const GLSL_FRAGMENT_GLUE: crate::core_shader::FragmentGlue<'static> =
    crate::core_shader::FragmentGlue {
        bottom_up: false,
        prelude: "",
        color: "vec4(pow(vec3(\
            hz_color.r > 0.0 ? min(hz_color.r, 65504.0) : 0.0,\
            hz_color.g > 0.0 ? min(hz_color.g, 65504.0) : 0.0,\
            hz_color.b > 0.0 ? min(hz_color.b, 65504.0) : 0.0), vec3(1.0 / 2.2)),\
            clamp(hz_color.a > 0.0 ? hz_color.a : 0.0, 0.0, 1.0)\
        )",
    };

/// The function a pipeline's file defines.
const FUNCTION: &str = "pipeline_fragment";

/// What a pipeline's file can use, before it in the shader. Names starting `horizon_` are the
/// renderer's own.
const PRELUDE_TYPES: &str = "\
// What `pipeline_fragment` is given for each fragment.
struct PipelineInput {
    // The quad's texture coordinate here, as its corners gave it.
    uv: vec2<f32>,
    // The quad's colour in linear light; alpha is coverage.
    color: vec4<f32>,
    // This point in blocks, relative to the camera.
    position: vec3<f32>,
    // This fragment's pixel in the world picture, from the top left; a pixel's centre is at .5.
    pixel: vec2<f32>,
    // This fragment's place in the view: -1 to 1 from left to right and from bottom to top.
    screen: vec2<f32>,
    // Whether this is the quad's front: its corners run top left, bottom left, bottom right,
    // top right as seen.
    front_facing: bool,
    // On the first-person hand (`shade_hand`), the texel vanilla samples here, in linear light
    // with its alpha; 1 on a quad.
    texel: vec4<f32>,
    // On the hand, the light vanilla draws it with, in linear light; 1 on a quad.
    light: vec3<f32>,
}
// The frame's values, the same for every fragment.
struct PipelineFrame {
    // The world picture's size in pixels.
    viewport: vec2<f32>,
    // Seconds of game time, smooth between ticks, wrapping to 0 every hour.
    time: f32,
    // Where the view's rays start, in blocks relative to the camera: the camera, moved by the
    // view bob. A fragment's ray runs from here through its position.
    eye: vec3<f32>,
}
@group(0) @binding(0) var<uniform> horizon_pipeline_view: mat4x4<f32>;
@group(0) @binding(1) var<uniform> frame: PipelineFrame;
";

/// What a textured pipeline's file can use as well ([`RenderPipeline::textured`]): its texture,
/// bound by the renderer in group 2, and the function that samples it.
const TEXTURE_PRELUDE: &str = "\
@group(2) @binding(0) var horizon_pipeline_texture: texture_2d<f32>;
@group(2) @binding(1) var horizon_pipeline_sampler: sampler;
// Where the sprite lies in the atlas: [u0, v0, u1, v1].
@group(2) @binding(2) var<uniform> horizon_pipeline_rect: vec4<f32>;
// The pipeline's sprite at `uv`: 0 to 1 spans it once and beyond that it repeats. One texel by
// integer coordinates inside the sprite's rect at mip 0 (`repeat_texel` is the same arithmetic),
// in linear light, with its alpha.
fn pipeline_texture(uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(horizon_pipeline_texture, 0));
    let origin = round(horizon_pipeline_rect.xy * size);
    let extent = max(round(horizon_pipeline_rect.zw * size) - origin, vec2<f32>(1.0));
    let local = clamp(floor((uv - floor(uv)) * extent), vec2<f32>(0.0), extent - 1.0);
    let texel = textureLoad(horizon_pipeline_texture, vec2<i32>(origin + local), 0);
    return vec4<f32>(horizon_decode(texel.rgb), texel.a);
}
";

/// What a pipeline that reads the scene depth can use as well
/// ([`RenderPipeline::reads_scene_depth`]): the opaque world's depth, copied by the renderer and
/// bound in group 1, the inverse of the view it was drawn with, and the functions that read them.
/// Group 1 is the same for every pipeline that reads it, so a switch between them keeps it bound;
/// what differs from pipeline to pipeline comes after it, in group 2.
const SCENE_DEPTH_PRELUDE: &str = "\
@group(1) @binding(0) var horizon_pipeline_scene_depth: texture_depth_2d;
// From the view's clip space back to blocks relative to the camera: the inverse of the jittered
// view the world is drawn with.
@group(1) @binding(1) var<uniform> horizon_pipeline_scene_inverse: mat4x4<f32>;
// The opaque world's depth behind this fragment: reversed, nearer is greater, 0 over the sky.
fn pipeline_scene_depth(input: PipelineInput) -> f32 {
    let size = vec2<i32>(textureDimensions(horizon_pipeline_scene_depth));
    let at = clamp(vec2<i32>(floor(input.pixel)), vec2<i32>(0), size - 1);
    return textureLoad(horizon_pipeline_scene_depth, at, 0);
}
// The opaque surface behind this fragment, in blocks relative to the camera; over the sky, where
// the view's depth range ends.
fn pipeline_scene_position(input: PipelineInput) -> vec3<f32> {
    let point = horizon_pipeline_scene_inverse
        * vec4<f32>(input.screen, pipeline_scene_depth(input), 1.0);
    return point.xyz / point.w;
}
// How far the opaque surface is along this fragment's ray, in blocks; 3.0e38 over the sky.
fn pipeline_scene_distance(input: PipelineInput) -> f32 {
    if pipeline_scene_depth(input) <= 0.0 {
        return 3.0e38;
    }
    return distance(pipeline_scene_position(input), frame.eye);
}
";

/// `pipeline_texture`'s texel arithmetic, for testing without a GPU: the integer texel of an
/// atlas `size` texels wide and high that `uv` picks inside the sprite at `rect` (`[u0, v0, u1,
/// v1]`). The fraction of `uv` (negative values wrap) spans the rect once; the texel is always
/// one of the rect's own, its far edge excluded.
pub fn repeat_texel(uv: [f32; 2], rect: [f32; 4], size: [u32; 2]) -> [u32; 2] {
    std::array::from_fn(|axis| {
        let size = size[axis] as f32;
        let origin = (rect[axis] * size).round();
        let extent = ((rect[axis + 2] * size).round() - origin).max(1.0);
        let f = uv[axis] - uv[axis].floor();
        let local = (f * extent).floor().clamp(0.0, extent - 1.0);
        (origin + local) as u32
    })
}

/// What a depth-writing pipeline's file can use as well ([`RenderPipeline::writes_depth`]): what
/// its `pipeline_fragment` returns.
const SURFACE_PRELUDE: &str = "\
// What a depth-writing pipeline's `pipeline_fragment` found at this fragment.
struct PipelineSurface {
    // Its colour in linear light; alpha is coverage.
    color: vec4<f32>,
    // Where it is, in blocks relative to the camera: the game writes this point's depth.
    position: vec3<f32>,
}
";

/// The entry points, after the pipeline's file: the vertex stage here, then a fragment stage that
/// hands the mod linear light and stores its answer as the frame holds colour.
const ENTRIES: &str = "
struct HorizonPipelineVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) position: vec3<f32>,
    // The clip position again, interpolated: the fragment's place in the view.
    @location(3) screen: vec4<f32>,
}
@vertex fn horizon_vs_pipeline(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>) -> HorizonPipelineVertex {
    var out: HorizonPipelineVertex;
    out.clip = horizon_pipeline_view * vec4<f32>(position, 1.0);
    out.uv = uv;
    out.color = color;
    out.position = position;
    out.screen = out.clip;
    return out;
}
";

/// The fragment stage of a pipeline that writes no depth.
const COLOR_ENTRIES: &str = "
@fragment fn horizon_fs_pipeline(in: HorizonPipelineVertex, @builtin(front_facing) front: bool)
    -> @location(0) vec4<f32> {
    let result = pipeline_fragment(horizon_pipeline_input(in, front));
    return horizon_pipeline_color(result);
}
";

/// The fragment stage of a depth-writing pipeline ([`RenderPipeline::writes_depth`]), in place of
/// [`COLOR_ENTRIES`]: the surface's colour as that one stores it, at the depth of its point as the
/// world's jittered view projects it.
const DEPTH_ENTRIES: &str = "
struct HorizonPipelineOutput {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}
@fragment fn horizon_fs_pipeline(in: HorizonPipelineVertex, @builtin(front_facing) front: bool)
    -> HorizonPipelineOutput {
    let surface = pipeline_fragment(horizon_pipeline_input(in, front));
    // Not a number or infinite: nothing. Told by the bits, before any arithmetic, since WGSL
    // lets a compiler assume floats are finite and fold away a comparison that would catch NaN.
    if !horizon_finite(vec4<f32>(surface.position, 1.0)) {
        discard;
    }
    let clip = horizon_pipeline_view * vec4<f32>(surface.position, 1.0);
    if !horizon_finite(clip) || !(clip.w > 0.0) {
        discard;
    }
    let depth = clip.z / clip.w;
    // Behind the camera or past the near plane: nothing.
    if !(depth >= 0.0) || !(depth <= 1.0) {
        discard;
    }
    var out: HorizonPipelineOutput;
    out.color = horizon_pipeline_color(surface.color);
    out.depth = depth;
    return out;
}
// Whether no component is infinite or not a number: its exponent is not all ones.
fn horizon_finite(v: vec4<f32>) -> bool {
    return all((bitcast<vec4<u32>>(v) & vec4(0x7f800000u)) != vec4(0x7f800000u));
}
";

/// What both fragment stages share, after the vertex stage.
const FRAGMENT_HELPERS: &str = "
fn horizon_pipeline_input(in: HorizonPipelineVertex, front: bool) -> PipelineInput {
    return PipelineInput(in.uv, horizon_decode_rgba(in.color), in.position, in.clip.xy,
        in.screen.xy / in.screen.w, front, vec4<f32>(1.0), vec3<f32>(1.0));
}
// Coverage only: no light rides in the frame's alpha, and NaN covers nothing.
fn horizon_pipeline_color(result: vec4<f32>) -> vec4<f32> {
    let coverage = clamp(select(0.0, result.a, result.a > 0.0), 0.0, 1.0);
    return vec4<f32>(horizon_encode(result.rgb), coverage);
}
";

/// The fragment stage of a hand shader, after entity.wgsl: vanilla's own colour of the hand's
/// fragment, cutout, glint and overlays included, goes through `pipeline_fragment`. The hand has
/// no camera-relative position to give.
const HAND_ENTRY: &str = "
@fragment fn horizon_fs_hand(in: Out, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let color = entity_color(in, front);
    let uv = in.uv_glint.xy;
    let texel = textureSample(atlas, atlas_sampler, entity_atlas_uv(in));
    let screen = vec2<f32>(2.0, -2.0) * in.clip.xy / frame.viewport + vec2<f32>(-1.0, 1.0);
    let result = pipeline_fragment(PipelineInput(uv, horizon_decode_rgba(color), vec3<f32>(0.0),
        in.clip.xy, screen, front, horizon_decode_rgba(texel), horizon_decode(in.light_fog_y.xyz)));
    let coverage = clamp(select(0.0, result.a, result.a > 0.0), 0.0, 1.0);
    return entity_written_color(in, vec4<f32>(horizon_encode(result.rgb), coverage));
}
";

/// The fragment entry point of a hand shader.
pub const HAND_FRAGMENT_ENTRY: &str = "horizon_fs_hand";

/// The whole hand shader of a pipeline whose file is `text`: entity.wgsl, what the file reads,
/// the file, and [`HAND_ENTRY`]. The frame's values are in group 1, after the hand's own group.
fn compose_hand(text: &str) -> Result<String, String> {
    let types = PRELUDE_TYPES
        .split("@group(0)")
        .next()
        .expect("split gives at least one part");
    let shader = format!(
        "{}\n{types}@group(1) @binding(0) var<uniform> frame: PipelineFrame;\n{}{text}\n{HAND_ENTRY}",
        crate::gfx::entity_shader(),
        horizon_shader_api::stages::COLOR_HELPERS,
    );
    let module = naga::front::wgsl::parse_str(&shader).map_err(|e| e.message().to_owned())?;
    // The backends are not tried here: entity.wgsl's overrides are filled in per pipeline. The
    // file passed them on a quad, and the GPU's refusal is trapped where the pipeline is made.
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|e| e.as_inner().to_string())?;
    Ok(shader)
}

/// The renderer's entry points in a built pipeline's shader.
pub const VERTEX_ENTRY: &str = "horizon_vs_pipeline";
pub const FRAGMENT_ENTRY: &str = "horizon_fs_pipeline";

static REGISTERED: OnceLock<Vec<RenderPipeline>> = OnceLock::new();
static UNIFORM_LOOKUP: OnceLock<HashMap<&'static str, (&'static str, PackUniformType)>> =
    OnceLock::new();

/// Built-in Iris/OptiFine sampler names that mod `PackBinding` depth targets may not claim.
const RESERVED_PACK_SAMPLERS: &[&str] = &[
    "texture",
    "gtexture",
    "tex",
    "lightmap",
    "normals",
    "specular",
    "noisetex",
    "depthtex0",
    "depthtex1",
    "depthtex2",
    "shadow",
    "watershadow",
    "shadowtex0",
    "shadowtex1",
    "shadowtex0HW",
    "shadowtex1HW",
    "horizonWaterMask",
];

fn is_reserved_pack_sampler(name: &str) -> bool {
    horizon_shaders::buffer_index(name).is_some()
        || horizon_shaders::shadow_color(name).is_some()
        || RESERVED_PACK_SAMPLERS.contains(&name)
}

fn is_reserved_pack_uniform(name: &str) -> bool {
    crate::gfx::pack_uniforms::NAMES.contains(&name)
        || horizon_shaders::DRAW_UNIFORMS
            .iter()
            .any(|(reserved, _)| *reserved == name)
        || name.starts_with("hz_")
}

/// Validates every registered pipeline's optional [`PackBinding`] for GLSL syntax, reserved
/// Iris/OptiFine sampler and uniform names, and cross-mod collisions on defines, depth-target
/// samplers, depth-target ids, and uniforms. Pipelines whose binding is invalid are logged and
/// dropped. Sharing a [`mod_api::PackDepthTarget::id`] across pipelines owned by the same mod
/// is permitted.
pub fn validate_pack_bindings(pipelines: &mut Vec<RenderPipeline>) {
    let mut defines: HashMap<String, (String, String)> = HashMap::new();
    let mut depth_samplers = HashMap::new();
    let mut depth_ids: HashMap<String, String> = HashMap::new();
    let mut uniforms: HashMap<String, (String, Option<String>, PackUniformType)> = HashMap::new();
    let mut kept = Vec::with_capacity(pipelines.len());

    for pipeline in std::mem::take(pipelines) {
        let Some(binding) = &pipeline.pack_binding else {
            kept.push(pipeline);
            continue;
        };
        let owner = pipeline.owner();
        let refusal = validate_one_pack_binding(
            owner,
            binding,
            &defines,
            &depth_samplers,
            &depth_ids,
            &uniforms,
        );
        if let Err(reason) = refusal {
            log::warn!(
                "register_render_pipelines: mod {owner}: pipeline {} pack_binding refused: {reason}",
                pipeline.id
            );
            continue;
        }
        for (name, value) in &binding.defines {
            defines
                .entry(name.clone())
                .or_insert_with(|| (owner.to_owned(), value.clone()));
        }
        if let Some(target) = &binding.depth_target {
            depth_samplers
                .entry(target.sampler.clone())
                .or_insert_with(|| (owner.to_owned(), target.id.clone()));
            depth_ids
                .entry(target.id.clone())
                .or_insert_with(|| owner.to_owned());
        }
        for uniform in &binding.frame_uniforms {
            uniforms
                .entry(uniform.name.clone())
                .or_insert_with(|| (owner.to_owned(), None, uniform.ty));
            if let Some(prev) = &uniform.previous_name {
                uniforms
                    .entry(prev.clone())
                    .or_insert_with(|| (owner.to_owned(), Some(uniform.name.clone()), uniform.ty));
            }
        }
        kept.push(pipeline);
    }
    *pipelines = kept;
}

fn validate_one_pack_binding(
    owner: &str,
    binding: &PackBinding,
    defines: &HashMap<String, (String, String)>,
    depth_samplers: &HashMap<String, (String, String)>,
    depth_ids: &HashMap<String, String>,
    uniforms: &HashMap<String, (String, Option<String>, PackUniformType)>,
) -> Result<(), String> {
    binding
        .validate_syntax()
        .map_err(|error| error.to_string())?;
    for (name, value) in &binding.defines {
        if let Some((other, prev_value)) = defines.get(name) {
            if other != owner {
                return Err(format!(
                    "define `{name}` collides between mod `{other}` and mod `{owner}`"
                ));
            }
            if prev_value != value {
                return Err(format!(
                    "define `{name}` redeclared with conflicting value (`{prev_value}` vs `{value}`)"
                ));
            }
        }
    }
    if let Some(target) = &binding.depth_target {
        if is_reserved_pack_sampler(&target.sampler) {
            return Err(format!(
                "depth target sampler `{}` collides with a reserved shader-pack sampler",
                target.sampler
            ));
        }
        if let Some((other, id)) = depth_samplers.get(&target.sampler)
            && (other != owner || id != &target.id)
        {
            return Err(format!(
                "depth target sampler `{}` collides between mod `{other}` and mod `{owner}`",
                target.sampler
            ));
        }
        if let Some(other) = depth_ids.get(&target.id)
            && other != owner
        {
            return Err(format!(
                "depth target id `{}` collides between mod `{other}` and mod `{owner}`",
                target.id
            ));
        }
    }
    for uniform in &binding.frame_uniforms {
        for uname in std::iter::once(uniform.name.as_str()).chain(uniform.previous_name.as_deref())
        {
            if is_reserved_pack_uniform(uname) {
                return Err(format!(
                    "uniform `{uname}` collides with a reserved shader-pack uniform"
                ));
            }
            let source = (uname != uniform.name).then_some(&uniform.name);
            if let Some((other, previous_of, prev_ty)) = uniforms.get(uname) {
                if other != owner || previous_of.as_ref() != source {
                    return Err(format!(
                        "uniform `{uname}` collides between mod `{other}` and mod `{owner}`"
                    ));
                }
                if *prev_ty != uniform.ty {
                    return Err(format!(
                        "uniform `{uname}` redeclared with conflicting type ({prev_ty:?} vs {:?})",
                        uniform.ty
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Publish the mods' registrations once at startup, as `register_render_pipelines` left them:
/// each id once, in a namespace its mod owns. A pipeline's place in the list is its slot.
pub fn register(mut pipelines: Vec<RenderPipeline>) {
    validate_pack_bindings(&mut pipelines);
    if REGISTERED.set(pipelines).is_err() {
        log::warn!("Render pipelines already registered; keeping the first list");
    }
}

/// The registered pipelines; none until registration publishes them.
pub fn registered() -> &'static [RenderPipeline] {
    REGISTERED.get().map_or(&[], Vec::as_slice)
}

/// O(1) lookup of a declared mod shader-pack uniform name and its expected [`PackUniformType`],
/// returning a `&'static str` key so per-frame submission allocates nothing.
pub fn lookup_pack_uniform(name: &str) -> Option<(&'static str, PackUniformType)> {
    let map = UNIFORM_LOOKUP.get_or_init(|| {
        let mut map = HashMap::new();
        for pipeline in registered() {
            if let Some(binding) = &pipeline.pack_binding {
                for uniform in &binding.frame_uniforms {
                    map.entry(uniform.name.as_str())
                        .or_insert((uniform.name.as_str(), uniform.ty));
                }
            }
        }
        map
    });
    map.get(name).copied()
}

fn pack_blend_for(blend: PipelineBlend) -> horizon_shaders::Blend {
    use horizon_shaders::Factor;
    match blend {
        PipelineBlend::Additive => [Factor::SrcAlpha, Factor::One, Factor::Zero, Factor::One],
        _ => [
            Factor::SrcAlpha,
            Factor::OneMinusSrcAlpha,
            Factor::One,
            Factor::OneMinusSrcAlpha,
        ],
    }
}

fn pack_slot_for(slot: PackPassSlot) -> horizon_shaders::ModPassSlot {
    match slot {
        PackPassSlot::Shadow => horizon_shaders::ModPassSlot::Shadow,
        PackPassSlot::AfterSky => horizon_shaders::ModPassSlot::AfterSky,
        PackPassSlot::AfterOpaqueGbuffers => horizon_shaders::ModPassSlot::AfterOpaqueGbuffers,
        PackPassSlot::AfterTranslucentGbuffers => {
            horizon_shaders::ModPassSlot::AfterTranslucentGbuffers
        }
        PackPassSlot::AfterWeather => horizon_shaders::ModPassSlot::AfterWeather,
        _ => horizon_shaders::ModPassSlot::AfterTranslucentGbuffers,
    }
}

/// Builds shader-pack program requests for all registered pipelines that carry a [`PackBinding`]
/// or a non-default [`PipelineGeometryClass`].
pub fn pack_program_requests() -> Vec<horizon_shaders::ModProgramRequest> {
    pack_program_requests_of(registered())
}

/// Builds shader-pack program requests for `pipelines`. `default_blend` is slot-aware: `None`
/// for `AfterOpaqueGbuffers` and `Shadow`, and derived from `pipeline.blend` for translucent,
/// sky, and weather slots. Pipelines with `frame_uniforms` or `defines` but no explicit program
/// chain still emit a request so their uniforms and defines are registered with the pack;
/// pipelines with a non-default [`PipelineGeometryClass`] and no [`PackBinding`] also emit a
/// request using their geometry class's default program chain and slot, while default `Basic`
/// pipelines without a [`PackBinding`] stay on the fallback WGSL path.
pub fn pack_program_requests_of(
    pipelines: &[RenderPipeline],
) -> Vec<horizon_shaders::ModProgramRequest> {
    pipelines
        .iter()
        .enumerate()
        .filter_map(|(pipeline_slot, pipeline)| {
            if pipeline.pack_binding.is_none()
                && pipeline.geometry_class == PipelineGeometryClass::Basic
            {
                return None;
            }
            let binding = pipeline.pack_binding.as_ref();
            let slot = pipeline.effective_pack_slot();
            let default_blend = match slot {
                PackPassSlot::AfterOpaqueGbuffers | PackPassSlot::Shadow => None,
                _ => Some(pack_blend_for(pipeline.blend)),
            };
            let programs = pipeline
                .effective_pack_programs()
                .into_iter()
                .map(str::to_owned)
                .collect();
            let (depth_target_id, depth_sampler, write_depth) =
                match binding.and_then(|b| b.depth_target.as_ref()) {
                    Some(t) => (Some(t.id.clone()), Some(t.sampler.clone()), t.write_depth),
                    None => (None, None, pipeline.depth_write),
                };
            Some(horizon_shaders::ModProgramRequest {
                pipeline_slot,
                id: pipeline.id.to_string(),
                programs,
                slot: pack_slot_for(slot),
                defines: binding.map_or_else(Vec::new, |b| b.defines.clone()),
                depth_target_id,
                depth_sampler,
                write_depth,
                through_walls: pipeline.depth == WorldDepth::ThroughWalls,
                depth_bias: pipeline.depth_bias.as_ref().map(Into::into),
                uniforms: binding.map_or_else(Vec::new, |b| {
                    b.frame_uniforms
                        .iter()
                        .map(|u| (u.name.clone(), u.previous_name.clone()))
                        .collect()
                }),
                glsl_declarations: binding
                    .and_then(|b| b.glsl_input.as_ref())
                    .map(|g| g.declarations.clone()),
                glsl_vertex_body: binding
                    .and_then(|b| b.glsl_input.as_ref())
                    .map(|g| g.vertex_body.clone()),
                default_blend,
            })
        })
        .collect()
}

/// A compiled mod pipeline shader, ready for `gfx::mod_pipelines` to build on the GPU.
#[derive(Clone, Debug)]
pub enum BuiltShader {
    /// A single-stage WGSL fragment shader composed with Horizon's prelude and entry points.
    Wgsl(String),
    /// A two-stage vanilla-style GLSL core shader translated into validated naga modules.
    Glsl(std::sync::Arc<crate::core_shader::CoreProgram>),
}

/// A registered pipeline one resource load built: a shader that compiles and its fixed state.
#[derive(Clone, Debug)]
pub struct Built {
    /// The owning mod, not necessarily the pipeline namespace.
    pub owner: String,
    /// The pipeline's id, for the log.
    pub id: Identifier,
    /// The checked shader (WGSL or two-stage GLSL).
    pub shader: BuiltShader,
    pub blend: PipelineBlend,
    pub depth: WorldDepth,
    /// Optional OpenGL polygon offset (factor, units), independent of the chosen shader.
    pub depth_bias: Option<(f32, i32)>,
    /// Whether the load may go on without it ([`RenderPipeline::optional()`]).
    pub optional: bool,
    /// What its shader samples, if anything.
    pub texture: Option<BuiltTexture>,
    /// Whether its shader reads the scene depth ([`RenderPipeline::reads_scene_depth`]).
    pub scene_depth: bool,
    /// The sizes of the buffers it reads, in bytes, in the order registered
    /// ([`RenderPipeline::reads_buffer`]).
    pub buffers: Vec<u32>,
    /// Whether it writes the depth of its surface ([`RenderPipeline::writes_depth`]).
    pub depth_write: bool,
    /// Geometry class for shader-pack integration.
    pub geometry_class: PipelineGeometryClass,
    /// Optional declarative shader-pack binding metadata.
    pub pack_binding: Option<PackBinding>,
    /// The file's text, of a pipeline that can shade the first-person hand: a WGSL one that
    /// binds nothing of its own and writes no depth.
    pub hand_text: Option<std::sync::Arc<str>>,
}

/// What a pipeline's shader binds beyond group 0, as its registration asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Features<'a> {
    /// `pipeline_texture`, in group 2 ([`RenderPipeline::textured`]).
    pub textured: bool,
    /// The scene depth functions, in group 1 ([`RenderPipeline::reads_scene_depth`]).
    pub scene_depth: bool,
    /// The mod's buffers, in group 2 from [`FIRST_BUFFER_BINDING`] on
    /// ([`RenderPipeline::reads_buffer`]).
    pub buffers: &'a [PipelineBuffer],
    /// Its function returns a `PipelineSurface` whose depth is written
    /// ([`RenderPipeline::writes_depth`]).
    pub depth_write: bool,
}

/// Group 2's binding of a pipeline's first buffer, after a texture's three.
pub const FIRST_BUFFER_BINDING: u32 = 3;

impl<'a> Features<'a> {
    /// What `pipeline` registered.
    pub fn of(pipeline: &'a RenderPipeline) -> Self {
        Self {
            textured: pipeline.texture.is_some(),
            scene_depth: pipeline.scene_depth,
            buffers: &pipeline.buffers,
            depth_write: pipeline.depth_write,
        }
    }

    /// How many bindings the prelude declares.
    fn bindings(self) -> usize {
        2 + if self.textured { 3 } else { 0 }
            + if self.scene_depth { 2 } else { 0 }
            + self.buffers.len()
    }

    /// The declarations of the buffers, by the names they were given.
    fn buffer_bindings(self) -> String {
        self.buffers
            .iter()
            .zip(FIRST_BUFFER_BINDING..)
            .map(|(buffer, binding)| {
                format!(
                    "@group(2) @binding({binding}) var<storage, read> {}: array<vec4<f32>>;\n",
                    buffer.name
                )
            })
            .collect()
    }
}

/// A textured pipeline's texture as a load found it ([`PipelineTexture`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuiltTexture {
    /// A sprite of the 2D atlas, by its name there (`block/stone`, `powah:block/energy_charge`),
    /// looked up when the renderer builds the pipeline.
    Sprite(String),
}

/// The registered pipelines as one resource load built them, by slot. An optional pipeline the
/// load refused has no shader here and resolves to [`RenderPipelineError::Invalid`].
#[derive(Clone, Debug, Default)]
pub struct Pipelines {
    ids: Vec<Identifier>,
    built: Vec<Option<Built>>,
    /// The render assets' generation this set was loaded for; 0 for none.
    generation: u64,
    invalid: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
    /// The hand shaders composed so far, by slot; `None` where one was refused.
    hand: HandShaders,
}

type HandShaders = std::sync::Arc<std::sync::Mutex<HashMap<usize, Option<std::sync::Arc<str>>>>>;

impl Pipelines {
    /// Build every registered pipeline from `source`, for the load of `generation`. An optional
    /// pipeline whose file is missing or refused is logged with its reason and the others build;
    /// a required one fails the load, naming every required pipeline refused and why.
    pub fn load(
        source: &crate::resource_source::ResourceSource,
        generation: u64,
    ) -> Result<Self, String> {
        Self::build(registered(), generation, |file| {
            source.read_to_string(file).map_err(|e| e.to_string())
        })
    }

    /// Build every registered pipeline, reading fragment files with `read`. A pipeline's
    /// texture is named here; its sprite is looked up when the renderer builds it.
    pub fn build(
        registered: &[RenderPipeline],
        generation: u64,
        read: impl Fn(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        let mut required = Vec::new();
        let built = registered
            .iter()
            .map(|pipeline| {
                let mut file = fragment_file(&pipeline.fragment);
                let mut hand_text = None;
                let loaded = pipeline
                    .validate_defines()
                    .and_then(|()| match &pipeline.vertex {
                        None => read(&file).and_then(|text| {
                            let shader = compose_with(&text, Features::of(pipeline))?;
                            if Features::of(pipeline) == Features::default() {
                                hand_text = Some(text.into());
                            }
                            Ok(BuiltShader::Wgsl(shader))
                        }),
                        Some(vertex) => {
                            let vertex_path = core_file(vertex, "vsh");
                            let fragment_path = core_file(&pipeline.fragment, "fsh");
                            file = vertex_path.clone();
                            let vertex_src = read(&vertex_path)?;
                            file = fragment_path.clone();
                            let fragment_src = read(&fragment_path)?;
                            translate_glsl(
                                pipeline,
                                vertex,
                                (&vertex_path, &vertex_src),
                                (&fragment_path, &fragment_src),
                                &read,
                            )
                            .map(|program| BuiltShader::Glsl(std::sync::Arc::new(program)))
                            .map_err(|(err_file, reason)| {
                                file = err_file;
                                reason
                            })
                        }
                    })
                    .and_then(|shader| {
                        let texture = match &pipeline.texture {
                            None => None,
                            Some(texture) => Some(load_texture(texture).map_err(|cause| {
                                file = "its texture".into();
                                texture_refusal(cause)
                            })?),
                        };
                        Ok((shader, texture))
                    });
                match loaded {
                    Ok((shader, texture)) => Some(Built {
                        owner: pipeline.owner().to_owned(),
                        id: pipeline.id.clone(),
                        shader,
                        blend: pipeline.blend,
                        depth: pipeline.depth,
                        depth_bias: pipeline.depth_bias.as_ref().map(Into::into),
                        optional: pipeline.optional,
                        texture,
                        scene_depth: pipeline.scene_depth,
                        buffers: pipeline.buffers.iter().map(|b| b.size).collect(),
                        depth_write: pipeline.depth_write,
                        geometry_class: pipeline.geometry_class,
                        pack_binding: pipeline.pack_binding.clone(),
                        hand_text,
                    }),
                    Err(reason) => {
                        let refusal = format!(
                            "render pipeline {} from mod {} refused: {file}: {reason}",
                            pipeline.id,
                            pipeline.owner()
                        );
                        if pipeline.optional {
                            log::warn!("Horizon: {refusal}");
                        } else {
                            required.push(format!("required {refusal}"));
                        }
                        None
                    }
                }
            })
            .collect();
        if !required.is_empty() {
            return Err(required.join("; "));
        }
        Ok(Self {
            ids: registered.iter().map(|p| p.id.clone()).collect(),
            built,
            generation,
            invalid: Default::default(),
            hand: Default::default(),
        })
    }

    /// Marks `slot` as one the GPU refused; false when it already was, so it is reported once.
    pub(crate) fn invalidate(&self, slot: usize) -> bool {
        let mut invalid = self.invalid.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = !invalid.contains(&slot);
        if fresh {
            invalid.push(slot);
        }
        fresh
    }

    /// Makes `slot` usable again: a renderer that built it took the refusal of another over.
    pub(crate) fn revalidate(&self, slot: usize) {
        self.invalid
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&invalid| invalid != slot);
    }

    /// The load this set belongs to: a renderer holding another builds its pipelines again.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Every slot in order, with what the load built for it.
    pub fn built(&self) -> &[Option<Built>] {
        &self.built
    }

    /// The handle of the registered pipeline `id` in this load.
    pub fn resolve(&self, id: &Identifier) -> Result<RenderPipelineRef, RenderPipelineError> {
        let slot = self
            .ids
            .iter()
            .position(|registered| registered == id)
            .ok_or(RenderPipelineError::Unknown)?;
        if self.built[slot].is_none()
            || self
                .invalid
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&slot)
        {
            return Err(RenderPipelineError::Invalid);
        }
        Ok(mod_api::__private::built::render_pipeline_ref(
            self.generation,
            slot as u32,
        ))
    }

    /// The slot whose pipeline shades the first-person hand for a handle: [`Self::slot`]'s, of a
    /// pipeline that can ([`Built::hand_text`]) and whose hand shader compiles.
    pub fn hand_slot(&self, pipeline: RenderPipelineRef) -> Result<u32, RenderPipelineError> {
        let slot = self.slot(pipeline)?;
        self.hand_shader(slot)
            .map(|_| slot)
            .ok_or(RenderPipelineError::Invalid)
    }

    /// The hand shader of `slot`, composed when first asked for; a refusal is logged once.
    pub fn hand_shader(&self, slot: u32) -> Option<std::sync::Arc<str>> {
        let slot = slot as usize;
        self.hand
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(slot)
            .or_insert_with(|| {
                let built = self.built.get(slot)?.as_ref()?;
                let Some(text) = &built.hand_text else {
                    log::warn!(
                        "Horizon: render pipeline {} from mod {} cannot shade the hand: it must \
                         be a WGSL pipeline with no texture, scene depth, buffers or depth writes",
                        built.id,
                        built.owner
                    );
                    return None;
                };
                compose_hand(text)
                    .map(Into::into)
                    .map_err(|reason| {
                        log::warn!(
                            "Horizon: render pipeline {} from mod {} cannot shade the hand: {reason}",
                            built.id,
                            built.owner
                        );
                    })
                    .ok()
            })
            .clone()
    }

    /// The slot a handle draws with, checked once when a batch is submitted.
    pub fn slot(&self, pipeline: RenderPipelineRef) -> Result<u32, RenderPipelineError> {
        use mod_api::__private::game::Fields;
        let fields = pipeline.fields();
        if fields.generation != self.generation {
            return Err(RenderPipelineError::Stale);
        }
        if self
            .invalid
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(fields.slot as usize))
        {
            return Err(RenderPipelineError::Invalid);
        }
        match self.built.get(fields.slot as usize) {
            Some(Some(_)) => Ok(fields.slot),
            Some(None) => Err(RenderPipelineError::Invalid),
            None => Err(RenderPipelineError::Unknown),
        }
    }
}

/// `mymod:beam/glow` is `assets/mymod/shaders/pipeline/beam/glow.wgsl`.
fn fragment_file(fragment: &Identifier) -> String {
    format!(
        "assets/{}/{FOLDER}/{}.wgsl",
        fragment.namespace(),
        fragment.path()
    )
}

/// `mymod:beam/glow` with `vsh` is `assets/mymod/shaders/core/beam/glow.vsh`.
fn core_file(shader: &Identifier, ext: &str) -> String {
    format!(
        "assets/{}/{CORE_FOLDER}/{}.{ext}",
        shader.namespace(),
        shader.path()
    )
}

/// The directory prefix (`mymod:shaders/core/beam/`) for resolving `"relative"` includes from
/// `shader`.
fn core_dir(shader: &Identifier) -> String {
    let path = shader.path();
    let sub = match path.rfind('/') {
        Some(slash) => &path[..=slash],
        None => "",
    };
    format!("{}:{CORE_FOLDER}/{sub}", shader.namespace())
}

/// Translates and validates a vanilla-style GLSL core-shader pair for a mod render pipeline,
/// returning `(file_path, message)` on failure so the error names the exact stage and file.
fn translate_glsl(
    pipeline: &RenderPipeline,
    vertex_id: &Identifier,
    (vertex_path, vertex_src): (&str, &str),
    (fragment_path, fragment_src): (&str, &str),
    read: &impl Fn(&str) -> Result<String, String>,
) -> Result<crate::core_shader::CoreProgram, (String, String)> {
    let textured = pipeline.texture.is_some();
    let mut define_strings = Vec::with_capacity(pipeline.defines.len());
    for (name, value) in &pipeline.defines {
        if value.is_empty() {
            define_strings.push(name.clone());
        } else {
            define_strings.push(format!("{name} {value}"));
        }
    }
    let define_refs: Vec<&str> = define_strings.iter().map(String::as_str).collect();
    let include = |id: &str| {
        if textured && id == PIPELINE_SPRITE_INCLUDE {
            return Some(PIPELINE_SPRITE_GLSL.to_owned());
        }
        let (ns, path) = id.split_once(':')?;
        read(&format!("assets/{ns}/{path}")).ok()
    };
    let vertex_dir = core_dir(vertex_id);
    let fragment_dir = core_dir(&pipeline.fragment);
    let program = crate::core_shader::translate_core_in_dirs(
        crate::core_shader::CoreStage {
            src: vertex_src,
            dir: &vertex_dir,
        },
        crate::core_shader::CoreStage {
            src: fragment_src,
            dir: &fragment_dir,
        },
        &define_refs,
        &include,
        &GLSL_GLUE,
        (
            &|name| textured && name == "SpriteRect",
            if textured { &["SpriteRect"] } else { &[] },
        ),
        Some(&GLSL_FRAGMENT_GLUE),
    )
    .map_err(|err| match err {
        crate::core_shader::CoreStageError::Vertex(msg) => {
            (vertex_path.to_owned(), format!("vertex shader: {msg}"))
        }
        crate::core_shader::CoreStageError::Fragment(msg) => {
            (fragment_path.to_owned(), format!("fragment shader: {msg}"))
        }
        crate::core_shader::CoreStageError::Link(msg) => (fragment_path.to_owned(), msg),
    })?;
    check_glsl_stage("vertex", &program.vertex, textured)
        .map_err(|msg| (vertex_path.to_owned(), format!("vertex shader: {msg}")))?;
    check_glsl_stage("fragment", &program.fragment, textured)
        .map_err(|msg| (fragment_path.to_owned(), format!("fragment shader: {msg}")))?;
    Ok(program)
}

/// Checks sampler availability, expression/texture-read budgets, and backend translation for one
/// translated GLSL stage.
fn check_glsl_stage(stage: &str, module: &naga::Module, textured: bool) -> Result<(), String> {
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(module)
        .map_err(|e| format!("{stage} validation failed: {}", e.into_inner()))?;
    let entry = info.get_entry_point(0);
    for (handle, global) in module.global_variables.iter() {
        let Some(binding) = global.binding.as_ref() else {
            continue;
        };
        if entry[handle].is_empty() {
            continue;
        }
        if binding.group == 0 && (binding.binding == 4 || binding.binding == 5) && !textured {
            return Err("Sampler0 requires a texture (`RenderPipeline::textured`)".into());
        }
        if binding.group == 0 && (6..10).contains(&binding.binding) {
            return Err("only Sampler0 is available on mod render pipelines".into());
        }
    }
    let (expressions, texture_reads) = horizon_shader_api::check::cost(module);
    if expressions > horizon_shader_api::check::MAX_EXPRESSIONS {
        return Err(format!(
            "{expressions} expressions in the translated {stage} shader; a pipeline shader may hold {}",
            horizon_shader_api::check::MAX_EXPRESSIONS
        ));
    }
    if texture_reads > horizon_shader_api::check::MAX_TEXTURE_READS {
        return Err(format!(
            "{texture_reads} texture reads in the translated {stage} shader; a pipeline shader may write {}",
            horizon_shader_api::check::MAX_TEXTURE_READS
        ));
    }
    contain_backend_translation(|| horizon_shader_api::check::translate_backends(module, &info))
}

/// `texture` as a load finds it, or its named refusal.
fn load_texture(texture: &PipelineTexture) -> Result<BuiltTexture, PipelineTextureError> {
    match texture {
        PipelineTexture::Sprite(id) => {
            // A file's path or name is not a sprite key.
            let path = id.path();
            if path.starts_with("textures/") || path.ends_with(".png") {
                return Err(PipelineTextureError::NotASpriteKey);
            }
            // Named as the 2D atlas names the blocks and items atlases' sprites.
            Ok(BuiltTexture::Sprite(match id.namespace() {
                "minecraft" => path.to_owned(),
                _ => id.to_string(),
            }))
        }
        // A texture kind a later API adds is one this game has no route for yet.
        _ => Err(PipelineTextureError::NoSuchTextureFile),
    }
}

/// The diagnostics line of a refused texture: its named cause, then what it means.
pub fn texture_refusal(cause: PipelineTextureError) -> String {
    format!("{cause:?}: {cause}")
}

/// The prelude a pipeline's file follows.
fn prelude(features: Features) -> String {
    format!(
        "{PRELUDE_TYPES}{}{}{}{}{}",
        if features.depth_write {
            SURFACE_PRELUDE
        } else {
            ""
        },
        if features.textured {
            TEXTURE_PRELUDE
        } else {
            ""
        },
        if features.scene_depth {
            SCENE_DEPTH_PRELUDE
        } else {
            ""
        },
        features.buffer_bindings(),
        horizon_shader_api::stages::COLOR_HELPERS
    )
}

/// The whole shader of an untextured pipeline whose file is `text` ([`compose_with`]).
pub fn compose(text: &str) -> Result<String, String> {
    compose_with(text, Features::default())
}

/// The whole shader of a pipeline whose file is `text`, with `pipeline_texture` and the scene
/// depth functions when its `features` have them, or why the file is refused, with the file's
/// own line where there is one.
pub fn compose_with(text: &str, features: Features) -> Result<String, String> {
    let prelude = prelude(features);
    let mut shader = format!("{prelude}{text}\n");
    let located = |at: Option<usize>, message: String| match at
        .and_then(|at| at.checked_sub(prelude.len()))
        .filter(|at| *at <= text.len())
    {
        Some(at) => format!(
            "line {}: {message}",
            text.as_bytes()[..at]
                .iter()
                .filter(|b| **b == b'\n')
                .count()
                + 1
        ),
        None => message,
    };
    // First without the entry points, so a missing or mistyped function is reported as such
    // rather than as a call that doesn't resolve.
    let module = naga::front::wgsl::parse_str(&shader).map_err(|e| {
        let at = e
            .labels()
            .next()
            .and_then(|(span, _)| span.to_range())
            .map(|range| range.start);
        let mut message = e.message().to_owned();
        if !features.textured && text.contains("pipeline_texture") {
            message += " (`pipeline_texture` needs a texture: RenderPipeline::textured)";
        }
        if !features.scene_depth && text.contains("pipeline_scene_") {
            message += " (the scene depth functions need RenderPipeline::reads_scene_depth)";
        }
        if !features.depth_write && text.contains("PipelineSurface") {
            message += " (a PipelineSurface is returned by RenderPipeline::writes_depth pipelines)";
        }
        located(at, message)
    })?;
    for (_, function) in module.functions.iter() {
        if let Some((expr_handle, _)) = function.expressions.iter().find(|(_, expression)| {
            matches!(
                expression,
                naga::Expression::GlobalVariable(handle)
                    if module.global_variables[*handle].name.as_deref() == Some("horizon_pipeline_view")
            )
        }) {
            let at = function
                .expressions
                .get_span(expr_handle)
                .to_range()
                .map(|range| range.start);
            return Err(located(at, "horizon_pipeline_view is vertex-only".into()));
        }
    }
    if let Some((handle, _)) = module.overrides.iter().next() {
        let at = module
            .overrides
            .get_span(handle)
            .to_range()
            .map(|range| range.start);
        return Err(located(
            at,
            "override declarations are not supported".into(),
        ));
    }
    signature(&module, features.depth_write).map_err(|(at, message)| located(at, message))?;
    if let Some(entry) = module.entry_points.first() {
        let at = entry
            .function
            .body
            .span_iter()
            .next()
            .and_then(|(_, span)| span.to_range())
            .map(|range| range.start);
        return Err(located(
            at,
            "it declares an entry point; the game supplies both stages".into(),
        ));
    }
    if module
        .global_variables
        .iter()
        .filter(|(_, variable)| variable.binding.is_some())
        .count()
        != features.bindings()
    {
        let at = module
            .global_variables
            .iter()
            .filter(|(_, variable)| variable.binding.is_some())
            .find_map(|(handle, _)| {
                module
                    .global_variables
                    .get_span(handle)
                    .to_range()
                    .map(|range| range.start)
                    .filter(|&start| start >= prelude.len())
            });
        return Err(located(
            at,
            "it declares a binding; a pipeline reads only `frame` and its input".into(),
        ));
    }
    shader.push_str(ENTRIES);
    shader.push_str(FRAGMENT_HELPERS);
    shader.push_str(if features.depth_write {
        DEPTH_ENTRIES
    } else {
        COLOR_ENTRIES
    });
    let module = naga::front::wgsl::parse_str(&shader).map_err(|e| {
        let at = e
            .labels()
            .next()
            .and_then(|(span, _)| span.to_range())
            .map(|range| range.start);
        located(at, e.message().to_owned())
    })?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::default())
        .validate(&module)
        .map_err(|e| {
            let at = e
                .spans()
                .next()
                .and_then(|(span, _)| span.to_range())
                .map(|range| range.start);
            let mut message = e.as_inner().to_string();
            let mut source = std::error::Error::source(e.as_inner());
            while let Some(inner) = source {
                message += &format!(": {inner}");
                source = inner.source();
            }
            located(at, message)
        })?;
    let (expressions, texture_reads) = horizon_shader_api::check::cost(&module);
    if expressions > horizon_shader_api::check::MAX_EXPRESSIONS {
        return Err(format!(
            "{expressions} expressions in the composed shader (including prelude); a pipeline shader may hold {}",
            horizon_shader_api::check::MAX_EXPRESSIONS
        ));
    }
    if texture_reads > horizon_shader_api::check::MAX_TEXTURE_READS {
        return Err(format!(
            "{texture_reads} texture reads in the composed shader (including prelude); a pipeline shader may write {}",
            horizon_shader_api::check::MAX_TEXTURE_READS
        ));
    }
    contain_backend_translation(|| horizon_shader_api::check::translate_backends(&module, &info))?;
    Ok(shader)
}

fn contain_backend_translation(f: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    match crate::crash::contain(f) {
        Ok(result) => result,
        Err(panic) => Err(format!("translator panicked: {panic}")),
    }
}

/// `fn pipeline_fragment(input: PipelineInput) -> vec4<f32>`, or `-> PipelineSurface` for a
/// pipeline that writes depth, or what the file has instead.
fn signature(module: &naga::Module, depth_write: bool) -> Result<(), (Option<usize>, String)> {
    let returns = if depth_write {
        "PipelineSurface"
    } else {
        "vec4<f32>"
    };
    let expected = format!("expected `fn {FUNCTION}(input: PipelineInput) -> {returns}`");
    let (handle, function) = module
        .functions
        .iter()
        .find(|(_, function)| function.name.as_deref() == Some(FUNCTION))
        .ok_or_else(|| (None, format!("no function `{FUNCTION}`: {expected}")))?;
    let takes_input = matches!(
        function.arguments.as_slice(),
        [argument] if module.types[argument.ty].name.as_deref() == Some("PipelineInput")
    );
    let returns_color = function.result.as_ref().is_some_and(|result| {
        let ty = &module.types[result.ty];
        if depth_write {
            ty.name.as_deref() == Some("PipelineSurface")
        } else {
            matches!(
                ty.inner,
                naga::TypeInner::Vector {
                    size: naga::VectorSize::Quad,
                    scalar: naga::Scalar::F32,
                }
            )
        }
    });
    if takes_input && returns_color {
        Ok(())
    } else {
        let at = module
            .functions
            .get_span(handle)
            .to_range()
            .map(|range| range.start);
        Err((
            at,
            format!("`{FUNCTION}` has another signature: {expected}"),
        ))
    }
}

#[cfg(test)]
mod tests;
