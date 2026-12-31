//! Stable entity material grouping with renderer-owned, reusable CPU scratch.
use super::Vertex;
use super::native_entity::{EntityRuns, with_ray_layer};
use super::particle_expand::ParticleQuads;
use super::rt::scene::GEOMETRIES;

/// Entity materials by a quad's overlay (`Vertex::layer`), in draw order:
/// ordinary entities, world text drawn with a depth bias (35,
/// `RenderPipelines.TEXT_POLYGON_OFFSET`), breaking cracks (11), translucent
/// breaking cracks (12), the boat water mask (13, `RenderPipelines.WATER_MASK`),
/// energy swirls (34, `RenderPipelines.ENERGY_SWIRL`), entity shadows (14,
/// `RenderPipelines.ENTITY_SHADOW`), translucent-layer particles (15, drawn
/// after translucent terrain: `SubmitNodeCollection.submitQuadParticleGroup`)
/// and translucent item quads (32, sorted far to near).
///
/// With improved transparency on, quads tagged `OIT_ENTITY` are a tenth
/// material at the end: the render types vanilla gives an `OitPipelineSet`
/// (translucent, emissive, eyes and breeze wind entity models). With it off,
/// only faded models use that slot, sorted back to front after opaque features.
/// Sorted still-fluid geometry follows, then the two native world-canvas text materials,
/// NORMAL and POLYGON_OFFSET, the four native terrain model materials, and finally the two
/// dynamic-texture entity quad materials (opaque/cutout in submission order, translucent sorted
/// far to near). Material storage order is independent of their draw stages.
const MATERIALS: usize = 19;
/// The materials particle quads take: the ordinary entities' (the opaque particle layer) and the
/// translucent particle layer's.
pub(super) const ORDINARY: usize = 0;
pub(super) const TRANSLUCENT_PARTICLES: usize = 7;
const TRANSLUCENT_ITEMS: usize = 8;
/// The materials a pack's `[entity]` stage draws, its runs' quads taking their kind
/// (`tag_kinds`): ordinary entities, translucent-layer particles, translucent items and
/// translucent models.
const STAGED: [usize; 4] = [0, 7, 8, 9];
pub const TERRAIN_MODEL_SOLID_OVERLAY: u32 = 42;
pub const TERRAIN_MODEL_CUTOUT_OVERLAY: u32 = 43;
pub const TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY: u32 = 44;
/// The overlay of a particle drawn additively (mod `ParticleBlend::Additive` groups and resource
/// packs' Polytone `additive_translucent`): fog tints its colour as vanilla's particle shader
/// does, which the other additive geometry does not take.
pub const ADDITIVE_PARTICLE_OVERLAY: u32 = 45;
/// Sorted depth-writing translucent terrain-sheet model (`RenderTypes.TRANSLUCENT_MOVING_BLOCK`):
/// alpha cutout 0.1, alpha blending, back-face culling, depth GreaterEqual with write, min LINEAR
/// / mag NEAREST mipmapped sampler.
pub const TERRAIN_MODEL_TRANSLUCENT_OVERLAY: u32 = 48;
/// Opaque or alpha-cutout entity/block-entity quad sampling a standalone dynamic GPU texture
/// whose non-zero handle is bit-packed in `Vertex::glint_uv[0]`.
pub const DYNAMIC_OPAQUE_OVERLAY: u32 = 49;
/// Alpha-blended entity/block-entity quad sampling a standalone dynamic GPU texture (sorted
/// far-to-near), whose non-zero handle is bit-packed in `Vertex::glint_uv[0]`.
pub const DYNAMIC_TRANSLUCENT_OVERLAY: u32 = 50;

/// Whether `layer` names a standalone dynamic-texture quad material.
#[inline]
pub fn is_dynamic_overlay(layer: u32) -> bool {
    matches!(
        layer & 0xffff,
        DYNAMIC_OPAQUE_OVERLAY | DYNAMIC_TRANSLUCENT_OVERLAY
    )
}

/// Packs a dynamic texture handle into `Vertex::glint_uv` for a dynamic-texture quad.
#[inline]
pub fn encode_dynamic_texture_handle(handle: u32) -> [f32; 2] {
    [f32::from_bits(handle), 0.0]
}

/// Decodes the dynamic texture handle stored in a dynamic-texture quad vertex.
#[inline]
pub fn dynamic_texture_handle(vertex: &Vertex) -> u32 {
    vertex.glint_uv[0].to_bits()
}

/// Coalesces consecutive dynamic-texture quads that share the same texture handle into
/// `(handle, quad_range)` runs relative to the start of `quads`.
pub fn collect_dynamic_texture_runs(
    quads: &[[Vertex; 4]],
    out: &mut Vec<(u32, std::ops::Range<u32>)>,
) {
    out.clear();
    let Some((first, rest)) = quads.split_first() else {
        return;
    };
    let mut handle = dynamic_texture_handle(&first[0]);
    let mut start = 0u32;
    for (i, quad) in rest.iter().enumerate() {
        let next = dynamic_texture_handle(&quad[0]);
        if next != handle {
            let end = (i + 1) as u32;
            out.push((handle, start..end));
            handle = next;
            start = end;
        }
    }
    out.push((handle, start..quads.len() as u32));
}

/// Append the posed copies in the same coordinate system as the CPU
/// runs. They can follow a gap of other materials and outlines.
pub(super) fn append_cutout_runs(
    out: &mut Vec<(u32, std::ops::Range<u32>)>,
    start: u32,
    cutouts: &[(u32, super::entity_skin::SkinJob)],
) {
    for &(handle, ref job) in cutouts {
        let first = start + job.dst / 4;
        let end = first + job.count / 4;
        if let Some((last, range)) = out.last_mut()
            && *last == handle
            && range.end == first
        {
            range.end = end;
        } else {
            out.push((handle, first..end));
        }
    }
}

