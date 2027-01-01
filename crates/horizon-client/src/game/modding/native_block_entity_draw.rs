// game-module-visibility: pub
//! Mod block entities drawn on the client: `native_block_entity_submit`
//! (vanilla's `BlockEntityRenderer.submit`) gets a [`BlockEntityDraw`], whose
//! pose stack (`PoseStack`) places what the helpers here add to the entity
//! batch, as vanilla's block entity renderers draw.
pub use mod_api::game::CubeFace;

use super::{Dim, Game};
use glam::{DVec3, Mat3, Mat4, Quat, Vec3};
use horizon_assets::{
    bake::{bake_flat_face, default_uv},
    item_model::DisplayContext,
    model::{Direction, Material},
};
use horizon_client::{
    block_entity_render::{TEXT_OVER_OUTLINE, diffuse, diffuse_lights, vertex_light},
    containers::{BlockEntity, ModRevision},
    fast_hash::FxHashMap,
    gfx::{self, Cull},
    hud::Rect,
    items::ItemStack,
    mesher::Vertex,
    mobs::model_layers,
    text::Text,
};
use horizon_world::registry::BlockStateId;
#[cfg(test)]
use mod_api::prelude::*;
use mod_api::{Identifier, LivingDrawError, ModelError, ModelPart, ModelRef};

// Atlas-resolved standalone model geometry, view-distance caches, and frustum culling
// for mod block entities.

/// High bit of a `ModelRef` slot distinguishing a block-state model from a standalone slot.
pub(super) const BLOCK_STATE_SLOT_BIT: u32 = 1 << 31;

pub(super) fn block_state_from_slot(slot: u32) -> Option<BlockStateId> {
    (slot & BLOCK_STATE_SLOT_BIT != 0).then_some(BlockStateId(slot & !BLOCK_STATE_SLOT_BIT))
}

struct CachedBlockStateModel {
    faces: Vec<horizon_client::models::catalog::BakedFace>,
    translucent: bool,
    bounds: [[f32; 3]; 2],
}

/// Atlas-resolved standalone geometry and lazily cached block-state models, indexed by resource
/// generation.
pub(super) struct StandaloneGeometry {
    generation: u64,
    slots: Vec<Option<Vec<super::minecarts::PreparedModelFace>>>,
    translucent: Vec<bool>,
    bounds: Vec<[[f32; 3]; 2]>,
    block_states: std::cell::RefCell<FxHashMap<BlockStateId, CachedBlockStateModel>>,
    fluid_looks: std::cell::RefCell<
        FxHashMap<mod_api::FluidKey, Option<super::native_fluid_render::ResolvedFluidLook>>,
    >,
    /// The mods' declared fluid looks as staged for this geometry's pack: taken when the
    /// geometry is built for the pack being published, so drawing never reads the global
    /// store a later reload is staging into.
    published_fluid_looks:
        std::collections::BTreeMap<String, horizon_mod_package::content::FluidLook>,
    /// Fluid box visuals resolved on first draw in this resource generation, indexed by fluid slot.
    fluid_box_visuals: std::cell::RefCell<
        Vec<Option<Result<super::native_fluid_render::FluidBoxVisual, mod_api::FluidBoxError>>>,
    >,
}

/// Metadata for a resolved model slot (standalone or block state) and its local culling box.
pub(super) struct InstanceSlot {
    pub translucent: bool,
    pub block_state: bool,
    pub bounds: [[f32; 3]; 2],
}

fn baked_face_bounds(faces: &[horizon_client::models::catalog::BakedFace]) -> [[f32; 3]; 2] {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for face in faces {
        for pos in face.quad.positions {
            for axis in 0..3 {
                min[axis] = min[axis].min(pos[axis]);
                max[axis] = max[axis].max(pos[axis]);
            }
        }
    }
    if min[0].is_finite() {
        [min, max]
    } else {
        [[0.0; 3], [0.0; 3]]
    }
}

fn face_bounds(faces: &[super::minecarts::PreparedModelFace]) -> [[f32; 3]; 2] {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for face in faces {
        for pos in face.positions() {
            for axis in 0..3 {
                min[axis] = min[axis].min(pos[axis]);
                max[axis] = max[axis].max(pos[axis]);
            }
        }
    }
    if min[0].is_finite() {
        [min, max]
    } else {
        [[0.0; 3], [0.0; 3]]
    }
}

