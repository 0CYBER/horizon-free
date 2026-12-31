//! The post stage of Horizon's own shader packs (docs/shaders.md): each `[[post]]` pass is a
//! full-screen pipeline built from its checked naga module (`horizon_shader_api::check`), with
//! the pack's options as pipeline constants. A pass reads bind group 3: the frame, the world's
//! colour and depth, the previous pass's output and two samplers. The passes read and write
//! linear light in half-float targets, so values over 1 carry to the next; the tonemap stage
//! draws the last one's picture onto the screen. Every stage of a pack reads the same `frame`,
//! written once a frame (`NativeFrame`).

use glam::{Mat4, Vec3};
use horizon_shader_api::{
    Frame as FrameInputs, Primaries, StageKind,
    check::CheckedStage,
    stages::{
        GROUP, MOTION_BINDING, POST_ALBEDO_BINDING, POST_HAND_MASK_BINDING,
        POST_OPAQUE_COLOR_BINDING, POST_OPAQUE_DEPTH_BINDING, POST_SHADOW_EXTRA_BINDING,
        POST_SHADOW_SPRITE_BINDING, POST_TRANSLUCENT_SURFACE_BINDING,
    },
};

use super::{Frame, external::OpaqueCopy};

pub(super) const INTERMEDIATE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

#[path = "native_kept.rs"]
pub(super) mod kept;
/// The scene the post passes of a pack with `[ray_tracing]` trace.
#[path = "native_trace.rs"]
pub(super) mod trace;

/// What the renderer's own entries call where a stage's colours cross into and out of it:
/// vanilla's 2.2 power in, as the prelude's `horizon_decode`, and out as the frame stores them:
/// encoded, as `horizon_encode`, or where the frame holds linear light (`linear`,
/// `[frame] blend = "linear"`) as they are. The shadow pass has no prelude, so these stand alone.
pub fn line_helpers(linear: bool) -> &'static str {
    if linear {
        "fn horizon_line_in(c: vec3<f32>) -> vec3<f32> {
    return pow(select(vec3<f32>(0.0), c, c > vec3<f32>(0.0)), vec3<f32>(2.2));
}
fn horizon_line_out(c: vec3<f32>) -> vec3<f32> { return c; }
"
    } else {
        "fn horizon_line_in(c: vec3<f32>) -> vec3<f32> {
    return pow(select(vec3<f32>(0.0), c, c > vec3<f32>(0.0)), vec3<f32>(2.2));
}
fn horizon_line_out(c: vec3<f32>) -> vec3<f32> {
    return pow(select(vec3<f32>(0.0), c, c > vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
}
"
    }
}

/// The decoding copy: a picture of the frame into linear light in `INTERMEDIATE`, of the same
/// size, alpha 1 (`scene_color`, `opaque_color`; the water mirror keeps its alpha, `with_alpha`).
/// A frame of vanilla's gamma is decoded; one that holds linear light (`linear`) is copied as it
/// is.
#[derive(Clone)]
pub struct Decoder(wgpu::RenderPipeline);

/// The water mirror's sky: its colour replaces the fog clear's, and the clear's alpha (0) is
/// kept, as `ColorWrites::COLOR` would: `reflection`'s alpha is 0 where only sky shows.
pub(super) const MIRROR_SKY_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent::REPLACE,
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

impl Decoder {
    pub(super) fn new(device: &wgpu::Device, linear: bool) -> Self {
        Self::with_alpha(device, linear, false)
    }

