//! The shadow map of Horizon's own shader packs (`[shadow]`, docs/shaders.md): each frame the
//! solid terrain and entities the light (the sun by day, the moon by night) sees are drawn into a square depth
//! map, which the material and post stages read as `shadow_map`; translucent terrain goes over a
//! copy of it, `shadow_map_translucent`, with its colour in `shadow_color`. The shadow camera is the one
//! `shaders/` packs use (`pack_uniforms::shadow_camera`), so the renderer's shadow visibility and
//! draw lists (`ShadowView`) serve both; the map's texels are distorted toward the camera as the
//! prelude's `shadow_position` undoes.

use horizon_shader_api::{Frame as FrameInputs, manifest::Shadow as Settings, stages::GROUP};
use horizon_shaders::Shadow;

use super::external::ShadowDraws;
use super::native_material::TerrainShape;
use super::wgsl_prefix::{TERRAIN, prefixed, section};

const PREFIX: &str = "horizon_terrain_";

/// The shadow pass's entries: terrain's vertices through the shadow camera, distorted, and the
/// cutout test (leaves' and plants' holes let the light through).
const ENTRIES: &str = "
struct HorizonShadowOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) tint: vec3<f32>,
    @location(3) @interpolate(flat) fluid: u32,
    // The point on the flat face, camera-relative (`[displacement]`'s grid takes it over near
    // the camera).
    @location(4) base: vec3<f32>,
}
// `color` is the vertex colour: the tint, and the fluid flag in its alpha's bit 3 (mesher.rs's
// `FLUID_BIT`, clear on a fluid). What the light passes through is that colour, whether or not the
// sections carry their quads' looks: a pack's `shadow_color` doesn't depend on its other inputs.
fn horizon_shadow_vertex(pos: vec3<f32>, uv: vec2<f32>, layer: u32, color: vec4<f32>)
    -> HorizonShadowOut {
    let clip = frame.shadow_view_proj * vec4(pos, 1.0);
    let xy = shadow_distort(clip.xy);
    var out: HorizonShadowOut;
    out.clip = vec4(xy, clamp(clip.z, 0.0, 1.0), 1.0);
    out.uv = uv;
    out.layer = layer;
    out.tint = color.rgb;
    out.fluid = u32((u32(round(color.a * 255.0)) & 8u) == 0u);
    out.base = pos;
    return out;
}
// `slot`: the quad's look address; `corner` its corner index.
fn horizon_shadow_terrain(c: HorizonCorner, origin: vec4<f32>, slot: u32, corner: u32, center: vec3<f32>, owner: vec4<f32>)
    -> HorizonShadowOut {
    let atlas = horizon_terrain_terrain_uv(c.uv, origin.w);
    let look = horizon_look(slot);
    let pos = horizon_material_displace(c.position + origin.xyz, atlas, c.layer, c.color, c.light,
        look, horizon_look_ao(look, corner), origin.w, center, owner);
    return horizon_shadow_vertex(pos, atlas, c.layer, c.color);
}
@vertex fn horizon_shadow_vs(@builtin(vertex_index) vertex: u32,
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec2<u32>,
    @location(5) origin: vec4<f32>) -> HorizonShadowOut {
    return horizon_shadow_terrain(HorizonCorner(position, uv, layer, color, light), origin, vertex,
        vertex & 3u, vec3<f32>(0.0), vec4<f32>(0.0));
}
@vertex fn horizon_shadow_vs_flat(
    @builtin(vertex_index) index: u32,
    @location(0) position: vec3<f32>, @location(1) uv: vec2<u32>, @location(2) layer: u32,
    @location(3) color: vec4<f32>, @location(4) light: vec2<u32>
) -> HorizonShadowOut {
    let origin = horizon_terrain_slot_origins[horizon_terrain_block_slots[index >> 6u]];
    return horizon_shadow_terrain(HorizonCorner(position, uv, layer, color, light), origin, index,
        index & 3u, vec3<f32>(0.0), vec4<f32>(0.0));
}
// Solid draws reading the arena page (`SECTION_CORNER`), in either layout of the solid quads.
@vertex fn horizon_shadow_vs_section(@builtin(vertex_index) vertex: u32,
    @location(5) origin: vec4<f32>) -> HorizonShadowOut {
    let s = horizon_terrain_section_corner(vertex);
    return horizon_shadow_terrain(horizon_terrain_corner_inputs(s.c), origin,
        horizon_look_address(s, vertex), vertex & 3u,
        horizon_quad_center(vertex, origin.w, horizon_terrain_corner_inputs(s.c).uv),
        horizon_cell_center(vertex, horizon_terrain_corner_inputs(s.c).position, horizon_look_address(s, vertex)));
}
@vertex fn horizon_shadow_vs_section_flat(@builtin(vertex_index) vertex: u32) -> HorizonShadowOut {
    let s = horizon_terrain_section_corner(vertex);
    let origin = horizon_corner_origin(s);
    return horizon_shadow_terrain(horizon_terrain_corner_inputs(s.c), origin,
        horizon_look_address(s, vertex), vertex & 3u,
        horizon_quad_center(vertex, origin.w, horizon_terrain_corner_inputs(s.c).uv),
        horizon_cell_center(vertex, horizon_terrain_corner_inputs(s.c).position, horizon_look_address(s, vertex)));
}
@fragment fn horizon_shadow_fs(in: HorizonShadowOut) {
    if horizon_shadow_taken(in.base, in.layer) { discard; }
    horizon_shadow_cutout(in);
}
";

const ENGINE_COVERAGE: &str = "
fn horizon_shadow_cutout(in: HorizonShadowOut) {
    // Bit 15 of the layer marks opaque leaves (forceOpaque): no alpha cutout.
    let alpha = horizon_terrain_sprite(in.uv, in.layer & 0x7fffu).a;
    if alpha < 0.5 && (in.layer & 0x8000u) == 0u && !horizon_shadow_solid(in.layer & 0x7fffu) { discard; }
}
// Translucent terrain: its colour where it is the nearest thing the light passes through;
// alpha 1 marks a fluid, other surfaces keep their alpha below it.
struct HorizonShadowSample {
    @location(0) transmission: vec4<f32>,
    @location(1) sprite: vec4<f32>,
}
fn horizon_shadow_sample(in: HorizonShadowOut) -> HorizonShadowSample {
    let color = horizon_terrain_sprite(in.uv, in.layer & 0x7fffu);
    if color.a < 0.01 { discard; }
    let transmission = vec4(horizon_line_in(color.rgb * in.tint), select(min(color.a, 0.99), 1.0, in.fluid != 0u));
    return HorizonShadowSample(transmission, color);
}
@fragment fn horizon_shadow_fs_translucent(in: HorizonShadowOut) -> @location(0) vec4<f32> {
    return horizon_shadow_sample(in).transmission;
}
@fragment fn horizon_shadow_fs_sprite(in: HorizonShadowOut) -> HorizonShadowSample {
    return horizon_shadow_sample(in);
}
";

// Keep the pack's output locations stable. The optional sprite attachment follows them.
fn caster_sprite_entry(count: usize) -> String {
    let mut fields = String::from("@location(0) transmission: vec4<f32>,");
    let mut values = String::from(if count == 0 {
        "result"
    } else {
        "result.transmission"
    });
    for index in 0..count {
        fields.push_str(&format!(
            "@location({}) extra_{index}: vec4<f32>,",
            index + 1
        ));
        values.push_str(&format!(", result.extra_{index}"));
    }
    let location = count + 1;
    format!(
        "
struct HorizonShadowSample {{
    {fields}
    @location({location}) sprite: vec4<f32>,
}}
@fragment fn horizon_shadow_fs_sprite(in: HorizonShadowOut) -> HorizonShadowSample {{
    let input = horizon_shadow_caster_input(in, true);
    let result = horizon_caster_shadow(input);
    return HorizonShadowSample({values}, input.sprite);
}}
"
    )
}