/// Coalesces consecutive hand quads into `(Option<dynamic_handle>, quad_range)` runs when at
/// least one quad samples a standalone dynamic GPU texture; leaves `out` empty otherwise.
pub fn collect_hand_dynamic_runs(
    quads: &[[Vertex; 4]],
    out: &mut Vec<(Option<u32>, std::ops::Range<u32>)>,
) {
    out.clear();
    if !quads.iter().any(|q| is_dynamic_overlay(q[0].layer)) {
        return;
    }
    let key =
        |q: &[Vertex; 4]| is_dynamic_overlay(q[0].layer).then(|| dynamic_texture_handle(&q[0]));
    let Some((first, rest)) = quads.split_first() else {
        return;
    };
    let mut handle = key(first);
    let mut start = 0u32;
    for (i, quad) in rest.iter().enumerate() {
        let next = key(quad);
        if next != handle {
            let end = (i + 1) as u32;
            out.push((handle, start..end));
            handle = next;
            start = end;
        }
    }
    out.push((handle, start..quads.len() as u32));
}

/// Shared renderer resources passed into [`EntityDynamicTextures::prepare`].
pub(super) struct EntityDynamicContext<'a> {
    pub cutouts: &'a [(u32, super::entity_skin::SkinJob)],
    pub cutout_start: u32,
    pub device: &'a wgpu::Device,
    pub entity_bindings: &'a wgpu::BindGroupLayout,
    pub globals: &'a wgpu::Buffer,
    pub hand_globals: &'a wgpu::Buffer,
    pub lightmap_view: &'a wgpu::TextureView,
    pub lightmap_sampler: &'a wgpu::Sampler,
    pub hud: &'a crate::hud::HudBatch,
}

/// Cached per-handle `entity_bindings` bind groups and per-frame coalesced runs for
/// standalone dynamic GPU texture quads in the entity/block-entity world and hand passes.
pub(super) struct EntityDynamicTextures {
    glint_view: wgpu::TextureView,
    glint_sampler: wgpu::Sampler,
    glint_armor_view: wgpu::TextureView,
    groups: std::collections::HashMap<u32, (u64, wgpu::BindGroup)>,
    missing: Option<wgpu::BindGroup>,
    hand_groups: std::collections::HashMap<u32, (u64, wgpu::BindGroup)>,
    hand_missing: Option<wgpu::BindGroup>,
    pub opaque_runs: Vec<(u32, std::ops::Range<u32>)>,
    pub translucent_runs: Vec<(u32, std::ops::Range<u32>)>,
    pub hand_runs: Vec<(Option<u32>, std::ops::Range<u32>)>,
}

impl EntityDynamicTextures {
    pub(super) fn new(
        glint_view: wgpu::TextureView,
        glint_sampler: wgpu::Sampler,
        glint_armor_view: wgpu::TextureView,
    ) -> Self {
        Self {
            glint_view,
            glint_sampler,
            glint_armor_view,
            groups: std::collections::HashMap::default(),
            missing: None,
            hand_groups: std::collections::HashMap::default(),
            hand_missing: None,
            opaque_runs: Vec::new(),
            translucent_runs: Vec::new(),
            hand_runs: Vec::new(),
        }
    }

    pub(super) fn group(&self, handle: u32) -> Option<&wgpu::BindGroup> {
        self.groups
            .get(&handle)
            .map(|(_, g)| g)
            .or(self.missing.as_ref())
    }

    pub(super) fn hand_group(&self, handle: u32) -> Option<&wgpu::BindGroup> {
        self.hand_groups
            .get(&handle)
            .map(|(_, g)| g)
            .or(self.hand_missing.as_ref())
    }