    /// As `new`, keeping the alpha of what it decodes when `keep_alpha` (the water mirror's,
    /// 0 where only sky shows), else writing 1. The colour is decoded the same either way.
    pub(super) fn with_alpha(device: &wgpu::Device, linear: bool, keep_alpha: bool) -> Self {
        let read = if linear {
            "t.rgb"
        } else {
            "horizon_line_in(t.rgb)"
        };
        let alpha = if keep_alpha { "t.a" } else { "1.0" };
        let source = line_helpers(false).to_owned()
            + &format!(
                "@group(0) @binding(0) var horizon_from: texture_2d<f32>;
@vertex fn horizon_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
    return vec4<f32>(vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}}
@fragment fn horizon_fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {{
    let t = textureLoad(horizon_from, vec2<i32>(p.xy), 0);
    return vec4<f32>({read}, {alpha});
}}
"
            );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader API 0.2 decode"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let entries = (None, "horizon_vs", "horizon_fs");
        Self(fullscreen_pipeline(
            device,
            "Shader API 0.2 decode",
            &module,
            entries,
            INTERMEDIATE,
            &[],
        ))
    }

    /// Draws `from` decoded onto `to`.
    pub fn run(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        from: &wgpu::TextureView,
        to: &wgpu::TextureView,
    ) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shader API 0.2 decode"),
            layout: &self.0.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(from),
            }],
        });
        fullscreen_pass(
            encoder,
            "Shader API 0.2 decode",
            to,
            &self.0,
            (0, &group),
            None,
        );
    }
}

/// A full-screen pipeline `label` of `module`'s entries `(vertex, fragment)`, unblended.
fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    module: &wgpu::ShaderModule,
    (layout, vertex, fragment): (Option<&wgpu::PipelineLayout>, &str, &str),
    format: wgpu::TextureFormat,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    let options = wgpu::PipelineCompilationOptions {
        constants,
        ..Default::default()
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout,
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vertex),
            compilation_options: options.clone(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: options,
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// One full-screen triangle of `pipeline` onto `view`, cleared first.
fn fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    (index, group): (u32, &wgpu::BindGroup),
    timing: Option<&mut super::pack_timing::PassTiming>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        timestamp_writes: timing.and_then(|t| t.writes(label)),
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(index, group, &[]);
    pass.draw(0..3, 0..1);
}

/// The tonemap stage's entries as the renderer draws them: the check's, with the result
/// encoded into the frame's gamma, where the camera overlays and the HUD draw on it. A pack's
/// `[tonemap]` is held to `frame.headroom`. Horizon's own (`default`) is a clip at white in
/// SDR; in HDR it leaves the light as it is for Horizon's tone curve (`Hdr::tonemap`), the
/// one HDR without a pack uses.
fn tonemap_entries(default: bool) -> String {
    let held = if default {
        "select(min(horizon_sanitize(out), vec3<f32>(frame.headroom)), horizon_sanitize(out), frame.hdr == 1u)"
    } else {
        "min(horizon_sanitize(out), vec3<f32>(frame.headroom))"
    };
    StageKind::Tonemap.entries().replace(
        "return vec4<f32>(min(horizon_sanitize(out), vec3<f32>(frame.headroom)), 1.0);",
        &format!("return vec4<f32>(horizon_encode({held}), 1.0);"),
    )
}

/// The tonemap of a pack without `[tonemap]`: the picture as it is, held as
/// `tonemap_entries` holds Horizon's.
const DEFAULT_TONEMAP: &str =
    "fn tonemap(input: TonemapInput) -> vec3<f32> { return input.color; }\n";

/// Whether TAA may upscale the world under a pack without a post chain whose `[tonemap]` is
/// `tonemap` (`None`: Horizon's, which reads only `input.color`). Upscaled, `previous` is
/// larger than the world, the size it promises the tonemap: only a tonemap that never reads
/// it can't tell.
pub(super) fn tonemap_lets_taa_upscale(tonemap: Option<&CheckedStage>) -> bool {
    tonemap.is_none_or(|s| !s.reads("previous"))
}

/// A colour target of `INTERMEDIATE` and `size`, drawn and read.
fn intermediate(device: &wgpu::Device, label: &str, size: [u32; 2]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0].max(1),
                height: size[1].max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: INTERMEDIATE,
            // Under `[frame] antialiasing = "engine"`: COPY_DST for TAA's resolve onto the picture,
            // COPY_SRC as the world's target has, for a hooked upscaler.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