const PACK_COVERAGE: &str = "
fn horizon_shadow_caster_input(in: HorizonShadowOut, translucent: bool) -> horizon_caster_ShadowInput {
    let layer = in.layer & 0x7fffu;
    let sprite = horizon_terrain_sprite(in.uv, layer);
    let solid = (in.layer & 0x8000u) != 0u || horizon_shadow_solid(layer);
    let covered = select(solid || sprite.a >= 0.5, sprite.a >= 0.01, translucent);
    let alpha = select(min(sprite.a, 0.99), 1.0, in.fluid != 0u);
    let transmission = vec4(horizon_line_in(sprite.rgb * in.tint), alpha);
    return horizon_caster_ShadowInput(sprite, in.tint, in.uv, horizon_sprite_material(layer),
        translucent, in.fluid != 0u, covered, transmission, frame.time);
}
fn horizon_shadow_cutout(in: HorizonShadowOut) {
    _ = horizon_caster_shadow(horizon_shadow_caster_input(in, false));
}
@fragment fn horizon_shadow_fs_translucent(in: HorizonShadowOut) -> @location(0) vec4<f32> {
    return horizon_caster_shadow(horizon_shadow_caster_input(in, true));
}
";

/// The entity draw of the shadow pass: the renderer's opaque entity quads (`EntityBatch`'s first
/// material) through the shadow camera, with their texture's cutout. The sky's bodies, clouds,
/// beacon beams and breaking cracks share that buffer but are unlit (entity.wgsl's overlays) and
/// cast nothing. A quad's layer holds the overlay in its low 16 bits.
const ENTITY_ENTRIES: &str = "
@group(0) @binding(1) var horizon_atlas: texture_2d<f32>;
@group(0) @binding(2) var horizon_atlas_sampler: sampler;
struct HorizonEntityShadowOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
}
@vertex fn horizon_entity_shadow_vs(@location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>, @location(2) layer: u32, @location(3) color: vec4<f32>)
    -> HorizonEntityShadowOut {
    return horizon_entity_shadow(position, uv, layer, color);
}
fn horizon_entity_shadow(position: vec3<f32>, uv: vec2<f32>, layer: u32, color: vec4<f32>)
    -> HorizonEntityShadowOut {
    let clip = frame.shadow_view_proj * vec4(position, 1.0);
    let xy = shadow_distort(clip.xy);
    let overlay = layer & 0xffffu;
    // As entity.wgsl's `unlit`.
    let unlit = overlay == 2u || overlay == 4u || overlay == 6u
        || (overlay >= 9u && overlay <= 12u);
    var out: HorizonEntityShadowOut;
    // Unlit geometry lands outside the clip volume.
    out.clip = select(vec4(xy, clamp(clip.z, 0.0, 1.0), 1.0), vec4(2.0, 2.0, 2.0, 1.0), unlit);
    out.uv = uv;
    out.alpha = color.a;
    return out;
}
// Retained block entities (chests, signs, banners...): section-local corners placed as
// static_entity.wgsl's `vs_static_entity` places them, integer block origins subtracted first.
struct HorizonStaticEntity {
    camera_block: vec4<i32>,
    camera_fraction: vec4<f32>,
}
@group(1) @binding(0) var<uniform> horizon_static_entity: HorizonStaticEntity;
@vertex fn horizon_static_entity_shadow_vs(@location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>, @location(2) layer: u32, @location(3) color: vec4<f32>,
    @location(7) section_origin: vec3<i32>) -> HorizonEntityShadowOut {
    let block_delta = section_origin - horizon_static_entity.camera_block.xyz;
    let camera_relative = vec3<f32>(block_delta) + position
        - horizon_static_entity.camera_fraction.xyz;
    return horizon_entity_shadow(camera_relative, uv, layer, color);
}
";

const DEFAULT_ENTITY_FRAGMENT: &str = "
@fragment fn horizon_entity_shadow_fs(in: HorizonEntityShadowOut) {
    let alpha = textureSampleLevel(horizon_atlas, horizon_atlas_sampler, in.uv, 0.0).a;
    if alpha * in.alpha < 0.5 { discard; }
}
";

const PACK_ENTITY_FRAGMENT: &str = "
@fragment fn horizon_entity_shadow_fs(in: HorizonEntityShadowOut) {
    let sprite = textureSampleLevel(horizon_atlas, horizon_atlas_sampler, in.uv, 0.0);
    let input = horizon_entity_caster_EntityShadowInput(
        sprite, in.uv, in.alpha, sprite.a * in.alpha >= 0.5);
    if !horizon_entity_caster_entity_shadow(input) { discard; }
}
";

/// No `[displacement]` grid: the flat terrain casts everywhere.
const UNTAKEN: &str = "
fn horizon_shadow_taken(base: vec3<f32>, layer: u32) -> bool {
    return false;
}
";

/// `[displacement]`'s grid in the shadow map (gfx/displace.rs), cast in the flat quads' place.
/// The height maps join the pass's frame group.
const GRID_ENTRIES: &str = "
@group(3) @binding(12) var horizon_pbr_normals: texture_2d_array<f32>;
fn horizon_shadow_taken(base: vec3<f32>, layer: u32) -> bool {
    return length(base) < horizon_displace_distance - 0.05 && horizon_displaced_layer(layer);
}
@vertex fn horizon_shadow_vs_displaced(@builtin(vertex_index) v: u32,
    @builtin(instance_index) instance: u32) -> HorizonShadowOut {
    let p = horizon_displace_point(v, instance);
    var out = horizon_shadow_vertex(p.position, p.uv, p.layer, p.color);
    out.base = p.base;
    return out;
}
@fragment fn horizon_shadow_fs_displaced(in: HorizonShadowOut) {
    if length(in.base) >= horizon_displace_distance + 0.05 { discard; }
    horizon_shadow_cutout(in);
}
";

/// What the shadow pass's grid is built from: `[displacement]`'s values, the material stage
/// (whose module holds `displacement` and the vertex stage), group 1's layout and the height
/// maps.
pub struct ShadowGrid<'a> {
    pub distance: f32,
    pub cells: u32,
    pub steps: bool,
    pub material: &'a horizon_shader_api::check::CheckedStage,
    pub layout: &'a wgpu::BindGroupLayout,
    pub normals: &'a wgpu::TextureView,
}

/// `shadow_color`'s format: it holds linear light, which 8 bits would band.
const SHADOW_COLOR: wgpu::TextureFormat = super::native_post::INTERMEDIATE;

/// The shader pack's shadow camera for `settings`: orthographic over `distance` each side,
/// staying put while the camera walks a `SNAP`-block cell. The map is distorted about its
/// centre, so a centre that moves with the camera, even by a texel, resamples every shadow but
/// the nearest each frame and they shimmer; a still one maps the world to the same texels until
/// the next cell. Its depth starts 356 blocks toward the light (256 further than `shaders/`
/// packs' default), so the ground over a deep cave still casts its shadow, and ends past the
/// build height and the slant across the map below the camera.
pub fn camera(settings: &Settings) -> Shadow {
    Shadow {
        resolution: settings.resolution,
        distance: settings.distance,
        render_mul: 1.0,
        interval: SNAP,
        euclidean_snap: true,
        near: Some(-356.0),
        far: Some(2.0 * settings.distance + 384.0),
        ..Shadow::default()
    }
}

