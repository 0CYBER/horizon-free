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
        in.screen.xy / in.screen.w, front);
}
// Coverage only: no light rides in the frame's alpha, and NaN covers nothing.
fn horizon_pipeline_color(result: vec4<f32>) -> vec4<f32> {
    let coverage = clamp(select(0.0, result.a, result.a > 0.0), 0.0, 1.0);
    return vec4<f32>(horizon_encode(result.rgb), coverage);
}
";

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
    binding.validate_syntax()?;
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
}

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
    pub(crate) fn build(
        registered: &[RenderPipeline],
        generation: u64,
        read: impl Fn(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        let mut required = Vec::new();
        let built = registered
            .iter()
            .map(|pipeline| {
                let mut file = fragment_file(&pipeline.fragment);
                let loaded = pipeline
                    .validate_defines()
                    .and_then(|()| match &pipeline.vertex {
                        None => read(&file)
                            .and_then(|text| compose_with(&text, Features::of(pipeline)))
                            .map(BuiltShader::Wgsl),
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
                        optional: pipeline.optional,
                        texture,
                        scene_depth: pipeline.scene_depth,
                        buffers: pipeline.buffers.iter().map(|b| b.size).collect(),
                        depth_write: pipeline.depth_write,
                        geometry_class: pipeline.geometry_class,
                        pack_binding: pipeline.pack_binding.clone(),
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
    let mut define_strings = Vec::with_capacity(pipeline.defines.len() + 1);
    define_strings.push("RENDERPEARL_DEPTH_IS_ZERO_TO_ONE".to_owned());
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
mod tests {
    use super::*;

    /// The composed shader's resource bindings as naga reads them: group, binding, name and
    /// address space.
    fn bindings(shader: &str) -> Vec<(u32, u32, String, naga::AddressSpace)> {
        let module = naga::front::wgsl::parse_str(shader).unwrap();
        module
            .global_variables
            .iter()
            .filter_map(|(_, global)| {
                let at = global.binding.as_ref()?;
                Some((at.group, at.binding, global.name.clone()?, global.space))
            })
            .collect()
    }

    /// Whether the composed shader binds anything in `group`.
    fn binds_group(shader: &str, group: u32) -> bool {
        bindings(shader).iter().any(|(g, ..)| *g == group)
    }

    /// Whether the composed shader's fragment stage writes the fragment's depth.
    fn writes_frag_depth(shader: &str) -> bool {
        let module = naga::front::wgsl::parse_str(shader).unwrap();
        let frag_depth = |binding: &Option<naga::Binding>| {
            matches!(
                binding,
                Some(naga::Binding::BuiltIn(naga::BuiltIn::FragDepth))
            )
        };
        module
            .entry_points
            .iter()
            .filter(|entry| entry.stage == naga::ShaderStage::Fragment)
            .filter_map(|entry| entry.function.result.as_ref())
            .any(|result| {
                frag_depth(&result.binding)
                    || matches!(&module.types[result.ty].inner,
                        naga::TypeInner::Struct { members, .. }
                            if members.iter().any(|m| frag_depth(&m.binding)))
            })
    }

    /// Whether the composed shader binds `name` at `group` and `binding`.
    fn binds(shader: &str, group: u32, binding: u32, name: &str) -> bool {
        bindings(shader)
            .iter()
            .any(|(g, b, n, _)| (*g, *b, n.as_str()) == (group, binding, name))
    }

    #[test]
    fn fragment_cannot_read_vertex_uniform() {
        assert!(compose("fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return horizon_pipeline_view * input.color; }").unwrap_err().contains("horizon_pipeline_view"));
    }

    #[test]
    fn overrides_without_defaults_are_refused() {
        assert!(compose("override strength: f32; fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return input.color * strength; }").unwrap_err().contains("override"));
    }

    const GLOW: &str = "\
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4<f32>(input.color.rgb * (1.0 + sin(frame.time)), input.color.a * input.uv.y);
}
";

    fn pipeline(id: &str, fragment: &str) -> RenderPipeline {
        RenderPipeline::new(
            Identifier::parse(id).unwrap(),
            Identifier::parse(fragment).unwrap(),
            PipelineBlend::Additive,
            WorldDepth::ThroughWalls,
        )
    }
    fn id(text: &str) -> Identifier {
        Identifier::parse(text).unwrap()
    }

    #[test]
    fn a_file_with_the_function_composes_into_a_shader_with_both_entry_points() {
        let shader = compose(GLOW).unwrap();
        let module = naga::front::wgsl::parse_str(&shader).unwrap();
        let entries: Vec<_> = module
            .entry_points
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(entries, [VERTEX_ENTRY, FRAGMENT_ENTRY]);
    }

    #[test]
    fn a_refused_file_says_what_is_wrong_and_where() {
        let refused = |text: &str| compose(text).unwrap_err();
        assert!(refused("").starts_with("no function `pipeline_fragment`"));
        assert!(
            refused("fn pipeline_fragment(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(1.0); }")
                .contains("another signature")
        );
        assert!(
            refused(
                "fn pipeline_fragment(input: PipelineInput) -> vec3<f32> { return input.position; }"
            )
            .contains("another signature")
        );
        // A syntax error is reported on the file's own line, not the composed shader's.
        let broken = "// a comment\nfn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    return vec4<f32>(1.0)\n}\n";
        let message = refused(broken);
        assert!(
            message.starts_with("line 3:") || message.starts_with("line 4:"),
            "{message}"
        );
        // A type error is found by validation, with the file's line too.
        let mistyped = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    let x: f32 = input.uv;\n    return vec4<f32>(x);\n}\n";
        assert!(
            refused(mistyped).starts_with("line 2:"),
            "{}",
            refused(mistyped)
        );
        assert!(
            refused(&format!(
                "@group(0) @binding(2) var<uniform> mine: vec4<f32>;\n{GLOW}"
            ))
            .contains("declares a binding")
        );
        assert!(
            refused(&format!(
                "{GLOW}@fragment fn mine() -> @location(0) vec4<f32> {{ return vec4<f32>(1.0); }}\n"
            ))
            .contains("declares an entry point")
        );
    }

    #[test]
    fn an_optional_pipeline_that_fails_leaves_the_others_drawing_and_refuses_its_own_use() {
        let registered = [
            pipeline("example:glow", "example:glow"),
            pipeline("example:broken", "example:broken").optional(),
            pipeline("example:missing", "example:nested/missing").optional(),
            pipeline("example:driver", "example:glow").optional(),
        ];
        let read = |file: &str| match file {
            "assets/example/shaders/pipeline/glow.wgsl" => Ok(GLOW.to_owned()),
            "assets/example/shaders/pipeline/broken.wgsl" => Ok("fn nothing() {}".to_owned()),
            "assets/example/shaders/pipeline/nested/missing.wgsl" => Err("not found".to_owned()),
            other => panic!("read {other}"),
        };
        let set = Pipelines::build(&registered, 7, read).unwrap();

        let glow = set.resolve(&id("example:glow")).unwrap();
        assert_eq!(set.slot(glow), Ok(0));
        let built = set.built()[0].as_ref().unwrap();
        assert_eq!(
            (built.blend, built.depth),
            (PipelineBlend::Additive, WorldDepth::ThroughWalls)
        );
        assert_eq!(
            set.resolve(&id("example:broken")),
            Err(RenderPipelineError::Invalid)
        );
        assert_eq!(
            set.resolve(&id("example:missing")),
            Err(RenderPipelineError::Invalid)
        );
        assert_eq!(
            set.resolve(&id("example:never")),
            Err(RenderPipelineError::Unknown)
        );

        // The GPU turns down a pipeline the load built: it is reported once, a handle taken
        // before is refused, and the rest still draw.
        let driver = set.resolve(&id("example:driver")).unwrap();
        assert!(set.invalidate(3));
        assert!(!set.invalidate(3));
        assert_eq!(set.slot(driver), Err(RenderPipelineError::Invalid));
        assert_eq!(
            set.resolve(&id("example:driver")),
            Err(RenderPipelineError::Invalid)
        );
        assert_eq!(set.slot(glow), Ok(0));
    }

    #[test]
    fn a_required_pipeline_that_fails_fails_the_load_by_name() {
        let registered = [
            pipeline("example:glow", "example:glow"),
            pipeline("example:beam", "example:beam"),
            pipeline("example:extra", "example:extra").optional(),
        ];
        let before = Pipelines::build(&registered, 7, |_| Ok(GLOW.to_owned())).unwrap();
        let handle = before.resolve(&id("example:beam")).unwrap();

        // A pack broke the required beam and the optional extra: the load fails naming the
        // required one only, so nothing of it is published and the previous load still draws.
        let error = Pipelines::build(&registered, 8, |file| match file {
            "assets/example/shaders/pipeline/glow.wgsl" => Ok(GLOW.to_owned()),
            _ => Ok("garbage".to_owned()),
        })
        .unwrap_err();
        assert!(
            error.starts_with(
                "required render pipeline example:beam from mod  refused: assets/example/shaders/pipeline/beam.wgsl: "
            ),
            "{error}"
        );
        assert!(!error.contains("example:glow"), "{error}");
        assert!(!error.contains("example:extra"), "{error}");
        assert_eq!(before.slot(handle), Ok(1));
    }

    #[test]
    fn initial_required_failure_has_a_literal_message() {
        let registered = [pipeline("example:glow", "example:glow")];
        let error = Pipelines::build(&registered, 7, |_| Err("not found".to_owned())).unwrap_err();
        assert_eq!(
            error,
            "required render pipeline example:glow from mod  refused: assets/example/shaders/pipeline/glow.wgsl: not found"
        );
    }

    #[test]
    fn a_reload_makes_old_handles_stale_and_can_fix_or_break_a_pipeline() {
        let registered = [pipeline("example:glow", "example:glow").optional()];
        let before = Pipelines::build(&registered, 7, |_| Ok(GLOW.to_owned())).unwrap();
        let handle = before.resolve(&id("example:glow")).unwrap();

        // A pack replaced the file with one that doesn't compile: the pipeline is invalid in
        // the new load, and the old handle is stale there, not silently redirected.
        let broken = Pipelines::build(&registered, 8, |_| Ok("garbage".to_owned())).unwrap();
        assert_eq!(broken.slot(handle), Err(RenderPipelineError::Stale));
        assert_eq!(
            broken.resolve(&id("example:glow")),
            Err(RenderPipelineError::Invalid)
        );

        let fixed = Pipelines::build(&registered, 9, |_| Ok(GLOW.to_owned())).unwrap();
        assert_eq!(fixed.slot(handle), Err(RenderPipelineError::Stale));
        let again = fixed.resolve(&id("example:glow")).unwrap();
        assert_eq!(fixed.slot(again), Ok(0));
    }

    /// A textured pipeline's file can call `pipeline_texture`; an untextured one is told why
    /// it can't, and neither may declare a binding of its own.
    const TEXTURED: Features = Features {
        textured: true,
        scene_depth: false,
        buffers: &[],
        depth_write: false,
    };

    #[test]
    fn only_a_textured_pipeline_samples_and_neither_binds_its_own() {
        let sample = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv) * input.color; }";
        let shader = compose_with(sample, TEXTURED).unwrap();
        assert!(binds(&shader, 2, 0, "horizon_pipeline_texture"));
        assert!(
            compose(sample)
                .unwrap_err()
                .contains("RenderPipeline::textured")
        );
        let own = "@group(1) @binding(3) var<uniform> mine: f32;
fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv) * mine; }";
        assert!(
            compose_with(own, TEXTURED)
                .unwrap_err()
                .contains("declares a binding")
        );
        // Untextured pipelines compose as before: no group 2.
        assert!(!binds_group(&compose(GLOW).unwrap(), 2));
    }

    const DEPTH: &str = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4<f32>(pipeline_scene_depth(input), pipeline_scene_distance(input), length(pipeline_scene_position(input)), 1.0);
}";
    const READS_DEPTH: Features = Features {
        textured: false,
        scene_depth: true,
        buffers: &[],
        depth_write: false,
    };

    /// A pipeline registered with `reads_scene_depth` can call the scene depth functions and
    /// builds as one that reads it; any other is told what to register, and keeps its shader
    /// as it was.
    #[test]
    fn only_a_depth_reading_pipeline_reads_the_scene_depth() {
        let shader = compose_with(DEPTH, READS_DEPTH).unwrap();
        assert!(
            bindings(&shader)
                .iter()
                .any(|(group, _, name, _)| *group == 1 && name == "horizon_pipeline_scene_depth")
        );
        assert!(
            compose(DEPTH)
                .unwrap_err()
                .contains("RenderPipeline::reads_scene_depth")
        );
        assert!(!binds_group(&compose(GLOW).unwrap(), 1));
        let both = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv) * pipeline_scene_depth(input); }";
        let textured_and_depth = Features {
            textured: true,
            scene_depth: true,
            buffers: &[],
            depth_write: false,
        };
        assert!(compose_with(both, textured_and_depth).is_ok());
        let own = format!("@group(1) @binding(2) var<uniform> mine: f32;\n{DEPTH}");
        assert!(
            compose_with(&own, READS_DEPTH)
                .unwrap_err()
                .contains("declares a binding")
        );

        let registered = [
            pipeline("example:depth", "example:depth").reads_scene_depth(),
            pipeline("example:flat", "example:depth").optional(),
        ];
        let set = Pipelines::build(&registered, 1, |_| Ok(DEPTH.to_owned())).unwrap();
        assert!(set.built()[0].as_ref().unwrap().scene_depth);
        assert!(set.built()[1].is_none(), "not registered to read it");
        let glow = Pipelines::build(&registered[..1], 2, |_| Ok(GLOW.to_owned())).unwrap();
        assert!(
            glow.built()[0].as_ref().unwrap().scene_depth,
            "the registration decides, not the file"
        );
    }

    /// A pipeline registered with `writes_depth` returns its surface, a colour and where it is,
    /// and its fragment stage writes that point's depth; any other pipeline is told what to
    /// register, and a depth-writing one that returns a colour is told what to return.
    #[test]
    fn a_depth_writing_pipeline_returns_its_surface() {
        let surface = "fn pipeline_fragment(input: PipelineInput) -> PipelineSurface {
    return PipelineSurface(input.color, input.position * 1.5);
}";
        let writes = Features {
            depth_write: true,
            ..Features::default()
        };
        let shader = compose_with(surface, writes).unwrap();
        assert!(writes_frag_depth(&shader));
        assert!(
            compose(surface)
                .unwrap_err()
                .contains("RenderPipeline::writes_depth"),
            "{:?}",
            compose(surface)
        );
        assert!(
            compose_with(GLOW, writes)
                .unwrap_err()
                .contains("PipelineSurface")
        );
        assert!(!writes_frag_depth(&compose(GLOW).unwrap()));

        let registered = [pipeline("example:surface", "example:surface").writes_depth()];
        let set = Pipelines::build(&registered, 1, |_| Ok(surface.to_owned())).unwrap();
        assert!(set.built()[0].as_ref().unwrap().depth_write);
    }

    /// A pipeline reads its buffers by the names it registered them with, as arrays of
    /// `vec4<f32>` in group 2 after a texture's bindings; a file naming one it didn't register
    /// is refused, and the load keeps each buffer's size.
    #[test]
    fn a_pipeline_reads_its_buffers_by_the_names_it_gave() {
        use mod_api::PipelineBuffer;
        let reads = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return blasts[0] + grid[arrayLength(&grid) - 1u];
}";
        let buffers = [
            PipelineBuffer::new("blasts", 64),
            PipelineBuffer::new("grid", 16),
        ];
        let shader = compose_with(
            reads,
            Features {
                buffers: &buffers,
                ..Features::default()
            },
        )
        .unwrap();
        let read = naga::AddressSpace::Storage {
            access: naga::StorageAccess::LOAD,
        };
        let found = bindings(&shader);
        for (binding, name) in [(3, "blasts"), (4, "grid")] {
            assert!(
                found.contains(&(2, binding, name.to_owned(), read)),
                "{name} at 2, {binding}: {found:?}"
            );
        }
        assert!(compose(reads).unwrap_err().contains("blasts"));
        let textured = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> { return pipeline_texture(input.uv) * blasts[0]; }";
        let both = Features {
            textured: true,
            buffers: &buffers[..1],
            ..Features::default()
        };
        assert!(compose_with(textured, both).is_ok());

        let registered = [pipeline("example:blasts", "example:blasts")
            .reads_buffer("blasts", 64)
            .reads_buffer("grid", 32)];
        let set = Pipelines::build(&registered, 1, |_| Ok(reads.to_owned())).unwrap();
        assert_eq!(set.built()[0].as_ref().unwrap().buffers, [64, 32]);
    }

    /// Every pipeline's input has its fragment's pixel, its place in the view and which side of
    /// the quad it is.
    #[test]
    fn the_input_has_the_pixel_the_place_and_the_side() {
        let side = "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return vec4<f32>(input.pixel / frame.viewport + input.screen, select(0.0, 1.0, input.front_facing), 1.0);
}";
        assert!(compose(side).is_ok(), "{:?}", compose(side));
    }

    /// Sprites are named as the 2D atlas names them; an id naming a file is refused by name,
    /// and a required pipeline's refusal fails the load with the named cause.
    #[test]
    fn a_textured_pipeline_names_its_sprite_and_refuses_a_file_path() {
        use mod_api::PipelineTexture;
        let pipeline = |id: &str| {
            let name = Identifier::parse("test:glow").unwrap();
            RenderPipeline::new(
                name.clone(),
                name,
                PipelineBlend::Additive,
                WorldDepth::Tested,
            )
            .textured(PipelineTexture::Sprite(Identifier::parse(id).unwrap()))
        };
        let shader = |_: &str| Ok(GLOW.to_owned());
        let built = |id| {
            Pipelines::build(&[pipeline(id)], 1, shader)
                .map(|set| set.built()[0].as_ref().unwrap().texture.clone().unwrap())
        };
        assert_eq!(
            built("minecraft:block/stone"),
            Ok(BuiltTexture::Sprite("block/stone".into()))
        );
        assert_eq!(
            built("powah:block/energy_charge"),
            Ok(BuiltTexture::Sprite("powah:block/energy_charge".into()))
        );
        assert_eq!(
            load_texture(&PipelineTexture::Sprite(
                Identifier::parse("test:textures/glow").unwrap()
            )),
            Err(PipelineTextureError::NotASpriteKey)
        );
        assert_eq!(
            built("test:effect/glow.png"),
            Err("required render pipeline test:glow from mod  refused: its texture: NotASpriteKey: the id names a file, not a sprite key".into())
        );
    }

    /// `pipeline_texture`'s texel arithmetic: `uv` 0 to 1 spans the sprite's rect once, the far
    /// edge and every repeat (negative too) land back inside it, never on a neighbour's texel.
    #[test]
    fn the_repeat_picks_integer_texels_inside_the_rect_for_any_uv() {
        // A 16 x 16 sprite at texel (32, 16) of a 64 x 64 atlas.
        let rect = [0.5, 0.25, 0.75, 0.5];
        let at = |u: f32, v: f32| repeat_texel([u, v], rect, [64, 64]);
        assert_eq!(at(0.0, 0.0), [32, 16], "the near corner");
        assert_eq!(at(0.5, 0.5), [40, 24]);
        assert_eq!(
            at(0.999_999, 0.999_999),
            [47, 31],
            "just inside the far edge"
        );
        assert_eq!(at(1.0, 1.0), [32, 16], "the far edge repeats to the start");
        assert_eq!(at(2.5, 3.0625), [40, 17], "repeated");
        assert_eq!(
            at(-0.0625, -0.25),
            [47, 28],
            "negative wraps from the far side"
        );
        assert_eq!(at(-1.0, -2.0), [32, 16]);
        // So small a negative that its fraction rounds to 1.0 still stays inside.
        assert_eq!(at(-1.0e-9, -1.0e-9), [47, 31]);
        assert_eq!(at(-1000.5, 1000.75), [40, 28]);
        // The 2x1 atlas's right half: always its one texel.
        for u in [0.0, 0.25, 0.999, 1.0, -0.5, 7.75] {
            assert_eq!(
                repeat_texel([u, u], [0.5, 0.0, 1.0, 1.0], [2, 1]),
                [1, 0],
                "{u}"
            );
        }
        // The left half: never the right's.
        for u in [0.0, 0.999, -0.001, 3.5] {
            assert_eq!(
                repeat_texel([u, 0.0], [0.0, 0.0, 0.5, 1.0], [2, 1]),
                [0, 0],
                "{u}"
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn over_cap_shaders_are_refused() {
        // Exceed MAX_EXPRESSIONS: each `x = x + 1.0;` emits several naga expressions.
        let mut big = String::from(
            "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    var x = input.color.r;\n",
        );
        for _ in 0..horizon_shader_api::check::MAX_EXPRESSIONS / 2 {
            big.push_str("    x = x + 1.0;\n");
        }
        big.push_str("    return vec4<f32>(x, input.color.gba);\n}\n");
        let err = compose(&big).unwrap_err();
        assert!(
            err.contains("expressions")
                && err.contains(&horizon_shader_api::check::MAX_EXPRESSIONS.to_string()),
            "{err}"
        );

        // Exceed MAX_TEXTURE_READS (64): 65 direct texture samples on the pipeline's texture.
        let mut many_reads = String::from(
            "fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    var acc = vec4<f32>(0.0);\n",
        );
        for _ in 0..=horizon_shader_api::check::MAX_TEXTURE_READS {
            many_reads.push_str(
                "    acc += textureSample(horizon_pipeline_texture, horizon_pipeline_sampler, input.uv);\n",
            );
        }
        many_reads.push_str("    return acc;\n}\n");
        let err = compose_with(&many_reads, TEXTURED).unwrap_err();
        assert!(
            err.contains("texture reads")
                && err.contains(&horizon_shader_api::check::MAX_TEXTURE_READS.to_string()),
            "{err}"
        );
    }

    #[test]
    fn semantic_refusals_report_the_files_own_line() {
        let view = "// header\nfn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    return horizon_pipeline_view * input.color;\n}\n";
        let err = compose(view).unwrap_err();
        assert!(
            err.starts_with("line 3:") && err.contains("horizon_pipeline_view"),
            "{err}"
        );

        let ov = "// header\n\noverride strength: f32 = 1.0;\nfn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    return input.color * strength;\n}\n";
        let err = compose(ov).unwrap_err();
        assert!(
            err.starts_with("line 3:") && err.contains("override"),
            "{err}"
        );

        let sig = "// header\nfn pipeline_fragment(uv: vec2<f32>) -> vec4<f32> {\n    return vec4<f32>(1.0);\n}\n";
        let err = compose(sig).unwrap_err();
        assert!(
            err.starts_with("line 2:") && err.contains("another signature"),
            "{err}"
        );

        let binding = "// header\n@group(0) @binding(2) var<uniform> mine: vec4<f32>;\nfn pipeline_fragment(input: PipelineInput) -> vec4<f32> {\n    return input.color * mine;\n}\n";
        let err = compose(binding).unwrap_err();
        assert!(
            err.starts_with("line 2:") && err.contains("declares a binding"),
            "{err}"
        );

        let entry = format!(
            "{GLOW}\n@fragment fn mine() -> @location(0) vec4<f32> {{\n    return vec4<f32>(1.0);\n}}\n"
        );
        let err = compose(&entry).unwrap_err();
        assert!(
            err.starts_with("line 6:") && err.contains("declares an entry point"),
            "{err}"
        );
    }

    #[test]
    fn backend_writer_panics_are_contained_as_refusals() {
        let err = contain_backend_translation(|| panic!("simulated backend ICE"))
            .expect_err("panic should produce a refusal message");
        assert!(
            err.contains("translator panicked") && err.contains("simulated backend ICE"),
            "{err}"
        );
    }

    #[test]
    fn pack_binding_validation_rejects_reserved_names_and_cross_mod_collisions() {
        use mod_api::{PackDepthTarget, PackUniformDecl};

        let make = |id: &str, binding: PackBinding| {
            RenderPipeline::new(
                Identifier::parse(id).unwrap(),
                Identifier::parse(id).unwrap(),
                PipelineBlend::Translucent,
                WorldDepth::Tested,
            )
            .pack_binding(binding)
        };

        // Reserved sampler collision (colortex0 / depthtex0 / shadowcolor0).
        let mut reserved_sampler = vec![
            make(
                "moda:bad_colortex",
                PackBinding::new().depth_target(PackDepthTarget::new("a", "colortex0", true)),
            ),
            make(
                "moda:bad_depth",
                PackBinding::new().depth_target(PackDepthTarget::new("b", "depthtex0", true)),
            ),
            make(
                "moda:bad_shadow",
                PackBinding::new().depth_target(PackDepthTarget::new("c", "shadowcolor0", true)),
            ),
            make(
                "moda:good",
                PackBinding::new().depth_target(PackDepthTarget::new("ok", "modAuxDepth", true)),
            ),
        ];
        validate_pack_bindings(&mut reserved_sampler);
        assert_eq!(reserved_sampler.len(), 1);
        assert_eq!(reserved_sampler[0].id.to_string(), "moda:good");

        // Reserved uniform collision (`cameraPosition`, `renderStage`, `hz_target`).
        let mut reserved_uniform = vec![
            make(
                "moda:bad_cam",
                PackBinding::new().uniform(PackUniformDecl::new(
                    "cameraPosition",
                    PackUniformType::Vec3,
                )),
            ),
            make(
                "moda:bad_draw",
                PackBinding::new()
                    .uniform(PackUniformDecl::new("renderStage", PackUniformType::Int)),
            ),
            make(
                "moda:ok_u",
                PackBinding::new().uniform(
                    PackUniformDecl::new("modCustomTime", PackUniformType::Float)
                        .with_previous("prevModCustomTime"),
                ),
            ),
        ];
        validate_pack_bindings(&mut reserved_uniform);
        assert_eq!(reserved_uniform.len(), 1);
        assert_eq!(reserved_uniform[0].id.to_string(), "moda:ok_u");

        // Cross-mod collision check via validate_one_pack_binding directly.
        let mut defines = HashMap::new();
        defines.insert(
            "SHARED_DEF".to_owned(),
            ("mod_a".to_owned(), "1".to_owned()),
        );
        let mut depth_samplers = HashMap::new();
        depth_samplers.insert(
            "modAuxDepth".to_owned(),
            ("mod_a".to_owned(), "shared_depth".to_owned()),
        );
        let mut depth_ids = HashMap::new();
        depth_ids.insert("shared_depth".to_owned(), "mod_a".to_owned());
        let mut uniforms = HashMap::new();
        uniforms.insert(
            "modUniform".to_owned(),
            ("mod_a".to_owned(), None, PackUniformType::Vec3),
        );

        // Same mod sharing depth_target.id, define with identical value, or uniform with
        // identical type is permitted.
        assert!(
            validate_one_pack_binding(
                "mod_a",
                &PackBinding::new()
                    .define("SHARED_DEF", "1")
                    .depth_target(PackDepthTarget::new("shared_depth", "modAuxDepth", false))
                    .uniform(PackUniformDecl::new("modUniform", PackUniformType::Vec3)),
                &defines,
                &depth_samplers,
                &depth_ids,
                &uniforms,
            )
            .is_ok()
        );
        // Same mod redeclaring a define with a different value or a uniform with a different
        // type is refused.
        assert!(
            validate_one_pack_binding(
                "mod_a",
                &PackBinding::new().define("SHARED_DEF", "2"),
                &defines,
                &depth_samplers,
                &depth_ids,
                &uniforms,
            )
            .is_err()
        );
        assert!(
            validate_one_pack_binding(
                "mod_a",
                &PackBinding::new()
                    .uniform(PackUniformDecl::new("modUniform", PackUniformType::Float)),
                &defines,
                &depth_samplers,
                &depth_ids,
                &uniforms,
            )
            .is_err()
        );
        // Different mod collides on define, depth_id, depth_sampler, or uniform.
        assert!(
            validate_one_pack_binding(
                "mod_b",
                &PackBinding::new().define("SHARED_DEF", "1"),
                &defines,
                &depth_samplers,
                &depth_ids,
                &uniforms,
            )
            .is_err()
        );
        assert!(
            validate_one_pack_binding(
                "mod_b",
                &PackBinding::new().depth_target(PackDepthTarget::new(
                    "shared_depth",
                    "otherSampler",
                    true
                )),
                &defines,
                &depth_samplers,
                &depth_ids,
                &uniforms,
            )
            .is_err()
        );
        assert!(
            validate_one_pack_binding(
                "mod_b",
                &PackBinding::new()
                    .uniform(PackUniformDecl::new("modUniform", PackUniformType::Vec3,)),
                &defines,
                &depth_samplers,
                &depth_ids,
                &uniforms,
            )
            .is_err()
        );
    }

    #[test]
    fn pack_program_requests_are_slot_aware_and_keep_uniform_only_bindings() {
        use mod_api::PackUniformDecl;

        let opaque = RenderPipeline::new(
            Identifier::parse("mine:opaque").unwrap(),
            Identifier::parse("mine:opaque").unwrap(),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .geometry_class(PipelineGeometryClass::Terrain)
        .pack_binding(PackBinding::new().programs(vec!["gbuffers_terrain".into()]));

        let translucent = RenderPipeline::new(
            Identifier::parse("mine:water").unwrap(),
            Identifier::parse("mine:water").unwrap(),
            PipelineBlend::Additive,
            WorldDepth::Tested,
        )
        .geometry_class(PipelineGeometryClass::Translucent)
        .pack_binding(PackBinding::new().programs(vec!["gbuffers_water".into()]));

        let uniform_only = RenderPipeline::new(
            Identifier::parse("mine:uniforms").unwrap(),
            Identifier::parse("mine:uniforms").unwrap(),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .pack_binding(
            PackBinding::new()
                .define("MOD_ACTIVE", "1")
                .uniform(PackUniformDecl::new("modPhase", PackUniformType::Float)),
        );

        let class_only = RenderPipeline::new(
            Identifier::parse("mine:class_terrain").unwrap(),
            Identifier::parse("mine:class_terrain").unwrap(),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .geometry_class(PipelineGeometryClass::Terrain);

        let plain_basic = RenderPipeline::new(
            Identifier::parse("mine:plain").unwrap(),
            Identifier::parse("mine:plain").unwrap(),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        );

        let requests =
            pack_program_requests_of(&[opaque, translucent, uniform_only, class_only, plain_basic]);
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0].default_blend, None);
        assert!(requests[1].default_blend.is_some());
        assert_eq!(requests[2].programs, ["gbuffers_basic"]);
        assert_eq!(requests[2].uniforms.len(), 1);
        assert_eq!(requests[2].defines, vec![("MOD_ACTIVE".into(), "1".into())]);
        assert_eq!(requests[3].pipeline_slot, 3);
        assert_eq!(
            requests[3].slot,
            horizon_shaders::ModPassSlot::AfterOpaqueGbuffers
        );
        assert_eq!(requests[3].default_blend, None);
        assert_eq!(
            requests[3].programs,
            [
                "gbuffers_terrain",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic",
            ]
        );
    }

    const VANILLA_PROJECTION_INC: &str =
        "layout(std140) uniform Projection {\n    mat4 ProjMat;\n};\n";
    const VANILLA_DYNAMIC_TRANSFORMS_INC: &str = "\
layout(std140) uniform DynamicTransforms {
    mat4 ModelViewMat;
    mat4 TextureMat;
    vec4 ColorModulator;
    vec3 ModelOffset;
};
";
    const GLSL_VSH: &str = "\
#version 330
#include <minecraft:projection.glsl>
#include <minecraft:dynamictransforms.glsl>
#include \"beam_common.glsl\"
in vec3 Position;
in vec2 UV0;
in vec4 Color;
out vec2 texCoord0;
out vec4 vertexColor;
void main() {
    gl_Position = ProjMat * ModelViewMat * vec4(Position * BEAM_SCALE, 1.0);
    texCoord0 = UV0;
    vertexColor = Color;
}
";
    const GLSL_FSH: &str = "\
#version 330
#include <minecraft:dynamictransforms.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    vec4 c = vertexColor * ColorModulator;
#ifdef BOOST_BRIGHTNESS
    c.rgb *= float(BOOST_FACTOR);
#endif
    fragColor = vec4(c.rgb * texCoord0.y, c.a);
}
";

    #[test]
    fn glsl_core_shader_with_defines_and_includes_builds_alongside_wgsl() {
        let registered = [
            pipeline("example:wgsl_glow", "example:glow"),
            pipeline("example:glsl_beam", "example:fx/beam")
                .vertex_shader(id("example:fx/beam"))
                .define("BOOST_BRIGHTNESS")
                .define_value("BOOST_FACTOR", "2"),
        ];
        let read = |file: &str| match file {
            "assets/example/shaders/pipeline/glow.wgsl" => Ok(GLOW.to_owned()),
            "assets/example/shaders/core/fx/beam.vsh" => Ok(GLSL_VSH.to_owned()),
            "assets/example/shaders/core/fx/beam.fsh" => Ok(GLSL_FSH.to_owned()),
            "assets/example/shaders/core/fx/beam_common.glsl" => {
                Ok("const float BEAM_SCALE = 1.25;\n".to_owned())
            }
            "assets/minecraft/shaders/include/projection.glsl" => {
                Ok(VANILLA_PROJECTION_INC.to_owned())
            }
            "assets/minecraft/shaders/include/dynamictransforms.glsl" => {
                Ok(VANILLA_DYNAMIC_TRANSFORMS_INC.to_owned())
            }
            other => Err(format!("not found: {other}")),
        };
        let set = Pipelines::build(&registered, 11, read).unwrap();
        let wgsl_ref = set.resolve(&id("example:wgsl_glow")).unwrap();
        let glsl_ref = set.resolve(&id("example:glsl_beam")).unwrap();
        assert_eq!(set.slot(wgsl_ref), Ok(0));
        assert_eq!(set.slot(glsl_ref), Ok(1));
        assert!(matches!(
            set.built()[0].as_ref().unwrap().shader,
            BuiltShader::Wgsl(_)
        ));
        assert!(matches!(
            set.built()[1].as_ref().unwrap().shader,
            BuiltShader::Glsl(_)
        ));
    }

    #[test]
    fn glsl_textured_pipeline_supports_sampler0_and_sprite_include_and_refuses_when_untextured() {
        let textured_fsh = "\
#version 330
uniform sampler2D Sampler0;
#include <horizon:pipeline_sprite.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = sampleSprite(texCoord0) * vertexColor;
}
";
        let simple_vsh = "\
#version 330
#include <minecraft:projection.glsl>
in vec3 Position;
in vec2 UV0;
in vec4 Color;
out vec2 texCoord0;
out vec4 vertexColor;
void main() {
    gl_Position = ProjMat * vec4(Position, 1.0);
    texCoord0 = UV0;
    vertexColor = Color;
}
";
        let read = |file: &str| match file {
            "assets/example/shaders/core/tex.vsh" => Ok(simple_vsh.to_owned()),
            "assets/example/shaders/core/tex.fsh" => Ok(textured_fsh.to_owned()),
            "assets/minecraft/shaders/include/projection.glsl" => {
                Ok(VANILLA_PROJECTION_INC.to_owned())
            }
            other => Err(format!("not found: {other}")),
        };
        let good = [pipeline("example:tex", "example:tex")
            .vertex_shader(id("example:tex"))
            .textured(PipelineTexture::Sprite(id("minecraft:block/stone")))];
        let set = Pipelines::build(&good, 1, read).unwrap();
        assert!(set.resolve(&id("example:tex")).is_ok());

        // Without `.textured(...)`, Sampler0 is refused naming the fragment file.
        let untextured_fsh = "\
#version 330
uniform sampler2D Sampler0;
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = texture(Sampler0, texCoord0) * vertexColor;
}
";
        let bad = [pipeline("example:untex", "example:untex").vertex_shader(id("example:tex"))];
        let err = Pipelines::build(&bad, 1, |file| match file {
            "assets/example/shaders/core/tex.vsh" => Ok(simple_vsh.to_owned()),
            "assets/example/shaders/core/untex.fsh" => Ok(untextured_fsh.to_owned()),
            "assets/minecraft/shaders/include/projection.glsl" => {
                Ok(VANILLA_PROJECTION_INC.to_owned())
            }
            other => Err(format!("not found: {other}")),
        })
        .unwrap_err();
        assert!(
            err.contains("assets/example/shaders/core/untex.fsh") && err.contains("Sampler0"),
            "{err}"
        );
    }

    #[test]
    fn glsl_errors_locate_the_failing_stage_file_and_line() {
        let broken_vsh = "\
#version 330
#include <minecraft:projection.glsl>
in vec3 Position;
void main() {
    gl_Position = ProjMat * vec4(undefined_var, 1.0);
}
";
        let ok_vsh = "\
#version 330
#include <minecraft:projection.glsl>
in vec3 Position;
out vec4 vertexColor;
void main() {
    gl_Position = ProjMat * vec4(Position, 1.0);
    vertexColor = vec4(1.0);
}
";
        let broken_fsh = "\
#version 330
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = missing_symbol;
}
";
        let read = |file: &str| match file {
            "assets/example/shaders/core/bad_v.vsh" => Ok(broken_vsh.to_owned()),
            "assets/example/shaders/core/ok.vsh" => Ok(ok_vsh.to_owned()),
            "assets/example/shaders/core/bad_f.fsh" => Ok(broken_fsh.to_owned()),
            "assets/example/shaders/core/ok.fsh" => Ok(GLSL_FSH.to_owned()),
            "assets/minecraft/shaders/include/projection.glsl" => {
                Ok(VANILLA_PROJECTION_INC.to_owned())
            }
            "assets/minecraft/shaders/include/dynamictransforms.glsl" => {
                Ok(VANILLA_DYNAMIC_TRANSFORMS_INC.to_owned())
            }
            other => Err(format!("not found: {other}")),
        };

        let v_err = Pipelines::build(
            &[pipeline("example:bad_v", "example:ok").vertex_shader(id("example:bad_v"))],
            1,
            read,
        )
        .unwrap_err();
        assert!(
            v_err.contains("assets/example/shaders/core/bad_v.vsh")
                && v_err.contains("vertex shader")
                && v_err.contains("line 5 ("),
            "{v_err}"
        );

        let f_err = Pipelines::build(
            &[pipeline("example:bad_f", "example:bad_f").vertex_shader(id("example:ok"))],
            1,
            read,
        )
        .unwrap_err();
        assert!(
            f_err.contains("assets/example/shaders/core/bad_f.fsh")
                && f_err.contains("fragment shader")
                && f_err.contains("line 5 ("),
            "{f_err}"
        );

        let included = Pipelines::build(
            &[pipeline("example:include", "example:bad_f").vertex_shader(id("example:ok"))],
            1,
            |path| match path {
                "assets/example/shaders/core/bad_f.fsh" => Ok(broken_fsh.replace(
                    "    fragColor = missing_symbol;",
                    "#include <example:bad.glsl>",
                )),
                "assets/example/shaders/include/bad.glsl" => {
                    Ok("// header\nfragColor = missing_symbol;".into())
                }
                _ => read(path),
            },
        )
        .unwrap_err();
        assert!(
            included.contains("assets/example/shaders/include/bad.glsl: line 2 ("),
            "{included}"
        );

        // A helper taking `sampler2D` included above `uniform sampler2D Sampler0;` is moved past
        // the declaration by `glsl_fixups`; errors inside the moved helper and after it in the
        // stage file still report their original file and line.
        let moved_stage = "\
#version 330
#include <example:shade.glsl>
uniform sampler2D Sampler0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = shade(Sampler0, vertexColor.xy);
}
";
        let moved_helper_err = Pipelines::build(
            &[pipeline("example:moved_helper", "example:moved")
                .vertex_shader(id("example:ok"))
                .textured(PipelineTexture::Sprite(id("minecraft:block/stone")))],
            1,
            |path| match path {
                "assets/example/shaders/core/moved.fsh" => Ok(moved_stage.to_owned()),
                "assets/example/shaders/include/shade.glsl" => Ok("\
vec4 shade(sampler2D s, vec2 uv) {
    vec4 t = texture(s, uv);
    return t + missing_in_helper;
}"
                .into()),
                _ => read(path),
            },
        )
        .unwrap_err();
        assert!(
            moved_helper_err.contains("assets/example/shaders/include/shade.glsl: line 3 ("),
            "{moved_helper_err}"
        );

        let after_moved_err = Pipelines::build(
            &[pipeline("example:after_moved", "example:moved")
                .vertex_shader(id("example:ok"))
                .textured(PipelineTexture::Sprite(id("minecraft:block/stone")))],
            1,
            |path| match path {
                "assets/example/shaders/core/moved.fsh" => Ok(moved_stage.replace(
                    "    fragColor = shade(Sampler0, vertexColor.xy);",
                    "    fragColor = shade(Sampler0, vertexColor.xy) + missing_in_stage;",
                )),
                "assets/example/shaders/include/shade.glsl" => Ok("\
vec4 shade(sampler2D s, vec2 uv) {
    vec4 t = texture(s, uv);
    return t;
}"
                .into()),
                _ => read(path),
            },
        )
        .unwrap_err();
        assert!(
            after_moved_err.contains("assets/example/shaders/core/moved.fsh")
                && after_moved_err.contains("line 7 ("),
            "{after_moved_err}"
        );

        // Optional broken GLSL pipeline resolves Invalid while a healthy one still resolves.
        let mixed = [
            pipeline("example:bad_opt", "example:bad_f")
                .vertex_shader(id("example:ok"))
                .optional(),
            pipeline("example:wgsl_ok", "example:glow"),
        ];
        let set = Pipelines::build(&mixed, 2, |file| match file {
            "assets/example/shaders/pipeline/glow.wgsl" => Ok(GLOW.to_owned()),
            other => read(other),
        })
        .unwrap();
        assert_eq!(
            set.resolve(&id("example:bad_opt")),
            Err(RenderPipelineError::Invalid)
        );
        assert!(set.resolve(&id("example:wgsl_ok")).is_ok());
    }
}