impl StandaloneGeometry {
    pub(super) fn new(pack: &super::PackResources, gui: &super::UiResources) -> Self {
        let catalog = &pack.render.model_catalog;
        let mut slots = Vec::new();
        let mut translucent = Vec::new();
        let mut bounds = Vec::new();
        for slot in catalog.standalone_slots() {
            let index = slot as usize;
            if slots.len() <= index {
                slots.resize_with(index + 1, || None);
                translucent.resize(index + 1, false);
                bounds.resize(index + 1, [[0.0; 3], [0.0; 3]]);
            }

            let model = catalog.model_by_slot(slot).expect("standalone slot exists");
            let prepared: Vec<_> = model
                .faces
                .iter()
                .filter_map(|face| {
                    let sprite = pack
                        .layer_names
                        .get(&face.layer)
                        .and_then(|name| gui.atlas.sprites.get(name))?;
                    Some(super::minecarts::PreparedModelFace::new(
                        &face.quad, *sprite,
                    ))
                })
                .collect();
            translucent[index] = model.faces.iter().any(|face| face.translucent);
            bounds[index] = face_bounds(&prepared);
            slots[index] = Some(prepared);
        }
        Self {
            generation: pack.render.generation,
            slots,
            translucent,
            bounds,
            block_states: std::cell::RefCell::new(FxHashMap::default()),
            fluid_looks: std::cell::RefCell::new(FxHashMap::default()),
            published_fluid_looks: horizon_client::mod_content::fluid_looks_snapshot(),
            fluid_box_visuals: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// Cached still-fluid box visual for `slot` in this resource generation, resolving on first
    /// draw so a resource reload resolves each look anew.
    pub(super) fn fluid_box_visual(
        &self,
        slot: u32,
        resolve: impl FnOnce() -> Result<
            super::native_fluid_render::FluidBoxVisual,
            mod_api::FluidBoxError,
        >,
    ) -> Result<super::native_fluid_render::FluidBoxVisual, mod_api::FluidBoxError> {
        let index = slot as usize;
        if let Some(Some(cached)) = self.fluid_box_visuals.borrow().get(index).copied() {
            return cached;
        }
        let resolved = resolve();
        let mut table = self.fluid_box_visuals.borrow_mut();
        if table.len() <= index {
            table.resize(index + 1, None);
        }
        table[index] = Some(resolved);
        resolved
    }

    /// How the fluid `id` looks in this geometry's published generation, when a mod
    /// declares it there.
    pub(super) fn published_fluid_look(
        &self,
        id: &str,
    ) -> Option<horizon_mod_package::content::FluidLook> {
        self.published_fluid_looks.get(id).cloned()
    }

    pub(super) fn with_fluid_look<R>(
        &self,
        key: mod_api::FluidKey,
        resolve: impl FnOnce() -> Option<super::native_fluid_render::ResolvedFluidLook>,
        read: impl FnOnce(Option<&super::native_fluid_render::ResolvedFluidLook>) -> R,
    ) -> R {
        let mut cache = self.fluid_looks.borrow_mut();
        let entry = cache.entry(key).or_insert_with(resolve);
        read(entry.as_ref())
    }

    pub(super) fn instance_slot(&self, slot: u32) -> Option<InstanceSlot> {
        if let Some(state) = block_state_from_slot(slot) {
            let cache = self.block_states.borrow();
            let cached = cache.get(&state)?;
            return Some(InstanceSlot {
                translucent: cached.translucent,
                block_state: true,
                bounds: cached.bounds,
            });
        }
        let index = slot as usize;
        self.slots.get(index)?.is_some().then_some(InstanceSlot {
            translucent: self.translucent[index],
            block_state: false,
            bounds: self.bounds[index],
        })
    }

    pub(super) fn with_block_state_faces<R>(
        &self,
        state: BlockStateId,
        f: impl FnOnce(&[horizon_client::models::catalog::BakedFace]) -> R,
    ) -> Option<R> {
        let cache = self.block_states.borrow();
        let cached = cache.get(&state)?;
        Some(f(&cached.faces))
    }

    pub(super) fn faces(&self, slot: u32) -> Option<&[super::minecarts::PreparedModelFace]> {
        self.slots.get(slot as usize)?.as_deref()
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Vertices and per-slot index ranges for the generation's GPU buffer.
    pub(super) fn prepared_upload(
        &self,
    ) -> (
        Vec<horizon_client::gfx::PreparedModelVertex>,
        Vec<Option<(u32, u32)>>,
    ) {
        let mut vertices = Vec::new();
        let mut ranges = Vec::new();
        for slot in &self.slots {
            let Some(faces) = slot else {
                ranges.push(None);
                continue;
            };
            let index_start = vertices.len() as u32 / 4 * 6;
            for face in faces {
                for corner in 0..4 {
                    vertices.push(face.gpu_vertex(corner));
                }
            }
            let index_count = vertices.len() as u32 / 4 * 6 - index_start;
            ranges.push((index_count > 0).then_some((index_start, index_count)));
        }
        (vertices, ranges)
    }
}

/// `BlockEntityRenderer.getViewDistance`'s default, in blocks.
const VIEW_DISTANCE: f64 = 64.0;

/// Each mod block entity's view distance (`BlockEntityRenderer.getViewDistance`), by block
/// state, as the parts answered `native_block_entity_view_distance` once for each mod block;
/// states with none keep [`VIEW_DISTANCE`]. `furthest` is how far block entities are gathered.
pub(super) struct ViewDistances {
    by_state: FxHashMap<u32, f64>,
    furthest: f64,
}

impl ViewDistances {
    /// The distances of the block states `states` (id, block): `ask` is asked once for each
    /// mod block, never for vanilla's, and an answer that isn't finite and above 0 keeps
    /// [`VIEW_DISTANCE`].
    fn of_states<'a>(
        states: impl Iterator<Item = (u32, &'a str)>,
        mut ask: impl FnMut(&str) -> f64,
    ) -> Self {
        let mut by_block: FxHashMap<&str, f64> = FxHashMap::default();
        let mut by_state = FxHashMap::default();
        for (state, block) in states {
            if block.starts_with("minecraft:") {
                continue;
            }
            let distance = *by_block.entry(block).or_insert_with(|| {
                let distance = ask(block);
                if distance.is_finite() && distance > 0.0 {
                    distance
                } else {
                    VIEW_DISTANCE
                }
            });
            if distance != VIEW_DISTANCE {
                by_state.insert(state, distance);
            }
        }
        let furthest = by_state.values().copied().fold(VIEW_DISTANCE, f64::max);
        Self { by_state, furthest }
    }
    /// How far the block entity of `state` draws.
    fn of(&self, state: u32) -> f64 {
        self.by_state.get(&state).copied().unwrap_or(VIEW_DISTANCE)
    }
}
/// A mod block entity's bounds until its mod says otherwise: the block with
/// the block of margin Horizon culls vanilla's block entities with.
const DEFAULT_BOUNDS: [f32; 6] = [-1.0, -1.0, -1.0, 2.0, 2.0, 2.0];

/// Whether `bounds` (min then max, in blocks from `origin`, the block's corner
/// relative to the camera) meet the frustum; an infinite bound always does
/// (NeoForge's `INFINITE_EXTENT_AABB`), as does a frame without a frustum.
fn in_frustum(frustum: Option<&impl Cull>, origin: Vec3, bounds: [f32; 6]) -> bool {
    if bounds.iter().any(|b| !b.is_finite()) {
        return true;
    }
    let min = origin + Vec3::new(bounds[0], bounds[1], bounds[2]);
    let max = origin + Vec3::new(bounds[3], bounds[4], bounds[5]);
    frustum.is_none_or(|f| f.intersects(min, max))
}

/// One mod block entity's frame, as `submit` gets it: the render state's
/// partial tick, game time and light, and the pose stack the helpers draw
/// under (`native_draw_quad`, `native_draw_cube`, `native_draw_block`).
// Native mods read and drive it; nothing in Horizon does.
pub struct BlockEntityDraw {
    /// The frame's partial tick, 0 to 1 (`BlockEntityRenderState`).
    partial: f32,
    /// The pose of the entity this draw belongs to, if any
    /// (`BlockEntityDrawContext::entity_transform`).
    entity_transform: Option<mod_api::EntityTransform>,
    /// The level's game time, for animations.
    game_time: i64,
    /// The client's animation clock, in ticks with the partial tick (`spin`):
    /// the ticks its level ran (`TextureManager.tick`'s count), never set back.
    animation: f64,
    /// The light the helpers draw with: the block's own
    /// (`LevelRenderer.getLightCoords`), 16 times sky light in bits 0..8 and
    /// 16 times block light in bits 8..16; set it to light a part otherwise.
    light: u32,
    /// The block drawn, for `native_draw_item`'s owner.
    block: [i32; 3],
    poses: Vec<Mat4>,
    lights: (Vec3, Vec3),
    vertices: Vec<Vertex>,
    kept: bool,
    /// Where each turning part starts in `vertices` (`spin`), and where the
    /// parts standing still start again (`still`, none).
    spins: Vec<(usize, Option<Spin>)>,
    /// World block entities record a prepared copy instead of CPU vertices.
    /// Shader packs, GUI scenes and mobs leave this clear, so the model stays
    /// in the vertex stream those paths and their spans already cover.
    prepared: bool,
    records: Vec<PreparedRecord>,
    /// What is drawn shows the enchanted armour glint (`native_draw_set_glint`).
    glint: bool,
    /// What is drawn is shaded by the way it faces, as an entity's faces are; clear, it is lit
    /// as text is (`native_draw_set_shade`).
    shade: bool,
    /// Quads keep their normals for the shader to light instead of baking
    /// their light into their colour: a nested draw's (`nested`) outer pose
    /// turns them after they are drawn, so baked colour would be lit for the
    /// unturned face.
    shader_lit: bool,
    /// What is drawn is full bright with no directional shading (`native_draw_unlit`).
    unlit: bool,
    /// In an entity layer's draw: the step from its first pose to vanilla's model frame of the
    /// entity (`native_draw_model_frame`). None in every other draw.
    model_frame: Option<Mat4>,
    /// True inside a first-person hand draw (`render_hand`), where `textured_quad` is refused.
    hand: bool,
    /// The pipeline slot `shade_hand` named for this hand's default geometry.
    hand_shade: Option<u32>,
}

struct PreparedRecord {
    at: usize,
    slot: u32,
    generation: u64,
    pose: Mat4,
    tint: u32,
    light: u32,
}

/// Instance tint in the same bytes the CPU vertex colour uses.
pub(super) fn prepared_tint(rgb: u32) -> [f32; 4] {
    horizon_client::hud_layout::multiply(
        u32::MAX,
        horizon_client::mobs::render::abgr(rgb & 0xFF_FFFF),
    )
    .to_le_bytes()
    .map(|byte| byte as f32 / 255.0)
}

/// An Iris pack (`pack_ids`) or one of Horizon's own packs owns the CPU entity stream.
pub(super) fn prepared_route(
    iris_pack: bool,
    native_pack: bool,
    uploaded: Option<u64>,
    generation: u64,
) -> bool {
    !iris_pack && !native_pack && uploaded == Some(generation)
}

pub(super) fn prepared_instance(
    pose: Mat4,
    origin: DVec3,
    camera: DVec3,
    tint: u32,
    light: u32,
) -> horizon_client::gfx::PreparedModelInstance {
    horizon_client::gfx::PreparedModelInstance::new(
        pose,
        origin,
        camera,
        prepared_tint(tint),
        light,
    )
}

/// A part of a block entity's frame that turns by itself (`BlockEntityDraw::spin`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Spin {
    axis: Vec3,
    pivot: Vec3,
    degrees_per_tick: f32,
    phase: f32,
}

impl Spin {
    /// The turn at animation time `time` (ticks with the partial tick), about
    /// the pivot, in the block's coordinates. Counted in f64: a long session
    /// has more ticks than an f32 holds exactly.
    fn turn(&self, time: f64) -> Mat4 {
        let t = time;
        let degrees =
            (t * f64::from(self.degrees_per_tick) + f64::from(self.phase)).rem_euclid(360.0);
        Mat4::from_translation(self.pivot)
            * Mat4::from_quat(Quat::from_axis_angle(
                self.axis,
                (degrees as f32).to_radians(),
            ))
            * Mat4::from_translation(-self.pivot)
    }
}

/// `vertices`, drawn relative to the block, moved to the camera by `origin`
/// and each part of `spins` (starts relative to `vertices`) turned as it is
/// at animation time `time`, onto `out`.
pub(super) fn place_turning(
    vertices: &[Vertex],
    spins: &[(usize, Option<Spin>)],
    time: f64,
    origin: Vec3,
    out: &mut Vec<Vertex>,
) {
    let mut turn: Option<Mat4> = None;
    let mut next = spins.iter().peekable();
    for (i, v) in vertices.iter().enumerate() {
        while let Some((_, spin)) = next.next_if(|(start, _)| *start <= i) {
            turn = spin.map(|s| s.turn(time));
        }
        let mut v = *v;
        if let Some(m) = turn {
            v.pos = m.transform_point3(Vec3::from_array(v.pos)).to_array();
            // An unshaded face (`w` 0, `shade_from`) keeps its normal for a shader pack: it
            // turns too.
            if gfx::is_native_terrain(v.layer) {
                if let Some(n) = terrain_model_normal(&v) {
                    let n = m.transform_vector3(n);
                    v.glint_uv = [n.x, n.y];
                    v.normal = n.z.to_ne_bytes().map(|b| b as i8);
                }
            } else if v.normal[..3] != [0; 3] {
                let n = Vec3::new(
                    f32::from(v.normal[0]),
                    f32::from(v.normal[1]),
                    f32::from(v.normal[2]),
                );
                let n = m.transform_vector3(n);
                v.normal = [
                    n.x.round().clamp(-127.0, 127.0) as i8,
                    n.y.round().clamp(-127.0, 127.0) as i8,
                    n.z.round().clamp(-127.0, 127.0) as i8,
                    v.normal[3],
                ];
            }
        }
        v.pos = (Vec3::from_array(v.pos) + origin).to_array();
        out.push(v);
    }
}

/// The normal a `terrain_model` vertex is lit by, which it keeps as floats in fields other
/// vertices use otherwise (`draw_model`). `None` for an unshaded one, a fluid, and any other
/// vertex.
pub(super) fn terrain_model_normal(v: &Vertex) -> Option<Vec3> {
    if !gfx::is_native_terrain(v.layer) || v.layer & 0xFFFF == gfx::FLUID_OVERLAY {
        return None;
    }
    let z = f32::from_ne_bytes(v.normal.map(|b| b as u8));
    let normal = Vec3::new(v.glint_uv[0], v.glint_uv[1], z);
    (normal != Vec3::ZERO).then_some(normal)
}

/// `v` moved by `pose`: its position, and its normal turned by `normals`
/// (the pose's inverse transpose, so a nonuniform scale keeps it across the
/// face) and made unit again when it has one.
fn posed_vertex(mut v: Vertex, pose: Mat4, normals: Mat3) -> Vertex {
    v.pos = pose.transform_point3(Vec3::from_array(v.pos)).to_array();
    if v.normal[..3] != [0; 3] {
        let n = Vec3::new(
            f32::from(v.normal[0]),
            f32::from(v.normal[1]),
            f32::from(v.normal[2]),
        );
        let n = (normals * n).normalize_or_zero() * 127.0;
        v.normal = [
            n.x.round().clamp(-127.0, 127.0) as i8,
            n.y.round().clamp(-127.0, 127.0) as i8,
            n.z.round().clamp(-127.0, 127.0) as i8,
            v.normal[3],
        ];
    }
    v
}

thread_local! {
    /// Whether a block entity is being drawn inside another frame now
    /// (`native_draw_block_entity`).
    static NESTED_BLOCK_ENTITY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The one block entity drawn inside another frame: while it lives, another
/// such draw is refused, so a block entity that draws itself ends.
struct NestedBlockEntity;

impl NestedBlockEntity {
    fn enter() -> Option<Self> {
        (!NESTED_BLOCK_ENTITY.replace(true)).then(|| Self)
    }
}

impl Drop for NestedBlockEntity {
    fn drop(&mut self) {
        NESTED_BLOCK_ENTITY.set(false);
    }
}

#[allow(dead_code)]
impl BlockEntityDraw {
    /// A frame drawn from `pose` (relative to the camera), lit by `light` and
    /// `lights`, adding to `vertices`; `block` is where `native_draw_item`'s
    /// owner stands. A mob's frame (`native_render_living_pre`) is made this way.
    pub(super) fn posed(
        partial: f32,
        game_time: i64,
        light: u32,
        block: [i32; 3],
        pose: Mat4,
        lights: (Vec3, Vec3),
        vertices: Vec<Vertex>,
    ) -> Self {
        Self {
            partial,
            entity_transform: None,
            game_time,
            animation: 0.0,
            light,
            block,
            poses: vec![pose],
            lights,
            vertices,
            kept: false,
            spins: Vec::new(),
            prepared: false,
            records: Vec::new(),
            glint: false,
            shade: true,
            shader_lit: false,
            unlit: false,
            model_frame: None,
            hand: false,
            hand_shade: None,
        }
    }

    /// The pipeline slot `shade_hand` named for this hand's default geometry, if any.
    pub(super) fn hand_shade(&self) -> Option<u32> {
        self.hand_shade
    }

    /// Marks this draw as a first-person hand draw (`render_hand`).
    pub(super) fn for_hand(mut self) -> Self {
        self.hand = true;
        self
    }

    #[cfg(test)]
    pub(super) fn vertices_len(&self) -> usize {
        self.vertices.len()
    }

    #[cfg(test)]
    pub(super) fn test_dynamic_textured_quad(
        &mut self,
        kind: horizon_client::hud::dynamic_textures::DynamicRenderTypeKind,
        handle: u32,
        corners: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        tint: u32,
    ) -> bool {
        self.dynamic_textured_quad(kind, handle, corners, uv, tint)
    }

    #[cfg(test)]
    pub(super) fn test_set_unlit(&mut self, on: bool) {
        self.unlit = on;
    }

    /// This frame on the client's animation clock (`Game::animation_time`),
    /// which turns its `spin` parts and `animation_time` reads.
    pub(super) fn animated(mut self, time: f64) -> Self {
        self.animation = time;
        self
    }
    /// Quads keep their normals for the shader when another pose turns this draw afterwards.
    pub(super) fn lit_after(mut self, posed_later: bool) -> Self {
        self.shader_lit |= posed_later;
        self
    }
    /// The pose of the entity this draw belongs to, for
    /// `BlockEntityDrawContext::entity_transform`.
    pub(super) fn with_entity_transform(
        mut self,
        entity_transform: Option<mod_api::EntityTransform>,
    ) -> Self {
        self.entity_transform = entity_transform;
        self
    }
    /// An entity layer's frame: `step` takes its first pose to vanilla's model frame of the
    /// entity, for `native_draw_model_frame`.
    pub(super) fn with_model_frame(mut self, step: Option<Mat4>) -> Self {
        self.model_frame = step;
        self
    }
    /// Multiplies the current pose by the step to the entity's model frame (`with_model_frame`):
    /// true. False, with the pose unchanged, when this draw has none.
    fn model_frame(&mut self) -> bool {
        match self.model_frame {
            Some(step) => {
                self.apply(step);
                true
            }
            None => false,
        }
    }
    /// The frame's time on the animation clock (`native_draw_animation_time`).
    pub(super) fn animation(&self) -> f64 {
        self.animation
    }

    fn spinning(&self) -> bool {
        self.spins.last().is_some_and(|(_, spin)| spin.is_some())
    }

    /// Record a prepared copy at the current vertex, unless this draw is CPU-only, spinning,
    /// glinting, unlit or unshaded. Prepared copies are shaded by their normals.
    fn defer_model(&mut self, slot: u32, generation: u64, tint: u32) -> bool {
        if !self.prepared || self.spinning() || self.glint || self.unlit || !self.shade {
            return false;
        }
        self.records.push(PreparedRecord {
            at: self.vertices.len(),
            slot,
            generation,
            pose: self.pose(),
            tint,
            light: self.light,
        });
        true
    }

    fn bake_recorded(&mut self, slots: &[Option<Vec<super::minecarts::PreparedModelFace>>]) {
        while let Some(record) = self.records.pop() {
            let Some(faces) = slots.get(record.slot as usize).and_then(Option::as_deref) else {
                continue;
            };
            let mut extra = Vec::new();
            super::minecarts::emit_model_faces(
                faces.iter().copied().map(|face| (face, record.light)),
                record.pose,
                true,
                |index| (index >= 0).then_some(record.tint & 0xFF_FFFF),
                &mut extra,
            );
            super::minecarts::scale_tint_alpha(&mut extra, faces, record.tint);
            let count = extra.len();
            for (at, _) in &mut self.spins {
                if *at >= record.at {
                    *at += count;
                }
            }
            self.vertices.splice(record.at..record.at, extra);
        }
    }

    fn push_instances(
        &mut self,
        origin: DVec3,
        camera: DVec3,
        out: &mut Vec<horizon_client::gfx::PreparedModelDraw>,
    ) {
        out.extend(
            self.records
                .drain(..)
                .map(|record| horizon_client::gfx::PreparedModelDraw {
                    cpu_vertices: record.at as u32,
                    generation: record.generation,
                    slot: record.slot,
                    instance: {
                        let mut instance = prepared_instance(
                            record.pose,
                            origin,
                            camera,
                            record.tint,
                            record.light,
                        );
                        instance.tint[3] = (record.tint >> 24) as f32 / 255.0;
                        instance
                    },
                }),
        );
    }
    /// The vertices drawn, with those it was made with first.
    pub(super) fn into_vertices(mut self) -> Vec<Vertex> {
        super::draw_boundary::truncate(&mut self.vertices, super::draw_boundary::MAX_DRAW_VERTICES);
        self.vertices
    }
    /// The vertices drawn and where its turning parts start in them (`spin`).
    pub(super) fn into_turning(mut self) -> (Vec<Vertex>, Vec<(usize, Option<Spin>)>) {
        super::draw_boundary::truncate(&mut self.vertices, super::draw_boundary::MAX_DRAW_VERTICES);
        self.spins.retain(|(at, _)| *at <= self.vertices.len());
        (self.vertices, self.spins)
    }
    /// `PoseStack.pushPose`: `pop` comes back to the pose as it is now.
    pub(super) fn push(&mut self) {
        let pose = self.pose();
        self.poses.push(pose);
    }
    /// `PoseStack.popPose`; the block's own pose is never popped.
    pub(super) fn pop(&mut self) {
        if self.poses.len() > 1 {
            self.poses.pop();
        }
    }
    /// Moves what is drawn next by `by`, in blocks.
    fn translate(&mut self, by: [f32; 3]) {
        self.apply(Mat4::from_translation(Vec3::from_array(by)));
    }
    /// Turns what is drawn next by `degrees` about `axis` (counterclockwise
    /// seen from the axis' positive end, as `Axis.rotationDegrees`) through
    /// `pivot`, in blocks from the pose's origin: `[0.5; 3]` is the block's centre.
    fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, pivot: [f32; 3]) {
        let axis = Vec3::from_array(axis).normalize_or(Vec3::Y);
        let pivot = Vec3::from_array(pivot);
        self.apply(
            Mat4::from_translation(pivot)
                * Mat4::from_quat(Quat::from_axis_angle(axis, degrees.to_radians()))
                * Mat4::from_translation(-pivot),
        );
    }
    /// Scales what is drawn next by `by` about the pose's origin.
    fn scale(&mut self, by: [f32; 3]) {
        self.apply(Mat4::from_scale(Vec3::from_array(by)));
    }
    /// Keeps what this call drew: the block is drawn the same again, with neither
    /// `native_block_entity_submit` nor `native_block_entity_render_bounding_box` called, until its
    /// dimension, state, block entity (what the server sent), light, font glyph cache, or resource
    /// packs/renderer atlas change, the world is left, or it goes undrawn for `KEPT_FOR` (100) game
    /// ticks (or game time jumps backwards) and is swept. Call it only when what you drew reads
    /// none of `partial`, `game_time`, the blocks around it or anything else of yours, and moves
    /// nothing by itself but through `spin`: an idle machine, or a shaft turning at a steady speed,
    /// not one whose speed changes from frame to frame. Kept geometry stands still: an enchanted
    /// item's glint, and an item drawn with `native_draw_item` whose model reads the time (a clock,
    /// a compass), stop where they were.
    fn keep(&mut self) {
        self.kept = true;
    }
    /// What is drawn next turns by itself: `degrees_per_tick` degrees each
    /// tick of this client's animation clock (`animation`; a shaft at `rpm`
    /// turns `rpm * 0.3`, as Create's do), about `axis` through `pivot`, both
    /// in blocks from the block's corner whatever the pose, counterclockwise
    /// seen from the axis' positive end. The angle is `animation *
    /// degrees_per_tick + phase`. The clock is the client's own
    /// (`Game::animation_time`), not the game time, which a server's time
    /// updates set back: so a part turns smoothly. Draw the part at rest; the
    /// game turns it each frame. With `keep` it goes on turning with no call
    /// of `native_block_entity_submit` until what it was drawn with changes.
    /// With a new speed, pass `old_angle - animation * new_speed` as the
    /// phase, or it jumps. Quads drawn while it is active are lit where they
    /// turn to (`quad`). Until `still` or the next `spin`. A block entity's
    /// frame only: a mob's (`native_render_living_pre`) draws it at rest. API
    /// @API:spinning_geometry@.
    pub fn spin(&mut self, axis: [f32; 3], pivot: [f32; 3], degrees_per_tick: f32, phase: f32) {
        let spin = Spin {
            axis: Vec3::from_array(axis).normalize_or(Vec3::Y),
            pivot: Vec3::from_array(pivot),
            degrees_per_tick: if degrees_per_tick.is_finite() {
                degrees_per_tick
            } else {
                0.0
            },
            phase: if phase.is_finite() { phase } else { 0.0 },
        };
        self.spins.push((self.vertices.len(), Some(spin)));
    }
    /// What is drawn next stands still again, after `spin`.
    /// API @API:spinning_geometry@.
    pub fn still(&mut self) {
        self.spins.push((self.vertices.len(), None));
    }
    pub(super) fn apply(&mut self, m: Mat4) {
        if let Some(pose) = self.poses.last_mut() {
            *pose *= m;
        }
    }
    pub(super) fn pose(&self) -> Mat4 {
        self.poses.last().copied().unwrap_or(Mat4::IDENTITY)
    }
    /// A frame for a block entity drawn inside this one
    /// (`native_draw_block_entity`): this frame's clocks, light and block, at
    /// the block's corner with no pose, CPU vertices only.
    fn nested(&self) -> Self {
        let mut inner = Self::posed(
            self.partial,
            self.game_time,
            self.light,
            self.block,
            Mat4::IDENTITY,
            self.lights,
            Vec::new(),
        )
        .animated(self.animation);
        // The outer frame's glint is this frame's starting glint, as a direct
        // draw's would be: the helpers that glint (quad, cube, block, model)
        // mark their own vertices, so text, item and fluid overlays keep
        // theirs. Its quads keep their normals (`shader_lit`): this frame's
        // pose turns them afterwards.
        inner.glint = self.glint;
        inner.shader_lit = true;
        inner
    }
    /// Adds `vertices`, drawn at the block's corner with no pose, under the
    /// current pose: positions moved, normals turned with them, and a quad
    /// that is not finite under the pose left out. How many were added.
    fn append_posed(&mut self, vertices: &[Vertex]) -> usize {
        let pose = self.pose();
        // Normals take the inverse transpose, so a nonuniform scale keeps
        // them across their faces; a singular pose has none and falls back
        // to the pose itself, as rotations and uniform scales are unchanged
        // by either.
        let linear = Mat3::from_mat4(pose);
        let inverse_transpose = linear.inverse().transpose();
        let normals = if inverse_transpose.is_finite() {
            inverse_transpose
        } else {
            linear
        };
        let room = super::draw_boundary::MAX_DRAW_VERTICES.saturating_sub(self.vertices.len());
        // whole quads only
        let take = vertices.len().min(room) / 4 * 4;
        let start = self.vertices.len();
        for quad in vertices[..take].as_chunks::<4>().0 {
            let posed: [Vertex; 4] = std::array::from_fn(|i| posed_vertex(quad[i], pose, normals));
            if posed.iter().all(|v| v.pos.iter().all(|c| c.is_finite())) {
                self.vertices.extend(posed);
            }
        }
        self.vertices.len() - start
    }
    /// Adds a mob's `vertices`, drawn around its feet, under the current pose
    /// (`native_draw_living`). Refused, with nothing added, when they don't all fit or that pose
    /// takes some of them out of all numbers.
    pub(super) fn append_living(&mut self, vertices: &[Vertex]) -> Result<(), LivingDrawError> {
        let room = super::draw_boundary::MAX_DRAW_VERTICES.saturating_sub(self.vertices.len());
        if vertices.len() > room {
            return Err(LivingDrawError::CapacityExceeded);
        }
        let start = self.vertices.len();
        if self.append_posed(vertices) < vertices.len() {
            self.vertices.truncate(start);
            return Err(LivingDrawError::BadPose);
        }
        self.shade_from(start);
        self.unlit_from(start);
        Ok(())
    }
    pub(super) fn vertices_mut(&mut self) -> &mut Vec<Vertex> {
        &mut self.vertices
    }
    /// The light the helpers draw with (`native_draw_light`).
    pub(super) fn light(&self) -> u32 {
        self.light
    }
    /// The vertices from `start` on show the enchanted armour glint when it is on
    /// (`native_draw_set_glint`): `ARMOR_GLINT` at their own texture coordinates, as
    /// `armorCutoutNoCullGlint` draws over a model on its atlas.
    pub(super) fn glint_from(&mut self, start: usize) {
        self.model_overlay_from(start, false);
    }
    /// Only the faces just submitted get this draw's overlay. Both effects share the low
    /// 16 bits, so a glinting model needs the hurt variant of the armour glint.
    pub(super) fn model_overlay_from(&mut self, start: usize, hurt: bool) {
        let overlay = match (hurt, self.glint) {
            (false, false) => return,
            (true, false) => horizon_client::overlay::living(0.0, true),
            (false, true) => horizon_client::mobs::render::ARMOR_GLINT,
            (true, true) => horizon_client::overlay::HURT_ARMOR_GLINT,
        };
        for v in self.vertices.iter_mut().skip(start) {
            v.layer = (v.layer & !0xFFFF) | overlay;
            if self.glint {
                v.glint_uv = v.uv;
            }
        }
    }
    /// The vertices from `start` on are lit as text is when shading is off
    /// (`native_draw_set_shade`): a normal the entity shader shades by (`normal.w` of magnitude
    /// 64 or more) no longer shades, and a face culled from behind stays culled (`w` 1). The
    /// normal itself stays, for a shader pack's lighting.
    fn shade_from(&mut self, start: usize) {
        if self.shade || self.unlit {
            return;
        }
        for v in self.vertices.iter_mut().skip(start) {
            v.normal[3] = match v.normal[3] {
                // -126 shades and culls (`entityCutoutCull`); -127 and 127 shade both sides.
                -126..=-64 => 1,
                64..=127 | -128..=-127 => 0,
                w => w,
            };
        }
    }
    /// The vertices from `start` on are full bright with no directional shading when unlit is on
    /// (`native_draw_unlit`), as vanilla's `eyes` render type draws (`EMISSIVE`,
    /// `NO_CARDINAL_LIGHTING`): full light, and a normal the shader shades by is dropped, so the
    /// colour is the tint alone. A face's back-culling mark stays: a baked one (a small `w`) as
    /// it is, and a shaded culled face (`SHADED_CULL_W`: the decorated pot, the bat) becomes the
    /// baked `CULL_BACK`, which culls without shading.
    fn unlit_from(&mut self, start: usize) {
        if !self.unlit {
            return;
        }
        for v in self.vertices.iter_mut().skip(start) {
            v.light = horizon_client::mobs::render::FULL_BRIGHT;
            if v.normal[3] == horizon_client::mesher::SHADED_CULL_W {
                v.normal = horizon_client::mesher::CULL_BACK;
            } else if v.normal[3].unsigned_abs() >= 64 {
                v.normal = [0; 4];
            }
        }
    }
    /// A quad of `corners` (blocks, under the pose) with unit UVs, shaded as
    /// vanilla's block entity models are (`Lighting`'s two lights), or by none when unlit.
    pub(super) fn quad(
        &mut self,
        corners: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        sprite: Rect,
        tint: u32,
    ) {
        let pose = self.pose();
        let at = corners.map(|c| pose.transform_point3(Vec3::from_array(c)));
        if !super::draw_boundary::quad_allowed(
            at.map(|p| p.to_array()),
            uv,
            self.vertices.len(),
            super::draw_boundary::MAX_DRAW_VERTICES,
        ) {
            return;
        }
        let normal = (at[1] - at[0]).cross(at[2] - at[0]).normalize_or_zero();
        let normal = if normal == Vec3::ZERO {
            (at[2] - at[1]).cross(at[3] - at[1]).normalize_or(Vec3::Y)
        } else {
            normal
        };
        // A turning part is lit where it turns to (`place_turning` turns the
        // normal, the shader lights it, as `draw_block`'s faces are lit), and
        // so is a nested draw's (`shader_lit`): the outer pose turns its
        // normals afterwards. A part standing still keeps its light in its
        // colour.
        let light = if self.unlit {
            horizon_client::mobs::render::FULL_BRIGHT
        } else {
            self.light
        };
        let (color, normal) = if self.unlit {
            (shaded(tint, 1.0), [0; 4])
        } else if self.spinning() || self.shader_lit {
            let n = (normal * 127.0).round();
            (
                shaded(tint, 1.0),
                [
                    n.x as i8,
                    n.y as i8,
                    n.z as i8,
                    if self.shade { 127 } else { 0 },
                ],
            )
        } else if !self.shade {
            (shaded(tint, 1.0), [0; 4])
        } else {
            (shaded(tint, diffuse(normal, self.lights)), [0; 4])
        };
        for (p, uv) in at.into_iter().zip(uv) {
            self.vertices.push(Vertex {
                pos: p.to_array(),
                uv: [
                    sprite.u0 + (sprite.u1 - sprite.u0) * uv[0],
                    sprite.v0 + (sprite.v1 - sprite.v0) * uv[1],
                ],
                layer: 0,
                color,
                light,
                normal,
                glint_uv: [0.0, 0.0],
            });
        }
    }

    /// Draws a unit-UV quad sampling a live standalone dynamic GPU texture `handle` under `kind`.
    fn dynamic_textured_quad(
        &mut self,
        kind: horizon_client::hud::dynamic_textures::DynamicRenderTypeKind,
        handle: u32,
        corners: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        tint: u32,
    ) -> bool {
        if self.hand {
            return false;
        }
        if corners.iter().any(|c| c.iter().any(|v| !v.is_finite()))
            || uv.iter().any(|u| u.iter().any(|v| !v.is_finite()))
        {
            return false;
        }
        let pose = self.pose();
        let at = corners.map(|c| pose.transform_point3(Vec3::from_array(c)));
        if !super::draw_boundary::quad_allowed(
            at.map(|p| p.to_array()),
            uv,
            self.vertices.len(),
            super::draw_boundary::MAX_DRAW_VERTICES,
        ) {
            return false;
        }
        let normal = (at[1] - at[0]).cross(at[2] - at[0]).normalize_or_zero();
        let normal = if normal == Vec3::ZERO {
            (at[2] - at[1]).cross(at[3] - at[1]).normalize_or(Vec3::Y)
        } else {
            normal
        };
        let light = if self.unlit {
            horizon_client::mobs::render::FULL_BRIGHT
        } else {
            self.light
        };
        let (color, mut normal_bytes) = if self.unlit {
            (shaded(tint, 1.0), [0; 4])
        } else if self.spinning() || self.shader_lit {
            let n = (normal * 127.0).round();
            (shaded(tint, 1.0), [n.x as i8, n.y as i8, n.z as i8, 127])
        } else {
            (shaded(tint, diffuse(normal, self.lights)), [0; 4])
        };
        let layer = match kind {
            horizon_client::hud::dynamic_textures::DynamicRenderTypeKind::EntitySolid
            | horizon_client::hud::dynamic_textures::DynamicRenderTypeKind::EntityCutout => {
                normal_bytes = horizon_client::mesher::cull_back(normal_bytes);
                horizon_client::gfx::DYNAMIC_OPAQUE_OVERLAY
            }
            horizon_client::hud::dynamic_textures::DynamicRenderTypeKind::EntityTranslucent => {
                horizon_client::gfx::DYNAMIC_TRANSLUCENT_OVERLAY
            }
        };
        let glint_uv = horizon_client::gfx::encode_dynamic_texture_handle(handle);
        for (p, uv) in at.into_iter().zip(uv) {
            self.vertices.push(Vertex {
                pos: p.to_array(),
                uv,
                layer,
                color,
                light,
                normal: normal_bytes,
                glint_uv,
            });
        }
        true
    }
}

/// 0xRRGGBB `tint` times `brightness`, as an opaque vertex colour.
fn shaded(tint: u32, brightness: f32) -> u32 {
    let c = |shift: u32| (((tint >> shift) & 255) as f32 * brightness) as u32;
    0xFF00_0000 | c(0) << 16 | c(8) << 8 | c(16)
}

// Kept mod block-entity geometry cache and per-frame block-entity collection.

/// Game ticks kept geometry stays after it was last drawn, as signs' text.
const KEPT_FOR: i64 = 100;

/// What kept geometry was drawn with besides its block entity: drawn again
/// when any of it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeptKey {
    dim: Dim,
    state: u32,
    light: u32,
    /// `Font::epoch` when it was drawn: a cache reset moves glyphs in the
    /// atlas, so text a mod kept (`native_draw_text`) is drawn again, as a
    /// sign's kept text is.
    glyphs: u64,
}

struct KeptEntry {
    key: KeptKey,
    /// Of the block entity it was drawn from: equal, nothing changed it.
    revision: ModRevision,
    bounds: [f32; 6],
    /// Game time it was last drawn.
    used: i64,
    /// Relative to the block's corner.
    vertices: Vec<Vertex>,
    /// Its turning parts (`BlockEntityDraw::spin`), from the start of `vertices`.
    spins: Vec<(usize, Option<Spin>)>,
}

/// Geometry mods kept (`BlockEntityDraw::keep`), by position. As
/// `SignTexts` keeps a sign's text, it is kept relative to the block and
/// moved to the camera each frame.
#[derive(Default)]
pub(super) struct KeptGeometry {
    entries: FxHashMap<[i32; 3], KeptEntry>,
    /// Game time of the last sweep of what is out of view.
    swept: i64,
}

impl KeptGeometry {
    /// Drops what was not drawn for `KEPT_FOR` ticks, once every `KEPT_FOR`.
    fn sweep(&mut self, now: i64) {
        if (now - self.swept).abs() >= KEPT_FOR {
            self.swept = now;
            self.entries
                .retain(|_, e| (now - KEPT_FOR..=now).contains(&e.used));
        }
    }
    /// What is kept at `pos` when it was drawn with `key` and its block
    /// entity at `revision`, marked drawn at `now`.
    fn get(
        &mut self,
        pos: [i32; 3],
        key: KeptKey,
        revision: ModRevision,
        now: i64,
    ) -> Option<&KeptEntry> {
        let entry = self
            .entries
            .get_mut(&pos)
            .filter(|e| e.key == key && e.revision == revision)?;
        entry.used = now;
        Some(entry)
    }
    fn keep(
        &mut self,
        pos: [i32; 3],
        key: KeptKey,
        revision: ModRevision,
        bounds: [f32; 6],
        vertices: &[Vertex],
        spins: Vec<(usize, Option<Spin>)>,
        now: i64,
    ) {
        let mut kept = self
            .entries
            .remove(&pos)
            .map_or_else(Vec::new, |e| e.vertices);
        kept.clear();
        kept.extend_from_slice(vertices);
        self.entries.insert(
            pos,
            KeptEntry {
                key,
                revision,
                bounds,
                used: now,
                vertices: kept,
                spins,
            },
        );
    }
    fn forget(&mut self, pos: [i32; 3]) {
        self.entries.remove(&pos);
    }
    /// Whether anything is kept at `pos`, whatever it was drawn with: enough to say the block
    /// still draws (its kept entry is then matched on its key, as before).
    fn contains(&self, pos: [i32; 3]) -> bool {
        self.entries.contains_key(&pos)
    }
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// Forgets everything: the atlas's sprites moved.
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

impl Game<'_> {
    /// The mod block entities within view distance of `camera` whose block's
    /// template has none, which the mesher's block entity lists (made from
    /// the template) leave out: where they are and their block's state, for
    /// `mod_block_entity_geometry`. From the per-chunk list of
    /// `BlockEntities::mods_near`, not a scan of every block entity.
    /// The client's animation clock, in ticks: the ticks its level has run
    /// (`texture_ticks`, `TextureManager.tick`'s count) and the level's partial
    /// tick (`Clock::fraction`, held while frozen), never the camera's, which
    /// runs on in a frozen level and would turn parts back as it wraps.
    /// Pausing and `/tick freeze` hold it and `SetTime` never sets it back, so a
    /// `spin` part turns smoothly whatever the server's clock does; each client
    /// counts from its own start.
    pub(super) fn animation_time(&self) -> f64 {
        self.texture_ticks as f64 + self.clock.fraction()
    }
    pub(super) fn untemplated_mod_block_entities(&self, camera: DVec3) -> Vec<([i32; 3], u32)> {
        // No part draws any mod block entity and nothing is kept: nothing to collect, and
        // the view distances need not be asked for.
        if !mod_api::__private::has_part_hook(mod_api::HookId::BlockEntitySubmit)
            && self.kept_block_entities.borrow().is_empty()
        {
            return Vec::new();
        }
        let kept = self.kept_block_entities.borrow();
        self.world
            .block_entities
            .mods_near(camera.x, camera.z, self.view_distances().furthest)
            .filter(|p| self.block_entity_column_lit(p.0, p.2))
            .map(|p| ([p.0, p.1, p.2], self.world.block(p.0, p.1, p.2).0))
            .filter(|&(pos, state)| {
                let facts = self.res.facts().get(BlockStateId(state));
                // A block no part draws for is not collected; kept geometry still is.
                !facts.block_entity
                    && (kept.contains(pos)
                        || mod_api::__private::block_entity_listens(
                            mod_api::HookId::BlockEntitySubmit,
                            &facts.name,
                        ))
            })
            .collect()
    }
    /// Whether no vanilla renderer draws the block entity of a block in `state`, so its mod
    /// may (`mod_block_entity_geometry`).
    pub(super) fn leaves_block_entity_to_mods(&self, state: u32) -> bool {
        !self.res.block_entity_render().renders(state)
    }
    /// The mod block entities' view distances: the parts are asked once for each mod block
    /// (`native_block_entity_view_distance`) the first time they're needed, and kept.
    fn view_distances(&self) -> &ViewDistances {
        self.mod_view_distances.get_or_init(|| {
            let registry = &self.pack.assets.registry;
            let states = (0..registry.len() as u32).filter_map(|i| {
                registry
                    .state(BlockStateId(i))
                    .map(|state| (i, state.name.as_str()))
            });
            ViewDistances::of_states(states, |block| {
                let mut distance = VIEW_DISTANCE;
                self.native_block_entity_view_distance(block, &mut distance);
                distance
            })
        })
    }
    /// `native_block_entity_submit` for each of `blocks` (in drawn sections,
    /// drawn by no vanilla renderer) whose block entity is a mod's, closer than
    /// `BlockEntityRenderer.getViewDistance` to the camera (`shouldRender`)
    /// and with its bounds (`native_block_entity_render_bounding_box`) in the
    /// frustum. Entity occlusion culling is for ordinary entities; block
    /// entities use these renderer-provided bounds instead. A block no part draws for
    /// (and with nothing kept) is skipped before any of that work.
    pub(super) fn mod_block_entity_geometry<'a>(
        &self,
        blocks: impl Iterator<Item = &'a ([i32; 3], u32)>,
        camera: DVec3,
        partial: f32,
        out: &mut Vec<Vertex>,
    ) {
        // No part draws any mod block entity and nothing is kept: the whole pass (its
        // distance, cache, bounds and frustum work) has nothing to draw.
        if !mod_api::__private::has_part_hook(mod_api::HookId::BlockEntitySubmit)
            && self.kept_block_entities.borrow().is_empty()
        {
            return;
        }
        let mut draw = BlockEntityDraw {
            partial,
            entity_transform: None,
            game_time: self.world.game_time,
            animation: self.animation_time(),
            light: 0,
            block: [0; 3],
            poses: Vec::new(),
            lights: diffuse_lights(self.nether_lighting()),
            vertices: std::mem::take(out),
            kept: false,
            spins: Vec::new(),
            prepared: prepared_route(
                self.pack_ids.is_some(),
                !self.native_shaders.picked.is_empty(),
                self.renderer
                    .as_ref()
                    .and_then(|renderer| renderer.prepared_generation()),
                self.standalone_geometry.generation(),
            ),
            records: Vec::new(),
            glint: false,
            shade: true,
            shader_lit: false,
            unlit: false,
            model_frame: None,
            hand: false,
            hand_shade: None,
        };
        let now = self.world.game_time;
        let mut kept = self.kept_block_entities.borrow_mut();
        kept.sweep(now);
        let distances = self.view_distances();
        for &(pos, state) in blocks {
            // `block_entity_submit` is scoped by block: parts attached by type are expanded
            // to the type's blocks and there is no wildcard listener, so a block no part
            // draws for skips the distance, kept-cache, bounds and frustum work below.
            // Kept geometry still draws, matched on its key below as before.
            let id = BlockStateId(state);
            let block = &*self.res.facts().get(id).name;
            if !mod_api::__private::block_entity_listens(mod_api::HookId::BlockEntitySubmit, block)
                && !kept.contains(pos)
            {
                continue;
            }
            let corner = DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]));
            // Vec3.closerThan: strictly closer.
            let distance = distances.of(state);
            if (corner + 0.5).distance_squared(camera) >= distance * distance {
                continue;
            }
            let Some(BlockEntity::Mod(entity)) =
                self.world.block_entities.get(&(pos[0], pos[1], pos[2]))
            else {
                continue;
            };
            let origin = (corner - camera).as_vec3();
            let light = vertex_light(self.world.light(pos[0], pos[1], pos[2]));
            let key = KeptKey {
                dim: self.dim,
                state,
                light,
                glyphs: self.gui.atlas.font.epoch(),
            };
            if let Some(entry) = kept.get(pos, key, entity.revision(), now) {
                if in_frustum(self.view_frustum.as_ref(), origin, entry.bounds) {
                    let start = draw.vertices.len();
                    self.mark_block_entity(start, state);
                    if entry.spins.is_empty() {
                        draw.vertices.extend(entry.vertices.iter().map(|v| Vertex {
                            pos: (Vec3::from_array(v.pos) + origin).to_array(),
                            ..*v
                        }));
                    } else {
                        place_turning(
                            &entry.vertices,
                            &entry.spins,
                            draw.animation,
                            origin,
                            &mut draw.vertices,
                        );
                    }
                }
                continue;
            }
            let mut bounds = DEFAULT_BOUNDS;
            self.api_block_entity_render_bounding_box(pos, block, id, entity, &mut bounds);
            if !in_frustum(self.view_frustum.as_ref(), origin, bounds) {
                continue;
            }
            let start = draw.vertices.len();
            self.mark_block_entity(start, state);
            // Drawn relative to the block, then moved to the camera, so what
            // is kept can be moved again.
            draw.block = pos;
            draw.poses.clear();
            draw.poses.push(Mat4::IDENTITY);
            draw.light = light;
            draw.kept = false;
            draw.spins.clear();
            draw.records.clear();
            draw.glint = false;
            draw.shade = true;
            draw.unlit = false;
            self.api_block_entity_submit(pos, block, id, entity, &mut draw);
            self.finish_prepared_draw(&mut draw, corner, camera);
            // The turning parts, from the start of this block's vertices.
            let spins: Vec<(usize, Option<Spin>)> = draw
                .spins
                .drain(..)
                .map(|(at, spin)| (at.saturating_sub(start), spin))
                .collect();
            if draw.kept {
                kept.keep(
                    pos,
                    key,
                    entity.revision(),
                    bounds,
                    &draw.vertices[start..],
                    spins.clone(),
                    now,
                );
            } else {
                kept.forget(pos);
            }
            if spins.is_empty() {
                for v in &mut draw.vertices[start..] {
                    v.pos = (Vec3::from_array(v.pos) + origin).to_array();
                }
            } else {
                let drawn = draw.vertices.split_off(start);
                place_turning(&drawn, &spins, draw.animation, origin, &mut draw.vertices);
            }
        }
        *out = draw.vertices;
    }

    pub(super) fn prepared_copy_room(&self, already: u64, incoming: usize) -> Option<usize> {
        let room = self
            .renderer
            .as_ref()
            .map(|renderer| renderer.prepared_instance_room(already, incoming));
        #[cfg(test)]
        let room = room.or_else(|| horizon_client::gfx::capped_prepared_room(already, incoming));
        room
    }

    /// Keep, spin, or no renderer bakes every copy into the vertex span.
    /// Otherwise copies that fit the instance buffer are staged, and the rest are
    /// baked at their own cut so they stay after the instanced prefix.
    fn finish_prepared_draw(&self, draw: &mut BlockEntityDraw, origin: DVec3, camera: DVec3) {
        if draw.records.is_empty() {
            return;
        }
        if draw.kept || !draw.spins.is_empty() {
            draw.bake_recorded(&self.standalone_geometry.slots);
            return;
        }
        let already = self.prepared_model_draws.borrow().len() as u64;
        let incoming = draw.records.len();
        let Some(room) = self.prepared_copy_room(already, incoming) else {
            draw.bake_recorded(&self.standalone_geometry.slots);
            return;
        };
        if room == 0 {
            draw.bake_recorded(&self.standalone_geometry.slots);
            return;
        }
        let overflow = (room < draw.records.len()).then(|| draw.records.split_off(room));
        draw.push_instances(origin, camera, &mut self.prepared_model_draws.borrow_mut());
        if let Some(overflow) = overflow {
            draw.records = overflow;
            draw.bake_recorded(&self.standalone_geometry.slots);
        }
    }
}