/// `settings` with the resolution `device` can make.
pub fn fitted(device: &wgpu::Device, settings: &Settings) -> Settings {
    Settings {
        resolution: settings
            .resolution
            .min(device.limits().max_texture_dimension_2d),
        ..settings.clone()
    }
}

/// The cell the shadow camera keeps to, in blocks along the world's axes: the player stays
/// within 7 blocks of the centre (half the cell on each axis), where the map is still over
/// three times as fine as at its edge.
const SNAP: f32 = 8.0;

/// The ground one shadow texel covers right under the camera, in blocks: a 32nd, half a texture
/// pixel, so shadow edges near the player stay as sharp as the blocks casting them.
const CENTRE_TEXEL: f32 = 1.0 / 32.0;

/// How strongly the map is distorted toward its centre (`Frame::shadow_distortion`).
/// `xy / (|xy| k + 1 - k)` magnifies the centre by 1 / (1 - k); an undistorted texel covers
/// 2 distance / resolution blocks, so k is what brings that down to `CENTRE_TEXEL`. None when
/// the map is already that fine; at most 0.95, past which the edge of the map gets too few texels.
pub fn distortion(distance: f32, resolution: u32) -> f32 {
    let texel = 2.0 * distance / resolution.max(1) as f32;
    (1.0 - CENTRE_TEXEL / texel).clamp(0.0, 0.95)
}

/// The shadow map: a square depth map of the pack's resolution, or a 1×1 one (cleared to "far",
/// so everything is lit) for a pack without `[shadow]`; the same with translucent terrain drawn
/// in, and that terrain's colour.
pub struct ShadowMap {
    depth: wgpu::Texture,
    /// The solid terrain's map alone, kept for the Shadow Cache: entities draw over a copy.
    /// Made the first frame there is a key to keep (`keep_terrain`), and dropped on a frame
    /// with none (the cache off, or a pack whose terrain is never kept).
    terrain: Option<wgpu::Texture>,
    /// What `terrain` was drawn for (`ShadowKey`); none when it holds nothing to reuse.
    cached: Option<ShadowKey>,
    pub view: wgpu::TextureView,
    translucent: wgpu::Texture,
    pub translucent_view: wgpu::TextureView,
    pub color_view: wgpu::TextureView,
    pub extras: Vec<wgpu::TextureView>,
    pub sprite_view: Option<wgpu::TextureView>,
    pub sampler: wgpu::Sampler,
    /// The 1×1 map still holds the zeroes it was made with.
    blank_uncleared: bool,
}

impl ShadowMap {
    pub fn new(device: &wgpu::Device, settings: Option<&Settings>) -> Self {
        let size = settings.map_or(1, |s| s.resolution);
        let texture = |label, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let depth = texture(
            "Native shader pack shadow map",
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        );
        let translucent = texture(
            "Native shader pack translucent shadow map",
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::COPY_DST,
        );
        let color = texture(
            "Native shader pack shadow colour",
            SHADOW_COLOR,
            wgpu::TextureUsages::empty(),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Native shader pack shadow comparison"),
            compare: Some(wgpu::CompareFunction::LessEqual),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            view: depth.create_view(&Default::default()),
            depth,
            terrain: None,
            cached: None,
            translucent_view: translucent.create_view(&Default::default()),
            translucent,
            color_view: color.create_view(&Default::default()),
            extras: (0..settings.map_or(0, |s| s.extra_outputs))
                .map(|_| {
                    texture(
                        "Native shadow output",
                        SHADOW_COLOR,
                        wgpu::TextureUsages::empty(),
                    )
                    .create_view(&Default::default())
                })
                .collect(),
            sprite_view: settings.filter(|s| s.sprite).map(|_| {
                texture(
                    "Native shader pack shadow sprite",
                    SHADOW_COLOR,
                    wgpu::TextureUsages::empty(),
                )
                .create_view(&Default::default())
            }),
            sampler,
            blank_uncleared: settings.is_none(),
        }
    }

    /// The kept terrain map, made as `depth` is the first time it is asked for.
    fn keep_terrain(&mut self, device: &wgpu::Device) -> &wgpu::Texture {
        let depth = &self.depth;
        self.terrain.get_or_insert_with(|| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Native shader pack terrain shadow map"),
                size: depth.size(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        })
    }

    /// Forgets the kept terrain map, after a frame whose commands never reached the GPU (the
    /// map may not hold what `cached` says): the next frame draws it again.
    pub fn forget(&mut self) {
        self.cached = None;
        // The 1×1 map's one clear may have been among them.
        self.blank_uncleared = self.depth.width() == 1;
    }

    /// Copies the map from `from` into `to`, both of its size.
    fn copy(encoder: &mut wgpu::CommandEncoder, from: &wgpu::Texture, to: &wgpu::Texture) {
        encoder.copy_texture_to_texture(from.as_image_copy(), to.as_image_copy(), from.size());
    }

    /// A depth pass into the map that clears it to "far".
    pub fn begin<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> wgpu::RenderPass<'e> {
        self.depth_pass(encoder, label, wgpu::LoadOp::Clear(1.0), timing)
    }

    /// A depth pass that adds to the map. Entities draw here, after the translucent map was
    /// copied: where one casts, the solid map is the darker and decides.
    pub fn begin_entities<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
    ) -> wgpu::RenderPass<'e> {
        self.depth_pass(encoder, label, wgpu::LoadOp::Load, None)
    }

    fn depth_pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
        load: wgpu::LoadOp<f32>,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> wgpu::RenderPass<'e> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            timestamp_writes: timing.and_then(|t| t.writes(label)),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.view,
                depth_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    /// The translucent pass: the solid terrain's map copied into the translucent one, which it
    /// goes on drawing into, and the colour cleared to white (nothing to pass through).
    pub fn begin_translucent<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> wgpu::RenderPass<'e> {
        encoder.copy_texture_to_texture(
            self.depth.as_image_copy(),
            self.translucent.as_image_copy(),
            self.depth.size(),
        );
        let attachment = |view, clear| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let mut colors = [
            attachment(&self.color_view, wgpu::Color::WHITE),
            None,
            None,
            None,
        ];
        for (slot, view) in colors[1..].iter_mut().zip(&self.extras) {
            *slot = attachment(view, wgpu::Color::TRANSPARENT);
        }
        let mut count = 1 + self.extras.len();
        if let Some(view) = &self.sprite_view {
            colors[count] = attachment(view, wgpu::Color::TRANSPARENT);
            count += 1;
        }
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            timestamp_writes: timing.and_then(|t| t.writes(label)),
            color_attachments: &colors[..count],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.translucent_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    /// Clears the 1×1 map of a pack without `[shadow]` once.
    pub fn clear_blank(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if std::mem::take(&mut self.blank_uncleared) {
            drop(self.begin(encoder, "Native shader pack shadow map clear", None));
            drop(self.begin_translucent(encoder, "Native shader pack shadow colour clear", None));
        }
    }
}