/// A pack's display (docs/api/shaders-reference-0.2.md): the world decoded into
/// `scene_color` (the first pass's `previous`), the chain ending in `picture`, and the tonemap
/// stage drawing that onto the screen.
struct Display {
    /// None when `scene` is a sampled view of the world itself, with alpha forced to 1.
    decoder: Option<Decoder>,
    /// The pack's `[tonemap]` label, `None` for Horizon's.
    label: Option<String>,
    tonemap: wgpu::RenderPipeline,
    /// `scene_color` at the world's size, or without a chain at the size of what it decodes
    /// (`WorldPost::display`); `picture` at the window's (none without a chain: the tonemap
    /// reads `scene_color`).
    scene: Option<([u32; 2], wgpu::TextureView)>,
    picture: Option<([u32; 2], wgpu::TextureView)>,
    /// Under `[frame] antialiasing = "engine"`, on a frame TAA resolves: what the last pass draws, at the
    /// world's size, for TAA to read; its resolve becomes `picture`, then of TAA's size.
    pre: Option<([u32; 2], wgpu::TextureView)>,
}

/// The world's colour, depth, surface, albedo and translucent surface views a set of bind groups
/// was made for.
type WorldViews = (
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
);

/// Where a post pass draws.
#[derive(Clone, Copy, PartialEq)]
enum Writes {
    /// One of the chain's two targets.
    Chain(usize),
    /// A pack target (`[[post]] output`).
    Target(usize),
    /// A kept texture (`[[post]] output` naming one): this frame's version, at its size.
    Kept(usize),
    /// The chain's picture, at the window's size: the last pass.
    Picture,
}

/// A post pass's target, and the chain's picture it reads as `previous` (the world's for
/// none).
#[derive(Clone, Copy)]
struct PassPlan {
    writes: Writes,
    reads: Option<usize>,
}

/// The passes' plan for `outputs` (where each pass's `[[post]] output` draws): the chain's
/// passes write its targets in turn, each reading what the one before wrote; a pass with an
/// output writes that and reads the chain's picture, which goes on past it.
fn plan(outputs: &[Option<Writes>]) -> Vec<PassPlan> {
    let mut current = None;
    outputs
        .iter()
        .enumerate()
        .map(|(i, output)| {
            let reads = current;
            let writes = match output {
                _ if i + 1 == outputs.len() => Writes::Picture,
                Some(w) => *w,
                None => {
                    let slot = usize::from(current == Some(0));
                    current = Some(slot);
                    Writes::Chain(slot)
                }
            };
            PassPlan { writes, reads }
        })
        .collect()
}

/// How many of the chain's two targets `plan`'s passes draw into: none for one pass, one for
/// two, since the last draws the picture.
fn chain_targets(plan: &[PassPlan]) -> usize {
    let slot = |p: &PassPlan| match p.writes {
        Writes::Chain(slot) => Some(slot + 1),
        _ => None,
    };
    plan.iter().filter_map(slot).max().unwrap_or(0)
}

/// A pack target's size: `scale` of the world's `size`, at least a texel.
pub(super) fn scaled(size: [u32; 2], scale: f32) -> [u32; 2] {
    size.map(|s| ((s as f32 * scale).ceil() as u32).max(1))
}