    pub(super) fn prepare(
        &mut self,
        ctx: EntityDynamicContext<'_>,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        combined: &[Vertex],
        [first_dynamic_quad, opaque_quads, translucent_quads]: [usize; 3],
        hand: &[Vertex],
    ) {
        self.opaque_runs.clear();
        self.translucent_runs.clear();
        self.hand_runs.clear();
        let Some(store_arc) = ctx.hud.dynamic_store.as_ref() else {
            self.groups.clear();
            self.hand_groups.clear();
            return;
        };
        let mut store = store_arc.lock().unwrap();
        self.groups
            .retain(|handle, (revision, _)| store.revision(*handle) == Some(*revision));
        self.hand_groups
            .retain(|handle, (revision, _)| store.revision(*handle) == Some(*revision));
        collect_hand_dynamic_runs(hand.as_chunks::<4>().0, &mut self.hand_runs);
        let has_world = opaque_quads > 0 || translucent_quads > 0 || !ctx.cutouts.is_empty();
        let has_hand = !self.hand_runs.is_empty();
        if !has_world && !has_hand {
            return;
        }
        if has_world {
            let all_quads = combined.as_chunks::<4>().0;
            if first_dynamic_quad + opaque_quads + translucent_quads <= all_quads.len() {
                collect_dynamic_texture_runs(
                    &all_quads[first_dynamic_quad..first_dynamic_quad + opaque_quads],
                    &mut self.opaque_runs,
                );
                collect_dynamic_texture_runs(
                    &all_quads[first_dynamic_quad + opaque_quads
                        ..first_dynamic_quad + opaque_quads + translucent_quads],
                    &mut self.translucent_runs,
                );
            }
            append_cutout_runs(&mut self.opaque_runs, ctx.cutout_start, ctx.cutouts);
        }
        let make_group = |globals: &wgpu::Buffer,
                          view: &wgpu::TextureView,
                          sampler: &wgpu::Sampler,
                          label: &'static str| {
            ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: ctx.entity_bindings,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: globals.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(ctx.lightmap_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(ctx.lightmap_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&self.glint_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::Sampler(&self.glint_sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: wgpu::BindingResource::TextureView(&self.glint_armor_view),
                    },
                ],
            })
        };
        for &(handle, _) in self.opaque_runs.iter().chain(self.translucent_runs.iter()) {
            let (view, sampler, rev) =
                store.view_sampler_and_revision(ctx.device, uploads, encoder, handle);
            if rev == 0 {
                self.groups.remove(&handle);
                if self.missing.is_none() {
                    self.missing = Some(make_group(
                        ctx.globals,
                        &view,
                        &sampler,
                        "Entity dynamic missing",
                    ));
                }
                continue;
            }
            let cached = self.groups.get(&handle).is_some_and(|(r, _)| *r == rev);
            if !cached {
                self.groups.insert(
                    handle,
                    (
                        rev,
                        make_group(ctx.globals, &view, &sampler, "Entity dynamic texture"),
                    ),
                );
            }
        }
        for &(handle, _) in &self.hand_runs {
            let Some(handle) = handle else {
                continue;
            };
            let (view, sampler, rev) =
                store.view_sampler_and_revision(ctx.device, uploads, encoder, handle);
            if rev == 0 {
                self.hand_groups.remove(&handle);
                if self.hand_missing.is_none() {
                    self.hand_missing = Some(make_group(
                        ctx.hand_globals,
                        &view,
                        &sampler,
                        "Hand dynamic missing",
                    ));
                }
                continue;
            }
            let cached = self
                .hand_groups
                .get(&handle)
                .is_some_and(|(r, _)| *r == rev);
            if !cached {
                self.hand_groups.insert(
                    handle,
                    (
                        rev,
                        make_group(ctx.hand_globals, &view, &sampler, "Hand dynamic texture"),
                    ),
                );
            }
        }
    }
}
/// Native terrain-array UV/payloads must never enter a shared-atlas shader-pack pass.
pub fn is_native_terrain(layer: u32) -> bool {
    matches!(
        layer & 0xffff,
        FLUID_OVERLAY
            | TERRAIN_MODEL_SOLID_OVERLAY
            | TERRAIN_MODEL_CUTOUT_OVERLAY
            | TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY
            | TERRAIN_MODEL_TRANSLUCENT_OVERLAY
    )
}
/// Sorted depth-writing still fluid, sampling terrain sprite arrays rather than the shared atlas.
pub const FLUID_OVERLAY: u32 = 41;
/// A bit of `Vertex::layer`, above the overlay (low 16 bits) and the HDR tier
/// (bits 16 to 23): the quad's render type has an `OitPipelineSet`
/// (`RenderTypes.entityTranslucent`, `entityTranslucentEmissive`, `eyes`,
/// `breezeWind`). Classic transparency also uses the tag on faded bodies.
pub const OIT_ENTITY: u32 = 1 << 24;
/// A bit of `Vertex::layer`, above the native entity kind bits: a banner pattern layer
/// (`RenderPipelines.BANNER_PATTERN`: translucent, no depth write). Only the shader-pack path
/// reads it, to draw these quads blended under `gbuffers_block`.
pub const BANNER_PATTERN: u32 = 1 << 29;
/// `RenderPipelines.DRAGON_RAYS`: untextured colour, additive with depth writes.
pub const DRAGON_RAYS_OVERLAY: u32 = 37;
/// `RenderPipelines.ENTITY_CUTOUT_DISSOLVE` (the dying dragon): a pixel is dropped where the
/// vertex alpha is below the mask's, whose atlas UV rides in `Vertex::glint_uv`; the rest is
/// drawn opaque. No overlay.
pub const DISSOLVE_OVERLAY: u32 = 38;
/// Tags quads as drawn by a render type vanilla gives an `OitPipelineSet`
/// (`OIT_ENTITY`): improved transparency draws them in its stages.
pub fn mark_oit(quads: &mut [Vertex]) {
    for vertex in quads {
        if !is_native_terrain(vertex.layer) && !is_dynamic_overlay(vertex.layer) {
            vertex.layer |= OIT_ENTITY;
        }
    }
}
/// The overlay of depth-only quads that hide water (`RenderTypes.waterMask`).
pub const WATER_MASK_OVERLAY: u32 = 13;
/// The overlay of energy swirl quads (`RenderTypes.energySwirl`: the charged creeper's and the
/// powered wither's armour). The light bytes carry the sprite's origin and the colour bytes its
/// size (`breaking::stage_light`), the UV the scrolled position in the sprite.
pub const ENERGY_SWIRL_OVERLAY: u32 = 34;
/// Standalone additive armour enchantment foil: submits only the scrolling armour glint where the
/// armour texture is opaque, without drawing the hidden armour material or writing depth/outlines.
pub const ARMOR_GLINT_ONLY_OVERLAY: u32 = 47;
/// The overlay of entity shadow quads (`RenderTypes.entityShadow`).
pub const SHADOW_OVERLAY: u32 = 14;
/// The overlay of translucent-layer particles (`SingleQuadParticle.Layer.translucent`).
pub const TRANSLUCENT_PARTICLE_OVERLAY: u32 = 15;
/// The overlay of item quads with translucent pixels (`Sheets.translucentItemSheet`,
/// `RenderPipelines.ITEM_TRANSLUCENT`); past the creeper swell range (16 to 31).
pub const TRANSLUCENT_ITEM_OVERLAY: u32 = 32;
/// A translucent item with an enchantment glint.
pub const TRANSLUCENT_GLINT_ITEM_OVERLAY: u32 = 33;
/// A translucent item with an enchantment glint whose caller faded it (`item_tinted`):
/// the glint still adds its shimmer, but the output alpha is the vertex alpha, with no
/// glint-strength floor (overlay 33's `glint_over` would stop the fade at that floor).
pub const FADED_GLINT_ITEM_OVERLAY: u32 = 46;
/// `Vertex::glint_uv.y` of a plain item quad `WorldSink` hands to a pack's `core/item`
/// (`core_models::World`); `glint_uv.x` holds the shade baked into its colour. Past every UV
/// and positive, so neither a glint nor an entity model's source rect.
pub const CORE_ITEM_QUAD: f32 = 2.0;
/// The overlay of text in `Font.DisplayMode.POLYGON_OFFSET` (text displays):
/// drawn like an ordinary entity, pulled toward the camera.
pub const TEXT_POLYGON_OFFSET_OVERLAY: u32 = 35;
/// A native world canvas, drawn after particles with normal text depth/culling.
pub const WORLD_TEXT_OVERLAY: u32 = 39;
/// The front of its eight-offset outlined text, using POLYGON_OFFSET.
pub const WORLD_TEXT_POLYGON_OFFSET_OVERLAY: u32 = 40;