/// The pipelines that draw terrain into the shadow map, for the renderer's instanced draws and,
/// where they run, its flat ones, and the frame they read (group 3, the uniform alone: the
/// stages' own group 3 also holds the map being drawn).
pub struct NativeShadow {
    pub solid: wgpu::RenderPipeline,
    pub flat: Option<wgpu::RenderPipeline>,
    /// The translucent terrain's draws into the translucent map and the colour, instanced and
    /// flat.
    pub translucent: wgpu::RenderPipeline,
    pub flat_translucent: Option<wgpu::RenderPipeline>,
    /// The entities' draw, with the entities' group 0 (`ENTITY_ENTRIES`).
    pub entity: wgpu::RenderPipeline,
    /// The retained block entities' draw: the entities' group 0, their place's group 1.
    pub static_entity: wgpu::RenderPipeline,
    pub group: wgpu::BindGroup,
    /// `[displacement]`'s grid (gfx/displace.rs's shadow list).
    pub displaced: Option<wgpu::RenderPipeline>,
    /// The pack's `[vertex]` stage places the terrain's corners, maybe anew each frame (waving
    /// plants): its map is never kept for the Shadow Cache.
    pub moving: bool,
    /// Entities cast into the map (`[shadow] entities_option` is absent or on); else only the
    /// terrain is drawn.
    pub entities: bool,
}

/// The entity draw's shader. Like the terrain's (`shader_source`), it declares `Frame` without
/// the field only some packs' preludes have (`moon_phase`).
fn entity_source(caster: Option<&str>) -> String {
    let (source, fragment) = match caster {
        Some(source) => (source, PACK_ENTITY_FRAGMENT),
        None => ("", DEFAULT_ENTITY_FRAGMENT),
    };
    format!(
        "{}@group({GROUP}) @binding(0) var<uniform> frame: Frame;\n{}{ENTITY_ENTRIES}{source}{fragment}",
        FrameInputs::declared_wgsl(true, true, false, false, false, false),
        horizon_shader_api::stages::SHADOW_HELPERS,
    )
}

