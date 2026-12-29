//! The entity stage of Horizon's own shader packs (docs/api/shaders.md): the pack's `entity`
//! function gives the lit colour of each point of an entity's or a block entity's surface,
//! before the alpha test, the glint and fog. They still draw with Horizon's geometry and draw
//! lists; only their pipelines change. Their shader is the pack's stage
//! (`CheckedStage::source`), then entity.wgsl and static_entity.wgsl with every name prefixed
//! (`wgsl_prefix.rs`), then entries that hand the pack what `entity_color` combines: the
//! texture, the vertex colour and vanilla's shade apart, the flash, the light levels and the
//! lightmap's colour.
//!
//! The entity stream holds more than the stage draws (items, particles, beacon beams), in one
//! draw. The game names the runs of it the stage lights (`EntityRuns`,
//! `Renderer::take_entity_runs`) and the batch writes each one's kind into its quads' layer.
//! What no run names is Horizon's own draw: it goes through `entity_color` with what
//! `entity_vertex` computed for it, as without the stage.
//!
//! A stage that calls a trace function (`[ray_tracing]`) is built a second time against the
//! scene, as the material stage's terrain is (`native_post/trace.rs`), and draws with it in
//! frames that have the scene. Only the world's colour pass runs the stage: the native shadow
//! pass draws the entities with its own depth shader, which traces nothing.

use horizon_shader_api::{Fog, check::CheckedStage, stages::GROUP};

use super::external::EntityLayers;
use super::native_post::kept::StageReads;
use super::native_post::trace::{StageTrace, TraceShape};
use super::native_post::{NativeFrame, present_constants};

/// What a run of the entity geometry is to the stage, as `EntityInput.kind` numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum EntityKind {
    /// Mobs, players, what they hold and wear, vehicles, projectiles.
    Entity = 0,
    /// Chests, banners, bells, blocks a piston moves or the server just changed.
    BlockEntity = 1,
    /// Dropped items, those in item frames and item displays.
    Item = 2,
    /// The first-person hand and what it holds (`EntityBatch::stage_hand`).
    Hand = 3,
    /// The particles (`ParticleEngine.extract`'s camera-facing quads), opaque and translucent.
    Particle = 4,
}

/// The bits of a quad's `Vertex::layer`, above `OIT_ENTITY`, that hold its kind: 0 for one
/// Horizon draws itself, else [`EntityKind`] + 1. Only in the batch's copy of the vertices
/// and in those posed on the GPU (`EntitySkin::dispatch`), and only while a pack with the
/// stage runs.
pub(super) const KIND_SHIFT: u32 = 25;

/// A kind as a quad's layer carries it.
pub(super) fn kind_bits(kind: EntityKind) -> u32 {
    (kind as u32 + 1) << KIND_SHIFT
}

/// `bits` (`kind_bits`, or 0 for a quad in no run) with `RAY_ENTITY_QUAD` where the ray scene's
/// entity layer takes the quad: entities and block entities, not items.
pub(super) fn with_ray_layer(bits: u32) -> u32 {
    let entity =
        bits == kind_bits(EntityKind::Entity) || bits == kind_bits(EntityKind::BlockEntity);
    bits | if entity {
        horizon_shader_api::stages::RAY_ENTITY_QUAD
    } else {
        0
    }
}

/// The entity buffer's per-quad `[[entity_materials]]` ids for a stage that names
/// `entity_material` (`QUADS_WGSL`), quad for quad: the posed quads' (`EntitySkin::quad_ids`),
/// then `EntityBatch::combined`'s (`EntityBatch::quad_ids`).
#[derive(Default)]
pub(super) struct EntityQuads {
    ids: Vec<u32>,
    /// How many ids the last `write` had.
    written: usize,
    bound: Option<(wgpu::Buffer, wgpu::BindGroup)>,
}

impl EntityQuads {
    /// The group to bind at `QUADS_GROUP`, once `write` made it.
    pub(super) fn group(&self) -> Option<&wgpu::BindGroup> {
        self.bound.as_ref().map(|(_, group)| group)
    }

    /// Uploads this frame's ids: `posed` quads of `skin`'s (0 for those past it), then `batch`'s.
    pub(super) fn write(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        (skin, posed): (&[u32], u32),
        batch: &[u32],
    ) {
        self.ids.clear();
        self.ids.extend(skin.iter().take(posed as usize));
        self.ids.resize(posed as usize, 0);
        self.ids.extend_from_slice(batch);
        // A storage binding can't be empty.
        if self.ids.is_empty() {
            self.ids.push(0);
        }
        // Zeroes what the last frame wrote past this one's ids: a quad drawn past them reads 0,
        // not an old frame's id.
        let len = self.ids.len();
        self.ids.resize(len.max(self.written), 0);
        self.written = len;
        let bytes = (self.ids.len() as u64 * 4).max(256).next_power_of_two();
        if self.bound.as_ref().is_none_or(|(b, _)| b.size() < bytes) {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Entity quad material ids"),
                size: bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Entity quad material ids"),
                layout: &super::looks::layout(device),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.bound = Some((buffer, group));
        }
        let (buffer, _) = self.bound.as_ref().expect("made above");
        uploads.buffer(encoder, buffer, 0, bytemuck::cast_slice(&self.ids));
    }
}

/// The runs of a frame's entity vertices that the stage lights, in the order they are drawn.
/// Each has its end, so nothing drawn after a run takes its kind: what is in no run is
/// Horizon's own draw. Within a run, each vertex from a mark on takes the mark's
/// `[[entity_materials]]` id, up to the next mark; one before the run's first mark has none
/// (`push` marks every run's start).
#[derive(Default, Debug, PartialEq, Eq)]
pub struct EntityRuns(
    Vec<(std::ops::Range<u32>, EntityKind)>,
    /// (first vertex, id), rising.
    Vec<(u32, u32)>,
    /// How many of the marks the last `push` saw: those after are the ones made since.
    usize,
);