/// Ordinary vertices before every prepared cut, in one walk of the pre-batch stream.
///
/// `EntityBatch::update` packs ordinary material first and draws the rest in later
/// passes, so a cut recorded in the original stream skips what moved. A cut at or
/// past the cursor continues that walk. A cut before the cursor restarts: staging
/// does not promise non-decreasing cuts, and a backwards cut must still match a
/// walk of that cut alone. Returns how many quads were read.
pub(super) fn ordinary_vertices_at_cuts(
    vertices: &[Vertex],
    cuts: impl IntoIterator<Item = u32>,
    oit: bool,
    out: &mut Vec<u32>,
) -> u64 {
    out.clear();
    let quads = vertices.as_chunks::<4>().0;
    let mut cursor = 0usize;
    let mut ordinary = 0u32;
    let mut walked = 0u64;
    for cut in cuts {
        let target = (cut as usize).min(vertices.len()) / 4;
        if target < cursor {
            cursor = 0;
            ordinary = 0;
        }
        if cursor < target {
            let slice = &quads[cursor..target];
            walked += slice.len() as u64;
            for quad in slice {
                ordinary += u32::from(quad_material(&quad[0], oit) == ORDINARY) * 4;
            }
            cursor = target;
        }
        out.push(ordinary);
    }
    walked
}

const OVERLAY_MATERIAL: [u8; 51] = {
    let mut table = [0u8; 51];
    table[11] = 2;
    table[12] = 3;
    table[WATER_MASK_OVERLAY as usize] = 4;
    table[SHADOW_OVERLAY as usize] = 6;
    table[TRANSLUCENT_PARTICLE_OVERLAY as usize] = 7;
    table[TRANSLUCENT_ITEM_OVERLAY as usize] = 8;
    table[TRANSLUCENT_GLINT_ITEM_OVERLAY as usize] = 8;
    table[FADED_GLINT_ITEM_OVERLAY as usize] = 8;
    table[ENERGY_SWIRL_OVERLAY as usize] = 5;
    table[ARMOR_GLINT_ONLY_OVERLAY as usize] = 5;
    table[TEXT_POLYGON_OFFSET_OVERLAY as usize] = 1;
    table[WORLD_TEXT_OVERLAY as usize] = 11;
    table[WORLD_TEXT_POLYGON_OFFSET_OVERLAY as usize] = 12;
    table[FLUID_OVERLAY as usize] = 10;
    table[TERRAIN_MODEL_SOLID_OVERLAY as usize] = 13;
    table[TERRAIN_MODEL_CUTOUT_OVERLAY as usize] = 14;
    table[TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY as usize] = 15;
    table[TERRAIN_MODEL_TRANSLUCENT_OVERLAY as usize] = 16;
    table[DYNAMIC_OPAQUE_OVERLAY as usize] = 17;
    table[DYNAMIC_TRANSLUCENT_OVERLAY as usize] = 18;
    table
};
const _: () = assert!(
    OVERLAY_MATERIAL[TRANSLUCENT_PARTICLE_OVERLAY as usize] as usize == TRANSLUCENT_PARTICLES
);

/// The particle quads a frame handed over as records (`Renderer::stage_particle_quads`), for
/// `EntityBatch::update_with_particles` to put where the engine would have pushed their vertices.
#[derive(Clone, Copy)]
pub(super) struct ParticleRoom<'a> {
    pub(super) quads: &'a ParticleQuads,
    /// Write their vertices into `combined`; otherwise leave zeros there, for the GPU to write
    /// (`particle_expand.wgsl`).
    pub(super) expand: bool,
}

#[inline]
pub(super) fn quad_distance_sq(q: &[Vertex; 4]) -> f32 {
    let dx = (q[0].pos[0] + q[2].pos[0]) * 0.5;
    let dy = (q[0].pos[1] + q[2].pos[1]) * 0.5;
    let dz = (q[0].pos[2] + q[2].pos[2]) * 0.5;
    dx * dx + dy * dy + dz * dz
}

/// Appends `quads` to `out` as a `RenderType` with `sortOnUpload` draws them: far to near by
/// their centres, equal distances in the order they came (`VertexSorting.DISTANCE_TO_ORIGIN`).
pub fn append_far_to_near(out: &mut Vec<Vertex>, quads: &[Vertex]) {
    let quads = quads.as_chunks::<4>().0;
    let mut order: Vec<(f32, u32)> = (quads.iter().zip(0..))
        .map(|(quad, q)| (quad_distance_sq(quad), q))
        .collect();
    order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    out.reserve(quads.len() * 4);
    for (_, q) in order {
        out.extend_from_slice(&quads[q as usize]);
    }
}

/// The material of a quad by its overlay (`MATERIALS` order): the overlay is the layer's low 16
/// bits, as entity.wgsl reads it; HDR output's tier rides in the high ones.
#[inline]
pub(in crate::gfx) fn material(layer: u32, oit: bool) -> usize {
    let overlay = (layer & 0xffff) as usize;
    if oit
        && layer & OIT_ENTITY != 0
        && !matches!(
            layer & 0xffff,
            WORLD_TEXT_OVERLAY | WORLD_TEXT_POLYGON_OFFSET_OVERLAY | TEXT_POLYGON_OFFSET_OVERLAY
        )
        && !is_native_terrain(layer)
        && !is_dynamic_overlay(layer)
    {
        return 9;
    }
    if overlay < OVERLAY_MATERIAL.len() {
        OVERLAY_MATERIAL[overlay] as usize
    } else {
        0
    }
}

/// `SubmitNodeCollection.submitModel` sends the `forceTransparent` body to
/// `translucentModels`. Its living overlay can be plain, hurt or flashing white,
/// and its base tint (654311423) can only lose alpha to a mod's tint. The OIT tag
/// alone is shared with ordinary players, experience orbs and beacon beams.
#[inline]
fn quad_material(vertex: &Vertex, oit: bool) -> usize {
    const FORCE_TRANSPARENT_ALPHA: u32 = 0x26;
    if !oit && vertex.layer & OIT_ENTITY != 0 && vertex.color >> 24 <= FORCE_TRANSPARENT_ALPHA {
        let overlay = vertex.layer & 0xffff;
        if overlay <= 1
            || (crate::overlay::WHITE + 1..=crate::overlay::WHITE + 15).contains(&overlay)
        {
            return 9;
        }
    }
    material(vertex.layer, oit)
}