/// The shadow pass's entity pipelines: the entities' vertices and group 0, the frame at group 3;
/// with `retained`, the retained block entities' group 1 (their place) and the section origin
/// each draw's instance gives, as the renderer's `static_entity_pipeline` takes them.
fn entity_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entities: &wgpu::BindGroupLayout,
    retained: Option<&wgpu::BindGroupLayout>,
    frame_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let mut groups: [Option<&wgpu::BindGroupLayout>; GROUP as usize + 1] = Default::default();
    groups[0] = Some(entities);
    groups[1] = retained;
    groups[GROUP as usize] = Some(frame_layout);
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Native shader pack entity shadow"),
        bind_group_layouts: &groups,
        ..Default::default()
    });
    let attributes =
        wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Uint32, 3 => Unorm8x4];
    let origin = wgpu::vertex_attr_array![7 => Sint32x3];
    let vertices = Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<super::Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &attributes,
    });
    let origins = Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<[i32; 3]>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &origin,
    });
    let (entry, buffers) = match retained {
        None => ("horizon_entity_shadow_vs", vec![vertices]),
        Some(_) => ("horizon_static_entity_shadow_vs", vec![vertices, origins]),
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Native shader pack entity shadow"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            buffers: &buffers,
        },
        // Both sides, as the terrain: thin parts (ears, item quads) cast from either.
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: wgpu::DepthBiasState {
                constant: 0,
                slope_scale: 1.5,
                clamp: 0.0,
            },
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("horizon_entity_shadow_fs"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// `horizon_shadow_solid(layer)`: whether the sprite layer's id, out of `materials`
/// (`(layer, id)`), is one of the pack's `solid` ones.
fn shadow_solid(materials: &[(u32, u32)], solid: &[u32]) -> String {
    let layers: Vec<String> = materials
        .iter()
        .filter(|(_, id)| solid.contains(id))
        .map(|(layer, _)| format!("{layer}u"))
        .collect();
    let cases = if layers.is_empty() {
        String::new()
    } else {
        format!("        case {}: {{ return true; }}\n", layers.join(", "))
    };
    format!(
        "fn horizon_shadow_solid(layer: u32) -> bool {{\n    switch layer {{\n{cases}        \
         default: {{ return false; }}\n    }}\n}}\n"
    )
}

/// The shadow pass's shader: the frame, Horizon's terrain, and the entries, with the layers
/// `solid` of `shadow_solid`. Under `[displacement]` (`grid`: the material stage's source, which
/// holds the vertex stage and `displacement`), its grid too.
fn shader_source(
    solid: &str,
    vertex: Option<&str>,
    materials: &[(u32, u32)],
    grid: Option<&str>,
    caster: Option<(&str, usize)>,
) -> String {
    let table = super::native_material::layer_table("horizon_sprite_material", materials);
    let (head, displace) = match (grid, vertex) {
        (Some(material), _) => (
            format!(
                "{material}{}{table}{}{}{GRID_ENTRIES}",
                horizon_shader_api::stages::PBR_STUB,
                super::displace::RELIEF,
                // The grid's lit colour is the material's (`lit_tint`); the shadow map has no
                // use for it.
                super::native_material::lit_marks(super::displace::GRID, false),
            ),
            if vertex.is_some() {
                super::native_material::DISPLACE_PACK
            } else {
                super::native_material::DISPLACE_VANILLA
            },
        ),
        (None, Some(stage)) => (
            format!("{stage}{table}{UNTAKEN}"),
            super::native_material::DISPLACE_PACK,
        ),
        (None, None) => (
            format!(
                "{}@group({GROUP}) @binding(0) var<uniform> frame: Frame;\n{}{UNTAKEN}",
                FrameInputs::declared_wgsl(true, true, false, false, false, false),
                horizon_shader_api::stages::SHADOW_HELPERS,
            ),
            super::native_material::DISPLACE_VANILLA,
        ),
    };
    let displace = super::native_material::vertex_emission(displace, &head);
    let displace = super::native_material::quad_uv_entries(&head, &displace);
    let displace = super::native_material::owner_entries(&head, &displace);
    let coverage = match caster {
        Some((source, extra_outputs)) => {
            let ids = if grid.is_none() && vertex.is_none() {
                table.as_str()
            } else {
                ""
            };
            let output = if extra_outputs != 0 {
                "horizon_caster_ShadowOutput"
            } else {
                "@location(0) vec4<f32>"
            };
            let entries = PACK_COVERAGE.replace("@location(0) vec4<f32>", output);
            let mut text = format!("{ids}{source}{entries}");
            text.push_str(&caster_sprite_entry(extra_outputs));
            text
        }
        None => ENGINE_COVERAGE.to_owned(),
    };
    format!(
        "{head}// Horizon's terrain (terrain.wgsl)\n{}{solid}{}{displace}{}{ENTRIES}{coverage}",
        super::world_warp::with_warp(&prefixed(
            &(super::wgsl_prefix::HDR_LIGHT.to_owned()
                + section(TERRAIN, "struct Globals {", "// Sky (SkyRenderer)")),
            PREFIX
        )),
        super::native_post::line_helpers(false),
        super::native_material::section_corner(),
    )
}

impl NativeShadow {
    pub fn new(
        device: &wgpu::Device,
        shape: &TerrainShape<'_>,
        frame: &super::native_post::NativeFrame,
        (solid_materials, terrain, caster): (&[u32], Option<&str>, Option<&str>),
        vertex: Option<&horizon_shader_api::check::CheckedStage>,
        constants: &[(String, f64)],
        grid: Option<ShadowGrid<'_>>,
    ) -> Result<Self, String> {
        let text = shader_source(
            &(shadow_solid(shape.sprite_materials, solid_materials)
                + super::looks::wgsl(shape.looks.is_some())),
            vertex.map(|s| s.source.as_str()),
            shape.sprite_materials,
            grid.as_ref().map(|g| g.material.source.as_str()),
            terrain.map(|source| (source, frame.shadow_map.extras.len())),
        );
        // The vertex stage's call (`DISPLACE_PACK`) passes `shaded_tint` where its input has it.
        let shaded = vertex.is_some_and(horizon_shader_api::check::CheckedStage::shaded_tint);
        let text = horizon_shader_api::stages::shaded_entries(&text, shaded);
        let staged = vertex.is_some();
        let module = naga::front::wgsl::parse_str(&text)
            .map_err(|e| format!("shadow pass: {}", e.emit_to_string(&text)))?;
        // Resolve the private copy independently of overrides in vertex and material stages.
        let caster_values: Vec<_> = constants
            .iter()
            .map(|(name, value)| (format!("horizon_caster_{name}"), *value))
            .collect();
        let mut constants = super::native_post::present_constants(&module, constants);
        constants.extend(super::native_post::present_constants(
            &module,
            &caster_values,
        ));
        constants.extend([
            ("horizon_terrain_SPRITE_ARRAYS", shape.sprites[0]),
            ("horizon_terrain_SPRITE_SPLIT", shape.sprites[1]),
        ]);
        if let Some(g) = &grid {
            constants.extend([
                ("horizon_displace_distance", f64::from(g.distance)),
                ("horizon_displace_cells", f64::from(g.cells)),
                ("horizon_displace_steps", f64::from(u8::from(g.steps))),
            ]);
        }
        let (solid, flat, translucent, flat_translucent, (entity, static_entity), displaced, group) =
            super::native_pack::checked(device, || {
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Native shader pack shadow"),
                    source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
                });
                // The frame alone, and under `[displacement]` the height maps its grid moves by.
                let frame_entry = wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<FrameInputs>() as u64),
                    },
                    count: None,
                };
                let normals_entry = wgpu::BindGroupLayoutEntry {
                    binding: 12,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                };
                let layout_entries: Vec<_> = std::iter::once(frame_entry)
                    .chain(grid.is_some().then_some(normals_entry))
                    .collect();
                let frame_layout =
                    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some("Native shader pack shadow frame"),
                        entries: &layout_entries,
                    });
                let group_entries: Vec<_> = std::iter::once(wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame.buffer.as_entire_binding(),
                })
                .chain(grid.as_ref().map(|g| wgpu::BindGroupEntry {
                    binding: 12,
                    resource: wgpu::BindingResource::TextureView(g.normals),
                }))
                .collect();
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Native shader pack shadow frame"),
                    layout: &frame_layout,
                    entries: &group_entries,
                });
                let layout = |flat: Option<&wgpu::BindGroupLayout>| {
                    let mut groups: [Option<&wgpu::BindGroupLayout>; GROUP as usize + 1] =
                        Default::default();
                    groups[0] = Some(shape.globals);
                    groups[1] = flat;
                    groups[super::looks::GROUP as usize] = shape.looks;
                    groups[GROUP as usize] = Some(&frame_layout);
                    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Native shader pack shadow"),
                        bind_group_layouts: &groups,
                        ..Default::default()
                    })
                };
                let instance_attributes = wgpu::vertex_attr_array![5=>Float32x4];
                let vertices = wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<super::TerrainVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &super::TERRAIN_ATTRIBUTES,
                };
                let instances = wgpu::VertexBufferLayout {
                    array_stride: 16,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attributes,
                };
                let sprite = frame.shadow_map.sprite_view.is_some();
                let target = Some(wgpu::ColorTargetState {
                    format: SHADOW_COLOR,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                });
                let targets = [target.clone(), target.clone(), target.clone(), target];
                let color_target =
                    &targets[..1 + frame.shadow_map.extras.len() + usize::from(sprite)];
                let pipeline_with = |layout: &wgpu::PipelineLayout,
                                     vertex: &str,
                                     buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                                     fragment: &str| {
                    let translucent = fragment == "horizon_shadow_fs_translucent";
                    let fragment = if translucent && sprite {
                        "horizon_shadow_fs_sprite"
                    } else {
                        fragment
                    };
                    // The vertex stage's (`DISPLACE_PACK`): a fluid of this pass is water.
                    let mut constants = constants.clone();
                    if staged {
                        constants.push((
                            "horizon_material_translucent",
                            f64::from(u8::from(translucent)),
                        ));
                    }
                    let options = wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    };
                    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some("Native shader pack shadow"),
                        layout: Some(layout),
                        vertex: wgpu::VertexState {
                            module: &module,
                            entry_point: Some(vertex),
                            compilation_options: options.clone(),
                            buffers,
                        },
                        // Both sides: the quads that face the light are drawn (`facing_runs`), and
                        // plants' crossed quads cast from either side.
                        primitive: wgpu::PrimitiveState {
                            cull_mode: None,
                            ..Default::default()
                        },
                        depth_stencil: Some(wgpu::DepthStencilState {
                            format: wgpu::TextureFormat::Depth32Float,
                            depth_write_enabled: Some(true),
                            depth_compare: Some(wgpu::CompareFunction::LessEqual),
                            stencil: Default::default(),
                            bias: wgpu::DepthBiasState {
                                constant: 0,
                                slope_scale: 1.5,
                                clamp: 0.0,
                            },
                        }),
                        multisample: Default::default(),
                        fragment: Some(wgpu::FragmentState {
                            module: &module,
                            entry_point: Some(fragment),
                            compilation_options: options,
                            targets: if translucent { color_target } else { &[] },
                        }),
                        multiview_mask: None,
                        cache: None,
                    })
                };
                let pipeline = |layout: &wgpu::PipelineLayout,
                                vertex: &str,
                                buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                                translucent: bool| {
                    let fragment = if translucent {
                        "horizon_shadow_fs_translucent"
                    } else {
                        "horizon_shadow_fs"
                    };
                    pipeline_with(layout, vertex, buffers, fragment)
                };
                let instanced = layout(None);
                let flat_layout = shape.flat.map(|group| layout(Some(group)));
                // With flat draws' page groups the solid draws read the page themselves
                // (`SECTION_CORNER`), in either layout of the solid quads, as the renderer's do.
                let solid = match &flat_layout {
                    Some(paged) => pipeline(
                        paged,
                        "horizon_shadow_vs_section",
                        &[None, Some(instances.clone())],
                        false,
                    ),
                    None => pipeline(
                        &instanced,
                        "horizon_shadow_vs",
                        &[Some(vertices.clone()), Some(instances.clone())],
                        false,
                    ),
                };
                let translucent = pipeline(
                    &instanced,
                    "horizon_shadow_vs",
                    &[Some(vertices.clone()), Some(instances)],
                    true,
                );
                let flat = flat_layout
                    .as_ref()
                    .map(|layout| pipeline(layout, "horizon_shadow_vs_section_flat", &[], false));
                let flat_translucent = flat_layout.as_ref().map(|layout| {
                    pipeline(
                        layout,
                        "horizon_shadow_vs_flat",
                        &[Some(vertices.clone())],
                        true,
                    )
                });
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Native shader pack entity shadow"),
                    source: wgpu::ShaderSource::Wgsl(entity_source(caster).into()),
                });
                let entity = entity_pipeline(device, &module, shape.entities, None, &frame_layout);
                let static_entity = entity_pipeline(
                    device,
                    &module,
                    shape.entities,
                    Some(shape.retained_entities),
                    &frame_layout,
                );
                // The grid's corners come from its group 1, not from vertex buffers.
                let displaced = grid.as_ref().map(|g| {
                    pipeline_with(
                        &layout(Some(g.layout)),
                        "horizon_shadow_vs_displaced",
                        &[],
                        "horizon_shadow_fs_displaced",
                    )
                });
                (
                    solid,
                    flat,
                    translucent,
                    flat_translucent,
                    (entity, static_entity),
                    displaced,
                    group,
                )
            })
            .map_err(|e| format!("shadow pass: {e}"))?;
        Ok(Self {
            solid,
            flat,
            translucent,
            flat_translucent,
            entity,
            static_entity,
            group,
            displaced,
            moving: vertex.is_some(),
            entities: true,
        })
    }
}