// Native mod `BlockEntityDrawContext` drawing callbacks and model-part helpers.

/// Helpers for drawing mod block entities, kept as stable as the hook points: the
/// methods of `BlockEntityDrawContext`.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    /// `PoseStack.pushPose`: `pop` comes back to the pose as it is now.
    pub(super) fn native_draw_push(&self, draw: &mut BlockEntityDraw) {
        draw.push();
    }
    /// `PoseStack.popPose`; the block's own pose is never popped.
    pub(super) fn native_draw_pop(&self, draw: &mut BlockEntityDraw) {
        draw.pop();
    }
    /// Moves what is drawn next by `by`, in blocks.
    pub(super) fn native_draw_translate(&self, draw: &mut BlockEntityDraw, by: [f32; 3]) {
        draw.translate(by);
    }
    /// Turns what is drawn next by `degrees` about `axis` (counterclockwise
    /// seen from the axis' positive end, as `Axis.rotationDegrees`) through
    /// `pivot`, in blocks from the pose's origin: `[0.5; 3]` is the block's centre.
    pub(super) fn native_draw_rotate_about(
        &self,
        draw: &mut BlockEntityDraw,
        axis: [f32; 3],
        degrees: f32,
        pivot: [f32; 3],
    ) {
        draw.rotate_about(axis, degrees, pivot);
    }
    /// Scales what is drawn next by `by` about the pose's origin.
    pub(super) fn native_draw_scale(&self, draw: &mut BlockEntityDraw, by: [f32; 3]) {
        draw.scale(by);
    }
    /// What is drawn next turns by itself on the animation clock (`BlockEntityDraw::spin`).
    pub(super) fn native_draw_spin(
        &self,
        draw: &mut BlockEntityDraw,
        axis: [f32; 3],
        pivot: [f32; 3],
        degrees_per_tick: f32,
        phase: f32,
    ) {
        draw.spin(axis, pivot, degrees_per_tick, phase);
    }
    /// What is drawn next stands still again, after `spin`.
    pub(super) fn native_draw_still(&self, draw: &mut BlockEntityDraw) {
        draw.still();
    }
    /// Keeps what this call drew, with neither `native_block_entity_submit` nor
    /// `native_block_entity_render_bounding_box` called until its dimension, state, block entity,
    /// light, font glyph cache, or resource packs/renderer atlas change, the world is left, or it
    /// goes undrawn for `KEPT_FOR` (100) game ticks (or game time jumps backwards) and is swept.
    /// Parts marked with `spin` keep turning on the animation clock; other geometry stays as
    /// submitted. Do not bake frame-dependent values into kept vertices: item glint and
    /// time-dependent item models stop where they were; neighboring blocks do not invalidate it.
    pub(super) fn native_draw_keep(&self, draw: &mut BlockEntityDraw) {
        draw.keep();
    }
    /// The frame's partial tick, 0 to 1 (`BlockEntityRenderState`).
    pub(super) fn native_draw_partial(&self, draw: &BlockEntityDraw) -> f32 {
        draw.partial
    }
    /// The pose of the entity being drawn, if any (`BlockEntityDraw::with_entity_transform`).
    pub(super) fn native_draw_entity_transform(
        &self,
        draw: &BlockEntityDraw,
    ) -> Option<mod_api::EntityTransform> {
        draw.entity_transform
    }
    /// The level's game time, for animations.
    pub(super) fn native_draw_game_time(&self, draw: &BlockEntityDraw) -> i64 {
        draw.game_time
    }
    /// The frame on this client's animation clock, in ticks with the partial tick
    /// (`Game::animation_time`): what turns `spin` parts.
    pub(super) fn native_draw_animation_time(&self, draw: &BlockEntityDraw) -> f64 {
        draw.animation
    }
    /// The light the helpers draw with: the block's own
    /// (`LevelRenderer.getLightCoords`), 16 times sky light in bits 0..8 and
    /// 16 times block light in bits 8..16.
    pub(super) fn native_draw_light(&self, draw: &BlockEntityDraw) -> u32 {
        draw.light
    }
    /// Lights what is drawn next with `light` (as `native_draw_light` reads it).
    pub(super) fn native_draw_set_light(&self, draw: &mut BlockEntityDraw, light: u32) {
        draw.light = light;
    }
    /// What is drawn next shows the enchanted armour glint, as an enchanted piece of armour does
    /// (`RenderTypes.armorCutoutNoCullGlint`: `enchanted_glint_armor` scrolling over the quads'
    /// own texture coordinates), until `native_draw_set_glint(false)`: quads, boxes, blocks,
    /// models and model parts, not items (an item's own foil), text, terrain models or fluids.
    pub(super) fn native_draw_set_glint(&self, draw: &mut BlockEntityDraw, glint: bool) {
        draw.glint = glint;
    }
    /// `RenderTypes.text`: what is drawn next is lit by its light and tint alone, as text is, with
    /// no shading by the way it faces, until `native_draw_set_shade(true)`: quads, boxes, blocks,
    /// models and model parts. Text and fluid boxes are never shaded by direction, terrain models
    /// have their own option and items their own lighting.
    pub(super) fn native_draw_shade_hand(
        &self,
        draw: &mut BlockEntityDraw,
        pipeline: mod_api::RenderPipelineRef,
    ) -> Result<(), mod_api::RenderPipelineError> {
        if !draw.hand {
            return Err(mod_api::RenderPipelineError::Invalid);
        }
        draw.hand_shade = Some(self.hand_pipeline_slot(pipeline)?);
        Ok(())
    }

    pub(super) fn native_draw_set_shade(&self, draw: &mut BlockEntityDraw, shade: bool) {
        draw.shade = shade;
    }
    /// What is drawn next is full bright with no directional shading while `on`, until
    /// `native_draw_unlit(false)` or the end of the draw: vanilla's `RenderTypes.eyes`
    /// (`EMISSIVE`, `NO_CARDINAL_LIGHTING`: every face the texture times the tint) and
    /// NeoForge's unlit render types. Quads, boxes, blocks, models, model parts and items, lit
    /// at full light (15 block, 15 sky) whatever `native_draw_light` says; text keeps its own
    /// `glowing`, and terrain models and fluids are unchanged.
    pub(super) fn native_draw_unlit(&self, draw: &mut BlockEntityDraw, on: bool) {
        draw.unlit = on;
    }
    /// In an entity layer's draw, multiplies the current pose by the step to vanilla's model
    /// frame of the entity (`LivingEntityRenderer`'s pose for the model and its layers): true.
    /// False, with the pose unchanged, in a draw that has no such step.
    pub(super) fn native_draw_model_frame(&self, draw: &mut BlockEntityDraw) -> bool {
        draw.model_frame()
    }
    /// Draws a quad with `corners` in blocks under `draw`'s pose, in a model
    /// face's order (top left, bottom left, bottom right, top right as seen
    /// from its front), textured with the `uv` rectangle (u0, v0, u1, v1 in
    /// texels of 16 per side) of `sprite` (`mymod:entity/screen`,
    /// `mymod:block/casing`, `block/stone`) times the 0xRRGGBB `tint`
    /// (0xFFFFFF for none). False for an unknown sprite.
    pub(super) fn native_draw_quad(
        &self,
        draw: &mut BlockEntityDraw,
        sprite: &str,
        corners: [[f32; 3]; 4],
        uv: [f32; 4],
        tint: u32,
    ) -> bool {
        let Some(rect) = self.gui.atlas.sprites.get(sprite).copied() else {
            return false;
        };
        let [u0, v0, u1, v1] = uv.map(|t| t / 16.0);
        let start = draw.vertices.len();
        draw.quad(
            corners,
            [[u0, v0], [u0, v1], [u1, v1], [u1, v0]],
            rect,
            tint,
        );
        draw.glint_from(start);
        draw.unlit_from(start);
        true
    }

    /// Draws `text` under `draw`'s pose as vanilla's `Font.drawInBatch` draws a
    /// component in the world (a sign's line, a text display's): in the pose's
    /// x-y plane, one unit a font pixel, y down, its left end at `at`, facing
    /// +z. Scale the pose first as a sign does (`draw.scale([1.0 / 64.0,
    /// -1.0 / 64.0, 1.0 / 64.0])` for its letters, 8 pixels high). It is drawn
    /// with its styles, through the path name tags and text displays use
    /// (`HudBatch::text_styled_world`): each span's colour (the rest in the
    /// 0xRRGGBB `color`), bold, italic, underline, strikethrough, obfuscated,
    /// its font, inline objects and `§` codes, right-to-left text in visual
    /// order. `glowing` text is full bright (a glow ink sac's), the rest lit by
    /// `draw.light`. With `outline`, a 0xRRGGBB colour (`Some(0)` is black),
    /// each glyph is ringed with it as glowing sign text is
    /// (`Font.drawInBatch8xOutline`). Returns the width drawn, in font pixels
    /// (`Font.width`): centre a line by starting it at minus half its width.
    /// Obfuscated glyphs change only when the block is drawn again, so kept
    /// text (`keep`) stands still. API @API:draw_text@.
    pub(super) fn native_draw_text(
        &self,
        draw: &mut BlockEntityDraw,
        text: &Text,
        at: [f32; 2],
        color: u32,
        glowing: bool,
        outline: Option<u32>,
    ) -> f32 {
        let opaque =
            |c: u32| horizon_client::hud::rgba((c >> 16) as u8, (c >> 8) as u8, c as u8, 255);
        let atlas = &self.gui.atlas;
        let mut batch = horizon_client::hud::HudBatch::scratch([1, 1]);
        let (width, front) = match outline {
            Some(ring) => batch.text_styled_outline_world(
                atlas,
                text,
                at[0],
                at[1],
                opaque(color),
                opaque(ring),
            ),
            None => (
                batch.text_styled_world(atlas, text, at[0], at[1], opaque(color), false),
                0,
            ),
        };
        // Glyphs new to the atlas upload with this frame (`Game::text_patches`).
        self.text_patches.borrow_mut().append(&mut batch.patches);
        let light = if glowing { 240 | 240 << 8 } else { draw.light };
        let pose = draw.pose();
        for (i, quad) in batch.vertices.as_chunks::<6>().0.iter().enumerate() {
            // The text sits a hair in front of its outline, as a sign's does
            // (`TEXT_OVER_OUTLINE`): one mesh, so no polygon offset.
            let lift = if outline.is_some() && i * 6 >= front {
                TEXT_OVER_OUTLINE
            } else {
                0.0
            };
            let corners = horizon_client::text_display::CORNERS.map(|c| quad[c]);
            let at = corners.map(|v| {
                pose.transform_point3(Vec3::new(v.pos[0], v.pos[1], v.depth + lift))
                    .to_array()
            });
            if !super::draw_boundary::quad_allowed(
                at,
                corners.map(|v| v.uv),
                draw.vertices.len(),
                super::draw_boundary::MAX_DRAW_VERTICES,
            ) {
                continue;
            }
            for (pos, v) in at.into_iter().zip(corners) {
                let layer = if v.text == 0 {
                    0
                } else if outline.is_some() && i * 6 >= front {
                    horizon_client::gfx::WORLD_TEXT_POLYGON_OFFSET_OVERLAY
                } else {
                    horizon_client::gfx::WORLD_TEXT_OVERLAY
                };
                draw.vertices.push(v.world_text_vertex(pos, layer, light));
            }
        }
        width.ceil()
    }
    /// The width of `text` in font pixels, as `draw_text` draws it, styles
    /// included (`Font.width`), to lay a line out before drawing it.
    pub(super) fn native_draw_text_width(&self, _draw: &BlockEntityDraw, text: &Text) -> f32 {
        self.gui.atlas.font.width_text(text)
    }

    /// Draws a unit-UV quad under a memoized dynamic-texture [`mod_api::RenderTypeRef`].
    pub(super) fn native_draw_textured_quad(
        &self,
        draw: &mut BlockEntityDraw,
        render_type: mod_api::RenderTypeRef,
        corners: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        tint: u32,
    ) -> bool {
        let render_types = self.dynamic_render_types.borrow();
        let Some((kind, name)) = render_types.get(render_type) else {
            return false;
        };
        let Some((handle, _)) = self.dynamic_textures.lookup(name) else {
            return false;
        };
        draw.dynamic_textured_quad(kind, handle, corners, uv, tint)
    }

    /// Draws a box from `from` to `to` (texels of 16 per block, as a block
    /// model's element) under `draw`'s pose, with the faces given, by
    /// `Direction` (down, up, north, south, west, east), baked as a model
    /// element's are (`FaceBakery`), times the 0xRRGGBB `tint`. A turned box
    /// is drawn under a turned pose (`BlockEntityDraw::rotate_about`). False
    /// when a face's sprite is unknown; that face is left out.
    pub(super) fn native_draw_cube(
        &self,
        draw: &mut BlockEntityDraw,
        from: [f32; 3],
        to: [f32; 3],
        faces: [Option<CubeFace<'_>>; 6],
        tint: u32,
    ) -> bool {
        let mut all = true;
        let start = draw.vertices.len();
        for (direction, face) in Direction::ALL.into_iter().zip(faces) {
            let Some(face) = face else { continue };
            let Some(rect) = self.gui.atlas.sprites.get(face.sprite).copied() else {
                all = false;
                continue;
            };
            let uv = face.uv.unwrap_or_else(|| default_uv(from, to, direction));
            let material = Material {
                sprite: String::new(),
                force_translucent: false,
            };
            if let Ok(quad) = bake_flat_face(from, to, uv, direction, material, -1) {
                draw.quad(quad.positions, quad.uv, rect, tint);
            }
        }
        draw.glint_from(start);
        draw.unlit_from(start);
        all
    }

    /// Draws block `block`'s model (`mymod:cog`, any block with a model) in
    /// the state with `properties` (`[("axis", "x")]`, the rest default)
    /// under `draw`'s pose, as vanilla's `submitBlockModel` draws a block in
    /// an entity's place: a block's baked model, with its default tints, plus
    /// its default special-renderer geometry (chests, shulker boxes, banners,
    /// heads, bells, conduits, decorated pots, enchanting table books, copper
    /// golem statues, end portals, and end gateways) with no block entity
    /// data. A moving part that is no block is a standalone model
    /// (`native_draw_model`). False for an unknown block or property.
    pub(super) fn native_draw_block(
        &self,
        draw: &mut BlockEntityDraw,
        block: &str,
        properties: &[(&str, &str)],
    ) -> bool {
        let registry = &self.pack.assets.registry;
        let Some(mut state) = registry
            .default_state(block)
            .and_then(|id| registry.state(id))
            .cloned()
        else {
            return false;
        };
        for (key, value) in properties {
            match state.properties.get_mut(*key) {
                Some(v) => *v = (*value).to_owned(),
                None => return false,
            }
        }
        let Some(id) = registry.id(&state) else {
            return false;
        };
        let pose = draw.pose();
        let start = draw.vertices.len();
        self.block_model_vertices(
            id,
            super::minecarts::BLOCK_MODEL_SEED,
            pose,
            draw.light,
            true,
            &mut draw.vertices,
        );
        if state
            .name
            .strip_prefix("minecraft:")
            .is_some_and(super::text_displays::has_special_model)
        {
            self.special_block_model(
                id,
                pose,
                super::minecarts::special_light(draw.light),
                &mut draw.vertices,
            );
        }
        draw.shade_from(start);
        draw.glint_from(start);
        draw.unlit_from(start);
        true
    }

    /// Draws the mod block entity `entity` of a block in state `state` under
    /// `draw`'s pose, as the world draws it: its block's part submits a copy
    /// of it into a frame of its own (this frame's clocks, light and block
    /// position, no pose), whose `spin` parts are turned to now and whose
    /// vertices are then posed into `draw`. `keep` does nothing there. False
    /// for an unknown state, when no part drew anything (or nothing fitted
    /// into `draw`), and inside such a draw: a block entity drawing itself
    /// would never end.
    pub(super) fn native_draw_block_entity(
        &self,
        draw: &mut BlockEntityDraw,
        state: mod_api::BlockState,
        entity: &mod_api::SceneBlockEntity,
    ) -> bool {
        let Ok(id) =
            super::api_values::block_state::current().and_then(|index| index.to_engine(state))
        else {
            return false;
        };
        let Some(_nested) = NestedBlockEntity::enter() else {
            return false;
        };
        let name = &*self.res.facts().get(id).name;
        let copy = mod_api::ModBlockEntity::new(entity.id.to_string(), entity.fields.clone());
        let mut inner = draw.nested();
        self.native_block_entity_submit(draw.block, name, id, &copy, &mut inner);
        let time = inner.animation();
        let (drawn, spins) = inner.into_turning();
        if drawn.is_empty() {
            return false;
        }
        let mut turned = Vec::with_capacity(drawn.len());
        place_turning(&drawn, &spins, time, Vec3::ZERO, &mut turned);
        // The inner frame inherited this frame's glint, so its eligible
        // helpers already marked their vertices; text, item and fluid
        // overlays are not rewritten here. Nothing appended (the frame is
        // full, or every quad is non-finite under the pose) drew nothing.
        draw.append_posed(&turned) > 0
    }

    /// Resolve a registered standalone model once in `client_setup` and again in
    /// `client_resources_reloaded`, not each frame. Resource-pack overrides and other
    /// namespaces use the normal shared model store; no resource is read or baked here.
    pub(super) fn native_model(&self, id: &Identifier) -> Result<ModelRef, ModelError> {
        self.pack.render.model(id)
    }

    /// Resolve a block state as one drawable `ModelRef` (seed 42, default tints baked into the
    /// faces). Cached per resource generation so repeated draws avoid re-collecting faces.
    pub(super) fn native_block_state_model(
        &self,
        state: BlockStateId,
    ) -> Result<ModelRef, ModelError> {
        if state.0 >= BLOCK_STATE_SLOT_BIT {
            return Err(ModelError::UnknownModel);
        }
        self.ensure_block_state_model(state)
            .ok_or(ModelError::UnknownModel)?;
        Ok(mod_api::__private::built::model_ref(
            self.standalone_geometry.generation(),
            BLOCK_STATE_SLOT_BIT | state.0,
        ))
    }

    /// Populate and return the slot metadata for a block state model if the state is bound.
    pub(super) fn ensure_block_state_model(&self, state: BlockStateId) -> Option<InstanceSlot> {
        let mut cache = self.standalone_geometry.block_states.borrow_mut();
        if let Some(cached) = cache.get(&state) {
            return Some(InstanceSlot {
                translucent: cached.translucent,
                block_state: true,
                bounds: cached.bounds,
            });
        }
        let models = self
            .pack
            .render
            .model_catalog
            .collect_seeded(state, super::minecarts::BLOCK_MODEL_SEED)
            .ok()?;
        let mut faces = Vec::new();
        for (_, model) in models {
            for face in &model.faces {
                let mut copy = face.clone();
                let quad = &mut copy.quad;
                if quad.tint_index >= 0
                    && let Some(rgb) = self.default_block_tint(state, quad.tint_index)
                {
                    let base = quad.color.map_or(u32::MAX, |v| v as u32);
                    let r = ((base >> 16) & 0xff) * ((rgb >> 16) & 0xff) / 255;
                    let g = ((base >> 8) & 0xff) * ((rgb >> 8) & 0xff) / 255;
                    let b = (base & 0xff) * (rgb & 0xff) / 255;
                    let a = (base >> 24) & 0xff;
                    quad.color = Some(((a << 24) | (r << 16) | (g << 8) | b) as i32);
                }
                faces.push(copy);
            }
        }
        let translucent = faces.iter().any(|face| {
            face.translucent
                || face.quad.material.force_translucent
                || matches!(
                    face.quad.render_type,
                    Some(horizon_assets::bake::RenderType::Translucent)
                )
        });
        let bounds = baked_face_bounds(&faces);
        cache.insert(
            state,
            CachedBlockStateModel {
                faces,
                translucent,
                bounds,
            },
        );
        Some(InstanceSlot {
            translucent,
            block_state: true,
            bounds,
        })
    }

    /// Resolve a `ModelRef` slot (standalone or block state) to its `InstanceSlot`.
    pub(super) fn resolve_instance_slot(&self, slot: u32) -> Option<InstanceSlot> {
        if let Some(state) = block_state_from_slot(slot) {
            return self.ensure_block_state_model(state);
        }
        self.standalone_geometry.instance_slot(slot)
    }

    /// Draws the resolved standalone model under `draw`'s pose: unturned, from
    /// the block's lower north-west corner, lit by `draw.light`. Faces with a tint
    /// index are multiplied by `tint` (`0xAARRGGBB`, the same as `WorldQuad::color`;
    /// `0xFFFFFFFF` for none), alpha included. Faces with no tint index stay opaque.
    /// A stale generation or absent slot returns an error without appending geometry.
    pub(super) fn native_draw_model(
        &self,
        draw: &mut BlockEntityDraw,
        model: ModelRef,
        tint: u32,
    ) -> Result<(), ModelError> {
        use mod_api::__private::game::Fields;
        let fields = model.fields();
        if fields.generation != self.standalone_geometry.generation() {
            return Err(ModelError::StaleModel);
        }
        if let Some(state) = block_state_from_slot(fields.slot) {
            self.ensure_block_state_model(state)
                .ok_or(ModelError::UnknownModel)?;
            let start = draw.vertices.len();
            self.block_model_vertices(
                state,
                super::minecarts::BLOCK_MODEL_SEED,
                draw.pose(),
                draw.light,
                true,
                &mut draw.vertices,
            );
            draw.glint_from(start);
            draw.unlit_from(start);
            return Ok(());
        }
        let faces = self
            .standalone_geometry
            .slots
            .get(fields.slot as usize)
            .and_then(Option::as_ref)
            .ok_or(ModelError::UnknownModel)?;
        if draw.defer_model(fields.slot, fields.generation, tint) {
            return Ok(());
        }
        let light = draw.light;
        let start = draw.vertices.len();
        super::minecarts::emit_model_faces(
            faces.iter().copied().map(|face| (face, light)),
            draw.pose(),
            true,
            |index| (index >= 0).then_some(tint & 0xFF_FFFF),
            &mut draw.vertices,
        );
        super::minecarts::scale_tint_alpha(&mut draw.vertices[start..], faces, tint);
        draw.shade_from(start);
        draw.glint_from(start);
        draw.unlit_from(start);
        Ok(())
    }

    /// Draws model part `part` and the parts under it under `draw`'s pose, as
    /// vanilla's `ModelPart.render` does: each part moved to its place (in
    /// texels, 16 to a block), turned about z, then y, then x, and scaled,
    /// its faces textured from `sprite` (`mymod:entity/golem`, a content
    /// mod's `assets/mymod/textures/entity/golem.png`, or vanilla's
    /// `entity/zombie/zombie`) times the 0xRRGGBB `tint`. A part that isn't
    /// `visible` draws nothing, one that skips drawing (`skip_draw`) only its
    /// children. A mob's model is built in the model's own frame (+y down,
    /// its front towards -z, its feet 24 texels down): in `native_render_living_pre`,
    /// `draw.scale([1.0, -1.0, -1.0])` then `draw.translate([0.0, -1.501,
    /// 0.0])` first, as `LivingEntityRenderer` does. False for an unknown
    /// sprite. API @API:model_layers@.
    pub(super) fn native_draw_model_part(
        &self,
        draw: &mut BlockEntityDraw,
        part: &ModelPart,
        sprite: &str,
        tint: u32,
        hurt: bool,
    ) -> bool {
        let Some(rect) = self.gui.atlas.sprites.get(sprite).copied() else {
            return false;
        };
        let start = draw.vertices.len();
        draw_model_part(draw, part, rect, tint);
        draw.model_overlay_from(start, hurt);
        draw.unlit_from(start);
        true
    }

    /// Entity model layer `layer` baked into its `ModelPart` tree, each part
    /// at its pose, as `EntityModelSet.bakeLayer` bakes it: one a native mod
    /// registered (`native_register_layer_definitions`), or vanilla's, by the name
    /// `entity-models.json` gives it (`minecraft:zombie#main`,
    /// `minecraft:player#main`). The tree is the caller's own copy: bake it
    /// once, as a renderer does, and set its parts' poses each frame. None
    /// for a layer neither has. A vanilla layer no mob has (a player's, a
    /// chest's) is read from the resources each call, so slow. API
    /// @API:model_layers@.
    pub(super) fn bake_layer(&self, layer: &str) -> Option<ModelPart> {
        if let Some(definition) = model_layers::registered(layer) {
            return Some(definition.bake_root());
        }
        let key = layer.strip_prefix("minecraft:")?;
        if let Some(part) = self.res.mob_types().values().find_map(|t| t.layer(key)) {
            return Some(model_layers::from_part(part));
        }
        let models = horizon_client::mobs::EntityModelDocument::load(&self.vanilla_root()).ok()?;
        models
            .model(layer)
            .map(|part| model_layers::from_part(&part))
    }

    /// Draws `stack` under `draw`'s pose as an item is drawn in the world
    /// (`ItemModelResolver.updateForTopItem` and `ItemStackRenderState.submit`), centred on the
    /// pose's origin, in its model's `display` transform: `Fixed` as a
    /// campfire's or an item frame's, `Ground` as a dropped item's. `seed`
    /// picks among random models (a campfire passes its slot plus its
    /// position's hash). `owner_yaw` makes the block entity the item's
    /// owner (`ItemOwner`), at the block's centre and turned that many
    /// degrees (`getVisualRotationYInDegrees`), as a shelf is: a compass on
    /// it points to its target from there. None draws it with no owner, as
    /// a campfire does. False for an empty stack or one with no model. The
    /// client's copy of a block entity has no item slots (`entity.items` is
    /// empty there): send the stacks you draw in
    /// `native_block_entity_update_tag` and read them from `entity.nbt`.
    pub(super) fn native_draw_item(
        &self,
        draw: &mut BlockEntityDraw,
        stack: &ItemStack,
        display: DisplayContext,
        owner_yaw: Option<f32>,
        seed: i32,
    ) -> bool {
        // ShelfBlockEntity.position(): Vec3.atCenterOf(getBlockPos()).
        let owner = owner_yaw
            .map(|yaw| super::item_draw::owner_at(draw.block.map(|c| f64::from(c) + 0.5), yaw, ""));
        let item = self.resolve_item(stack, display, owner.as_ref(), seed);
        if item.is_empty() {
            return false;
        }
        let pose = draw.pose();
        if draw.unlit {
            let full = horizon_client::mobs::render::FULL_BRIGHT;
            self.submit_item_unlit(&item, pose, full, &mut draw.vertices);
        } else {
            self.submit_item_world(&item, pose, draw.light, &mut draw.vertices);
        }
        true
    }

    /// [`Self::native_draw_item`] with every vertex colour multiplied by straight-alpha `argb`
    /// (`0xAARRGGBB`). Below full alpha, plain and foil quads move to the translucent item sheet.
    #[inline(always)]
    pub(super) fn native_draw_item_tinted(
        &self,
        draw: &mut BlockEntityDraw,
        stack: &ItemStack,
        display: DisplayContext,
        owner_yaw: Option<f32>,
        seed: i32,
        argb: u32,
    ) -> bool {
        if argb >> 24 == 0 {
            return false;
        }
        let start = draw.vertices.len();
        if !self.native_draw_item(draw, stack, display, owner_yaw, seed) {
            return false;
        }
        if argb != 0xFFFF_FFFF {
            tint_item_vertices(&mut draw.vertices[start..], argb);
        }
        true
    }

    /// Property `key` of block state `state` (a machine's `facing`, from the
    /// `state` `native_block_entity_submit` gets), if it has one: no lookup in
    /// the world, so cheap each frame.
    pub(super) fn block_state_property(&self, state: BlockStateId, key: &str) -> Option<&str> {
        self.pack
            .assets
            .registry
            .state(state)?
            .properties
            .get(key)
            .map(String::as_str)
    }
    /// The block `state` is a state of: its name, as `GameLevel`'s helper of
    /// the same name gives it for the hooks that get a state in the world.
    pub(super) fn native_state_block(&self, state: BlockStateId) -> Option<&str> {
        self.pack.assets.registry.state(state).map(|s| &*s.name)
    }
}