#[derive(Default)]
pub(super) struct EntityBatch {
    // Runs of consecutive quads of one material (first quad, quad count): a
    // model's quads share one, so whole runs are copied at once. Cleared each
    // frame, keeping their storage.
    runs: [Vec<(usize, usize)>; MATERIALS],
    // Reusable scratch for sorting fluid and world-text quads by distance
    // without moving 176-byte quads or allocating inside `slice::sort_by`.
    sort_keys: Vec<(f32, u32)>,
    /// Reusable scratch for [`Self::sort_translucent_items`].
    unsorted: Vec<[Vertex; 4]>,
    pub(super) combined: Vec<Vertex>,
    /// Additive quads tagged `OIT_ENTITY` that the last `update` moved into the
    /// last material (improved transparency on): the dragon's eyes, which share
    /// the additive buffer with its rays.
    pub(super) moved_additive: u32,
    /// For a native pack's `[entity]` stage (`native_entity.rs`) and the ray scene's entity
    /// layer: the runs of the next `update`'s entities that they take.
    pub(super) kinds: EntityRuns,
    /// Each quad of `combined`'s `[[entity_materials]]` id as the last `update` left it
    /// (`EntityRuns::tags`): 0 outside the runs and for the other materials. Empty without runs.
    pub(super) quad_ids: Vec<u32>,
    /// The ordinary quads, the translucent models and the ray-only ones in `combined`,
    /// as (first quad, quads): the entity layer's geometries (gfx/rt/scene.rs).
    pub(super) ray_ranges: [(u32, u32); GEOMETRIES],
    /// The entities the camera doesn't draw within the ray scene's reach, which the game moved
    /// out of the stream (`Renderer::take_ray_only`), and their runs: what `ray_only_quads`
    /// takes of them.
    pub(super) ray_only: Vec<Vertex>,
    pub(super) ray_kinds: EntityRuns,
    /// Where the last `update` put the handed-over particle quads in `combined` ([`ParticleRoom`]):
    /// the opaque layer's and the translucent layer's, as (first vertex, vertices).
    pub(super) particle_room: [(u32, u32); 2],
    /// The last `update`'s `oit`.
    oit: bool,
    /// Where the last `update` put the first-person hand's vertices in `combined`.
    hand: std::ops::Range<usize>,
}

impl EntityBatch {
    /// After `update`: the ray-only quads, then the quads only a native pack's shadow pass draws,
    /// at the buffer's end (it draws them from there).
    pub(super) fn append_shadow_only(&mut self, shadow_only: &[Vertex]) {
        self.append_ray_only();
        self.combined.extend_from_slice(shadow_only);
    }

    /// Appends the quads of `ray_only` the entity layer takes, marked as `tag_kinds` marks the
    /// stream's: those in a run, of the ordinary or translucent model material. No pass
    /// draws them: they lie past every material, the hand and the see-through quads, and before
    /// the shadow-only ones, which the native shadow pass counts back to from the end.
    fn append_ray_only(&mut self) {
        let first = self.combined.len() / 4;
        if self.ray_only.is_empty() || self.ray_kinds.is_empty() {
            self.ray_ranges[2] = (first as u32, 0);
            self.ray_only.clear();
            self.ray_kinds.clear();
            return;
        }
        let quads = self.ray_only.as_chunks::<4>().0;
        let bits = self.ray_kinds.bits((0..quads.len() as u32).map(|q| q * 4));
        for (quad, bits) in quads.iter().zip(bits) {
            if bits != 0 && matches!(quad_material(&quad[0], self.oit), 0 | 9) {
                let extra = with_ray_layer(bits);
                self.combined.extend(quad.iter().map(|v| Vertex {
                    layer: v.layer | extra,
                    ..*v
                }));
            }
        }
        self.ray_ranges[2] = (first as u32, (self.combined.len() / 4 - first) as u32);
        self.ray_only.clear();
        self.ray_kinds.clear();
    }

    /// [`Self::update_with_particles`] with no particle quads handed over.
    #[cfg(test)]
    pub(super) fn update(
        &mut self,
        entities: &[Vertex],
        additive: &[Vertex],
        hand: &[Vertex],
        see_through: &[Vertex],
        oit: bool,
    ) -> [u32; MATERIALS] {
        self.update_with_particles(entities, additive, hand, see_through, oit, None)
    }