pub struct NativePost {
    passes: Vec<(String, wgpu::RenderPipeline)>,
    /// The blocks around the camera and their corner (bindings 85 and 86,
    /// `block_grid::BlockGrid`), where a pass of the pack reads them.
    blocks: Option<(wgpu::TextureView, wgpu::Buffer)>,
    layout: wgpu::BindGroupLayout,
    /// `layout`'s entries, which the scene's join (`trace`), the passes built against the
    /// scene where the device traces rays, and the scene's generation `groups` hold (none
    /// while they hold no scene).
    entries: Vec<wgpu::BindGroupLayoutEntry>,
    trace: Option<trace::NativeTrace>,
    traced: Option<u64>,
    /// The pack's textures.
    textures: Vec<PackTextureGpu>,
    frame: wgpu::Buffer,
    /// The depth and color before translucent terrain, for a pack with `post_opaque`.
    opaque: Option<(wgpu::TextureView, wgpu::TextureView)>,
    /// `[entity] hand = "scene"`: the mask of pixels the first-person hand drew (`hand_mask`).
    hand_mask: Option<wgpu::TextureView>,
    /// The pack has `[motion]`: its passes bind the motion guide, this frame's in `motion`
    /// (`blank` where the renderer gave none).
    reads_motion: bool,
    motion: Option<wgpu::TextureView>,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    /// Two targets of the world's size, written in turn (none with a single pass).
    targets: Option<([u32; 2], Vec<wgpu::TextureView>)>,
    /// The frame's shadow map, its comparison sampler (bindings 6 and 7), the translucent map
    /// and its colour (bindings 9 and 10).
    shadow: (
        wgpu::TextureView,
        wgpu::Sampler,
        wgpu::TextureView,
        wgpu::TextureView,
    ),
    shadow_extras: Vec<wgpu::TextureView>,
    shadow_sprite: Option<wgpu::TextureView>,
    /// A black 1×1, in place of the pack's target a pass writes.
    blank: wgpu::Texture,
    /// One bind group per pass, for these world views.
    groups: Option<(WorldViews, Vec<wgpu::BindGroup>)>,
    /// What each pass writes and reads (`[[post]] output`).
    plan: Vec<PassPlan>,
    /// The pack's targets' scales (`Manifest::post_targets`), and their views for the world's
    /// size.
    scales: Vec<f32>,
    named: Option<([u32; 2], Vec<wgpu::TextureView>)>,
    /// The pack's `[[resource]]`s, sized to the world (none without).
    kept: Option<kept::KeptStore>,
    /// The screen's colour format, the world target's too.
    format: wgpu::TextureFormat,
    /// The decode, the picture and the tonemap.
    display: Display,
    /// `tonemap_lets_taa_upscale` of its `[tonemap]`.
    upscalable: bool,
    /// `[frame] antialiasing = "engine"`.
    engine_antialiasing: bool,
    /// This frame's TAA resolve of the picture and its size (`set_taa`), under `antialiasing = "engine"`.
    taa: Option<[u32; 2]>,
}