impl EntityRuns {
    /// The stage lights vertices `run` as `kind`. A run is named once its vertices are all
    /// there, so runs come in order; one that starts before an earlier one's end says the
    /// geometry was cut back to there (a model dropped after it was built), and what earlier
    /// runs named past that point is forgotten.
    pub fn push(&mut self, run: std::ops::Range<usize>, kind: EntityKind) {
        let (start, end) = (run.start as u32, run.end as u32);
        while let Some((last, _)) = self.0.last_mut() {
            if last.end <= start {
                break;
            }
            last.end = start;
            if last.start >= start {
                self.0.pop();
            }
        }
        // A mark an earlier push saw at or past this start was a model's that is gone (culled,
        // cut back, or that drew nothing): only the marks made since are this run's.
        let stale = self.1[..self.2].partition_point(|&(mark, _)| mark < start);
        self.1.drain(stale..self.2);
        match self.0.last_mut() {
            _ if start >= end => {}
            Some((last, of)) if last.end == start && *of == kind => last.end = end,
            _ => self.0.push((start..end, kind)),
        }
        // Its vertices before its own first mark have no id, whatever was marked before it:
        // runs of a kind merge (a lead after a mob), and its caller may have marked nothing.
        let at = self.1.partition_point(|&(mark, _)| mark < start);
        if start < end && self.1.get(at).is_none_or(|&(mark, _)| mark != start) {
            self.1.insert(at, (start, 0));
        }
        self.2 = self.1.len();
    }

    /// The vertices from `start` on are of `[[entity_materials]]` id `id`, until the next mark.
    /// A mark at or before an earlier one's start replaces it (geometry cut back, or an entity
    /// that drew nothing).
    pub fn mark(&mut self, start: usize, id: u32) {
        let start = start as u32;
        while self.1.last().is_some_and(|&(at, _)| at >= start) {
            self.1.pop();
        }
        self.2 = self.2.min(self.1.len());
        self.1.push((start, id));
    }