    /// Sorts `entities` into `combined` by material, `particles`' quads (when the frame handed any
    /// over as records) where the engine would have pushed their vertices, then appends `additive`,
    /// `hand` and `see_through`. Returns each material's quads.
    pub(super) fn update_with_particles(
        &mut self,
        entities: &[Vertex],
        additive: &[Vertex],
        hand: &[Vertex],
        see_through: &[Vertex],
        oit: bool,
        particles: Option<ParticleRoom<'_>>,
    ) -> [u32; MATERIALS] {
        debug_assert!(
            particles.is_none() || self.kinds.is_empty(),
            "a native pack's entity runs count the stream the particle quads stay out of"
        );
        let quads = entities.as_chunks::<4>().0;
        for runs in &mut self.runs {
            runs.clear();
        }
        let mut counts = [0usize; MATERIALS];
        if let Some((first_quad, rest)) = quads.split_first() {
            let mut run_start = 0usize;
            let mut previous = &first_quad[0];
            let mut kind = quad_material(previous, oit);
            for (offset, quad) in rest.iter().enumerate() {
                let vertex = &quad[0];
                if vertex.layer == previous.layer
                    && (oit
                        || vertex.layer & OIT_ENTITY == 0
                        || vertex.color >> 24 == previous.color >> 24)
                {
                    continue;
                }
                previous = vertex;
                let next_kind = quad_material(vertex, oit);
                if next_kind != kind {
                    let index = offset + 1;
                    let len = index - run_start;
                    self.runs[kind].push((run_start, len));
                    counts[kind] += len;
                    run_start = index;
                    kind = next_kind;
                }
            }
            let len = quads.len() - run_start;
            self.runs[kind].push((run_start, len));
            counts[kind] += len;
        }
        let entity_vertices = quads.len() * 4;
        // The handed-over particle quads go before the stream's quad `cut`, in their materials.
        let cut = particles.map_or(quads.len(), |p| (p.quads.cut as usize / 4).min(quads.len()));
        let particle_vertices = particles.map_or(0, |p| p.quads.len() * 4);
        self.combined.clear();
        self.combined.reserve(
            entity_vertices + particle_vertices + additive.len() + hand.len() + see_through.len(),
        );
        self.particle_room = [(0, 0); 2];
        let all_ordinary = counts[0] == quads.len();
        if all_ordinary && particles.is_none() {
            self.combined
                .extend_from_slice(&entities[..entity_vertices]);
        } else {
            for (kind, runs) in self.runs[..10].iter().enumerate() {
                let slot = match kind {
                    ORDINARY => Some(0),
                    TRANSLUCENT_PARTICLES => Some(1),
                    _ => None,
                };
                match slot {
                    Some(slot) => {
                        self.particle_room[slot] = copy_runs_with_room(
                            &mut self.combined,
                            entities,
                            runs,
                            cut,
                            particles,
                            slot,
                        );
                    }
                    None => {
                        for &(first, count) in runs {
                            self.combined
                                .extend_from_slice(&entities[first * 4..(first + count) * 4]);
                        }
                    }
                }
            }
            if let Some(p) = particles {
                counts[ORDINARY] += p.quads.opaque.len();
                counts[TRANSLUCENT_PARTICLES] += p.quads.translucent.len();
            }
        }
        // `RenderTypes.eyes` is blended like the other entities, not added: with
        // improved transparency on, tagged additive quads join the last
        // material, drawn without the additive overlay and the baked shading.
        self.moved_additive = 0;
        if oit && !additive.is_empty() {
            for quad in additive.as_chunks::<4>().0 {
                if quad[0].layer & OIT_ENTITY != 0 {
                    self.combined.extend(quad.iter().map(|v| Vertex {
                        layer: v.layer & !0xffff,
                        normal: [0; 4],
                        ..*v
                    }));
                    counts[9] += 1;
                    self.moved_additive += 1;
                }
            }
        }
        if !all_ordinary {
            // Fluid and RenderTypes.text sort their own alpha-blended quads far to
            // near. Fluid precedes both world-canvas layers, after existing materials
            // (including eyes moved out of additive). Sort compact `(dist, index)`
            // keys before copying so each 176-byte quad is copied once with no heap
            // scratch allocation.
            for (runs, &count) in self.runs[10..13].iter().zip(&counts[10..13]) {
                if count == 0 {
                    continue;
                }
                if count == 1 {
                    let (first, _) = runs[0];
                    self.combined.extend_from_slice(&quads[first]);
                    continue;
                }
                self.sort_keys.clear();
                self.sort_keys.reserve(count);
                for &(first, len) in runs {
                    for (offset, quad) in quads[first..first + len].iter().enumerate() {
                        self.sort_keys
                            .push((quad_distance_sq(quad), (first + offset) as u32));
                    }
                }
                self.sort_keys
                    .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                for &(_, q) in &self.sort_keys {
                    self.combined.extend_from_slice(&quads[q as usize]);
                }
            }
            // Native solid/cutout models are depth writing and keep their submission order.
            for runs in &self.runs[13..16] {
                for &(first, count) in runs {
                    self.combined
                        .extend_from_slice(&entities[first * 4..(first + count) * 4]);
                }
            }
            // Keep each translucent material sorted separately, with the
            // submission-ordered dynamic opaque runs between them.
            for material in [16, 17, 18] {
                let count = counts[material];
                if material == 17 {
                    for &(first, len) in &self.runs[material] {
                        self.combined
                            .extend_from_slice(&entities[first * 4..(first + len) * 4]);
                    }
                    continue;
                }
                if count == 1 {
                    let (first, _) = self.runs[material][0];
                    self.combined.extend_from_slice(&quads[first]);
                } else if count > 1 {
                    self.sort_keys.clear();
                    self.sort_keys.reserve(count);
                    for &(first, len) in &self.runs[material] {
                        for (offset, quad) in quads[first..first + len].iter().enumerate() {
                            self.sort_keys
                                .push((quad_distance_sq(quad), (first + offset) as u32));
                        }
                    }
                    self.sort_keys
                        .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                    for &(_, q) in &self.sort_keys {
                        self.combined.extend_from_slice(&quads[q as usize]);
                    }
                }
            }
        }
        if self.moved_additive == 0 {
            self.combined.extend_from_slice(additive);
        } else {
            for quad in additive.as_chunks::<4>().0 {
                if quad[0].layer & OIT_ENTITY == 0 {
                    self.combined.extend_from_slice(quad);
                }
            }
        }
        self.hand = self.combined.len()..self.combined.len() + hand.len();
        self.combined.extend_from_slice(hand);
        self.combined.extend_from_slice(see_through);
        let oit_first: usize = counts[..9].iter().sum();
        let end = self.combined.len() / 4;
        self.ray_ranges = [(0, counts[0]), (oit_first, counts[9]), (end, 0)]
            .map(|(first, quads)| (first as u32, quads as u32));
        self.oit = oit;
        self.tag_kinds(&counts);
        if !oit {
            self.sort_translucent_items(&counts);
        }
        counts.map(|count| count as u32)
    }

    /// Translucent items write depth, so the nearer of two glass blocks would hide the other:
    /// `TranslucentFeatureRenderPhase` and `RenderTypes.itemTranslucent`'s `sortOnUpload` draw
    /// them far to near. After `tag_kinds`, which reads the runs in the game's order: each
    /// quad's tags move with it.
    fn sort_translucent_items(&mut self, counts: &[usize]) {
        let count = counts[TRANSLUCENT_ITEMS];
        if count < 2 {
            return;
        }
        let first = counts[..TRANSLUCENT_ITEMS].iter().sum::<usize>();
        let quads = &mut self.combined.as_chunks_mut::<4>().0[first..first + count];
        self.sort_keys.clear();
        self.sort_keys
            .extend((quads.iter().zip(0..)).map(|(quad, q)| (quad_distance_sq(quad), q)));
        self.sort_keys
            .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.unsorted.clear();
        self.unsorted.extend_from_slice(quads);
        for (quad, &(_, q)) in quads.iter_mut().zip(&self.sort_keys) {
            *quad = self.unsorted[q as usize];
        }
        // Empty without a native pack's entity stage.
        if let Some(ids) = self.quad_ids.get_mut(first..first + count) {
            let unsorted = ids.to_vec();
            for (id, &(_, q)) in ids.iter_mut().zip(&self.sort_keys) {
                *id = unsorted[q as usize];
            }
        }
    }