/// The `frame` every stage of a pack reads (group 3, binding 0), written once a frame, and
/// what the material stage reads besides.
pub struct NativeFrame {
    /// The solid terrain's second target, the post stage's `scene_surface`.
    surface: wgpu::Texture,
    pub surface_view: wgpu::TextureView,
    /// The solid terrain's albedo target, the post stage's `scene_albedo`: `[material]
    /// surface_albedo`'s, else a 1×1 blank the binding reads.
    albedo: wgpu::Texture,
    pub albedo_view: wgpu::TextureView,
    /// The translucent terrain's surface target, the post stage's `scene_translucent_surface`:
    /// `[material] translucent_surface`'s, else a 1×1 blank the binding reads.
    translucent_surface: wgpu::Texture,
    pub translucent_surface_view: wgpu::TextureView,
    /// `[entity] hand = "scene"`: the mask of pixels the hand drew, else a 1×1 blank.
    hand_mask: wgpu::Texture,
    pub hand_mask_view: wgpu::TextureView,
    /// `[entity] hand = "scene"`: dedicated reversed-Z depth buffer so `scene_depth` stays intact.
    hand_depth: wgpu::Texture,
    pub hand_depth_view: wgpu::TextureView,
    pub(super) buffer: wgpu::Buffer,
    /// Group 3 of the sky and material stages, and its entries (a material stage that traces
    /// joins them with the scene's).
    pub layout: wgpu::BindGroupLayout,
    entries: Vec<wgpu::BindGroupLayoutEntry>,
    /// The pack's `[[textures]]` and their samplers, bound for every stage.
    pub textures: Vec<PackTextureGpu>,
    /// The colour of block light around the camera (`[[lights]]`), bindings 9 and 10.
    pub block_light: super::block_light::BlockLight,
    /// The light sources a `[ray_tracing]` pack's rays aim at, where its files name them
    /// (`NativePack::build` adds them).
    pub ray_lights: Option<super::ray_lights::RayLights>,
    /// The blocks around the camera, where a pass's files name them (`blocks = true`;
    /// `NativePack::build` adds them).
    pub block_grid: Option<super::block_grid::BlockGrid>,
    pub group: wgpu::BindGroup,
    /// The world's depth before translucent terrain (the material stage's `opaque_depth`,
    /// binding 6), copied each frame.
    pub opaque_depth: wgpu::Texture,
    /// The world's colour before translucent terrain (`opaque_color`, binding 11), copied
    /// with it; 1×1 while the world draws straight to the window.
    pub opaque_color: wgpu::Texture,
    /// The resource packs' LabPBR maps (bindings 12 and 13: normals, specular), a blank 1x1
    /// without them.
    pub(super) pbr: [wgpu::TextureView; 2],
    /// The shared atlas's LabPBR paged maps (bindings 82 and 83), for an entity stage that reads
    /// them (`set_entity_maps`); none otherwise, and the layout has no such bindings.
    entity_maps: Option<[wgpu::TextureView; 2]>,
    /// The material stage's `reflection` (binding 1): this frame's water mirror, else
    /// `blank`; and its sampler (binding 2).
    reflection: wgpu::TextureView,
    blank: wgpu::TextureView,
    reflection_sampler: wgpu::Sampler,
    /// The shadow map the stages read, and the camera that draws it when the pack asks for one.
    pub shadow_map: super::native_shadow::ShadowMap,
    pub(super) shadow_camera: Option<horizon_shaders::Shadow>,
    /// `[sky] sun_path_rotation`, degrees: the tilt of the sun's and moon's path.
    sun_path_rotation: f32,
    /// This frame's `shadow_view_proj` (`write`), the Shadow Cache's key.
    pub(super) shadow_view_proj: [[f32; 4]; 4],
    /// The pack's terrain shadow can be kept (no `[vertex]` or `[displacement]`): with the
    /// Shadow Cache on, its light moves in steps (`pack_uniforms::native_light`).
    pub(super) shadow_keepable: bool,
    /// `[sky] moon_period`, days, while its option is on: the pack's moon keeps its own orbit.
    moon_period: Option<f32>,
    /// Whether the pack's material reads `reflection` (`NativePack::new`): else no mirror
    /// is drawn and `has_reflection` stays 0.
    pub reflects: bool,
    /// Whether the water mirror draws at full world resolution (`[reflection] scale = 1`).
    pub reflection_full: bool,
    /// The device's `max_texture_dimension_2d`, for clamping `frame.reflection_resolution`.
    max_texture_dimension_2d: u32,
    /// Whether the device adds to `atomic<f32>` buffers itself: `frame.has_float_atomics`.
    float_atomics: bool,
    /// Whether the pack's material reads `opaque_depth` or `opaque_color`
    /// (`NativePack::new`): else they stay 1×1 and unwritten, and the world pass doesn't break
    /// before translucent terrain to copy them.
    pub reads_opaque: bool,
    /// Last frame's view-projection, camera, time and jitter (`write`).
    last: Option<LastFrame>,
    /// Recent seconds between frames under the wall clock (`eased_frame_gap`), 0 before the
    /// second frame and after a reset.
    frame_gap: f32,
    /// The eased eye light (block, sky) and being in water and lava (`write`); NaN until the
    /// first frame sets them.
    eye: [f32; 4],
    /// `frame.ray_distance` while the pack traces this frame's scene (`NativePack::write`),
    /// set before `write`: `frame.has_ray_tracing` is 1 then.
    pub(super) ray_distance: Option<f32>,
    /// `frame.full_lightmap`, set before `write` from this frame's lightmap (`full_lightmap`).
    pub(super) full_lightmap: [f32; 3],
    pub(super) sprite_materials: std::collections::HashMap<u32, u32>,
    /// `frame.jitter`, set before `write` from the world's jitter this frame.
    pub(super) jitter: [f32; 2],
    /// The lens the world is drawn with this frame (`FrameStart::projection`), set before
    /// `write`: `frame.projection` is it times the pose.
    pub(super) lens: Mat4,
    /// A pack with kept resources: their epochs (`NativePack::carry` moves them on).
    pub(super) epochs: Option<kept::Epochs>,
    start: std::time::Instant,
    frames: u32,
    /// `frame.wetness`, and when it was last written.
    wetness: (f32, Option<std::time::Instant>),
    /// Whether the world's frame holds linear light for the pack (`[frame] blend = "linear"`),
    /// the decoding copy and the mirror it decoded (`linear_mirror`).
    pub linear: bool,
    pub decoder: Decoder,
    /// The mirror's: as `decoder`, keeping its alpha; made on the mirror's first frame, so a pack
    /// without one makes no pipeline for it.
    mirror_decoder: Option<Decoder>,
    mirror: Option<wgpu::TextureView>,
}