    pub fn clear(&mut self) {
        self.0.clear();
        self.1.clear();
        self.2 = 0;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The layer bits of each of `quads` (the index of each one's first vertex, rising): its
    /// run's kind, or 0 outside every run.
    pub(super) fn bits(&self, quads: impl Iterator<Item = u32>) -> impl Iterator<Item = u32> {
        self.tags(quads).map(|(bits, _)| bits)
    }

    /// `bits`, each with the quad's `[[entity_materials]]` id: the last mark's at or before it,
    /// 0 outside every run (`EntityQuads`).
    pub(super) fn tags(
        &self,
        quads: impl Iterator<Item = u32>,
    ) -> impl Iterator<Item = (u32, u32)> {
        let mut runs = self.0.iter().peekable();
        let mut marks = self.1.iter().peekable();
        let mut mark = None;
        quads.map(move |vertex| {
            while runs.next_if(|(run, _)| run.end <= vertex).is_some() {}
            while let Some(&m) = marks.next_if(|&&(at, _)| at <= vertex) {
                mark = Some(m);
            }
            match runs.peek() {
                Some((run, kind)) if run.start <= vertex => {
                    (kind_bits(*kind), mark.map_or(0, |(_, id)| id))
                }
                _ => (0, 0),
            }
        })
    }
}

const PREFIX: &str = "horizon_vanilla_";

/// The entries around the pack's `entity`. A quad Horizon draws itself passes on what
/// entity.wgsl's vertex computed and is coloured by its fragment. A quad the stage lights
/// passes the colour and the shade apart and the light levels in the lightmap colour's place,
/// and the stage comes between the steps of `entity_color`. Every name here starts with
/// `horizon_`, which a pack's files may not declare. It stops at the stage's colour, before
/// the glint: `shader_source` ends it with `GLINT` and the fog.
const ENTRIES: &str = "@albedo_global@
// The manifest's `[entity] coverage`: true for `pack`.
override horizon_entity_coverage_pack: bool = false;
// The hand's pipeline, drawn over the finished frame at the window's size, not the world's:
// `screen` comes from the vertex's own projection there.
override horizon_entity_overlay: bool = false;
struct horizon_entity_out {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // The next four are entity.wgsl's own for a quad Horizon draws itself. For a quad the
    // stage lights they hold, in order: the vertex colour without vanilla's shade; that shade
    // on the front (x) and on the back (y); block (x) and sky (y) light, 16 per level, the
    // dynamic lights' in it; the position (xyz).
    @location(1) color: vec4<f32>,
    @location(2) back_color: vec4<f32>,
    @location(3) light_color: vec4<f32>,
    @location(4) proj: vec4<f32>,
    @location(5) fog_distance: vec2<f32>,
    @location(6) overlay_color: vec4<f32>,
    @location(7) @interpolate(flat) overlay: u32,
    @location(8) @interpolate(flat) wrap: vec2<f32>,
    @location(9) glint_uv: vec2<f32>,
    // Bit 0: back faces are dropped (entity.wgsl's `cull`). Bit 1: the vertex has full light.
    // Bit 2: drawn with blending (`OIT_ENTITY`, or a translucent item). Bits 3 to 5: what the stage lights the
    // quad as, `EntityInput.kind` + 1, or 0 for one Horizon draws itself. Bit 6: a retained
    // block entity's, which Horizon draws without HDR's mark. From bit 8: entity.wgsl's `tier`.
    @location(10) @interpolate(flat) flags: u32,
    // The vertex's clip position, for `screen` where the pass isn't the world's size.
    @location(11) screen_clip: vec4<f32>,
}
fn horizon_entity_vertex(position: vec3<f32>, uv: vec2<f32>, layer: u32, color: vec4<f32>,
    light: vec4<u32>, normal: vec4<f32>, glint_uv: vec2<f32>, kind: u32) -> horizon_entity_out {
    let v = horizon_vanilla_entity_vertex(position, uv, layer & 0xffffu, color, light, normal);
    // entity.wgsl's `unlit`: beacon beams, End portals and gateways aren't a texture times a
    // tint under a light, so they stay Horizon's, whatever they are part of.
    let o = horizon_vanilla_out_overlay(v);
    let unlit = o == 2u || o == 4u || o == 6u || o == 9u || o == 10u || o == 11u || o == 12u;
    let staged = select(kind, 0u, unlit);
    var out: horizon_entity_out;
    out.clip = v.clip;
    out.uv = v.uv_glint.xy;
    out.color = v.color;
    out.back_color = vec4(v.back_fog_x.xyz, v.color.a);
    out.light_color = vec4(v.light_fog_y.xyz, v.light_alpha);
    out.proj = v.proj;
    if staged != 0u {
        // `entity_vertex` multiplies this into the colour.
        var shade = vec2(1.0);
        if abs(normal.w) >= 0.5 {
            let nether = horizon_vanilla_globals.time.y != 0.0;
            shade = vec2(horizon_vanilla_entity_light(normal.xyz, nether));
            if normal.w < 0.0 {
                shade.y = horizon_vanilla_entity_light(-normal.xyz, nether);
            }
        }
        out.color = color;
        out.back_color = vec4(shade, 0.0, 0.0);
        out.light_color = vec4(max(f32(light.y), horizon_vanilla_dynamic_block_light(position)),
            f32(light.x), 0.0, 0.0);
        out.proj = vec4(position, 0.0);
    }
    out.fog_distance = vec2(v.back_fog_x.w, v.light_fog_y.w);
    out.overlay_color = horizon_vanilla_overlay_texel(o);
    out.overlay = o;
    out.wrap = horizon_vanilla_out_wrap(v);
    out.glint_uv = glint_uv;
    // Full light in the vertex itself (`mobs::render::FULL_BRIGHT`), whatever a dynamic light
    // adds: how every full-bright layer is drawn.
    let full = u32(light.x == 240u && light.y == 240u);
    // Particles and translucent items (including faded foil) also blend outside the OIT path.
    let blended = ((layer >> 24u) & 1u) | u32(o == 15u || o == 32u || o == 33u || o == 46u);
    out.flags = horizon_vanilla_out_cull(v) | (full << 1u) | (blended << 2u) | (staged << 3u)
        | (((layer >> 16u) & 0xffu) << 8u)@entity_material_flags@;
    out.screen_clip = out.clip;
    return out;
}
@vertex fn horizon_entity_vs(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec4<u32>,
    @location(5) normal: vec4<f32>, @location(6) glint_uv: vec2<f32>@entity_material_index@) -> horizon_entity_out {@entity_material_quad@
    return horizon_entity_vertex(position, uv, layer, color, light, normal, glint_uv,
        (layer >> horizon_entity_kind_shift) & 7u);
}
// Retained block entities, placed as static_entity.wgsl's `vs_static_entity` places them.
@vertex fn horizon_entity_vs_static(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>,
    @location(2) layer: u32, @location(3) color: vec4<f32>, @location(4) light: vec4<u32>,
    @location(5) normal: vec4<f32>, @location(6) glint_uv: vec2<f32>,
    @location(7) section_origin: vec3<i32>) -> horizon_entity_out {
    let block_delta = section_origin - horizon_vanilla_static_entity.camera_block.xyz;
    let camera_relative = vec3<f32>(block_delta) + position
        - horizon_vanilla_static_entity.camera_fraction.xyz;
    var out = horizon_entity_vertex(camera_relative, uv, layer, color, light, normal, glint_uv,
        horizon_entity_block_entity);
    out.flags |= 64u;
    return out;
}
// A quad Horizon draws itself, as `entity_vertex` hands it to entity.wgsl's fragment.
fn horizon_entity_own(in: horizon_entity_out) -> horizon_vanilla_Out {
    var out: horizon_vanilla_Out;
    out.clip = in.clip;
    out.uv_glint = vec4(in.uv, in.glint_uv);
    out.color = in.color;
    out.back_fog_x = vec4(in.back_color.rgb, in.fog_distance.x);
    out.light_fog_y = vec4(in.light_color.rgb, in.fog_distance.y);
    out.light_alpha = in.light_color.a;
    out.proj = in.proj;
    let cull = in.flags & 1u;
    let tier = (in.flags >> 8u) & 0xffu;
    out.flat_data = vec4(
        (in.overlay & 0xffffu) | (cull << 16u) | (tier << 17u),
        horizon_vanilla_pack_unorms(in.wrap),
        0u,
        0u,
    );
    return out;
}
@fragment fn horizon_entity_fs(in: horizon_entity_out, @builtin(front_facing) front: bool)
    -> @location(0) vec4<f32> {
    let kind = (in.flags >> 3u) & 7u;
    if kind == 0u {
        let own = horizon_entity_own(in);
        let color = horizon_vanilla_entity_color(own, front);
        // As `fs_entity_unmarked`, the retained block entities' own, or as `fs_entity`.
        if (in.flags & 64u) != 0u { return horizon_vanilla_frame_stored(color); }
        return horizon_vanilla_entity_written_color(own, color);
    }
    let o = in.overlay;
    let albedo = textureSample(horizon_vanilla_atlas, horizon_vanilla_atlas_sampler, in.uv);
    var tint = in.color;
    if o == 38u {
        // The dissolve mask's discard is Horizon's (`entity_color`).
        let mask = textureSampleLevel(horizon_vanilla_atlas, horizon_vanilla_atlas_sampler,
            in.glint_uv, 0.0);
        if tint.a < mask.a { discard; }
        tint.a = 1.0;
    }
    if (in.flags & 1u) != 0u && !front { discard; }
    // A cutout item run (kind 3, not blended): vanilla tests texel alpha before the tint,
    // so a tint with alpha 0 (a bare-RGB dye default, #22148) never discards it here.
    let cutout_item = kind == 3u && (in.flags & 4u) == 0u;
    // Translucent and faded items (overlays 32, 33, 46): vanilla's `entity_color` tests
    // texel alpha before the tint, so a low tint alpha fades smoothly instead of hitting
    // the 0.1 cutout floor while transparent texels still discard.
    let translucent_item = o == 32u || o == 33u || o == 46u;
    // Under `[entity] coverage = engine` the cut below needs nothing the stage returns: made
    // before the light, a texel lost to it (a sleeve layer's, an item's clear ones) samples no
    // lightmap and sums no coloured light, and the stage doesn't run.
    if !horizon_entity_coverage_pack && select(albedo.a * tint.a, albedo.a, cutout_item || translucent_item) < 0.1 { discard; }
    let shade = select(in.back_color.y, in.back_color.x, front);
    let light = in.light_color.xy;
    let position = in.proj.xyz;
    // The lightmap's colour at `light`, as `entity_vertex` reads it.
    let lightmap = textureSampleLevel(horizon_vanilla_lightmap, horizon_vanilla_lightmap_sampler,
        clamp(light / 256.0 + 0.5 / 16.0, vec2(0.5 / 16.0), vec2(15.5 / 16.0)), 0.0).rgb;
    let colored = horizon_vanilla_native_colored_light(position);
    let ndc = in.screen_clip.xy / in.screen_clip.w;
    let screen = select(in.clip.xy / frame.resolution, vec2(0.5, -0.5) * ndc + 0.5,
        horizon_entity_overlay);
    let lit = entity(EntityInput(horizon_decode_rgba(albedo), horizon_decode_rgba(tint),
        // Vanilla's texel says how much of the surface is kept, the stage's how much goes.
        vec4(horizon_decode(in.overlay_color.rgb), 1.0 - in.overlay_color.a),
        horizon_decode(lightmap), horizon_decode(vec3(shade)).x, position,
        ((in.flags >> 1u) & 1u) != 0u, horizon_entity_normal(position), kind - 1u,
        horizon_decode(colored), (in.flags & 4u) != 0u, min(light / 240.0, vec2(1.0)),
        in.uv, screen@entity_material@@light_source@)).color;
    // `entity_color`'s alpha test and blend weight: the texture's alpha times the layer's
    // opacity (the vertex alpha, 1 past a dissolve mask), unless the pack's `[entity] coverage`
    // is `pack` and its returned alpha decides. A cutout item run blends nothing, so its
    // weight is the texture's alpha alone (above).
    let alpha = select(select(albedo.a * tint.a, albedo.a, cutout_item), lit.a, horizon_entity_coverage_pack);
    if select(alpha, albedo.a, translucent_item) < 0.1 { discard; }
@albedo_set@
    // Vanilla's order from here: the glint, then fog, both in vanilla's gamma.
    var color = vec4(horizon_encode(lit.rgb), alpha);
";

/// The glint over the stage's colour (`color`).
const GLINT: &str = "    if o == 7u || o == 8u || o == 33u {
        color = horizon_vanilla_glint_over(color, textureSample(horizon_vanilla_glint_tex,
            horizon_vanilla_glint_sampler, in.glint_uv));
    } else if o == 46u {
        // A foil item faded by its caller: glint shimmer without its alpha floor.
        let faded_alpha = color.a;
        color = horizon_vanilla_glint_over(color, textureSample(horizon_vanilla_glint_tex,
            horizon_vanilla_glint_sampler, in.glint_uv));
        color.a = faded_alpha;
    } else if o == 36u || o == horizon_vanilla_HURT_ARMOR_GLINT {
        color = horizon_vanilla_glint_over(color, textureSample(horizon_vanilla_glint_armor_tex,
            horizon_vanilla_glint_sampler, horizon_vanilla_armor_glint_uv(in.glint_uv)));
    }
";

/// Vanilla's fog over the glinted colour, as entity.wgsl mixes it.
const FOG: &str = "    let fog = horizon_vanilla_globals.fog;
    let f = max(horizon_vanilla_linear_fog(in.fog_distance.x, fog.x, fog.y),
        horizon_vanilla_linear_fog(in.fog_distance.y, fog.z, fog.w));
    let fog_color = horizon_vanilla_globals.fog_color;
    return horizon_vanilla_frame_stored(
        vec4(mix(color.rgb, fog_color.rgb, f * fog_color.a), color.a));
}
";

/// Under `[frame] fog = "pack"` the stage fogged its own colour: what the glint added fades as
/// vanilla's fog over it would, `mix(c + g, fog, f)` being `mix(c, fog, f) + (1 - f) g`, by the
/// stage's own `vanilla_fog` at the fragment. `UNGLINTED` keeps `c` before `GLINT`.
const UNGLINTED: &str = "    let unglinted = color;\n";
const PACK_FOG: &str = "    let f = vanilla_fog(position);
    return horizon_vanilla_frame_stored(vec4(mix(color.rgb, unglinted.rgb, f), color.a));
}
";