    /// Keep a common UV origin for each cutout held-item quad in the upload copy. The low
    /// two light bytes are still sky and block. `vs_entity` uses the other two to interpolate
    /// small offsets from the origin instead of coordinates thousands of texels into the atlas.
    pub(super) fn set_hand_uv_origins(&mut self, made_hand_start: usize) {
        // Above SIGN_OFFSET. Native terrain uses the entire high half for its layer,
        // so this flag is only valid on the two cutout item overlays.
        const HAND_UV_ORIGIN: u32 = 1 << 31;
        for range in [self.hand.clone(), made_hand_start..self.combined.len()] {
            for quad in self.combined[range].as_chunks_mut::<4>().0 {
                if quad[0].normal != crate::mesher::CULL_BACK
                    || !matches!(quad[0].layer & 0xffff, 0 | 7)
                    || quad.iter().any(|v| v.light >> 16 != 0)
                {
                    continue;
                }
                let [u, v] = quad[0].uv.map(|x| u32::from((x * 256.0) as u8));
                for vertex in quad {
                    vertex.layer |= HAND_UV_ORIGIN;
                    vertex.light |= (u << 16) | (v << 24);
                }
            }
        }
    }

    /// After `update`: the hand's quads take its kind, for the entity stage that lights them, and
    /// the `[[entity_materials]]` ids of `marks` (first vertex in the hand, id; rising): each
    /// up to the next.
    pub(super) fn stage_hand(&mut self, marks: &[(u32, u32)]) {
        let bits = super::native_entity::kind_bits(super::native_entity::EntityKind::Hand);
        for vertex in &mut self.combined[self.hand.clone()] {
            vertex.layer |= bits;
        }
        if marks.iter().all(|&(_, id)| id == 0) {
            return;
        }
        let quads = self.combined.len() / 4;
        self.quad_ids.resize(self.quad_ids.len().max(quads), 0);
        let ends = marks.iter().skip(1).map(|&(at, _)| at as usize);
        for (&(at, id), end) in marks.iter().zip(ends.chain([self.hand.len()])) {
            let (start, end) = (self.hand.start + at as usize, self.hand.start + end);
            if let Some(ids) = self.quad_ids.get_mut(start / 4..end.min(self.hand.end) / 4) {
                ids.fill(id);
            }
        }
    }

    /// Writes `quads`' vertices into the room the last `update` left for the GPU
    /// (`ParticleRoom::expand` off), for a frame whose pass cannot bind its buffers
    /// (`particle_expand::binds`).
    pub(super) fn expand_particle_room(&mut self, quads: &ParticleQuads) {
        for (list, (first, vertices)) in [&quads.opaque, &quads.translucent]
            .into_iter()
            .zip(self.particle_room)
        {
            let room = &mut self.combined[first as usize..(first + vertices) as usize];
            for (corners, quad) in room.as_chunks_mut::<4>().0.iter_mut().zip(list) {
                *corners = quad.vertices();
            }
        }
    }

    /// The sorted models in the CPU stream. Improved transparency draws this range itself.
    pub(super) fn classic_models(&self) -> Option<(u32, u32)> {
        let (first, count) = self.ray_ranges[1];
        (!self.oit && count != 0).then_some((first, count))
    }

    /// Tag the quads in submission order before any model moves.
    fn tag_kinds(&mut self, counts: &[usize]) {
        self.quad_ids.clear();
        if !self.kinds.is_empty() {
            self.tag_runs(counts);
        }
        if let Some((first, count)) = self.classic_models()
            && count > 1
        {
            self.sort_faded_models(first, count);
        }
    }

    /// `RenderTypes.entityTranslucentCull` sorts on upload. Keep submission order on
    /// distance ties, as in `TranslucentFeatureRenderPhase.sortIndices`.
    fn sort_faded_models(&mut self, first: u32, count: u32) {
        let range = first as usize..(first + count) as usize;
        let quads = &mut self.combined.as_chunks_mut::<4>().0[range.clone()];
        let mut ids = self.quad_ids.get_mut(range);
        self.sort_keys.clear();
        self.sort_keys
            .extend(quads.iter().zip(0..).map(|(q, i)| (quad_distance_sq(q), i)));
        self.sort_keys
            .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        // Follow each permutation cycle once, marking finished positions with their own
        // index. This needs no second copy of the models, even without a native pack.
        for start in 0..quads.len() {
            let mut to = start;
            loop {
                let from = self.sort_keys[to].1 as usize;
                self.sort_keys[to].1 = to as u32;
                if from == start {
                    break;
                }
                quads.swap(to, from);
                if let Some(ids) = &mut ids {
                    ids.swap(to, from);
                }
                to = from;
            }
        }
    }

    /// Writes into each quad's layer of the materials the stage draws (`STAGED`) the kind of the
    /// run of `kinds` it is in, and whether it is in the ray scene's entity layer
    /// (`with_ray_layer`, ordinary and translucent model quads only), and forgets the
    /// runs: they are one frame's. The other materials' quads take none, in a run or not: each
    /// has a pipeline of its own, the same with the stage as without. `counts` is each
    /// material's quads in `combined`, in order.
    fn tag_runs(&mut self, counts: &[usize]) {
        let combined = self.combined.as_chunks_mut::<4>().0;
        self.quad_ids.resize(combined.len(), 0);
        // Each material's quads are together in `combined`, in the order the game drew them.
        for material in STAGED {
            let first = counts[..material].iter().sum::<usize>();
            if self.runs[material].is_empty() {
                continue;
            }
            let quads = self.runs[material]
                .iter()
                .flat_map(|&(first, count)| first..first + count);
            let tags = self.kinds.tags(quads.map(|quad| quad as u32 * 4));
            let ids = &mut self.quad_ids[first..];
            for ((quad, (bits, id)), slot) in combined[first..].iter_mut().zip(tags).zip(ids) {
                *slot = id;
                if bits != 0 {
                    // The ray scene's entity layer takes the ordinary and translucent
                    // models' quads (`ray_ranges`), not the translucent items'.
                    let ray = matches!(material, 0 | 9);
                    let extra = if ray { with_ray_layer(bits) } else { bits };
                    for vertex in quad {
                        vertex.layer |= extra;
                    }
                }
            }
        }
        self.kinds.clear();
    }
}