/// The uniform `frame` at binding 0, read by `visibility`.
fn frame_entry(visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size_of::<FrameInputs>() as u64),
        },
        count: None,
    }
}

/// The size of the water mirror for a world of `size`: half of it with its longer side at most
/// `MIRROR_MAX` (a supersampled world's mirror would cost as much as the world itself, and the
/// waves blur it anyway), or the world's full size when `full` is true (`[reflection] scale = 1`),
/// in both cases capped at `max_side` (the device's `max_texture_dimension_2d`).
pub fn reflection_size(size: [u32; 2], full: bool, max_side: u32) -> [u32; 2] {
    let target = if full {
        size.map(|s| s.max(1))
    } else {
        size.map(|s| s.div_ceil(2).max(1))
    };
    let cap = if full {
        max_side.max(1)
    } else {
        MIRROR_MAX.min(max_side.max(1))
    };
    let long = target[0].max(target[1]);
    if long <= cap {
        return target;
    }
    target.map(|s| ((u64::from(s) * u64::from(cap)).div_ceil(u64::from(long)) as u32).max(1))
}

/// The longest side of the half-resolution water mirror, in pixels: half of a 4K world at 100%.
const MIRROR_MAX: u32 = 1920;

#[cfg(test)]
mod reflection_size_tests {
    use super::reflection_size;

    #[test]
    fn the_mirror_is_half_the_world_up_to_1920_on_its_long_side() {
        assert_eq!(reflection_size([3840, 2160], false, 8192), [1920, 1080]);
        assert_eq!(reflection_size([1921, 1081], false, 8192), [961, 541]);
        // a world at 200% of a 4K window: the mirror stays at half of 4K
        assert_eq!(reflection_size([7680, 4320], false, 8192), [1920, 1080]);
        // a tall window caps its height
        assert_eq!(reflection_size([2000, 8000], false, 8192), [480, 1920]);
        assert_eq!(reflection_size([0, 0], false, 8192), [1, 1]);
        // a device limit below MIRROR_MAX still clamps safely
        assert_eq!(reflection_size([3840, 2160], false, 1024), [1024, 576]);
    }

    #[test]
    fn full_scale_mirror_keeps_world_size_up_to_device_limit() {
        assert_eq!(reflection_size([1920, 1080], true, 8192), [1920, 1080]);
        assert_eq!(reflection_size([2560, 1440], true, 8192), [2560, 1440]);
        assert_eq!(reflection_size([3840, 2160], true, 8192), [3840, 2160]);
        assert_eq!(reflection_size([10000, 5000], true, 8192), [8192, 4096]);
        assert_eq!(reflection_size([5000, 10000], true, 8192), [4096, 8192]);
        assert_eq!(reflection_size([0, 0], true, 8192), [1, 1]);
        assert_eq!(reflection_size([3840, 2160], true, 0), [1, 1]);
    }
}