/// What `EntityInput.light_source_tier` takes in a pack that names it
/// (`CheckedStage::light_source`): entity.wgsl's `tier`, which its `hdr_entity_mark` takes as 4
/// from 4 up.
const LIGHT_SOURCE: &str = ", min((in.flags >> 8u) & 0xffu, 4u)";

/// What `EntityInput.entity_material` takes in a pack that names it
/// (`CheckedStage::entity_material`): the id the vertex entry put in `flags` (`MATERIAL_ENTRIES`).
const ENTITY_MATERIAL: &str = ", in.flags >> 16u";

/// The entries' placeholders and what each becomes in a pack that names `entity_material`: the
/// ordinary entry reads its quad's `[[entity_materials]]` id from the per-quad buffer
/// (`QUADS_WGSL`, `EntityQuads`) into `flags` from bit 16, above the tier's 8. The retained
/// block entities' entry reads none (quad `!0`), so takes 0. A pack that doesn't name it keeps
/// the entries it had before.
const MATERIAL_ENTRIES: [(&str, &str); 3] = [
    (
        "@entity_material_index@",
        ", @builtin(vertex_index) horizon_vertex: u32",
    ),
    (
        "@entity_material_quad@",
        "\n    horizon_entity_quad = horizon_vertex / 4u;",
    ),
    (
        "@entity_material_flags@",
        "\n        | (horizon_entity_material(horizon_entity_quad) << 16u)",
    ),
];

