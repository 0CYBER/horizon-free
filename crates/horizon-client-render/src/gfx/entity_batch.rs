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
/// and translucent item quads (32, drawn without depth writes).
///
/// With improved transparency on, quads tagged `OIT_ENTITY` are a tenth
/// material at the end: the render types vanilla gives an `OitPipelineSet`
/// (translucent, emissive, eyes and breeze wind entity models). Off, the tag is
/// ignored and they stay in the first one, in their order.
/// Sorted still-fluid geometry follows, then the two native world-canvas text materials,
/// NORMAL and POLYGON_OFFSET, the four native terrain model materials, and finally the two
/// dynamic-texture entity quad materials (opaque/cutout in submission order, translucent sorted
/// far to near). Material storage order is independent of their draw stages.
const MATERIALS: usize = 19;
/// The materials particle quads take: the ordinary entities' (the opaque particle layer) and the
/// translucent particle layer's.
pub(super) const ORDINARY: usize = 0;
pub(super) const TRANSLUCENT_PARTICLES: usize = 7;
/// The materials a pack's `[entity]` stage draws, its runs' quads taking their kind
/// (`tag_kinds`): ordinary entities, translucent-layer particles, translucent items and
/// improved transparency's.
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
        let has_world = opaque_quads > 0 || translucent_quads > 0;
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
        }
        let sampler = store.sampler(ctx.device);
        let make_group = |globals: &wgpu::Buffer, view: &wgpu::TextureView, label: &'static str| {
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
                        resource: wgpu::BindingResource::Sampler(&sampler),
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
            let (view, rev) = store.view_and_revision(ctx.device, uploads, encoder, handle);
            if rev == 0 {
                self.groups.remove(&handle);
                if self.missing.is_none() {
                    self.missing = Some(make_group(ctx.globals, &view, "Entity dynamic missing"));
                }
                continue;
            }
            let cached = self.groups.get(&handle).is_some_and(|(r, _)| *r == rev);
            if !cached {
                self.groups.insert(
                    handle,
                    (
                        rev,
                        make_group(ctx.globals, &view, "Entity dynamic texture"),
                    ),
                );
            }
        }
        for &(handle, _) in &self.hand_runs {
            let Some(handle) = handle else {
                continue;
            };
            let (view, rev) = store.view_and_revision(ctx.device, uploads, encoder, handle);
            if rev == 0 {
                self.hand_groups.remove(&handle);
                if self.hand_missing.is_none() {
                    self.hand_missing =
                        Some(make_group(ctx.hand_globals, &view, "Hand dynamic missing"));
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
                        make_group(ctx.hand_globals, &view, "Hand dynamic texture"),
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
/// `breezeWind`). Only the improved transparency path reads it.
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
                ordinary += u32::from(material(quad[0].layer, oit) == 0) * 4;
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
fn quad_distance_sq(q: &[Vertex; 4]) -> f32 {
    let dx = (q[0].pos[0] + q[2].pos[0]) * 0.5;
    let dy = (q[0].pos[1] + q[2].pos[1]) * 0.5;
    let dz = (q[0].pos[2] + q[2].pos[2]) * 0.5;
    dx * dx + dy * dy + dz * dz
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

#[derive(Default)]
pub(super) struct EntityBatch {
    // Runs of consecutive quads of one material (first quad, quad count): a
    // model's quads share one, so whole runs are copied at once. Cleared each
    // frame, keeping their storage.
    runs: [Vec<(usize, usize)>; MATERIALS],
    // Reusable scratch for sorting fluid and world-text quads by distance
    // without moving 176-byte quads or allocating inside `slice::sort_by`.
    sort_keys: Vec<(f32, u32)>,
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
    /// The ordinary quads, the improved transparency ones and the ray-only ones in `combined`,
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
    /// stream's: those in a run, of the ordinary material or improved transparency's. No pass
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
            if bits != 0 && matches!(material(quad[0].layer, self.oit), 0 | 9) {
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
            let mut prev_layer = first_quad[0].layer;
            let mut kind = material(prev_layer, oit);
            for (offset, quad) in rest.iter().enumerate() {
                let layer = quad[0].layer;
                if layer == prev_layer {
                    continue;
                }
                prev_layer = layer;
                let next_kind = material(layer, oit);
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
        counts.map(|count| count as u32)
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

    /// Writes into each quad's layer of the materials the stage draws (`STAGED`) the kind of the
    /// run of `kinds` it is in, and whether it is in the ray scene's entity layer
    /// (`with_ray_layer`, ordinary and improved transparency's quads only), and forgets the
    /// runs: they are one frame's. The other materials' quads take none, in a run or not: each
    /// has a pipeline of its own, the same with the stage as without. `counts` is each
    /// material's quads in `combined`, in order.
    fn tag_kinds(&mut self, counts: &[usize]) {
        self.quad_ids.clear();
        if self.kinds.is_empty() {
            return;
        }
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
                    // The ray scene's entity layer takes the ordinary and improved
                    // transparency's quads (`ray_ranges`), not the translucent items'.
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
        if material(quad[0].layer, oit) == 0 {
            ordinary += 4;
        }
    }
    ordinary
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    /// The staged hand's quads take the hand's kind, and each held item's id up to the next
    /// mark (the arm after it 0), beside quads of the batch before it that have none.
    #[test]
    fn the_hand_takes_its_items_ids() {
        use bytemuck::Zeroable;
        let mut batch = EntityBatch {
            combined: vec![Vertex::zeroed(); 4 * 5],
            hand: 4..20,
            ..Default::default()
        };
        batch.stage_hand(&[(0, 0), (4, 7), (12, 0)]);
        assert_eq!(batch.quad_ids, [0, 0, 7, 7, 0]);
        let kind = super::super::native_entity::KIND_SHIFT;
        assert!(batch.combined[4..].iter().all(|v| v.layer >> kind == 4));
        assert!(batch.combined[..4].iter().all(|v| v.layer == 0));
        // An arm alone leaves the ids as they were.
        batch.quad_ids.clear();
        batch.stage_hand(&[(0, 0)]);
        assert!(batch.quad_ids.is_empty());
    }

    #[test]
    fn ordinary_cuts_skip_shadows_and_text() {
        let mut stream = Vec::new();
        for (layer, x) in [(14, 1.0), (0, 2.0)] {
            stream.extend(std::iter::repeat_n(
                Vertex {
                    layer,
                    pos: [x, 0.0, 0.0],
                    ..geometry(1, false)[0]
                },
                4,
            ));
        }
        let cut = stream.len() as u32;
        stream.extend(std::iter::repeat_n(
            Vertex {
                layer: 0,
                pos: [3.0, 0.0, 0.0],
                ..geometry(1, false)[0]
            },
            4,
        ));
        assert_eq!(ordinary_vertices_before(&stream, cut, false), 4);
        assert_ne!(cut, 4, "the raw cut still counts the shadow");
        let tagged = vec![
            Vertex {
                layer: OIT_ENTITY,
                ..geometry(1, false)[0]
            };
            4
        ];
        assert_eq!(ordinary_vertices_before(&tagged, 4, true), 0);
        assert_eq!(ordinary_vertices_before(&tagged, 4, false), 4);
    }

    #[test]
    fn one_walk_matches_the_per_draw_cut_on_mixed_streams() {
        let layers = [
            0u32,
            SHADOW_OVERLAY,
            TEXT_POLYGON_OFFSET_OVERLAY,
            11,
            12,
            OIT_ENTITY,
            OIT_ENTITY | 11,
            WORLD_TEXT_OVERLAY,
            WORLD_TEXT_POLYGON_OFFSET_OVERLAY,
            TRANSLUCENT_ITEM_OVERLAY,
            TRANSLUCENT_GLINT_ITEM_OVERLAY,
            ENERGY_SWIRL_OVERLAY,
            ARMOR_GLINT_ONLY_OVERLAY,
            WATER_MASK_OVERLAY,
            TRANSLUCENT_PARTICLE_OVERLAY,
            7,
        ];
        let mut state = 0x1234_5678u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state
        };
        for oit in [false, true] {
            for _trial in 0..24 {
                let quads = (next() % 180) as usize;
                let stream: Vec<_> = (0..quads)
                    .flat_map(|_| {
                        let layer = layers[(next() as usize) % layers.len()];
                        std::iter::repeat_n(
                            Vertex {
                                layer,
                                ..geometry(1, false)[0]
                            },
                            4,
                        )
                    })
                    .collect();
                let draws = (next() % 36) as usize;
                let mut cuts: Vec<u32> = Vec::with_capacity(draws);
                for index in 0..draws {
                    let previous = cuts.last().copied().unwrap_or(0);
                    let cut = if index > 0 && next() % 5 == 0 {
                        next() % (stream.len() as u32 + 8)
                    } else {
                        previous.saturating_add(next() % 24)
                    };
                    cuts.push(cut);
                }
                let mut out = Vec::new();
                ordinary_vertices_at_cuts(&stream, cuts.iter().copied(), oit, &mut out);
                assert_eq!(out.len(), cuts.len());
                for (index, cut) in cuts.iter().enumerate() {
                    assert_eq!(
                        out[index],
                        ordinary_vertices_before(&stream, *cut, oit),
                        "oit {oit} cut {cut}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_decreasing_cut_matches_the_per_draw_walk() {
        let stream = geometry(8, true);
        let cuts = [24u32, 4, 16, 0, 24, 7];
        for oit in [false, true] {
            let mut out = Vec::new();
            ordinary_vertices_at_cuts(&stream, cuts, oit, &mut out);
            let expected: Vec<_> = cuts
                .iter()
                .map(|cut| ordinary_vertices_before(&stream, *cut, oit))
                .collect();
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn a_long_prefix_is_walked_once_for_every_copy() {
        let stream_len = 10_000u32;
        let draws = 1_000u32;
        let stream = geometry(stream_len as usize, true);
        let end = stream.len() as u32;
        let cuts = vec![end; draws as usize];
        let mut out = Vec::new();
        let walked = ordinary_vertices_at_cuts(&stream, cuts.iter().copied(), true, &mut out);
        let stream_len = u64::from(stream_len);
        let draws = u64::from(draws);
        assert!(
            walked >= stream_len && walked <= stream_len + draws,
            "walked {walked} quads, bound {stream_len}..={}",
            stream_len + draws
        );
        let expected = ordinary_vertices_before(&stream, end, true);
        assert!(out.iter().all(|cut| *cut == expected));
        assert_eq!(out.len(), draws as usize);
    }
    #[test]
    fn native_models_keep_opaque_order_and_do_not_move_existing_materials_or_tails() {
        let quad = |layer, x| {
            [Vertex {
                layer,
                pos: [x, 0.0, 0.0],
                ..geometry(1, false)[0]
            }; 4]
        };
        let entities: Vec<_> = [
            (FLUID_OVERLAY, 10.0),
            (WORLD_TEXT_OVERLAY, 11.0),
            (TERRAIN_MODEL_SOLID_OVERLAY | 279 << 16, 3.0),
            (TERRAIN_MODEL_SOLID_OVERLAY, 1.0),
            (TERRAIN_MODEL_CUTOUT_OVERLAY, 4.0),
            (TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY, 5.0),
            (OIT_ENTITY, 6.0),
            (0, 7.0),
        ]
        .into_iter()
        .flat_map(|(layer, x)| quad(layer, x))
        .collect();
        let mut batch = EntityBatch::default();
        let counts = batch.update(
            &entities,
            &quad(0, 8.0),
            &quad(0, 9.0),
            &quad(0, 12.0),
            true,
        );
        assert_eq!(
            counts,
            [1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 2, 1, 1, 0, 0, 0]
        );
        let xs: Vec<_> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
        assert_eq!(
            xs,
            [7.0, 6.0, 10.0, 11.0, 3.0, 1.0, 4.0, 5.0, 8.0, 9.0, 12.0]
        );
        assert_eq!(
            batch.combined[16].layer,
            TERRAIN_MODEL_SOLID_OVERLAY | 279 << 16
        );
    }
    #[test]
    fn translucent_terrain_models_sort_far_to_near_after_opaque_terrain_models() {
        let quad = |layer, x| {
            [Vertex {
                layer,
                pos: [x, 0.0, 0.0],
                ..geometry(1, false)[0]
            }; 4]
        };
        let entities: Vec<_> = [
            (TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 12 << 16, 2.0),
            (TERRAIN_MODEL_SOLID_OVERLAY, 1.0),
            (TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 34 << 16, 9.0),
            (TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 56 << 16, 5.0),
        ]
        .into_iter()
        .flat_map(|(layer, x)| quad(layer, x))
        .collect();
        let mut batch = EntityBatch::default();
        let counts = batch.update(&entities, &[], &[], &[], true);
        assert_eq!(
            counts,
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 3, 0, 0]
        );
        let xs: Vec<_> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
        assert_eq!(xs, [1.0, 9.0, 5.0, 2.0]);
        assert_eq!(
            batch.combined[4].layer,
            TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 34 << 16
        );
        assert_eq!(
            batch.combined[8].layer,
            TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 56 << 16
        );
        assert_eq!(
            batch.combined[12].layer,
            TERRAIN_MODEL_TRANSLUCENT_OVERLAY | 12 << 16
        );
    }
    #[test]
    fn tagging_oit_does_not_corrupt_a_native_models_sprite_index() {
        let mut vertices = [geometry(1, false)[0]; 2];
        vertices[0].layer = TERRAIN_MODEL_CUTOUT_OVERLAY | 17 << 16;
        vertices[1].layer = 3;
        mark_oit(&mut vertices);
        assert_eq!(vertices[0].layer, TERRAIN_MODEL_CUTOUT_OVERLAY | 17 << 16);
        assert_eq!(vertices[1].layer, 3 | OIT_ENTITY);
    }
    #[test]
    fn fluid_and_world_canvas_sort_after_oit_eyes_before_frame_tails() {
        let quad = |layer, x| {
            [Vertex {
                layer,
                pos: [x, 0.0, 0.0],
                ..geometry(1, false)[0]
            }; 4]
        };
        let entities: Vec<_> = [
            (0, 1.0),
            (35, 2.0),
            (OIT_ENTITY, 3.0),
            (WORLD_TEXT_OVERLAY, 4.0),
            (WORLD_TEXT_OVERLAY, 5.0),
            (WORLD_TEXT_POLYGON_OFFSET_OVERLAY, 6.0),
            (FLUID_OVERLAY, 11.0),
            (FLUID_OVERLAY | OIT_ENTITY, 12.0),
        ]
        .into_iter()
        .flat_map(|(layer, x)| quad(layer, x))
        .collect();
        let additive: Vec<_> = [(OIT_ENTITY | 2, 7.0), (2, 8.0)]
            .into_iter()
            .flat_map(|(layer, x)| quad(layer, x))
            .collect();
        let mut batch = EntityBatch::default();
        assert_eq!(
            batch.update(&entities, &additive, &quad(0, 9.0), &quad(0, 10.0), true),
            [1, 1, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 1, 0, 0, 0, 0, 0, 0]
        );
        let positions: Vec<_> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
        assert_eq!(
            positions,
            [
                1.0, 2.0, 3.0, 7.0, 12.0, 11.0, 5.0, 4.0, 6.0, 8.0, 9.0, 10.0
            ]
        );
    }

    // Retain the original implementation as the equivalence/benchmark oracle.
    fn baseline(
        entities: &[Vertex],
        additive: &[Vertex],
        hand: &[Vertex],
    ) -> (Vec<Vertex>, [u32; MATERIALS]) {
        let mut combined = Vec::with_capacity(entities.len() + additive.len() + hand.len());
        let mut counts = [0; MATERIALS];
        for (i, layer) in [0, 35, 11, 12, 13, 34, 14, 15].into_iter().enumerate() {
            for quad in entities.as_chunks::<4>().0 {
                let material = match quad[0].layer {
                    35 => 35,
                    11 => 11,
                    12 => 12,
                    13 => 13,
                    34 => 34,
                    14 => 14,
                    15 => 15,
                    _ => 0,
                };
                if material == layer {
                    combined.extend_from_slice(quad);
                    counts[i] += 1;
                }
            }
        }
        combined.extend_from_slice(additive);
        combined.extend_from_slice(hand);
        (combined, counts)
    }

    fn geometry(quads: usize, mixed: bool) -> Vec<Vertex> {
        (0..quads * 4)
            .map(|index| Vertex {
                pos: [index as f32, 2.0, 3.0],
                uv: [index as f32, 5.0],
                layer: if mixed {
                    [7, 11, 14, 35, 12, 4, 13, 15, 0][index / 4 % 9]
                } else {
                    0
                },
                color: index as u32,
                light: (index * 3) as u32,
                normal: [1, 2, 3, 4],

                glint_uv: [0.0, 0.0],
            })
            .collect()
    }

    fn equivalent(
        batch: &mut EntityBatch,
        entities: &[Vertex],
        additive: &[Vertex],
        hand: &[Vertex],
    ) {
        let (expected, counts) = baseline(entities, additive, hand);
        assert_eq!(batch.update(entities, additive, hand, &[], false), counts);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&batch.combined),
            bytemuck::cast_slice::<_, u8>(&expected)
        );
    }

    #[test]
    fn a_tier_in_the_high_bits_keeps_the_material() {
        for layer in [0u32, 11, 12, 15, 32, 33, 35, OIT_ENTITY] {
            for oit in [false, true] {
                assert_eq!(material(layer | 4 << 16, oit), material(layer, oit));
            }
        }
    }

    #[test]
    fn material_lut_matches_reference_for_all_overlays_and_oit() {
        let reference = |layer: u32, oit: bool| -> usize {
            match layer & 0xffff {
                TERRAIN_MODEL_SOLID_OVERLAY => return 13,
                TERRAIN_MODEL_CUTOUT_OVERLAY => return 14,
                TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY => return 15,
                TERRAIN_MODEL_TRANSLUCENT_OVERLAY => return 16,
                FLUID_OVERLAY => return 10,
                DYNAMIC_OPAQUE_OVERLAY => return 17,
                DYNAMIC_TRANSLUCENT_OVERLAY => return 18,
                // Text has its own OIT stages, not the general entity program.
                WORLD_TEXT_OVERLAY => return 11,
                WORLD_TEXT_POLYGON_OFFSET_OVERLAY => return 12,
                TEXT_POLYGON_OFFSET_OVERLAY => return 1,
                _ => {}
            }
            if oit && layer & OIT_ENTITY != 0 {
                return 9;
            }
            match layer & 0xffff {
                11 => 2,
                12 => 3,
                WATER_MASK_OVERLAY => 4,
                ENERGY_SWIRL_OVERLAY | ARMOR_GLINT_ONLY_OVERLAY => 5,
                SHADOW_OVERLAY => 6,
                TRANSLUCENT_PARTICLE_OVERLAY => 7,
                TRANSLUCENT_ITEM_OVERLAY
                | TRANSLUCENT_GLINT_ITEM_OVERLAY
                | FADED_GLINT_ITEM_OVERLAY => 8,
                _ => 0,
            }
        };
        for overlay in (0..=64u32).chain([0xffff]) {
            for flags in [0u32, OIT_ENTITY, 5 << 16, OIT_ENTITY | (5 << 16)] {
                let layer = overlay | flags;
                for oit in [false, true] {
                    assert_eq!(
                        material(layer, oit),
                        reference(layer, oit),
                        "layer={layer:#x} oit={oit}"
                    );
                }
            }
        }
    }

    #[test]
    fn fluid_and_world_text_sort_is_stable_on_equal_distances() {
        let quad = |layer: u32, x: f32, color: u32| {
            [Vertex {
                layer,
                pos: [x, 0.0, 0.0],
                color,
                ..geometry(1, false)[0]
            }; 4]
        };
        let entities: Vec<_> = [
            (WORLD_TEXT_OVERLAY, 5.0, 1),
            (WORLD_TEXT_OVERLAY, 5.0, 2),
            (WORLD_TEXT_OVERLAY, 10.0, 3),
            (WORLD_TEXT_OVERLAY, 5.0, 4),
            (WORLD_TEXT_OVERLAY, 10.0, 5),
        ]
        .into_iter()
        .flat_map(|(layer, x, color)| quad(layer, x, color))
        .collect();
        let mut batch = EntityBatch::default();
        let counts = batch.update(&entities, &[], &[], &[], false);
        assert_eq!(counts[11], 5);
        let order: Vec<_> = batch.combined.iter().step_by(4).map(|v| v.color).collect();
        assert_eq!(order, [3, 5, 1, 2, 4]);
    }

    #[test]
    fn oit_entity_quads_are_a_last_material_only_when_on() {
        let quad = |layer: u32, x: f32| {
            (0..4).map(move |_| Vertex {
                pos: [x, 0.0, 0.0],
                layer,
                ..geometry(1, false)[0]
            })
        };
        // Plain, tagged, plain, shadow, tagged with a hurt overlay.
        let entities: Vec<Vertex> = [
            (0, 0.0),
            (OIT_ENTITY | 3 << 16, 1.0),
            (1, 2.0),
            (SHADOW_OVERLAY, 3.0),
            (OIT_ENTITY | 1, 4.0),
        ]
        .into_iter()
        .flat_map(|(layer, x)| quad(layer, x))
        .collect();
        let mut batch = EntityBatch::default();
        // Off: the tag changes nothing, the quads keep their place.
        let counts = batch.update(&entities, &[], &[], &[], false);
        assert_eq!(
            counts,
            [4, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        let xs: Vec<f32> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
        assert_eq!(xs, [0.0, 1.0, 2.0, 4.0, 3.0]);
        // On: the tagged quads come last, in order.
        let counts = batch.update(&entities, &[], &[], &[], true);
        assert_eq!(
            counts,
            [2, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        let xs: Vec<f32> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
        assert_eq!(xs, [0.0, 2.0, 3.0, 1.0, 4.0]);
    }

    #[test]
    fn tagged_additive_quads_join_the_last_material_only_when_on() {
        let quad = |layer: u32, x: f32| {
            (0..4).map(move |_| Vertex {
                pos: [x, 0.0, 0.0],
                layer,
                normal: [1, 2, 3, 4],
                ..geometry(1, false)[0]
            })
        };
        // The dragon's eyes (tagged, overlay 2) and a ray (plain).
        let additive: Vec<Vertex> = [(2 | OIT_ENTITY | 3 << 16, 1.0), (2, 2.0)]
            .into_iter()
            .flat_map(|(layer, x)| quad(layer, x))
            .collect();
        let entities: Vec<Vertex> = quad(0, 0.0).collect();
        let mut batch = EntityBatch::default();
        // Off: untouched.
        let counts = batch.update(&entities, &additive, &[], &[], false);
        assert_eq!((counts[9], batch.moved_additive), (0, 0));
        assert_eq!(batch.combined.len(), 12);
        assert_eq!(batch.combined[4].layer, 2 | OIT_ENTITY | 3 << 16);
        // On: the eyes are an entity quad without the additive overlay, the ray stays.
        let counts = batch.update(&entities, &additive, &[], &[], true);
        assert_eq!((counts[0], counts[9], batch.moved_additive), (1, 1, 1));
        let xs: Vec<f32> = batch.combined.iter().step_by(4).map(|v| v.pos[0]).collect();
        assert_eq!(xs, [0.0, 1.0, 2.0]);
        assert_eq!(batch.combined[4].layer, OIT_ENTITY | 3 << 16);
        assert_eq!(batch.combined[4].normal, [0; 4]);
        assert_eq!(batch.combined[8].layer, 2);
    }

    #[test]
    fn stable_material_order_tails_and_reuse() {
        let mut batch = EntityBatch::default();
        let mut entities = geometry(4096, true);
        // Only the first vertex determines a quad's material.
        entities[1].layer = 12;
        let additive = geometry(3, true);
        let hand = geometry(2, false);
        // Warm every bucket and the combined buffer to their maximum sizes.
        equivalent(&mut batch, &entities, &additive, &hand);
        let capacities = batch.runs.each_ref().map(|b| b.capacity());
        let capacity = batch.combined.capacity();
        let pointer = batch.combined.as_ptr();
        for length in [0, 1, 3, 4, 511, entities.len(), 17, 0, entities.len()] {
            equivalent(&mut batch, &entities[..length], &additive[..5], &hand[..3]);
            assert_eq!(batch.runs.each_ref().map(|b| b.capacity()), capacities);
            assert_eq!(batch.combined.capacity(), capacity);
            assert_eq!(batch.combined.as_ptr(), pointer);
        }
        equivalent(&mut batch, &[], &[], &[]);
        assert!(batch.combined.is_empty());
        // Grow again, then confirm empty/small frames retain the new storage.
        let larger = geometry(8192, true);
        equivalent(&mut batch, &larger, &additive, &hand);
        let capacities = batch.runs.each_ref().map(|b| b.capacity());
        let capacity = batch.combined.capacity();
        for entities in [&larger[..7], &larger[..], &[]] {
            equivalent(&mut batch, entities, &[], &[]);
            assert_eq!(batch.runs.each_ref().map(|b| b.capacity()), capacities);
            assert_eq!(batch.combined.capacity(), capacity);
        }
    }

    #[test]
    #[ignore = "manual production-helper microbenchmark"]
    fn benchmark_entity_batch() {
        let additive = geometry(16, false);
        let hand = geometry(8, false);
        for (name, mixed, quads) in [
            ("mixed", true, 65_536),
            ("single", false, 65_536),
            ("runs", true, 65_536),
            ("mixed", true, 262_144),
            ("single", false, 262_144),
        ] {
            let mut entities = geometry(quads, mixed);
            if name == "runs" {
                // Model/material runs: normal 16, glint 4, overlay 4, shadow 2.
                for (index, quad) in entities.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let layer = match index % 26 {
                        0..16 => 0,
                        16..20 => 11,
                        20..24 => 12,
                        _ => 4,
                    };
                    for vertex in quad {
                        vertex.layer = layer;
                    }
                }
            }
            let mut batch = EntityBatch::default();
            equivalent(&mut batch, &entities, &additive, &hand);
            for _ in 0..50 {
                black_box(baseline(black_box(&entities), &additive, &hand));
                black_box(batch.update(black_box(&entities), &additive, &hand, &[], false));
                black_box(&batch.combined);
            }
            let mut before = Vec::new();
            let mut after = Vec::new();
            for _ in 0..15 {
                let start = Instant::now();
                for _ in 0..100 {
                    black_box(baseline(black_box(&entities), &additive, &hand));
                }
                before.push(start.elapsed().as_nanos() / 100);
                let start = Instant::now();
                for _ in 0..100 {
                    black_box(batch.update(black_box(&entities), &additive, &hand, &[], false));
                    black_box(&batch.combined);
                }
                after.push(start.elapsed().as_nanos() / 100);
            }
            before.sort_unstable();
            after.sort_unstable();
            println!(
                "{name}: {quads} quads, baseline={} ns/frame optimized={} ns/frame speedup={:.2}x scratch={} bytes",
                before[7],
                after[7],
                before[7] as f64 / after[7] as f64,
                batch.combined.capacity() * std::mem::size_of::<Vertex>()
                    + batch
                        .runs
                        .iter()
                        .map(|b| b.capacity() * std::mem::size_of::<(usize, usize)>())
                        .sum::<usize>()
            );
        }
    }

    /// The particle quads a frame hands over as records land in `combined` where the vertices
    /// the engine would have pushed at the cut land, written by the batch or left as zeros the
    /// GPU writes (or the batch afterwards, where the pass cannot bind its buffers), among every
    /// other material, with improved transparency on and off.
    #[test]
    fn handed_over_particle_quads_land_where_their_vertices_would() {
        use crate::gfx::ParticleQuad;
        let layers = [
            0,
            SHADOW_OVERLAY,
            TRANSLUCENT_PARTICLE_OVERLAY,
            TRANSLUCENT_ITEM_OVERLAY,
            TEXT_POLYGON_OFFSET_OVERLAY,
            11,
            OIT_ENTITY,
            2 << 16,
            FLUID_OVERLAY,
            WORLD_TEXT_OVERLAY,
            TERRAIN_MODEL_SOLID_OVERLAY,
        ];
        let mut state = 0x9e37_79b9u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 8
        };
        for oit in [false, true] {
            for _trial in 0..24 {
                let quads_in_stream = next() % 40;
                let stream: Vec<Vertex> = (0..quads_in_stream)
                    .flat_map(|q| {
                        let layer = layers[next() as usize % layers.len()];
                        std::array::from_fn::<_, 4, _>(|corner| Vertex {
                            layer,
                            pos: [q as f32, corner as f32, -1.0],
                            ..geometry(1, false)[0]
                        })
                    })
                    .collect();
                let cut = (next() as usize % (stream.len() / 4 + 1)) * 4;
                let mut quads = ParticleQuads {
                    cut: cut as u32,
                    ..Default::default()
                };
                // What the engine would have pushed there, in its order.
                let mut pushed = Vec::new();
                for i in 0..next() % 12 {
                    let overlay = if next().is_multiple_of(3) {
                        TRANSLUCENT_PARTICLE_OVERLAY
                    } else {
                        0
                    };
                    let quad = ParticleQuad {
                        center: [i as f32, 0.5, -2.0],
                        layer: overlay | ((next() % 3) << 16),
                        d0: [0.25, -0.25, 0.0],
                        color: next(),
                        d1: [0.25, 0.25, 0.0],
                        light: 0xf0,
                        uv: [0.0, 0.0, 0.5, 0.5],
                    };
                    pushed.extend_from_slice(&quad.vertices());
                    quads.list(quad.layer).expect("a particle layer").push(quad);
                }
                let with_vertices: Vec<Vertex> = stream[..cut]
                    .iter()
                    .chain(&pushed)
                    .chain(&stream[cut..])
                    .copied()
                    .collect();
                let mut cpu = EntityBatch::default();
                let counts = cpu.update(&with_vertices, &[], &[], &[], oit);
                for expand in [true, false] {
                    let mut batch = EntityBatch::default();
                    let room = ParticleRoom {
                        quads: &quads,
                        expand,
                    };
                    let got = batch.update_with_particles(&stream, &[], &[], &[], oit, Some(room));
                    assert_eq!(got, counts, "oit {oit}");
                    for (list, (first, vertices)) in [&quads.opaque, &quads.translucent]
                        .into_iter()
                        .zip(batch.particle_room)
                    {
                        assert_eq!(vertices as usize, list.len() * 4);
                        for (i, quad) in list.iter().enumerate() {
                            let at = first as usize + i * 4;
                            let written = &mut batch.combined[at..at + 4];
                            if !expand {
                                // Zeros, which the GPU overwrites with the same vertices.
                                assert!(
                                    bytemuck::cast_slice::<_, u8>(&*written)
                                        .iter()
                                        .all(|&b| b == 0)
                                );
                                written.copy_from_slice(&quad.vertices());
                            }
                        }
                    }
                    assert_eq!(
                        bytemuck::cast_slice::<_, u8>(&batch.combined),
                        bytemuck::cast_slice::<_, u8>(&cpu.combined),
                        "oit {oit}, expand {expand}"
                    );
                    if !expand {
                        // A frame whose pass cannot bind its buffers: the batch fills the room.
                        let mut filled = EntityBatch::default();
                        filled.update_with_particles(&stream, &[], &[], &[], oit, Some(room));
                        filled.expand_particle_room(&quads);
                        assert_eq!(
                            bytemuck::cast_slice::<_, u8>(&filled.combined),
                            bytemuck::cast_slice::<_, u8>(&cpu.combined),
                            "oit {oit}, filled by the batch"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn additive_runs_splits_particles_from_dragon_eyes_and_rays() {
        let additive: Vec<Vertex> = [
            ADDITIVE_PARTICLE_OVERLAY | (2 << 16),
            ADDITIVE_PARTICLE_OVERLAY,
            0,
            DRAGON_RAYS_OVERLAY,
            DRAGON_RAYS_OVERLAY,
            ADDITIVE_PARTICLE_OVERLAY,
        ]
        .into_iter()
        .flat_map(|layer| {
            [Vertex {
                normal: [0; 4],
                pos: [0.0; 3],
                uv: [0.0; 2],
                layer,
                color: 0,
                light: 0,
                glint_uv: [0.0; 2],
            }; 4]
        })
        .collect();
        let entities: Vec<_> = additive_runs(&additive, false).collect();
        let particles: Vec<_> = additive_runs(&additive, true).collect();
        assert_eq!(entities, [(2..3, false), (3..5, true)]);
        assert_eq!(particles, [(0..2, false), (5..6, false)]);
    }

    #[test]
    fn dynamic_texture_handle_survives_vertex_encoding_and_runs_coalesce() {
        let quad = |layer: u32, handle: u32, z: f32| {
            [Vertex {
                pos: [0.0, 0.0, z],
                uv: [0.0, 0.0],
                layer,
                color: u32::MAX,
                light: 0x00F0_00F0,
                normal: [0; 4],
                glint_uv: encode_dynamic_texture_handle(handle),
            }; 4]
        };
        let mut entities = Vec::new();
        entities.extend_from_slice(&quad(DYNAMIC_OPAQUE_OVERLAY, 7, 1.0));
        entities.extend_from_slice(&quad(DYNAMIC_OPAQUE_OVERLAY, 7, 2.0));
        entities.extend_from_slice(&quad(DYNAMIC_OPAQUE_OVERLAY, 19, 3.0));
        entities.extend_from_slice(&quad(DYNAMIC_TRANSLUCENT_OVERLAY, 5, 2.0));
        entities.extend_from_slice(&quad(DYNAMIC_TRANSLUCENT_OVERLAY, 9, 10.0));

        let mut batch = EntityBatch::default();
        let counts = batch.update(&entities, &[], &[], &[], true);
        assert_eq!(counts[17], 3);
        assert_eq!(counts[18], 2);

        let combined_quads = batch.combined.as_chunks::<4>().0;
        let mut opaque_runs = Vec::new();
        collect_dynamic_texture_runs(&combined_quads[..3], &mut opaque_runs);
        assert_eq!(opaque_runs, vec![(7, 0..2), (19, 2..3)]);

        // Translucent dynamic quads sort far to near: z=10 (handle 9) before z=2 (handle 5).
        let mut trans_runs = Vec::new();
        collect_dynamic_texture_runs(&combined_quads[3..5], &mut trans_runs);
        assert_eq!(trans_runs, vec![(9, 0..1), (5, 1..2)]);

        // Hand dynamic runs stay empty when no dynamic quads are present, and coalesce mixed
        // atlas + dynamic-arm quads otherwise.
        let mut hand_runs = Vec::new();
        let plain_hand = [quad(0, 0, 0.0), quad(0, 0, 0.0)];
        collect_hand_dynamic_runs(&plain_hand, &mut hand_runs);
        assert!(hand_runs.is_empty());

        let mixed_hand = [
            quad(DYNAMIC_OPAQUE_OVERLAY, 7, 0.0),
            quad(DYNAMIC_OPAQUE_OVERLAY, 7, 0.0),
            quad(0, 0, 0.0),
            quad(DYNAMIC_OPAQUE_OVERLAY, 11, 0.0),
        ];
        collect_hand_dynamic_runs(&mixed_hand, &mut hand_runs);
        assert_eq!(
            hand_runs,
            vec![(Some(7), 0..2), (None, 2..3), (Some(11), 3..4)]
        );
    }
}