/// What a kept terrain map was drawn for (`ShadowMap::cached`).
#[derive(Clone, Copy, PartialEq)]
struct ShadowKey {
    /// `frame.shadow_view_proj`, to the bit.
    view: [[u32; 4]; 4],
    /// The scene, the camera and the tick it was drawn at.
    scene: super::external::ShadowScene,
    flat: bool,
    draws: [u32; 3],
}

impl ShadowKey {
    /// This frame's key while the Shadow Cache is on (`cache`) and the pack's terrain holds
    /// still (`keepable`: no `[displacement]` or `[vertex]`, its own code that may move the
    /// terrain each frame); `None`: drawn and not kept.
    fn of(
        cache: Option<super::external::ShadowScene>,
        keepable: bool,
        view: [[f32; 4]; 4],
        flat: bool,
        draws: [u32; 3],
    ) -> Option<Self> {
        cache.filter(|_| keepable).map(|scene| Self {
            view: view.map(|c| c.map(f32::to_bits)),
            scene,
            flat,
            draws,
        })
    }

    /// Whether the kept map (drawn for `cached`) serves this frame's `key`.
    fn kept(cached: Option<Self>, key: Option<Self>) -> bool {
        key.is_some() && cached == key
    }
}

impl super::native_pack::NativePack {
    /// The shadow camera's view this frame, for a pack with `[shadow]`.
    pub fn shadow_request(&self, frame: &super::Frame) -> Option<super::external::ShadowView> {
        self.shadow.as_ref()?;
        self.frame.shadow_view(frame)
    }

    /// The pack's shadow passes (`[shadow]`): the solid terrain the light sees into its shadow
    /// map, the translucent over a copy of it, then the entities. A pack without one gets its
    /// 1×1 map cleared to "far" once.
    pub fn draw_shadow(&mut self, draws: ShadowDraws<'_>) {
        let ShadowDraws {
            device,
            encoder,
            timing,
            lists,
        } = draws;
        self.frame.shadow_map.clear_blank(encoder);
        let (Some(lists), Some(shadow)) = (lists, &self.shadow) else {
            return;
        };
        // The Shadow Cache: while the light's view (the matrix the pack reads), the scene and
        // what the light's lists draw stay as they were, the terrain's maps are last frame's
        // and only the entities draw again. `[displacement]` and `[vertex]` are the pack's own
        // code, which may move the terrain each frame: never kept.
        let key = ShadowKey::of(
            lists.cache,
            self.displacement.is_none() && !shadow.moving,
            self.frame.shadow_view_proj,
            lists.flat_frame,
            lists.draws,
        );
        let map = &mut self.frame.shadow_map;
        if key.is_some() {
            map.keep_terrain(device);
        } else {
            map.terrain = None;
        }
        let hit = ShadowKey::kept(map.cached, key);
        if hit && let Some(terrain) = &map.terrain {
            ShadowMap::copy(encoder, terrain, &map.depth);
        } else {
            self.draw_terrain_shadow(encoder, &lists, shadow, timing, key.is_some());
        }
        let map = &mut self.frame.shadow_map;
        map.cached = key;
        let (quads, shadow_only) = (lists.entity_quads, lists.shadow_only_quads);
        let retained = &lists.static_entities;
        let retained_quads = retained.sections.iter().map(|s| s.quads).sum::<u32>();
        if shadow.entities && (quads > 0 || shadow_only > 0 || retained_quads > 0) {
            let mut pass = map.begin_entities(encoder, "Native shader pack entity shadow");
            pass.set_bind_group(0, lists.entity_group, &[]);
            pass.set_bind_group(GROUP, &shadow.group, &[]);
            if quads > 0 || shadow_only > 0 {
                pass.set_pipeline(&shadow.entity);
                pass.set_vertex_buffer(0, lists.entity_vertices.slice(..));
                pass.set_index_buffer(lists.sections.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..quads * 6, 0, 0..1);
                // Before the GPU-posed outlines (`EntityBatch::append_shadow_only`).
                let first = lists.outline_base - shadow_only * 4;
                pass.draw_indexed(0..shadow_only * 6, first as i32, 0..1);
            }
            // The retained block entities (the block-entity GPU cache's sections), each at its
            // section's origin, as the renderer draws them for the camera.
            if retained_quads > 0 {
                pass.set_pipeline(&shadow.static_entity);
                pass.set_bind_group(1, retained.group, &[]);
                pass.set_index_buffer(retained.indices.slice(..), wgpu::IndexFormat::Uint32);
                for section in retained.sections.iter().filter(|s| s.quads > 0) {
                    pass.set_vertex_buffer(0, section.vertices.slice(..));
                    pass.set_vertex_buffer(1, section.origin.slice(..));
                    pass.draw_indexed(0..section.quads * 6, 0, 0..1);
                }
            }
        }
    }