/// The per-quad ids `MATERIAL_ENTRIES` reads: the entity buffer's quad `q` (its vertex `4q` on)
/// has `horizon_entity_quads[q]`, 0 past the buffer.
const QUADS_WGSL: &str =
    "@group(2) @binding(0) var<storage, read> horizon_entity_quads: array<u32>;
var<private> horizon_entity_quad: u32 = 0xffffffffu;
fn horizon_entity_material(quad: u32) -> u32 {
    if quad >= arrayLength(&horizon_entity_quads) { return 0u; }
    return horizon_entity_quads[quad];
}
";

/// The group of the stage's pipelines that holds the per-quad ids (`QUADS_WGSL`).
pub(super) const QUADS_GROUP: u32 = 2;

/// The entity shader for the pack's entity stage `source`; under `Fog::Pack` the stage fogs
/// its surfaces itself. `light`: its input has the light-source field
/// (`CheckedStage::light_source`); `material`, `entity_material`
/// (`CheckedStage::entity_material`).
#[cfg(test)]
pub(super) fn shader_source(source: &str, fog: Fog, light: bool, material: bool) -> String {
    shader_source_with(source, fog, light, material, false)
}

/// `shader_source` with the albedo target's value where `albedo` (`[material] surface_albedo`
/// under `[entity] surface`).
fn shader_source_with(source: &str, fog: Fog, light: bool, material: bool, albedo: bool) -> String {
    let (unglinted, fog) = match fog {
        Fog::Engine => ("", FOG),
        Fog::Pack => (UNGLINTED, PACK_FOG),
    };
    let mut entries = ENTRIES.to_string();
    for (at, wgsl) in MATERIAL_ENTRIES {
        entries = entries.replace(at, if material { wgsl } else { "" });
    }
    let quads = if material { QUADS_WGSL } else { "" };
    let material = material.then_some(ENTITY_MATERIAL);
    let entries = horizon_shader_api::stages::entity_material_entries(&entries, material);
    let light = light.then_some(LIGHT_SOURCE);
    let entries = horizon_shader_api::stages::light_source_entries(&entries, light);
    let entries = albedo_marks(&entries, albedo);
    format!(
        "{source}\n// Horizon's entities (entity.wgsl, static_entity.wgsl)\n{}{quads}\
         const horizon_entity_kind_shift: u32 = {KIND_SHIFT}u;\n\
         const horizon_entity_block_entity: u32 = {}u;\n{entries}{unglinted}{GLINT}{fog}",
        super::wgsl_prefix::prefixed(&super::static_entity_shader(), PREFIX),
        EntityKind::BlockEntity as u32 + 1,
    )
}

/// The fragment header of `ENTRIES`, which `surfaced` renames into the colour's function.
const FRAGMENT: &str =
    "@fragment fn horizon_entity_fs(in: horizon_entity_out, @builtin(front_facing) front: bool)
    -> @location(0) vec4<f32> {";

/// Under `[entity] surface = true` the entries' fragment is a function of the colour, and the
/// entry point around it also writes the surface target, as the material stage's solid terrain
/// does: `set_surface`'s value (the triangle's normal, 0 and 0 where the stage leaves it
/// unset) and the fragment's depth, which the post stage's `surface_at` compares with the final
/// depth. A quad Horizon draws itself writes none (`w` 0, which `surface_at` reads as absent).
/// `packed`: `[material] surface_material`'s 128 bits. `albedo`: `[material] surface_albedo`'s
/// target too (texture times tint, the light, `ao` 1).
fn surface_entries(packed: bool, albedo: bool) -> String {
    let field = if albedo {
        "\n    @location(2) albedo: vec2<u32>,"
    } else {
        ""
    };
    let init = if packed {
        "    horizon_surface = vec4<u32>(0u);"
    } else {
        "    horizon_surface = vec4(0.0);"
    };
    let unset = if packed {
        "        if horizon_surface.w == 0u {\n            set_surface(normal, 0.0, 0.0);\n        }"
    } else {
        "        if horizon_surface.w == 0.0 {\n            set_surface(normal, 0.0, 0.0);\n        }"
    };
    let surface = if packed {
        "        out.surface = vec4<u32>(horizon_surface.xyz, bitcast<u32>(in.clip.z));"
    } else {
        "        out.surface = bitcast<vec4<u32>>(vec4(horizon_surface.xyz, in.clip.z));"
    };
    let albedo = if albedo {
        "\n        out.albedo = horizon_entity_albedo;"
    } else {
        ""
    };
    let albedo_init = if albedo.is_empty() {
        ""
    } else {
        "\n    out.albedo = vec2<u32>(0u);"
    };
    format!(
        "\nstruct horizon_entity_surfaced {{
    @location(0) color: vec4<f32>,
    // Its four floats' bits (`SURFACE_FORMAT` is an integer format).
    @location(1) surface: vec4<u32>,{field}
}}
@fragment fn horizon_entity_fs(in: horizon_entity_out, @builtin(front_facing) front: bool)
    -> horizon_entity_surfaced {{
    // In uniform control flow, before the colour's discards.
    let normal = horizon_entity_normal(in.proj.xyz);
{init}
    var out: horizon_entity_surfaced;
    out.color = horizon_entity_color(in, front);
    out.surface = vec4<u32>(0u);{albedo_init}
    if ((in.flags >> 3u) & 7u) != 0u {{
{unset}
{surface}{albedo}
    }}
    return out;
}}
// The colour alone, for what draws after the entities where the pass has no surface target:
// translucent items and particles.
@fragment fn horizon_entity_fs_colour(in: horizon_entity_out, @builtin(front_facing) front: bool)
    -> @location(0) vec4<f32> {{
    return horizon_entity_color(in, front);
}}
"
    )
}