/// The option values of `constants` that `module` declares as overrides (wgpu refuses others).
pub fn present_constants<'a>(
    module: &naga::Module,
    constants: &'a [(String, f64)],
) -> Vec<(&'a str, f64)> {
    constants
        .iter()
        .filter(|(id, _)| {
            module
                .overrides
                .iter()
                .any(|(_, o)| o.name.as_ref() == Some(id))
        })
        .map(|(id, v)| (id.as_str(), *v))
        .collect()
}

/// Format of `[entity] hand = "scene"`'s `hand_mask` texture (`1.0` on hand pixels, `0.0` elsewhere).
pub const HAND_MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// Where the entity stage reads the shared atlas's LabPBR paged maps (`set_entity_maps`).
const ENTITY_MAP_BINDINGS: [u32; 2] = [
    horizon_shader_api::stages::ENTITY_NORMALS_BINDING,
    horizon_shader_api::stages::ENTITY_SPECULAR_BINDING,
];

fn texture_entry(binding: u32, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// The blocks around the camera (`BLOCK_IDS_BINDING`, an `r32uint` 3D texture) and their corner
/// (`BLOCK_GRID_BINDING`), for every post, compute and `[[before_world]]` pass of a pack where one
/// reads them.
fn block_grid_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
    use horizon_shader_api::stages::{BLOCK_GRID_BINDING, BLOCK_IDS_BINDING};
    [
        wgpu::BindGroupLayoutEntry {
            binding: BLOCK_IDS_BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Uint,
                view_dimension: wgpu::TextureViewDimension::D3,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: BLOCK_GRID_BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
    ]
}

/// Whether `binding` is one of `block_grid_entries`'.
pub(super) fn is_block_binding(binding: u32) -> bool {
    use horizon_shader_api::stages::{BLOCK_GRID_BINDING, BLOCK_IDS_BINDING};
    [BLOCK_IDS_BINDING, BLOCK_GRID_BINDING].contains(&binding)
}

/// Whether a pass of the post chain itself (a `[[post]]` entry, raster or compute) reads the
/// blocks: its layouts hold `block_grid_entries` only then, so a pack whose `[[before_world]]`
/// passes alone read them doesn't spend a texture slot of every post pass on the grid.
pub(super) fn post_reads_blocks(stages: &[CheckedStage]) -> bool {
    (stages.iter()).any(|s| s.kind != StageKind::BeforeWorld && s.reads_blocks())
}

/// A LabPBR map's array, read by the material entries (`native_material.rs`).
fn pbr_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        // `[displacement]`'s grid moves its corners by the heights (gfx/displace.rs).
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

fn comparison_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// A post pass's pipeline from its checked `module`, with the option values `constants`, drawing
/// a target of `format`.
mod frame;
mod inputs;
mod pipeline;

#[cfg(test)]
mod tests;

#[cfg(test)]
use frame::{MAX_FRAME_GAP, carried, eased, eased_frame_gap, pause_gap};
#[cfg(test)]
use inputs::day_count;
use inputs::{decoded, moon_angle, wetness};
pub use inputs::{frame_inputs, pack_textures};
pub(super) use inputs::{full_lightmap, pack_texture_entries, pack_texture_group_entries};
use pipeline::post_pipeline;

/// A frame's view-projection, camera, time and `frame.jitter`, kept for the next one.
type LastFrame = ([[f32; 4]; 4], glam::DVec3, std::time::Instant, [f32; 2]);

/// A pack texture's view and sampler, and whether the view is 2D or 3D (`[[textures]] depth`).
pub type PackTextureGpu = (wgpu::TextureView, wgpu::Sampler, wgpu::TextureViewDimension);