/// Copies one material's `runs` of `entities` onto `combined`, with the room of `particles`' list
/// `slot` (0 the opaque particle layer's, 1 the translucent's) before the first of them at or past
/// the stream's quad `cut`. Returns where the room is in `combined`, as (first vertex, vertices).
fn copy_runs_with_room(
    combined: &mut Vec<Vertex>,
    entities: &[Vertex],
    runs: &[(usize, usize)],
    cut: usize,
    particles: Option<ParticleRoom<'_>>,
    slot: usize,
) -> (u32, u32) {
    let mut room = None;
    for &(first, count) in runs {
        let end = first + count;
        if room.is_none() && end > cut {
            let split = cut.max(first);
            combined.extend_from_slice(&entities[first * 4..split * 4]);
            room = Some(push_room(combined, particles, slot));
            combined.extend_from_slice(&entities[split * 4..end * 4]);
        } else {
            combined.extend_from_slice(&entities[first * 4..end * 4]);
        }
    }
    room.unwrap_or_else(|| push_room(combined, particles, slot))
}

/// Pushes the room of `particles`' list `slot` onto `combined`: the records' vertices, or zeros
/// for the GPU to write. Returns it as (first vertex, vertices).
fn push_room(
    combined: &mut Vec<Vertex>,
    particles: Option<ParticleRoom<'_>>,
    slot: usize,
) -> (u32, u32) {
    let first = combined.len();
    if let Some(p) = particles {
        let list = if slot == 0 {
            &p.quads.opaque
        } else {
            &p.quads.translucent
        };
        if p.expand {
            for quad in list {
                combined.extend_from_slice(&quad.vertices());
            }
        } else {
            combined.resize(first + list.len() * 4, bytemuck::Zeroable::zeroed());
        }
    }
    (first as u32, (combined.len() - first) as u32)
}

/// Contiguous quad runs in `frame.additive` for classic (non-OIT) rendering. When
/// `particles_only` is false, yields `(quad_range, is_dragon_rays)` for non-particle additive
/// entities (drawn before translucent terrain); when true, yields `(quad_range, false)` for
/// `ADDITIVE_PARTICLE_OVERLAY` quads (drawn after translucent particles).
pub(super) fn additive_runs(
    additive: &[Vertex],
    particles_only: bool,
) -> impl Iterator<Item = (std::ops::Range<u32>, bool)> + '_ {
    let mut first = 0u32;
    additive
        .as_chunks::<4>()
        .0
        .chunk_by(|a, b| {
            let ka = (
                a[0].layer & 0xffff == DRAGON_RAYS_OVERLAY,
                a[0].layer & 0xffff == ADDITIVE_PARTICLE_OVERLAY,
            );
            let kb = (
                b[0].layer & 0xffff == DRAGON_RAYS_OVERLAY,
                b[0].layer & 0xffff == ADDITIVE_PARTICLE_OVERLAY,
            );
            ka == kb
        })
        .filter_map(move |run| {
            let ov = run[0][0].layer & 0xffff;
            let start = first;
            first += run.len() as u32;
            let is_particle = ov == ADDITIVE_PARTICLE_OVERLAY;
            (is_particle == particles_only).then_some((start..first, ov == DRAGON_RAYS_OVERLAY))
        })
}

/// Whether `additive` has any quads belonging to the selected classic stage (`particles_only`:
/// `ADDITIVE_PARTICLE_OVERLAY` after translucent particles; `!particles_only`: dragon eyes/rays
/// before translucent terrain).
pub(super) fn has_additive_runs(additive: &[Vertex], particles_only: bool) -> bool {
    additive
        .as_chunks::<4>()
        .0
        .iter()
        .any(|q| (q[0].layer & 0xffff == ADDITIVE_PARTICLE_OVERLAY) == particles_only)
}

/// Borrowed GPU resources for drawing classic additive runs without borrowing `Renderer::own_timing`.
pub(super) struct AdditiveTargets<'a> {
    pub(super) entity_group: &'a wgpu::BindGroup,
    pub(super) indices: &'a wgpu::Buffer,
    pub(super) entity_buffer: &'a wgpu::Buffer,
    pub(super) additive_pipeline: &'a wgpu::RenderPipeline,
    pub(super) dragon_rays_pipeline: &'a wgpu::RenderPipeline,
    pub(super) world_group: &'a wgpu::BindGroup,
}

impl<'a> AdditiveTargets<'a> {
    /// Draw the selected classic additive runs (`particles_only`) from `entity_buffer`.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'a>,
        additive: &[Vertex],
        particles_only: bool,
        world_quads: u32,
        rebind_indices: bool,
    ) {
        pass.set_bind_group(0, self.entity_group, &[]);
        if rebind_indices {
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        }
        pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
        if particles_only {
            pass.set_pipeline(self.additive_pipeline);
        }
        for (range, rays) in additive_runs(additive, particles_only) {
            if !particles_only {
                pass.set_pipeline(if rays {
                    self.dragon_rays_pipeline
                } else {
                    self.additive_pipeline
                });
            }
            pass.draw_indexed(
                range.start * 6..range.end * 6,
                (world_quads * 4) as i32,
                0..1,
            );
        }
        pass.set_bind_group(0, self.world_group, &[]);
    }
}

/// One cut, walked from the start of the stream. Tests compare the linear pass with this.
#[cfg(test)]
fn ordinary_vertices_before(vertices: &[Vertex], cut: u32, oit: bool) -> u32 {
    let cut = (cut as usize).min(vertices.len()) / 4 * 4;
    let mut ordinary = 0u32;
    for quad in vertices[..cut].as_chunks::<4>().0 {
        if quad_material(&quad[0], oit) == ORDINARY {
            ordinary += 4;
        }
    }
    ordinary
}

#[cfg(test)]
mod tests;