/// `text` (the entity `ENTRIES`) with the albedo target's private value where `albedo`
/// (`[material] surface_albedo` and `[entity] surface`): the entity's texture times its tint,
/// its block and sky light, `ao` 1. A pack without the keys gets the text it was before.
fn albedo_marks(text: &str, albedo: bool) -> String {
    let global = if albedo {
        "var<private> horizon_entity_albedo: vec2<u32>;"
    } else {
        ""
    };
    let set = if albedo {
        "\n    horizon_entity_albedo = vec2<u32>(\n        \
         pack4x8unorm(vec4<f32>(horizon_decode(albedo.rgb) * horizon_decode(tint.rgb), 1.0)),\n        \
         pack4x8unorm(vec4<f32>(min(light / 240.0, vec2(1.0)), 0.0, 1.0)));"
    } else {
        ""
    };
    text.replace("@albedo_global@", global)
        .replace("@albedo_set@", set)
}

/// Under `[entity] hand = "scene"`, the entry point drawing the first-person hand into the
/// world target and marking its pixels in `hand_mask` (`R8Unorm`, binding 64).
const HAND_SCENE_ENTRY: &str = "
struct horizon_entity_hand_out {
    @location(0) color: vec4<f32>,
    @location(1) mask: f32,
}
@fragment fn horizon_entity_fs_hand_scene(in: horizon_entity_out, @builtin(front_facing) front: bool)
    -> horizon_entity_hand_out {
    return horizon_entity_hand_out(horizon_entity_color(in, front), 1.0);
}
";

/// `shader_source`'s shader writing the surface target too (`surface_entries`), for a pack's
/// `[entity] surface = true`: `packed` for `[material] surface_material`'s layout, `albedo` for
/// its `surface_albedo` target.
pub(super) fn surfaced(text: &str, packed: bool, albedo: bool) -> String {
    let colour = "fn horizon_entity_color(in: horizon_entity_out, front: bool) -> vec4<f32> {";
    assert!(
        text.contains(FRAGMENT),
        "the entries' fragment header moved"
    );
    text.replacen(FRAGMENT, colour, 1) + &surface_entries(packed, albedo)
}

/// Adds `horizon_entity_fs_hand_scene` for `[entity] hand = "scene"`; when `surfaced` is false,
/// lifts `FRAGMENT` into `horizon_entity_color` first so both entry points share it.
pub(super) fn with_hand_scene(text: &str, surfaced: bool) -> String {
    if surfaced {
        return text.to_owned() + HAND_SCENE_ENTRY;
    }
    let colour = "fn horizon_entity_color(in: horizon_entity_out, front: bool) -> vec4<f32> {";
    assert!(
        text.contains(FRAGMENT),
        "the entries' fragment header moved"
    );
    let plain_fs = "
@fragment fn horizon_entity_fs(in: horizon_entity_out, @builtin(front_facing) front: bool)
    -> @location(0) vec4<f32> {
    return horizon_entity_color(in, front);
}
";
    text.replacen(FRAGMENT, colour, 1) + plain_fs + HAND_SCENE_ENTRY
}

/// The entities' group 0 (gfx.rs's entity draws, the native shadow pass's): their globals, the
/// atlas, the lightmap and the glint, each with its sampler after it, and the armour glint.
pub(super) fn entity_entries() -> [wgpu::BindGroupLayoutEntry; 8] {
    super::entity_binding_entries()
}

/// The pack's entity pipelines: the entity stream's ordinary quads, and the retained block
/// entities.
pub struct EntityPipelines {
    entities: wgpu::RenderPipeline,
    retained: wgpu::RenderPipeline,
    retained_text: wgpu::RenderPipeline,
    /// Under `[entity] surface`: `entities` without the surface target, for the translucent
    /// items and particles, which draw where the pass has the colour alone.
    colour: Option<wgpu::RenderPipeline>,
    /// The first-person hand over the finished frame: the colour alone, in the overlays' format.
    hand: wgpu::RenderPipeline,
    hand_format: wgpu::TextureFormat,
    /// `[entity] hand = "scene"`: the hand into the world target and `hand_mask`.
    hand_scene: Option<wgpu::RenderPipeline>,
}

/// The pack's entity stage: its pipelines, and for a stage that calls a trace function, where
/// the device takes the scene, the same against the scene.
pub struct NativeEntity {
    /// `[entity] surface = true`: the pipelines write the surface target too.
    pub(super) writes_surface: bool,
    /// `[entity] surface` and `[material] surface_albedo`: they write its albedo target too.
    pub(super) writes_albedo: bool,
    /// `[entity] hand = "scene"`: draws the hand into the world target and marks `hand_mask`.
    pub(super) scene_hand: bool,
    /// Built with a `trace` that misses: every device, every frame without the scene.
    pipelines: EntityPipelines,
    pub(super) scene: Option<StageTrace<EntityPipelines>>,
    /// `[entity] reads`: none without.
    pub(super) kept: Option<StageReads>,
    /// The stage names `entity_material`: its pipelines read the per-quad ids (`QUADS_GROUP`).
    pub(super) materials: bool,
}