    /// The solid terrain into the map (kept in `terrain` too when `keep`), then the translucent
    /// over a copy of it.
    fn draw_terrain_shadow(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        lists: &super::external::ShadowLists<'_>,
        shadow: &NativeShadow,
        mut timing: Option<&mut super::pack_timing::PassTiming>,
        keep: bool,
    ) {
        let map = &self.frame.shadow_map;
        let sections = &lists.sections;
        let [first, solid, translucent] = lists.draws;
        // The shadow cache can serve the terrain without a draw. Only build
        // the filtered lists on a miss, immediately before consuming them.
        if lists.flat_frame
            && let Some(flat) = sections.flat
        {
            flat.flatten_shadow(encoder);
        }
        let mut pass = map.begin(encoder, "Native shader pack shadow", timing.as_deref_mut());
        pass.set_bind_group(0, lists.group, &[]);
        pass.set_bind_group(GROUP, &shadow.group, &[]);
        if lists.flat_frame
            && let Some(flat) = sections.flat
            && let Some(pipeline) = &shadow.flat
        {
            pass.set_pipeline(pipeline);
            flat.draw_shadow_solid(&mut pass, sections.flat_vertices());
        } else if !lists.flat_frame {
            pass.set_pipeline(&shadow.solid);
            pass.set_index_buffer(sections.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_vertex_buffer(1, lists.instances.slice(..));
            let pulled = sections.flat.is_some();
            sections.draw(&mut pass, lists.indirect, 0, first, solid, pulled);
        }
        // `[displacement]`'s grid casts in place of the flat quads it took over.
        if let Some((d, picks, pipeline)) = self
            .displacement
            .as_ref()
            .and_then(|d| Some((d, d.shadow.as_ref()?, shadow.displaced.as_ref()?)))
        {
            d.draw(&mut pass, picks, pipeline);
        }
        drop(pass);
        if keep && let Some(terrain) = &map.terrain {
            ShadowMap::copy(encoder, &map.depth, terrain);
        }
        let mut pass =
            map.begin_translucent(encoder, "Native shader pack translucent shadow", timing);
        pass.set_bind_group(0, lists.group, &[]);
        pass.set_bind_group(GROUP, &shadow.group, &[]);
        if lists.flat_frame
            && let Some(flat) = sections.flat
            && let Some(pipeline) = &shadow.flat_translucent
        {
            pass.set_pipeline(pipeline);
            flat.draw(
                &mut pass,
                flat.shadow_translucent_calls(),
                sections.flat_vertices(),
            );
        } else if !lists.flat_frame {
            pass.set_pipeline(&shadow.translucent);
            pass.set_index_buffer(sections.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_vertex_buffer(1, lists.instances.slice(..));
            sections.draw(
                &mut pass,
                lists.indirect,
                0,
                first + solid,
                translucent,
                false,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Shadow Cache keeps the terrain's map only for the same light, scene, meshes, camera
    /// and tick, never with the cache off or for a pack that moves its terrain, and not once
    /// forgotten (`ShadowMap::forget` sets `cached` to none).
    #[test]
    fn the_kept_terrain_serves_only_the_frame_it_was_drawn_for() {
        use crate::gfx::external::ShadowScene;
        let scene = ShadowScene {
            revision: (1, 2),
            meshes: (3, 4),
            camera: [0.5f64, 70.0, 0.5].map(f64::to_bits),
            ticks: 100,
        };
        let view = [[1.0, 0.0, 0.0, 0.0]; 4];
        let key =
            |scene: ShadowScene, view| ShadowKey::of(Some(scene), true, view, false, [0, 5, 2]);
        let drawn = key(scene, view);
        assert!(ShadowKey::kept(drawn, key(scene, view)));
        // Off, or a pack's own vertex or displacement code: drawn every frame, nothing kept.
        assert!(ShadowKey::of(None, true, view, false, [0, 5, 2]).is_none());
        assert!(ShadowKey::of(Some(scene), false, view, false, [0, 5, 2]).is_none());
        assert!(!ShadowKey::kept(None, None));
        // Forgotten after a lost frame.
        assert!(!ShadowKey::kept(None, key(scene, view)));
        // Any change draws it again.
        let changed = [
            ShadowScene {
                revision: (2, 2),
                ..scene
            },
            ShadowScene {
                meshes: (4, 4),
                ..scene
            },
            ShadowScene {
                camera: [8.5f64, 70.0, 0.5].map(f64::to_bits),
                ..scene
            },
            ShadowScene {
                ticks: 101,
                ..scene
            },
        ];
        for other in changed {
            assert!(!ShadowKey::kept(drawn, key(other, view)));
        }
        assert!(!ShadowKey::kept(
            drawn,
            key(scene, [[0.5, 0.0, 0.0, 0.0]; 4])
        ));
        assert!(!ShadowKey::kept(
            drawn,
            ShadowKey::of(Some(scene), true, view, true, [0, 5, 2])
        ));
        assert!(!ShadowKey::kept(
            drawn,
            ShadowKey::of(Some(scene), true, view, false, [0, 6, 2])
        ));
    }

    #[test]
    fn the_shadow_shader_validates() {
        for materials in [&[][..], &[(3, 7), (4, 8), (9, 7)][..]] {
            let text = shader_source(
                &(shadow_solid(materials, &[7]) + crate::gfx::looks::NO_LOOK_WGSL),
                None,
                materials,
                None,
                None,
            );
            let module = naga::front::wgsl::parse_str(&text).unwrap();
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
        }
    }

    /// The shadow shaders declare the whole frame, whatever the pack's keys: the SHA-256 of
    /// `Frame`'s WGSL, so every pack's shadow pass is the same WGSL.
    #[test]
    fn the_shadow_shaders_declare_the_frame_as_before() {
        use sha2::{Digest, Sha256};
        let frame = FrameInputs::declared_wgsl(true, true, false, false, false, false);
        assert_eq!(
            format!("{:x}", Sha256::digest(&frame)),
            "88afec7c6709091383bffd26f431131ac68e2f6fd5d1079dd7febb591209211a"
        );
        assert!(entity_source(None).starts_with(&frame));
        let solid = shader_source(&shadow_solid(&[], &[7]), None, &[], None, None);
        assert!(solid.starts_with(&frame));
    }

    #[test]
    fn the_shadow_shader_with_the_displaced_grid_validates() {
        use horizon_shader_api::{MANIFEST, Pack, StageKind, check};
        let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
            [material]\nfile = \"material.wgsl\"\n[shadow]\nfile = \"caster.wgsl\"\n[displacement]\n";
        let caster = "fn rgb(v: vec3<f32>) -> vec3<f32> { return v; }
        fn input(v: ShadowInput) -> vec4<f32> {
            return vec4(rgb(v.sprite. /* swizzle */ rgb), v.transmission.a);
        }
        fn shadow(v: ShadowInput) -> vec4<f32> {
            if v.material == 7u && !v.covered { discard; }
            return input(v);
        }";
        let material = "fn material(input: MaterialInput) -> Surface {\n    \
                return Surface(input.albedo);\n}\n\
            fn displacement(input: DisplacementInput) -> f32 {\n    \
                return (1.0 - input.height) * 0.125;\n}\n";
        for (count, fields) in [(0, ""), (1, ", v.sprite"), (2, ", v.sprite, v.tint.xyzz")] {
            let manifest = manifest.replace(
                "[shadow]",
                &format!("[shadow]\nsprite = true\nextra_outputs = {count}"),
            );
            let caster = if count == 0 {
                caster.to_owned()
            } else {
                caster
                    .replace(
                        "fn shadow(v: ShadowInput) -> vec4<f32>",
                        "fn shadow(v: ShadowInput) -> ShadowOutput",
                    )
                    .replace(
                        "return input(v);",
                        &format!("return ShadowOutput(input(v){fields});"),
                    )
            };
            let files = [
                (MANIFEST, manifest.as_str()),
                ("material.wgsl", material),
                ("caster.wgsl", caster.as_str()),
            ]
            .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
            .into();
            let report = check(&Pack::from_files(files).unwrap()).unwrap();
            let stage = report
                .stages
                .iter()
                .find(|s| s.kind == StageKind::Material)
                .unwrap();
            let materials = [(3, 7)];
            for source in [None, Some(report.shadow_source.as_deref().unwrap())] {
                let text = shader_source(
                    &(shadow_solid(&materials, &[7]) + crate::gfx::looks::NO_LOOK_WGSL),
                    None,
                    &materials,
                    Some(&stage.source),
                    source.map(|source| (source, count)),
                );
                let module = naga::front::wgsl::parse_str(&text)
                    .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
                naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::all(),
                )
                .validate(&module)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
                for entry in [
                    "horizon_shadow_vs_displaced",
                    "horizon_shadow_fs_displaced",
                    "horizon_shadow_fs_sprite",
                ] {
                    assert!(
                        module.entry_points.iter().any(|e| e.name == entry),
                        "{entry}"
                    );
                }
            }
        }
    }

    #[test]
    fn only_the_layers_of_solid_ids_lose_their_cutouts() {
        let materials = [(3, 7), (4, 8), (9, 7)];
        assert!(shadow_solid(&materials, &[7]).contains("case 3u, 9u: { return true; }"));
        assert!(!shadow_solid(&materials, &[]).contains("case"));
        assert!(!shadow_solid(&materials, &[5]).contains("case"));
    }

    #[test]
    fn the_entity_shader_validates() {
        let text = entity_source(None);
        let module = naga::front::wgsl::parse_str(&text).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
    }

    #[test]
    fn what_the_camera_stands_on_is_inside_the_shadow_cameras_depth() {
        let shadow = camera(&Settings::default());
        let (view, projection) = super::super::pack_uniforms::shadow_camera(
            glam::Vec3::new(0.3, 0.9, 0.0).normalize(),
            glam::DVec3::new(-2064.5, 246.0, -4304.5),
            &shadow,
        );
        // Up to the build height's span below a player flying high, as well as above them.
        for y in [64.0, 0.0, -64.0, -200.0, -384.0] {
            let clip = projection * view * glam::Vec4::new(0.0, y, 0.0, 1.0);
            assert!(clip.is_finite(), "{clip}");
            assert!((-1.0..=1.0).contains(&clip.z), "{clip}");
        }
    }

    #[test]
    fn the_centre_stays_near_the_player_on_both_sides_of_zero() {
        let shadow = camera(&Settings::default());
        let light = glam::Vec3::Y;
        for x in [5.5, -5.5, -2064.5, 2064.5] {
            let camera = glam::DVec3::new(x, 64.0, x);
            let (view, _) = super::super::pack_uniforms::shadow_camera(light, camera, &shadow);
            let centre = view.inverse().w_axis.truncate();
            assert!(centre.x.abs() <= SNAP / 2.0, "{x}: {centre}");
            assert!(centre.z.abs() <= SNAP / 2.0, "{x}: {centre}");
        }
    }

    #[test]
    fn the_distortion_brings_the_centre_texel_to_a_32nd_of_a_block() {
        // 2048 texels over 256 blocks: an 8th of a block each, magnified 4 times.
        assert!((distortion(128.0, 2048) - 0.75).abs() < 1e-6);
        // Already that fine: no distortion.
        assert_eq!(distortion(32.0, 2048), 0.0);
        assert_eq!(distortion(10_000.0, 1024), 0.95);
    }

    /// The 1×1 map's one clear goes with a frame given up: the next frame clears it, so the
    /// map reads "far" and not the zeroes it was made with.
    #[test]
    fn a_blank_map_is_cleared_again_after_a_frame_given_up() {
        let _gpu = crate::gfx::test_gpu::lock();
        let instance = crate::gfx::test_gpu::instance();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            return;
        };
        let copies = wgpu::DownlevelFlags::DEPTH_TEXTURE_AND_BUFFER_COPIES;
        if !adapter.get_downlevel_capabilities().flags.contains(copies) {
            eprintln!("no depth texture copies on this adapter: skipped");
            return;
        }
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&Default::default()))
        else {
            return;
        };
        let mut map = ShadowMap::new(&device, None);
        let mut lost = device.create_command_encoder(&Default::default());
        map.clear_blank(&mut lost);
        drop(lost);
        map.forget();

        let mut encoder = device.create_command_encoder(&Default::default());
        map.clear_blank(&mut encoder);
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            map.depth.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: Default::default(),
            },
            map.depth.size(),
        );
        queue.submit([encoder.finish()]);
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = read.slice(..).get_mapped_range().unwrap();
        assert_eq!(*data, *1.0f32.to_ne_bytes().as_slice());
    }

    /// With the Shadow Cache holding solid terrain in `ShadowMap::terrain`, a cache hit restores
    /// terrain alone before redrawing entities: a mob moving from one spot to another while the
    /// light holds leaves no ghost shadow behind and casts at its new position.
    #[test]
    fn a_cached_shadow_map_moves_entity_shadows_when_the_light_holds() {
        let _gpu = crate::gfx::test_gpu::lock();
        let instance = crate::gfx::test_gpu::instance();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            return;
        };
        // The kept map is restored by a depth copy, which some (software) adapters can't make.
        let copies = wgpu::DownlevelFlags::DEPTH_TEXTURE_AND_BUFFER_COPIES;
        if !adapter.get_downlevel_capabilities().flags.contains(copies) {
            eprintln!("no depth texture copies on this adapter: skipped");
            return;
        }
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&Default::default()))
        else {
            return;
        };
        let settings = Settings {
            resolution: 64,
            ..Default::default()
        };
        let mut map = ShadowMap::new(&device, Some(&settings));
        map.keep_terrain(&device);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                "