/// Multiplies every vertex emitted by `native_draw_item` by straight-alpha `argb` (`0xAARRGGBB`),
/// switching plain (`0`) and foil (`7` and the translucent glint sheet) quads to the translucent
/// item sheet below full alpha. Foil quads take `FADED_GLINT_ITEM_OVERLAY`, whose glint adds its
/// shimmer without the alpha floor that would stop a fade at the glint strength.
fn tint_item_vertices(vertices: &mut [Vertex], argb: u32) {
    let [a, r, g, b] = argb.to_be_bytes();
    let tint_abgr = u32::from(a) << 24 | u32::from(b) << 16 | u32::from(g) << 8 | u32::from(r);
    let fade = a < 255;
    for vertex in vertices {
        vertex.color = horizon_client::hud_layout::multiply(vertex.color, tint_abgr);
        if fade {
            let overlay = vertex.layer & 0xFFFF;
            let moved = match overlay {
                0 => Some(horizon_client::gfx::TRANSLUCENT_ITEM_OVERLAY),
                7 | horizon_client::gfx::TRANSLUCENT_GLINT_ITEM_OVERLAY => {
                    Some(horizon_client::gfx::FADED_GLINT_ITEM_OVERLAY)
                }
                _ => None,
            };
            if let Some(translucent) = moved {
                vertex.layer =
                    (vertex.layer & !(0xFFFF | horizon_client::gfx::OIT_ENTITY)) | translucent;
            }
        }
    }
}