impl NativeEntity {
    /// The pipelines of the pack's entity `stage` with the option values `constants`, into a
    /// frame of `formats[0]` (the hand's in the overlays' `formats[1]`), against the entities' group 0 and the retained block entities' group 1,
    /// and the kept resources the stage reads (`kept`) with the frame at its group 3.
    /// A tracing stage also builds pipelines against the scene of the given shape.
    pub(super) fn new(
        device: &wgpu::Device,
        formats: [wgpu::TextureFormat; 2],
        groups: [&wgpu::BindGroupLayout; 2],
        frame: &NativeFrame,
        (stage, kept, shape): (&CheckedStage, Option<StageReads>, &TraceShape<'_>),
        constants: &[(String, f64)],
        manifest: &horizon_shader_api::Manifest,
    ) -> Result<Self, String> {
        // The retained block entities' group 1 is the vertex stage's only.
        let limits = device.limits();
        if let Some(why) = (kept.as_ref()).and_then(|k| k.over(frame, &entity_entries(), &limits)) {
            return Err(format!("{}: {why}", stage.file));
        }
        let build = |source: &str, group: &wgpu::BindGroupLayout| {
            Self::pipelines(
                device,
                (formats, groups, group),
                frame,
                (stage, source),
                constants,
                manifest,
            )
        };
        let plain = kept.as_ref().map_or(&frame.layout, |k| &k.layout);
        let pipelines = build(&stage.source, plain)?;
        let scene = stage.scene_source.as_deref().and_then(|source| {
            let shape = TraceShape {
                entities: stage.traces_entities(),
                ..shape.clone()
            };
            let reads = (stage.traces_looks(), stage.traces_lights());
            let scene = (&entity_entries()[..], &shape, reads);
            let reads = kept.as_ref().map_or(&[][..], |k| &k.entries);
            StageTrace::new(device, frame, scene, reads, |group| build(source, group))
        });
        Ok(Self {
            writes_surface: manifest.entity_surface,
            writes_albedo: manifest.entity_surface && manifest.surface_albedo,
            scene_hand: manifest.entity_hand == horizon_shader_api::Hand::Scene,
            pipelines,
            scene,
            kept,
            materials: stage.entity_material(),
        })
    }

    /// The pipelines and group 3 for the scene, or the stub and the given fallback group.
    pub(super) fn drawn<'a>(
        &'a self,
        group: &'a wgpu::BindGroup,
        parity: usize,
    ) -> (&'a EntityPipelines, &'a wgpu::BindGroup) {
        self.scene
            .as_ref()
            .and_then(|s| s.drawn(parity))
            .unwrap_or((&self.pipelines, group))
    }

    /// One set of pipelines, against the scene or the stub.
    fn pipelines(
        device: &wgpu::Device,
        ([format, overlay], [entities, retained], frame_group): (
            [wgpu::TextureFormat; 2],
            [&wgpu::BindGroupLayout; 2],
            &wgpu::BindGroupLayout,
        ),
        frame: &NativeFrame,
        (stage, source): (&CheckedStage, &str),
        constants: &[(String, f64)],
        manifest: &horizon_shader_api::Manifest,
    ) -> Result<EntityPipelines, String> {
        let albedo = manifest.entity_surface && manifest.surface_albedo;
        let mut text = shader_source_with(
            source,
            manifest.fog,
            stage.light_source(),
            stage.entity_material(),
            albedo,
        );
        let scene_hand = manifest.entity_hand == horizon_shader_api::Hand::Scene;
        if manifest.entity_surface {
            text = surfaced(&text, manifest.surface_material, albedo);
        }
        if scene_hand {
            text = with_hand_scene(&text, manifest.entity_surface);
        }
        let module = naga::front::wgsl::parse_str(&text)
            .map_err(|e| format!("{}: {}", stage.file, e.emit_to_string(&text)))?;
        let mut constants = present_constants(&module, constants);
        let [(_, write_light), (_, linear)] =
            super::linear_blend::frame_constants(format, frame.linear);
        constants.push(("horizon_vanilla_HDR_WRITE_LIGHT", write_light));
        constants.push(("horizon_vanilla_FRAME_LINEAR", linear));
        let pack = manifest.entity_coverage == horizon_shader_api::Coverage::Pack;
        constants.push(("horizon_entity_coverage_pack", f64::from(u8::from(pack))));
        // The hand's: on the overlays' target, which holds vanilla's gamma (the hand is staged
        // only on such a frame), and at the window's size.
        let hand_frame = super::linear_blend::frame_constants(overlay, false);
        let mut hand_constants = constants.clone();
        for (name, value) in &mut hand_constants {
            let own = name.strip_prefix(PREFIX);
            if let Some(&(_, v)) = hand_frame.iter().find(|(n, _)| own == Some(*n)) {
                *value = v;
            }
        }
        hand_constants.push(("horizon_entity_overlay", 1.0));
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&stage.label),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
        });
        // As the renderer's entity vertices (gfx.rs): `Vertex`, and a retained section's origin.
        let attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Uint32,
            3=>Unorm8x4,4=>Uint8x4,5=>Snorm8x4,6=>Float32x2];
        let origin_attributes = wgpu::vertex_attr_array![7=>Sint32x3];
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<super::Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<[i32; 3]>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &origin_attributes,
            }),
        ];
        // The per-quad ids' group, the same shape as the terrain's quad looks.
        let quads = stage
            .entity_material()
            .then(|| super::looks::layout(device));
        // Each as the renderer's own pipeline for the same quads (gfx.rs's `entity_pipeline`
        // and `static_entity_pipeline`): its depth bias and its blend. `surface`: writing the
        // surface target too (`[entity] surface`), else the colour alone.
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum EntityTarget {
            Surface,
            Colour,
            HandScene,
        }
        let pipeline =
            |vertex: &str,
             retained: Option<&wgpu::BindGroupLayout>,
             blended: bool,
             target: EntityTarget,
             (format, constants): (wgpu::TextureFormat, &[(&str, f64)])| {
                let mut groups: [Option<&wgpu::BindGroupLayout>; GROUP as usize + 1] =
                    Default::default();
                groups[0] = Some(entities);
                groups[1] = retained;
                groups[QUADS_GROUP as usize] = quads.as_ref();
                groups[GROUP as usize] = Some(frame_group);
                let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Native shader pack entities"),
                    bind_group_layouts: &groups,
                    ..Default::default()
                });
                let options = wgpu::PipelineCompilationOptions {
                    constants,
                    ..Default::default()
                };
                let mut targets = vec![Some(wgpu::ColorTargetState {
                    format,
                    blend: blended.then_some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })];
                if target == EntityTarget::Surface {
                    // `[entity] surface`: the surface target, the frontmost point's.
                    targets.push(Some(wgpu::ColorTargetState {
                        format: super::native_material::SURFACE_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }));
                    if albedo {
                        // `[material] surface_albedo` under `[entity] surface`: its target too.
                        targets.push(Some(wgpu::ColorTargetState {
                            format: super::native_material::ALBEDO_FORMAT,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        }));
                    }
                } else if target == EntityTarget::HandScene {
                    // `[entity] hand = "scene"`: marks every drawn hand pixel with 1.0.
                    targets.push(Some(wgpu::ColorTargetState {
                        format: super::native_post::HAND_MASK_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    }));
                }
                let entry_point = match target {
                    EntityTarget::HandScene => "horizon_entity_fs_hand_scene",
                    EntityTarget::Colour if manifest.entity_surface => "horizon_entity_fs_colour",
                    _ => "horizon_entity_fs",
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(&stage.label),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some(vertex),
                        compilation_options: options.clone(),
                        buffers: &buffers[..1 + usize::from(retained.is_some())],
                    },
                    primitive: Default::default(),
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: wgpu::DepthBiasState {
                            constant: if retained.is_some() { 0 } else { 128 },
                            ..Default::default()
                        },
                    }),
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(entry_point),
                        compilation_options: options,
                        targets: &targets,
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
        let surface = if manifest.entity_surface {
            EntityTarget::Surface
        } else {
            EntityTarget::Colour
        };
        let frame_target = (format, &constants[..]);
        let built = EntityPipelines {
            entities: pipeline("horizon_entity_vs", None, true, surface, frame_target),
            retained: pipeline(
                "horizon_entity_vs_static",
                Some(retained),
                false,
                surface,
                frame_target,
            ),
            retained_text: pipeline(
                "horizon_entity_vs_static",
                Some(retained),
                true,
                surface,
                frame_target,
            ),
            colour: manifest.entity_surface.then(|| {
                pipeline(
                    "horizon_entity_vs",
                    None,
                    true,
                    EntityTarget::Colour,
                    frame_target,
                )
            }),
            hand: pipeline(
                "horizon_entity_vs",
                None,
                true,
                EntityTarget::Colour,
                (overlay, &hand_constants),
            ),
            hand_format: overlay,
            hand_scene: scene_hand.then(|| {
                pipeline(
                    "horizon_entity_vs",
                    None,
                    true,
                    EntityTarget::HandScene,
                    frame_target,
                )
            }),
        };
        let internal = pollster::block_on(internal.pop());
        if let Some(e) = internal.or(pollster::block_on(validation.pop())) {
            return Err(format!("{}: {e}", stage.file));
        }
        Ok(built)
    }
}