@vertex fn vs(@location(0) p: vec3<f32>) -> @builtin(position) vec4<f32> {
    return vec4<f32>(p, 1.0);
}
@fragment fn fs() {}
"
                .into(),
            ),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[],
            ..Default::default()
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x3];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attrs,
                })],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        let quad = |x0: f32, x1: f32, z: f32| -> [[f32; 3]; 6] {
            [
                [x0, -1.0, z],
                [x1, -1.0, z],
                [x1, 1.0, z],
                [x0, -1.0, z],
                [x1, 1.0, z],
                [x0, 1.0, z],
            ]
        };
        let make_vb = |verts: &[[f32; 3]]| {
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: std::mem::size_of_val(verts) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buf, 0, bytemuck::cast_slice(verts));
            buf
        };
        // Terrain: ground at depth 0.8 across the map, plus a pillar on the right half (x >= 0.5) at 0.5.
        let mut terrain_verts = quad(-1.0, 1.0, 0.8).to_vec();
        terrain_verts.extend_from_slice(&quad(0.5, 1.0, 0.5));
        let terrain_vb = make_vb(&terrain_verts);
        // Mob at position A (left, -0.75..-0.25) and moved to position B (middle, -0.25..0.25), depth 0.25.
        let mob_a = make_vb(&quad(-0.75, -0.25, 0.25));
        let mob_b = make_vb(&quad(-0.25, 0.25, 0.25));

        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64 * 64 * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sample_row = |encoder: wgpu::CommandEncoder| -> Vec<f32> {
            let mut enc = encoder;
            enc.copy_texture_to_buffer(
                map.depth.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(64 * 4),
                        rows_per_image: Some(64),
                    },
                },
                map.depth.size(),
            );
            queue.submit([enc.finish()]);
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = read.slice(..).get_mapped_range().unwrap();
            let depths: Vec<f32> = bytemuck::cast_slice(&data)[32 * 64..33 * 64].to_vec();
            drop(data);
            read.unmap();
            depths
        };

        // Frame 1 (cache miss): draw terrain, cache depth -> terrain, draw mob at A.
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = map.begin(&mut encoder, "terrain", None);
            pass.set_pipeline(&pipeline);
            pass.set_vertex_buffer(0, terrain_vb.slice(..));
            pass.draw(0..terrain_verts.len() as u32, 0..1);
        }
        ShadowMap::copy(&mut encoder, &map.depth, map.terrain.as_ref().unwrap());
        {
            let mut pass = map.begin_entities(&mut encoder, "mob A");
            pass.set_pipeline(&pipeline);
            pass.set_vertex_buffer(0, mob_a.slice(..));
            pass.draw(0..6, 0..1);
        }
        let frame1 = sample_row(encoder);
        // x=16 is in A (-0.5), x=32 is in B (0.0), x=56 is on the pillar (+0.75).
        assert!((frame1[16] - 0.25).abs() < 1e-4, "mob A: {}", frame1[16]);
        assert!((frame1[32] - 0.8).abs() < 1e-4, "empty B: {}", frame1[32]);
        assert!((frame1[56] - 0.5).abs() < 1e-4, "pillar: {}", frame1[56]);

        // Frame 2 (cache hit): restore terrain -> depth without redrawing terrain, draw mob at B.
        let mut encoder = device.create_command_encoder(&Default::default());
        ShadowMap::copy(&mut encoder, map.terrain.as_ref().unwrap(), &map.depth);
        {
            let mut pass = map.begin_entities(&mut encoder, "mob B");
            pass.set_pipeline(&pipeline);
            pass.set_vertex_buffer(0, mob_b.slice(..));
            pass.draw(0..6, 0..1);
        }
        let frame2 = sample_row(encoder);
        assert!(
            (frame2[16] - 0.8).abs() < 1e-4,
            "old mob A position must return to terrain depth (no ghost shadow): {}",
            frame2[16]
        );
        assert!(
            (frame2[32] - 0.25).abs() < 1e-4,
            "moved mob B must cast shadow at its new position: {}",
            frame2[32]
        );
        assert!(
            (frame2[56] - 0.5).abs() < 1e-4,
            "cached terrain pillar must persist across cache hit: {}",
            frame2[56]
        );
    }
}