/// `ModelPart.render`: `part`'s faces under its own pose
/// (`translateAndRotate`), then its children under theirs.
pub(super) fn draw_model_part(
    draw: &mut BlockEntityDraw,
    part: &ModelPart,
    sprite: Rect,
    tint: u32,
) {
    if !part.visible || (part.is_empty() && part.children().next().is_none()) {
        return;
    }
    draw.push();
    draw.apply(part_transform(part));
    if !part.skip_draw {
        for polygon in &part.polygons {
            let corners = polygon.vertices.map(|v| v.pos.map(|c| c / 16.0));
            let uv = polygon.vertices.map(|v| [v.u, v.v]);
            draw.quad(corners, uv, sprite, tint);
        }
    }
    for (_, child) in part.children() {
        draw_model_part(draw, child, sprite, tint);
    }
    draw.pop();
}

/// `ModelPart.translateAndRotate`: to the part's place in blocks, turned
/// about z, then y, then x (`rotationZYX`), then scaled.
fn part_transform(part: &ModelPart) -> Mat4 {
    let mut m = Mat4::from_translation(Vec3::new(part.x, part.y, part.z) / 16.0);
    if part.x_rot != 0.0 || part.y_rot != 0.0 || part.z_rot != 0.0 {
        m *= Mat4::from_quat(Quat::from_euler(
            glam::EulerRot::ZYX,
            part.z_rot,
            part.y_rot,
            part.x_rot,
        ));
    }
    if part.x_scale != 1.0 || part.y_scale != 1.0 || part.z_scale != 1.0 {
        m *= Mat4::from_scale(Vec3::new(part.x_scale, part.y_scale, part.z_scale));
    }
    m
}

#[cfg(test)]
#[path = "native_block_entity_draw/tests.rs"]
mod tests;