impl super::native_pack::NativePack {
    /// The layers the entities draw with this frame, with an entity stage, and the group 3
    /// they read (`entities`: the frame's, or this frame's version of its kept resources).
    pub fn entity_layers(&self) -> Option<EntityLayers<'_>> {
        let (stage, frame) = self.entities()?;
        let writes = self.entity.as_ref().is_some_and(|e| e.writes_surface);
        let albedo = self.entity.as_ref().is_some_and(|e| e.writes_albedo);
        let materials = self.entity.as_ref().is_some_and(|e| e.materials);
        Some(EntityLayers {
            entities: &stage.entities,
            retained: &stage.retained,
            retained_text: &stage.retained_text,
            colour: stage.colour.as_ref().unwrap_or(&stage.entities),
            hand: (&stage.hand, stage.hand_format),
            hand_scene: stage
                .hand_scene
                .as_ref()
                .map(|pipeline| super::external::SceneHand {
                    pipeline,
                    mask: &self.frame.hand_mask_view,
                    depth: &self.frame.hand_depth_view,
                }),
            frame,
            surface: writes.then_some(&self.frame.surface_view),
            albedo: albedo.then_some(&self.frame.albedo_view),
            materials,
        })
    }
}

impl super::Renderer {
    /// Whether a pack's `[entity]` stage draws this renderer's entities: the game then names
    /// the runs of them it lights (`take_entity_runs`).
    pub fn draws_entity_stage(&self) -> bool {
        self.executor.is_some_and(|c| c.entities)
    }

    /// Whether the game names the runs of its entities (`take_entity_runs`): a pack's `[entity]`
    /// stage lights them, or its rays read them (`traces_entities`).
    pub fn names_entity_runs(&self) -> bool {
        self.draws_entity_stage() || self.traces_entities()
    }

    /// Takes where each held item starts in the next frame's hand (`Frame::hand`, first vertex)
    /// with its `[[entity_materials]]` id, rising; `marks` is left empty.
    pub fn take_hand_materials(&mut self, marks: &mut Vec<(u32, u32)>) {
        std::mem::swap(&mut self.hand_materials, marks);
        marks.clear();
    }

    /// Takes the runs of the next frame's entities (`Frame::entities`) that the stage lights,
    /// and of their vertices posed on the GPU (`Frame::skin`, counted from its first).
    /// Both are left empty, for the frame after.
    pub fn take_entity_runs(&mut self, runs: &mut EntityRuns, posed: &mut EntityRuns) {
        std::mem::swap(&mut self.entity_batch.kinds, runs);
        runs.clear();
        if let Some(skin) = &mut self.entity_skin {
            std::mem::swap(&mut skin.kinds, posed);
        }
        posed.clear();
    }
}

#[cfg(test)]
#[path = "native_entity_tests.rs"]
pub(super) mod tests;
