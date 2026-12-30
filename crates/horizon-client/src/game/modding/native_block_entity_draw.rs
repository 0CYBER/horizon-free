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
mod tests {
    use super::super::{host::draw::GameBlockEntityDrawContext, minecarts::PreparedModelFace};
    use super::*;
    use horizon_client::containers::{ModBlockEntity, ModBlockEntityFields};
    use mod_api::BlockEntityDrawContext;

    fn draw() -> BlockEntityDraw {
        BlockEntityDraw {
            partial: 0.0,
            entity_transform: None,
            game_time: 0,
            animation: 0.0,
            light: 0xF0F0,
            block: [0; 3],
            poses: vec![Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0))],
            lights: diffuse_lights(false),
            vertices: Vec::new(),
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

    fn sprite() -> Rect {
        Rect {
            u0: 0.5,
            v0: 0.25,
            u1: 0.75,
            v1: 0.5,
            w: 16,
            h: 16,
        }
    }

    /// A quad standing still has its light baked into its colour, as before; one drawn under
    /// `spin` keeps its plain tint and its outward normal (`w = 127`, the shader lights it), and
    /// once turned its normal points where the face does: up turned a quarter about +x faces +z.
    #[test]
    fn a_turning_quad_is_lit_where_it_turns_to() {
        let mut draw = draw();
        let top = [
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
        ];
        let tint = 0x80_40_20;
        draw.quad(top, [[0.0; 2]; 4], sprite(), tint);
        draw.spin([1.0, 0.0, 0.0], [0.5; 3], 90.0, 0.0);
        draw.quad(top, [[0.0; 2]; 4], sprite(), tint);
        let (still, turning) = draw.vertices.split_at(4);
        let lit = shaded(tint, diffuse(Vec3::Y, draw.lights));
        assert!(still.iter().all(|v| v.normal == [0; 4] && v.color == lit));
        assert!(
            turning
                .iter()
                .all(|v| v.normal == [0, 127, 0, 127] && v.color == shaded(tint, 1.0))
        );
        let mut out = Vec::new();
        place_turning(&draw.vertices, &draw.spins, 1.0, Vec3::ZERO, &mut out);
        assert!(out[..4].iter().all(|v| v.normal == [0; 4]));
        assert!(out[4..].iter().all(|v| v.normal == [0, 0, 127, 127]));
    }

    /// `model_frame` multiplies the current pose by an entity layer's step and says so; a draw
    /// with no step (a block entity, a render hook, an entity renderer) keeps its pose and says
    /// false.
    #[test]
    fn model_frame_applies_a_layers_step_and_nothing_elsewhere() {
        let mut plain = draw();
        let before = plain.pose();
        assert!(!plain.model_frame(), "no step: not an entity layer's draw");
        assert_eq!(plain.pose(), before);
        let step = Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0))
            * Mat4::from_translation(Vec3::new(0.0, -1.501, 0.0));
        let mut layer = draw().with_model_frame(Some(step));
        layer.translate([0.0, 1.0, 0.0]);
        let moved = layer.pose();
        assert!(layer.model_frame());
        assert_eq!(
            layer.pose(),
            moved * step,
            "after the pose the layer has, as mulPose"
        );
    }

    /// `set_glint` marks what is drawn while it is on with the armour glint at the vertices' own
    /// atlas UVs, leaves what came before and after plain, and keeps a glinting model off the
    /// prepared (GPU instance) path, whose copies carry no glint.
    #[test]
    fn a_glinting_quad_shows_the_armour_glint_and_stays_on_the_cpu() {
        let glint = horizon_client::mobs::render::ARMOR_GLINT;
        let mut draw = draw();
        let corners = [
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        let uv = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
        draw.quad(corners, uv, sprite(), 0xFFFFFF);
        draw.glint = true;
        draw.quad(corners, uv, sprite(), 0xFFFFFF);
        draw.glint_from(4);
        draw.glint = false;
        draw.quad(corners, uv, sprite(), 0xFFFFFF);
        draw.glint_from(8);
        let (before, rest) = draw.vertices.split_at(4);
        let (glinting, after) = rest.split_at(4);
        assert!(
            before
                .iter()
                .chain(after)
                .all(|v| v.layer & 0xFFFF != glint)
        );
        assert!(
            glinting
                .iter()
                .all(|v| v.layer & 0xFFFF == glint && v.glint_uv == v.uv)
        );
        assert!(
            glinting.iter().any(|v| v.uv != before[0].uv),
            "the UVs differ by corner"
        );

        draw.prepared = true;
        assert!(
            draw.defer_model(0, 1, u32::MAX),
            "a plain model is prepared"
        );
        draw.glint = true;
        assert!(
            !draw.defer_model(0, 1, u32::MAX),
            "a glinting one is drawn on the CPU"
        );
    }

    /// `unlit` draws a quad as vanilla's `eyes` render type does: in a dark spot (light 0) and
    /// facing sideways, it is its tint at full light (15 block, 15 sky) with no normal for the
    /// shader to shade by, where the same quad lit is shaded below its tint and keeps the dark
    /// light; turned off again, the next quad is lit as before.
    #[test]
    fn an_unlit_quad_is_its_tint_at_full_light_whichever_way_it_faces() {
        let mut draw = draw();
        draw.light = 0;
        // Facing +x: neither of the level's two lights reaches it at full strength.
        let east = [
            [1.0, 1.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        let tint = 0x40_80_C0;
        // The tint as an opaque ABGR vertex colour at brightness 1.
        let full = 0xFF_C0_80_40;
        draw.quad(east, [[0.0; 2]; 4], sprite(), tint);
        draw.unlit = true;
        draw.quad(east, [[0.0; 2]; 4], sprite(), tint);
        draw.unlit = false;
        draw.quad(east, [[0.0; 2]; 4], sprite(), tint);
        let (lit, rest) = draw.vertices.split_at(4);
        let (unlit, after) = rest.split_at(4);
        for v in lit.iter().chain(after) {
            assert_ne!(v.color, full, "a lit side face is shaded below its tint");
            assert_eq!(v.light, 0);
        }
        for v in unlit {
            assert_eq!(v.color, full);
            assert_eq!(v.light, 0xF0F0, "15 block light, 15 sky light");
            assert_eq!(v.normal, [0; 4], "nothing for the shader to shade by");
        }
    }

    /// What `block`, `model` and special-renderer geometry draw carries a normal the shader
    /// shades by (`w = 127`) over an unshaded colour; drawn unlit, that normal is dropped and
    /// the light is full, while a face's back-culling mark (`w = 1`) stays and what was drawn
    /// before is untouched. An unlit model is drawn on the CPU, as the prepared copies are lit.
    #[test]
    fn unlit_drops_shader_shading_from_models_and_keeps_them_on_the_cpu() {
        let mut draw = draw();
        let vertex = |normal: [i8; 4]| Vertex {
            pos: [0.0; 3],
            uv: [0.0; 2],
            layer: 0,
            color: u32::MAX,
            light: 0x0030_0050,
            normal,
            glint_uv: [0.0, 0.0],
        };
        draw.vertices.push(vertex([0, 127, 0, 127]));
        draw.unlit = true;
        draw.vertices.push(vertex([0, 127, 0, 127]));
        draw.vertices.push(vertex([127, 0, 0, -127]));
        draw.vertices.push(vertex([0, 0, 0, 1]));
        draw.vertices.push(vertex([127, 0, 0, -126]));
        draw.unlit_from(1);
        let before = draw.vertices[0];
        assert!(
            before.normal == [0, 127, 0, 127] && before.light == 0x0030_0050,
            "drawn before"
        );
        let unlit = |v: &Vertex, normal: [i8; 4]| {
            v.normal == normal && v.light == 0xF0F0 && v.color == u32::MAX
        };
        assert!(unlit(&draw.vertices[1], [0; 4]));
        assert!(unlit(&draw.vertices[2], [0; 4]));
        assert!(
            unlit(&draw.vertices[3], [0, 0, 0, 1]),
            "the cull mark stays"
        );
        assert!(
            unlit(&draw.vertices[4], [0, 0, 0, 1]),
            "a shaded culled face keeps its culling, unshaded"
        );

        draw.prepared = true;
        assert!(
            !draw.defer_model(0, 1, u32::MAX),
            "an unlit model is drawn on the CPU"
        );
        draw.unlit = false;
        assert!(draw.defer_model(0, 1, u32::MAX), "a lit one is prepared");
    }

    #[test]
    fn non_finite_quad_submission_leaves_geometry_unchanged() {
        let mut surface = draw();
        let corners = [
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 0.0, 0.0],
        ];
        let uv = [[0.0; 2]; 4];
        surface.quad(corners, uv, sprite(), 0xFFFFFF);
        assert_eq!(surface.vertices.len(), 4);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bad_corners = corners;
            bad_corners[1][2] = bad;
            surface.quad(bad_corners, uv, sprite(), 0xFFFFFF);
            let mut bad_uv = uv;
            bad_uv[2][1] = bad;
            surface.quad(corners, bad_uv, sprite(), 0xFFFFFF);
        }
        assert_eq!(surface.into_vertices().len(), 4);
    }

    #[test]
    fn prepared_faces_transform_and_preserve_tint_and_emission() {
        use super::super::minecarts::emit_model_faces;
        let mut quad = bake_flat_face(
            [0.0; 3],
            [16.0; 3],
            [0.0, 0.0, 16.0, 16.0],
            Direction::Up,
            Material {
                sprite: String::new(),
                force_translucent: false,
            },
            0,
        )
        .unwrap();
        quad.positions = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        quad.uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        quad.light_emission = 12;
        let tinted = PreparedModelFace::new(&quad, sprite());
        quad.tint_index = -1;
        quad.color = Some(0xFF80_4020u32 as i32);
        let plain = PreparedModelFace::new(&quad, sprite());
        let pose = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 3.0, 4.0),
            Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Vec3::new(10.0, 20.0, 30.0),
        );
        let mut out = Vec::new();
        emit_model_faces(
            [(tinted, 0x2030), (plain, 0x2030)],
            pose,
            true,
            |index| (index >= 0).then_some(0x123456),
            &mut out,
        );
        let positions = [
            [10.0, 20.0, 30.0],
            [10.0, 22.0, 30.0],
            [7.0, 22.0, 30.0],
            [7.0, 20.0, 30.0],
        ];
        let uvs = [[0.5, 0.25], [0.75, 0.25], [0.75, 0.5], [0.5, 0.5]];
        for (i, v) in out.iter().enumerate() {
            for axis in 0..3 {
                assert!((v.pos[axis] - positions[i % 4][axis]).abs() < 0.00001);
            }
            assert_eq!(v.uv, uvs[i % 4]);
            assert_eq!(
                v.normal,
                [-127, 0, 0, horizon_client::mesher::SHADED_CULL_W]
            );
            assert_eq!(v.light, 0xC030);
            assert_eq!(v.color, if i < 4 { 0xFF563412 } else { 0xFF20_4080 });
        }
        assert_eq!(out.len(), 8);
    }

    fn marker(pos: f32) -> Vertex {
        Vertex {
            pos: [pos, 0.0, 0.0],
            uv: [0.0, 0.0],
            layer: 0,
            color: 0,
            light: 0,
            normal: [0; 4],
            glint_uv: [0.0, 0.0],
        }
    }

    #[test]
    fn prepared_route_stays_cpu_for_either_shader_pack() {
        assert!(super::prepared_route(false, false, Some(4), 4));
        assert!(!super::prepared_route(true, false, Some(4), 4), "iris pack");
        assert!(
            !super::prepared_route(false, true, Some(4), 4),
            "horizon pack"
        );
        assert!(!super::prepared_route(false, false, None, 4));
        assert!(!super::prepared_route(false, false, Some(3), 4));
    }

    #[test]
    fn prepared_models_stay_ordered_and_cpu_inside_the_block_span() {
        use super::super::minecarts::emit_model_faces;
        let mut quad = bake_flat_face(
            [0.0; 3],
            [16.0; 3],
            [0.0, 0.0, 16.0, 16.0],
            Direction::South,
            Material {
                sprite: String::new(),
                force_translucent: false,
            },
            0,
        )
        .unwrap();
        quad.positions = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        quad.uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let face = PreparedModelFace::new(&quad, sprite());
        let slots = vec![Some(vec![face])];
        let mut gpu = draw();
        gpu.prepared = true;
        gpu.light = 0xF030;
        gpu.vertices.extend((0..4).map(|i| marker(i as f32)));
        let span = gpu.vertices.len();
        assert!(gpu.defer_model(0, 3, 0xFF80_C040));
        gpu.vertices.extend((0..4).map(|i| marker(10.0 + i as f32)));
        let origin = DVec3::new(8_000_000.5, 70.0, -4_000_000.25);
        let camera = DVec3::new(8_000_000.0, 70.2, -4_000_000.0);
        let mut instances = Vec::new();
        gpu.push_instances(origin, camera, &mut instances);
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].cpu_vertices, span as u32);
        assert_eq!(gpu.vertices.len(), 8, "a prepared copy is not in the span");
        assert!((0..4).all(|i| gpu.vertices[i].pos[0] < 4.0));
        assert!((4..8).all(|i| gpu.vertices[i].pos[0] >= 10.0));

        let mut cpu = draw();
        cpu.prepared = false;
        assert!(
            !cpu.defer_model(0, 3, 0xFF80_C040),
            "packs, gui and mobs stay on the cpu"
        );
        cpu.prepared = true;
        cpu.vertices.extend((0..4).map(|i| marker(i as f32)));
        assert!(cpu.defer_model(0, 3, 0xFF80_C040));
        let pose = cpu.records[0].pose;
        cpu.spin([0.0, 1.0, 0.0], [0.5; 3], 12.0, 0.0);
        cpu.bake_recorded(&slots);
        let mut expected = Vec::new();
        emit_model_faces(
            [(face, cpu.light)],
            pose,
            true,
            |index| (index >= 0).then_some(0xFF80_C040),
            &mut expected,
        );
        assert_eq!(cpu.vertices.len(), 4 + expected.len());
        assert_eq!(cpu.spins[0].0, 4 + expected.len());
        for (got, want) in cpu.vertices[4..].iter().zip(&expected) {
            assert_eq!(got.pos, want.pos);
            assert_eq!(got.uv, want.uv);
            assert_eq!(got.color, want.color);
            assert_eq!(got.light, want.light);
            assert_eq!(got.normal, want.normal);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn prepared_model_entity_pixels() {
        use mod_api::__private::game::Fields;
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let model = game
                .render_assets()
                .model(&Identifier::parse("minecraft:block/grass_block").unwrap())
                .unwrap();
            let prepared = game.standalone_geometry.slots[model.fields().slot as usize]
                .as_ref()
                .unwrap();
            let face_index = prepared
                .iter()
                .position(|face| face.facing == Direction::South && face.tint_index >= 0)
                .unwrap();
            let mut surface = draw();
            surface.poses = vec![Mat4::from_rotation_z(0.25)];
            surface.light = 0x7030;
            game.native_draw_model(&mut surface, model, 0xFF80_C040)
                .unwrap();
            let vertices = &surface.vertices[face_index * 4..face_index * 4 + 4];
            assert!(vertices.iter().all(|v| v.light == 0x7030));
            let atlas = &game.gui.atlas;
            let mut pixels = vec![255; (atlas.width * atlas.height * 4) as usize];
            // Prepared indices exclude baked faces without an atlas sprite.
            let source = game.pack.render.resolve_model(model).unwrap();
            let sprite = source
                .faces
                .iter()
                .filter_map(|face| {
                    game.pack
                        .layer_names
                        .get(&face.layer)
                        .and_then(|name| atlas.sprites.get(name))
                        .copied()
                })
                .nth(face_index)
                .unwrap();
            let x0 = (sprite.u0 * atlas.width as f32).round() as u32;
            let x1 = (sprite.u1 * atlas.width as f32).round() as u32;
            let y0 = (sprite.v0 * atlas.height as f32).round() as u32;
            let y1 = (sprite.v1 * atlas.height as f32).round() as u32;
            for y in y0..y1 {
                for x in x0..(x0 + x1) / 2 {
                    pixels[((y * atlas.width + x) * 4 + 3) as usize] = 0;
                }
            }
            let view = Mat4::from_scale_rotation_translation(
                Vec3::new(1.4, 1.4, 0.2),
                Quat::IDENTITY,
                Vec3::new(-0.55, -0.85, 0.5),
            );
            let rendered = horizon_client::gfx::entity_pixel_test::render(
                vertices,
                [atlas.width, atlas.height],
                &pixels,
                view,
                false,
            )
            .expect("software Vulkan entity pixels");
            let coverage = rendered
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
                .count();
            let pixel = |x: usize, y: usize| &rendered[(y * 64 + x) * 4..(y * 64 + x + 1) * 4];
            assert_eq!(pixel(32, 32), [48, 107, 47, 255]);
            assert_eq!(pixel(0, 0), [0, 0, 0, 255]);
            assert!((950..1050).contains(&coverage), "coverage was {coverage}");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_full_instance_buffer_bakes_the_tail_after_the_cut() {
        use horizon_client::gfx::cap_prepared_instance_slots;
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                cap_prepared_instance_slots(u64::MAX);
            }
        }
        let _reset = Reset;
        let mut quad = bake_flat_face(
            [0.0; 3],
            [0.0; 3],
            [0.0; 4],
            Direction::South,
            Material {
                sprite: String::new(),
                force_translucent: false,
            },
            0,
        )
        .unwrap();
        quad.positions = [[0.0; 3]; 4];
        let face = PreparedModelFace::new(&quad, sprite());
        // kind 0 is an ordinary quad at x; kind 1 is a prepared copy (x, tint, light).
        let scene = [
            (0, 1.0, 0, 0),                 // A
            (1, 10.0, 0xFF01_0203, 0x1110), // B
            (1, 20.0, 0xFF04_0506, 0x2220), // C, same cut as B
            (0, 2.0, 0, 0),                 // D
            (1, 30.0, 0xFF07_0809, 0x3330), // E
            (0, 3.0, 0, 0),                 // F
        ];
        let split = [
            (0, 1.0, 0, 0),
            (1, 10.0, 0xFF01_0203, 0x1110),
            (1, 20.0, 0xFF04_0506, 0x2220),
            (1, 40.0, 0xFF0A_0B0C, 0x4440),
            (0, 2.0, 0, 0),
        ];
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.standalone_geometry.slots = vec![Some(vec![face])];
            let play = |cap, steps: &[_]| {
                cap_prepared_instance_slots(cap);
                let mut draw = draw();
                draw.prepared = true;
                for (kind, x, tint, light) in steps {
                    if *kind == 0 {
                        draw.vertices.extend(std::iter::repeat_n(marker(*x), 4));
                    } else {
                        draw.light = *light;
                        draw.poses = vec![Mat4::from_translation(Vec3::new(*x, 0.0, 0.0))];
                        assert!(draw.defer_model(0, 1, *tint));
                    }
                }
                game.prepared_model_draws.borrow_mut().clear();
                game.finish_prepared_draw(&mut draw, DVec3::ZERO, DVec3::ZERO);
                assert!(draw.records.is_empty());
                draw
            };
            let xs = |d: &BlockEntityDraw| {
                d.vertices
                    .iter()
                    .step_by(4)
                    .map(|v| v.pos[0])
                    .collect::<Vec<_>>()
            };
            let paint = |d: &BlockEntityDraw, i: usize, color: u32, light: u32| {
                assert_eq!((d.vertices[i].color, d.vertices[i].light), (color, light));
            };
            let cuts = |game: &Game| {
                game.prepared_model_draws
                    .borrow()
                    .iter()
                    .map(|c| c.cpu_vertices)
                    .collect::<Vec<_>>()
            };
            let same = |got: Vec<f32>, want: &[f32]| assert_eq!(got.as_slice(), want);
            let staged = |game: &Game, want: &[u32]| assert_eq!(cuts(game).as_slice(), want);
            let draw = play(1, &scene);
            same(xs(&draw), &[1.0, 20.0, 2.0, 30.0, 3.0]);
            paint(&draw, 4, 0xFF06_0504, 0x2220);
            paint(&draw, 12, 0xFF09_0807, 0x3330);
            staged(game, &[4]);
            assert_eq!(
                game.prepared_model_draws.borrow()[0]
                    .instance
                    .matrix()
                    .w_axis
                    .x,
                10.0
            );
            same(xs(&play(0, &scene)), &[1.0, 10.0, 20.0, 2.0, 30.0, 3.0]);
            assert!(cuts(game).is_empty());
            same(xs(&play(3, &scene)), &[1.0, 2.0, 3.0]);
            staged(game, &[4, 4, 8]);
            let over = play(2, &scene);
            same(xs(&over), &[1.0, 2.0, 30.0, 3.0]);
            paint(&over, 8, 0xFF09_0807, 0x3330);
            staged(game, &[4, 4]);
            let tail = play(1, &split);
            same(xs(&tail), &[1.0, 20.0, 40.0, 2.0]);
            paint(&tail, 4, 0xFF06_0504, 0x2220);
            paint(&tail, 8, 0xFF0C_0B0A, 0x4440);
            staged(game, &[4]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn prepared_instance_matches_cpu_pixels() {
        use horizon_client::gfx::fail_next_prepared_upload;
        use mod_api::__private::game::Fields;
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let model = game
                .render_assets()
                .model(&Identifier::parse("minecraft:block/grass_block").unwrap())
                .unwrap();
            let slot = model.fields().slot;
            let local = Mat4::from_scale_rotation_translation(
                Vec3::new(1.2, 0.5, 1.7),
                Quat::from_rotation_z(0.25),
                Vec3::ZERO,
            );
            let origin = DVec3::new(8_000_000.5, 70.0, -4_000_000.25);
            let camera = DVec3::new(8_000_000.0, 70.2, -4_000_000.0);
            let pose = horizon_client::gfx::camera_matrix(local, origin, camera);
            let mut surface = draw();
            surface.poses = vec![pose];
            surface.light = 0xF030;
            game.native_draw_model(&mut surface, model, 0xFF80_C040)
                .unwrap();
            let instance = super::prepared_instance(local, origin, camera, 0xFF80_C040, 0xF030);
            assert_eq!(instance.matrix(), pose);
            let (vertices, ranges) = game.standalone_geometry.prepared_upload();
            let atlas = &game.gui.atlas;
            let mut pixels = atlas.pixels().to_vec();
            let face_index = game.standalone_geometry.slots[slot as usize]
                .as_ref()
                .unwrap()
                .iter()
                .position(|face| face.facing == Direction::South && face.tint_index >= 0)
                .unwrap();
            let sprite = game
                .pack
                .render
                .resolve_model(model)
                .unwrap()
                .faces
                .iter()
                .filter_map(|face| {
                    game.pack
                        .layer_names
                        .get(&face.layer)
                        .and_then(|name| atlas.sprites.get(name))
                        .copied()
                })
                .nth(face_index)
                .unwrap();
            let x0 = (sprite.u0 * atlas.width as f32).round() as u32;
            let x1 = (sprite.u1 * atlas.width as f32).round() as u32;
            let y0 = (sprite.v0 * atlas.height as f32).round() as u32;
            let y1 = (sprite.v1 * atlas.height as f32).round() as u32;
            for y in y0..y1 {
                for x in x0..(x0 + x1) / 2 {
                    pixels[((y * atlas.width + x) * 4 + 3) as usize] = 0;
                }
            }
            let view = Mat4::from_scale_rotation_translation(
                Vec3::new(1.4, 1.4, 0.2),
                Quat::IDENTITY,
                Vec3::new(-0.55, -0.85, 0.5),
            );
            let cpu = horizon_client::gfx::entity_pixel_test::render(
                &surface.vertices,
                [atlas.width, atlas.height],
                &pixels,
                view,
                true,
            )
            .expect("software Vulkan entity pixels");
            let uploaded = game.standalone_geometry.generation();
            let instance_pixels = |ranges, requested| {
                horizon_client::gfx::entity_pixel_test::render_instance(
                    horizon_client::gfx::entity_pixel_test::PreparedInstanceDraw {
                        vertices: &vertices,
                        ranges,
                        uploaded,
                        requested,
                        slot,
                        instances: std::slice::from_ref(&instance),
                        per_copy: false,
                        hdr: true,
                        atlas_size: [atlas.width, atlas.height],
                        atlas: &pixels,
                        view_proj: view,
                    },
                )
            };
            let gpu = instance_pixels(ranges, uploaded).expect("software Vulkan prepared instance");
            let mut worst = 0u8;
            for (cpu, gpu) in cpu.iter().zip(gpu.iter()) {
                worst = worst.max(cpu.abs_diff(*gpu));
            }
            assert!(worst <= 2, "cpu and instance pixels differed by {worst}");
            // The HDR mark uses bias 0 on both routes, so it does not land on the
            // colour pass's biased depth. Coverage is the colour, not a mid alpha.
            assert!(
                cpu.as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0)
            );
            fail_next_prepared_upload();
            assert!(
                instance_pixels(game.standalone_geometry.prepared_upload().1, uploaded).is_err(),
                "a forced upload failure must not draw"
            );
            assert!(
                instance_pixels(
                    game.standalone_geometry.prepared_upload().1,
                    uploaded.wrapping_add(1),
                )
                .is_err(),
                "a stale generation must not draw"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn resolved_model_draws_and_resource_replacement_invalidates_it() {
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let id = Identifier::parse("minecraft:block/grass_block").unwrap();
            let model = game.render_assets().model(&id).unwrap();
            for phase in [
                mod_api::__private::ModPhase::Setup,
                mod_api::__private::ModPhase::Reloading,
            ] {
                let _scope = mod_api::__private::PhaseOwner::scope(phase);
                assert_eq!(game.render_assets().model(&id), Ok(model));
            }
            assert_eq!(
                game.render_assets()
                    .model(&Identifier::parse("mymod:block/absent").unwrap()),
                Err(ModelError::UnknownModel)
            );
            let mut surface = draw();
            surface.poses.push(Mat4::from_scale_rotation_translation(
                Vec3::new(2.0, 0.5, 1.5),
                Quat::from_rotation_y(0.7) * Quat::from_rotation_x(0.3),
                Vec3::new(8.0, -4.0, 3.0),
            ));
            surface.light = 0x7030;
            // Compare the consumer with the existing shared emitter, under the same pose,
            // tint, atlas and light: handle resolution must not change any vertex bytes.
            let mut expected = Vec::new();
            game.baked_model_vertices(
                [game
                    .pack
                    .render
                    .model_catalog
                    .standalone("minecraft:block/grass_block")
                    .unwrap()],
                surface.pose(),
                |_| surface.light,
                true,
                |index| (index >= 0).then_some(0xFF12_3456),
                &mut expected,
            );
            assert!(!expected.is_empty());
            let mut drawn = GameBlockEntityDrawContext {
                game,
                surface: &mut surface,
            };
            assert_eq!(drawn.model(model, 0xFF12_3456), Ok(()));
            let bytes = |vertices: &[Vertex]| bytemuck::cast_slice::<_, u8>(vertices).to_vec();
            assert_eq!(bytes(&surface.vertices), bytes(&expected));
            assert!(surface.vertices.iter().all(|v| v.light == 0x7030));
            let mut flat = draw();
            game.native_draw_set_shade(&mut flat, false);
            game.native_draw_model(&mut flat, model, 0xFF12_3456)
                .unwrap();
            assert!(expected.iter().any(|v| v.normal[3].unsigned_abs() >= 64));
            assert_eq!(flat.vertices.len(), expected.len());
            assert!(
                flat.vertices
                    .iter()
                    .all(|v| v.normal[3].unsigned_abs() < 64)
            );
            // An explicitly emissive tinted face and its untinted twin exercise both
            // branches independently of the vanilla grass model's current contents.
            let source = game.pack.render.resolve_model(model).unwrap();
            let face = &source.faces[0];
            let sprite = game
                .pack
                .layer_names
                .get(&face.layer)
                .and_then(|name| game.gui.atlas.sprites.get(name))
                .copied()
                .unwrap();
            let mut tinted = face.quad.clone();
            tinted.tint_index = 0;
            tinted.light_emission = 12;
            let mut plain = tinted.clone();
            plain.tint_index = -1;
            let mut emitted = Vec::new();
            super::super::minecarts::emit_model_faces(
                [
                    (PreparedModelFace::new(&tinted, sprite), 0x2030),
                    (PreparedModelFace::new(&plain, sprite), 0x2030),
                ],
                Mat4::IDENTITY,
                true,
                |index| (index >= 0).then_some(0x123456),
                &mut emitted,
            );
            assert_eq!(emitted.len(), 8);
            assert!(emitted.iter().all(|v| v.light == 0xC030));
            assert!(emitted[..4].iter().all(|v| v.color == 0xFF563412));
            assert!(emitted[4..].iter().all(|v| v.color == u32::MAX));

            // Same content and emitter on each side; this times CPU work only.
            let mut scratch = Vec::with_capacity(expected.len());
            let rounds = 20_000;
            let start = std::time::Instant::now();
            for _ in 0..rounds {
                scratch.clear();
                game.baked_model_vertices(
                    [source],
                    surface.pose(),
                    |_| surface.light,
                    true,
                    |index| (index >= 0).then_some(0x123456),
                    &mut scratch,
                );
                std::hint::black_box(&scratch);
            }
            let before_time = start.elapsed();
            let start = std::time::Instant::now();
            for _ in 0..rounds {
                surface.vertices.clear();
                game.native_draw_model(&mut surface, model, 0xFF12_3456)
                    .unwrap();
                std::hint::black_box(&surface.vertices);
            }
            eprintln!(
                "CPU model {rounds} draws: lookup {before_time:?}, prepared {:?}",
                start.elapsed()
            );
            let before = bytes(&surface.vertices);
            let invalid =
                mod_api::__private::built::model_ref(game.pack.render.generation, u32::MAX);
            assert_eq!(
                game.native_draw_model(&mut surface, invalid, 0xFFFF_FFFF),
                Err(ModelError::UnknownModel)
            );
            assert_eq!(bytes(&surface.vertices), before);

            // A failed resource build never publishes a replacement, so the handle remains valid.
            let missing = game.options.resources.join("absent-model-test-root");
            let listeners = game.register_client_reload_listeners();
            assert!(
                super::super::packs::stage_pack(
                    &missing,
                    &[],
                    &[],
                    &game.mods,
                    listeners,
                    &[],
                    &[],
                    &game.pack.assets,
                    &game.res,
                    &game.pack.context,
                    false,
                    false,
                    &super::super::Progress::new(),
                )
                .is_err()
            );
            assert_eq!(
                game.native_draw_model(&mut surface, model, 0xFF12_3456),
                Ok(())
            );
            let before = bytes(&surface.vertices);
            // Identical texture bytes still produce a new model generation.
            let old_generation = game.pack.render.generation;
            let listeners = game.register_client_reload_listeners();
            let staged = super::super::packs::stage_pack(
                &game.options.resources,
                &[],
                &[],
                &game.mods,
                listeners,
                &[],
                &[],
                &game.pack.assets,
                &game.res,
                &game.pack.context,
                false,
                false,
                &super::super::Progress::new(),
            )
            .unwrap();
            game.apply_staged_pack(staged).unwrap();
            assert_ne!(game.pack.render.generation, old_generation);
            assert_eq!(
                game.native_draw_model(&mut surface, model, 0xFF12_3456),
                Err(ModelError::StaleModel)
            );
            assert_eq!(bytes(&surface.vertices), before);
            let fresh = game.render_assets().model(&id).unwrap();
            assert_ne!(fresh, model);
            assert_eq!(
                game.native_draw_model(&mut surface, fresh, 0xFF12_3456),
                Ok(())
            );
        });
    }

    fn rows(m: Mat4) -> [f32; 12] {
        let c = m.to_cols_array();
        [
            c[0], c[4], c[8], c[12], c[1], c[5], c[9], c[13], c[2], c[6], c[10], c[14],
        ]
    }

    #[test]
    #[ignore = "daily"]
    fn model_tint_alpha_agrees_on_keep_deferred_and_batch() {
        use super::super::host::draw::GameWorldDrawContext;
        use horizon_client::gfx::entity_pixel_test::{self, PreparedInstanceDraw};
        use mod_api::{LightCoords, ModelInstance, Overlay, WorldDrawContext};
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                horizon_client::gfx::cap_prepared_instance_slots(u64::MAX);
                horizon_client::gfx::set_test_prepared_generation(None);
            }
        }
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _restore = Restore;
            let id = Identifier::parse("minecraft:block/grass_block").unwrap();
            let model = game.render_assets().model(&id).unwrap();
            let generation = mod_api::__private::game::Fields::fields(&model).generation;
            horizon_client::gfx::set_test_prepared_generation(Some(generation));
            horizon_client::gfx::cap_prepared_instance_slots(8);
            let local = Mat4::from_scale_rotation_translation(
                Vec3::new(0.85, 1.15, 0.7),
                Quat::from_rotation_y(0.6),
                Vec3::new(0.12, -0.05, 0.08),
            );
            let origin = DVec3::new(8_000_000.5, 70.0, -4_000_000.25);
            let camera = DVec3::new(8_000_000.0, 70.2, -4_000_000.0);
            let tint = 0x40FF_3040;
            let mut spun = draw();
            spun.prepared = true;
            spun.light = 0xF0F0;
            spun.poses = vec![local];
            spun.spin([0.0, 1.0, 0.0], [0.5; 3], 0.0, 0.0);
            {
                let mut ctx = GameBlockEntityDrawContext {
                    game,
                    surface: &mut spun,
                };
                ctx.model(model, tint).unwrap();
            }
            let mut kept = draw();
            kept.prepared = true;
            kept.light = 0xF0F0;
            kept.poses = vec![local];
            {
                let mut ctx = GameBlockEntityDrawContext {
                    game,
                    surface: &mut kept,
                };
                ctx.model(model, tint).unwrap();
                ctx.keep();
            }
            game.finish_prepared_draw(&mut kept, origin, camera);
            assert_eq!(spun.vertices.len(), kept.vertices.len());
            for (spun, kept) in spun.vertices.iter().zip(kept.vertices.iter()) {
                assert_eq!(spun.color, kept.color, "spin and keep tint alpha differ");
            }
            let slot = mod_api::__private::game::Fields::fields(&model).slot;
            let faces = game.standalone_geometry.faces(slot).unwrap();
            let (quads, _) = kept.vertices.as_chunks::<4>();
            assert!(
                quads
                    .iter()
                    .zip(faces)
                    .any(|(quad, face)| face.tint_index < 0 && quad[0].color >> 24 == 255),
                "an untinted face stays opaque"
            );
            assert!(
                quads
                    .iter()
                    .zip(faces)
                    .any(|(quad, face)| face.tint_index >= 0 && quad[0].color >> 24 == 0x40),
                "a tinted face takes the tint alpha"
            );
            let shift = (origin - camera).as_vec3();
            for vertex in &mut kept.vertices {
                vertex.pos = (Vec3::from(vertex.pos) + shift).to_array();
            }
            let mut deferred = draw();
            deferred.prepared = true;
            deferred.light = 0xF0F0;
            deferred.poses = vec![local];
            {
                let mut ctx = GameBlockEntityDrawContext {
                    game,
                    surface: &mut deferred,
                };
                ctx.model(model, tint).unwrap();
            }
            game.prepared_model_draws.borrow_mut().clear();
            game.finish_prepared_draw(&mut deferred, origin, camera);
            let deferred_instance = game.prepared_model_draws.borrow()[0].instance;
            game.prepared_model_draws.borrow_mut().clear();
            let mut batch = crate::world_geometry::WorldGeometry::default();
            batch.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
            let copy = ModelInstance::new(
                origin.to_array(),
                rows(local),
                tint,
                LightCoords::FULL_BRIGHT,
                Overlay::NONE,
            );
            {
                let mut ctx = GameWorldDrawContext {
                    game,
                    surface: &mut batch,
                };
                ctx.draw_model_instances(model, &[copy]).unwrap();
            }
            let mut entities = Vec::new();
            game.commit_model_instances(&mut batch, camera, &mut entities);
            let batch_instance = game.prepared_model_draws.borrow()[0].instance;
            let alpha = 0x40 as f32 / 255.0;
            assert!((deferred_instance.tint[3] - alpha).abs() < 1e-6);
            assert!((batch_instance.tint[3] - alpha).abs() < 1e-6);
            let atlas = &game.gui.atlas;
            let pixels = atlas.pixels();
            let uploaded = game.standalone_geometry.generation();
            let (vertices, ranges) = game.standalone_geometry.prepared_upload();
            let view = Mat4::from_scale_rotation_translation(
                Vec3::new(1.4, 1.4, 0.2),
                Quat::IDENTITY,
                Vec3::new(-0.55, -0.85, 0.5),
            );
            let cpu = entity_pixel_test::render(
                &kept.vertices,
                [atlas.width, atlas.height],
                &pixels,
                view,
                true,
            )
            .expect("keep pixels");
            let gpu = |instance: &horizon_client::gfx::PreparedModelInstance| {
                entity_pixel_test::render_instance(PreparedInstanceDraw {
                    vertices: &vertices,
                    ranges: ranges.clone(),
                    uploaded,
                    requested: uploaded,
                    slot,
                    instances: std::slice::from_ref(instance),
                    per_copy: false,
                    hdr: true,
                    atlas_size: [atlas.width, atlas.height],
                    atlas: &pixels,
                    view_proj: view,
                })
                .expect("instance pixels")
            };
            let deferred_pixels = gpu(&deferred_instance);
            let batch_pixels = gpu(&batch_instance);
            let worst = |a: &[u8], b: &[u8]| {
                a.iter()
                    .zip(b)
                    .fold(0u8, |worst, (p, q)| worst.max(p.abs_diff(*q)))
            };
            assert_eq!(worst(&cpu, &deferred_pixels), 0, "keep and deferred differ");
            assert_eq!(worst(&cpu, &batch_pixels), 0, "keep and batch differ");
        });
    }

    /// Under a `shaders/` pack, a batch copy and the per-copy `model()` route draw the same
    /// vertices in a block-entity run, so our probe pack (one flat colour per program) paints
    /// both with `gbuffers_block`. Without a pack the batch marks no run and bakes the same.
    #[test]
    #[ignore = "daily"]
    fn a_pack_shades_batch_and_per_copy_models_with_one_program() {
        use super::super::host::draw::GameWorldDrawContext;
        use horizon_client::gfx::entity_pixel_test::{self, PACK_COLOURS};
        use mod_api::WorldDrawContext;
        use mod_api::{LightCoords, ModelInstance, Overlay};
        let _fixture =
            horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let id = Identifier::parse("minecraft:block/grass_block").unwrap();
            let model = game.render_assets().model(&id).unwrap();
            let local = Mat4::from_scale_rotation_translation(
                Vec3::new(0.85, 1.15, 0.7),
                Quat::from_rotation_y(0.6),
                Vec3::new(0.12, -0.05, 0.08),
            );
            let corner = DVec3::new(8_000_000.0, 70.0, -4_000_001.0);
            let camera = DVec3::new(8_000_000.3, 70.4, -4_000_003.0);
            let tint = 0xFF80_C040;
            let light = LightCoords::new(3, 15).unwrap();
            let take_spans = |game: &Game<'_>| std::mem::take(&mut *game.entity_spans.borrow_mut());
            let batch = |game: &mut Game<'_>| {
                let mut draw = crate::world_geometry::WorldGeometry::default();
                draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
                let copy =
                    ModelInstance::new(corner.to_array(), rows(local), tint, light, Overlay::NONE);
                GameWorldDrawContext {
                    game,
                    surface: &mut draw,
                }
                .draw_model_instances(model, &[copy])
                .unwrap();
                let mut entities = Vec::new();
                game.commit_model_instances(&mut draw, camera, &mut entities);
                (entities, take_spans(game))
            };
            take_spans(game);
            let (plain, plain_spans) = batch(game);
            assert!(
                !plain.is_empty() && plain_spans.is_empty(),
                "no pack, no run"
            );

            game.pack_ids = Some(Default::default());
            // What `mod_block_entity_geometry` does around a mod's `model()` call.
            let mut per_copy = draw();
            per_copy.poses = vec![local];
            per_copy.light = 0x30F0;
            game.mark_block_entity(0, 1);
            GameBlockEntityDrawContext {
                game,
                surface: &mut per_copy,
            }
            .model(model, tint)
            .unwrap();
            game.finish_prepared_draw(&mut per_copy, corner, camera);
            let shift = (corner - camera).as_vec3();
            for vertex in &mut per_copy.vertices {
                vertex.pos = (Vec3::from(vertex.pos) + shift).to_array();
            }
            let per_copy_spans = take_spans(game);
            let (copies, copy_spans) = batch(game);
            // Independent run-boundary expectations for equal and alternating overlays.
            for (overlays, expected) in [
                (vec![], vec![]),
                (vec![Overlay::NONE; 3], vec![0]),
                (
                    vec![Overlay::NONE, Overlay::new(0, true).unwrap(), Overlay::NONE],
                    vec![0, 1, 2],
                ),
            ] {
                let mut surface = crate::world_geometry::WorldGeometry::default();
                surface.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
                let instances: Vec<_> = overlays
                    .into_iter()
                    .map(|overlay| {
                        ModelInstance::new(corner.to_array(), rows(local), tint, light, overlay)
                    })
                    .collect();
                GameWorldDrawContext {
                    game,
                    surface: &mut surface,
                }
                .draw_model_instances(model, &instances)
                .unwrap();
                let mut vertices = Vec::new();
                game.commit_model_instances(&mut surface, camera, &mut vertices);
                let spans = take_spans(game);
                assert_eq!(
                    spans.iter().map(|s| s.start as usize).collect::<Vec<_>>(),
                    expected
                        .into_iter()
                        .map(|i| i * copies.len())
                        .collect::<Vec<_>>()
                );
                assert!(spans.iter().all(
                    |s| s.id == 0 && s.stage == horizon_shaders::render_stage("BLOCK_ENTITIES")
                ));
            }
            game.pack_ids = None;
            let bytes = |v: &[Vertex]| bytemuck::cast_slice::<Vertex, u8>(v).to_vec();
            assert_eq!(bytes(&copies), bytes(&per_copy.vertices), "route vertices");
            assert_eq!(bytes(&copies), bytes(&plain), "the pack changed the bake");
            let pixels = |vertices: &[Vertex], spans: &[_]| {
                entity_pixel_test::render_pack(vertices, spans).expect("software Vulkan pack")
            };
            let reference = pixels(&per_copy.vertices, &per_copy_spans);
            let painted: Vec<_> = reference.iter().filter(|p| p[..3] != [0; 3]).collect();
            assert!(
                painted.len() > 20,
                "the probe pack drew {} pixels",
                painted.len()
            );
            assert!(
                painted.iter().all(|p| **p == PACK_COLOURS[1]),
                "gbuffers_block"
            );
            let batch = pixels(&copies, &copy_spans);
            let differing = batch.iter().zip(&reference).filter(|(a, b)| a != b).count();
            assert_eq!(differing, 0, "batch pixels differ from per-copy ones");
        });
    }

    /// Each mod block is asked once, whatever its number of states; vanilla blocks never are;
    /// an answer that isn't finite and above 0 keeps the default; the gather reaches the
    /// furthest.
    #[test]
    fn view_distances_are_asked_once_per_mod_block() {
        let states = [
            (1, "minecraft:stone"),
            (2, "mymod:beam"),
            (3, "mymod:beam"),
            (4, "mymod:screw"),
            (5, "mymod:gear"),
        ];
        let mut asked = Vec::new();
        let distances = ViewDistances::of_states(states.into_iter(), |block| {
            asked.push(block.to_owned());
            match block {
                "mymod:beam" => 256.0,
                "mymod:screw" => f64::NAN,
                _ => VIEW_DISTANCE,
            }
        });
        assert_eq!(asked, ["mymod:beam", "mymod:screw", "mymod:gear"]);
        assert_eq!(distances.of(2), 256.0);
        assert_eq!(distances.of(3), 256.0);
        assert_eq!(distances.of(4), VIEW_DISTANCE);
        assert_eq!(distances.of(5), VIEW_DISTANCE);
        assert_eq!(distances.of(1), VIEW_DISTANCE);
        assert_eq!(distances.furthest, 256.0);
        let none = ViewDistances::of_states(std::iter::empty(), |_| unreachable!());
        assert_eq!(none.furthest, VIEW_DISTANCE);
    }

    /// `BlockEntityDrawContext::text` lays the font's glyphs out under the pose, a quad per
    /// glyph from left to right, in the frame's light and the opaque colour it was given, with
    /// the text's styles: bold widens it and doubles its glyphs, and an outline (black too)
    /// rings each glyph with eight copies behind the text.
    #[test]
    #[ignore = "daily"]
    fn text_lays_glyphs_out_under_the_pose_in_the_frames_light() {
        super::super::native_entity_refs::tests::with_game(|game| {
            // The server fixture only measures fonts; this test needs drawable glyphs.
            game.gui.atlas = horizon_client::hud::HudAtlas::build(
                &horizon_assets::resource_source::ResourceSource::directory(
                    game.options.resources.to_path_buf(),
                ),
            )
            .unwrap();
            let plain = mod_api::Text::literal("AÁ");
            let mut style = mod_api::text::TextStyle::default();
            style.bold = Some(true);
            let bold = mod_api::Text::literal("A").with_style(style);
            let mut surface = draw();
            let mut drawn = GameBlockEntityDrawContext {
                game,
                surface: &mut surface,
            };
            assert_eq!(drawn.text_width(&mod_api::Text::literal("A")), Ok(6.0));
            assert_eq!(drawn.text_width(&plain), Ok(12.0));
            // Font.width: bold adds a pixel a glyph.
            assert_eq!(drawn.text_width(&bold), Ok(7.0));
            assert_eq!(
                drawn.text(&plain, [0.0, 0.0], 0xFF0000, false, None),
                Ok(12.0)
            );
            assert_eq!(surface.vertices.len(), 8, "a quad per glyph");
            // Vanilla's bitmap providers: A is 8x8 with ascent 7; Á is 9x12 with ascent 10.
            // GlyphBitmap places the top at 7 - ascent; BakedSheetGlyph adds the pen's position.
            let mut at: Vec<[f32; 3]> = surface.vertices.iter().map(|v| v.pos).collect();
            at.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(
                at,
                [
                    [10.0, 0.0, 0.0],
                    [10.0, 8.0, 0.0],
                    [16.0, -3.0, 0.0],
                    [16.0, 9.0, 0.0],
                    [18.0, 0.0, 0.0],
                    [18.0, 8.0, 0.0],
                    [25.0, -3.0, 0.0],
                    [25.0, 9.0, 0.0],
                ]
            );
            // Red, as a vertex colour stores it (ABGR), opaque.
            assert!(surface.vertices.iter().all(|v| v.color == 0xFF00_00FF));
            assert!(surface.vertices.iter().all(|v| v.light == 0xF0F0));

            // Bold: each glyph again a pixel to the right (Font's bold offset).
            surface.vertices.clear();
            let mut drawn = GameBlockEntityDrawContext {
                game,
                surface: &mut surface,
            };
            assert_eq!(drawn.text(&bold, [0.0, 0.0], 0xFFFFFF, true, None), Ok(7.0));
            assert_eq!(surface.vertices.len(), 8, "the glyph twice");
            assert!(surface.vertices.iter().all(|v| v.light == 240 | 240 << 8));

            // A black outline: eight rings behind, then the text a hair in front of them.
            surface.vertices.clear();
            let mut drawn = GameBlockEntityDrawContext {
                game,
                surface: &mut surface,
            };
            drawn
                .text(
                    &mod_api::Text::literal("A"),
                    [0.0, 0.0],
                    0xFFFFFF,
                    true,
                    Some(0),
                )
                .unwrap();
            assert_eq!(surface.vertices.len(), 9 * 4);
            let (rings, front) = surface.vertices.split_at(8 * 4);
            assert!(
                rings
                    .iter()
                    .all(|v| v.color == 0xFF00_0000 && v.pos[2] == 0.0)
            );
            assert!(
                front
                    .iter()
                    .all(|v| v.color == u32::MAX && v.pos[2] == TEXT_OVER_OUTLINE)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fractional_text_advance_rounds_up_for_drawing_and_measurement() {
        use horizon_assets::resource_source::{Resource, ResourceSource};
        super::super::native_entity_refs::tests::with_game(|game| {
            let source = ResourceSource::indexed(std::collections::BTreeMap::from([(
                "assets/minecraft/font/default.json".into(),
                Resource::bytes(
                    br#"{"providers":[{"type":"space","advances":{"X":2.25}}]}"#.to_vec(),
                ),
            )]));
            game.gui.atlas.font = horizon_client::font::Font::metrics(&source);
            let mut surface = draw();
            let mut drawn = GameBlockEntityDrawContext {
                game,
                surface: &mut surface,
            };
            let text = mod_api::Text::literal("XX");
            assert_eq!(drawn.text_width(&text), Ok(5.0));
            assert_eq!(drawn.text(&text, [0.0; 2], 0xFFFFFF, false, None), Ok(5.0));
            assert_eq!(
                drawn.text(&text, [0.0; 2], 0xFFFFFF, true, Some(0)),
                Ok(5.0)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn animation_clock_survives_pause_freeze_resume_and_time_updates() {
        use horizon_protocol::packets::play;
        use std::time::Duration;
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.clock = horizon_client::clock::FixedStep::client();
            game.texture_ticks = 0;
            game.clock.advance(Duration::from_millis(75), 50.0);
            game.tick_frame_visuals(true);
            assert_eq!(game.animation_time(), 1.5);
            game.clock.end_frame(true);
            game.clock.advance(Duration::from_millis(50), 50.0);
            assert_eq!(game.animation_time(), 1.5);
            game.clock.end_frame(false);
            game.clock.set_frozen(true);
            // Freeze requests become the frame's running decision at the
            // tick boundary, before end_frame snapshots it for interpolation.
            assert!(!game.clock.world_runs());
            game.clock.end_frame(false);
            assert_eq!(game.animation_time(), 2.0);
            game.clock.advance(Duration::from_millis(25), 50.0);
            let running = game.clock.world_runs();
            game.tick_frame_visuals(running);
            assert_eq!(game.texture_ticks, 1);
            assert_eq!(game.animation_time(), 2.0);
            assert_eq!(game.clock.camera_fraction(), 0.0);
            game.handle_packet(play::Clientbound::SetTime(play::SetTime {
                game_time: 0,
                clocks: vec![],
            }))
            .unwrap();
            assert_eq!(game.animation_time(), 2.0);
            game.clock.set_frozen(false);
            assert!(game.clock.world_runs());
            game.clock.end_frame(false);
            game.clock.advance(Duration::from_millis(75), 50.0);
            let running = game.clock.world_runs();
            game.tick_frame_visuals(running);
            assert_eq!(game.animation_time(), 2.5);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn atlas_reset_discards_queued_text_uploads() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.text_patches
                .borrow_mut()
                .push(horizon_client::font::Patch {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                    rgba: vec![255; 4],
                });
            game.forget_atlas_slots();
            assert!(game.text_patches.borrow().is_empty());
        });
    }

    /// A face a mod builds with `CubeFace::new` and `with_uv` draws in its sprite through
    /// `BlockEntityDrawContext::cube`, its UVs cut from the sprite; an unknown sprite's face
    /// is left out and the call says so.
    #[test]
    #[ignore = "daily"]
    fn a_mod_built_cube_face_draws_in_its_sprite() {
        super::super::native_entity_refs::tests::with_game(|game| {
            // A server-side game holds only the font, so the sprite is given its place.
            game.gui
                .atlas
                .sprites
                .insert("mymod:block/casing".into(), sprite());
            let casing = sprite();
            let mut surface = draw();
            let mut drawn = GameBlockEntityDrawContext {
                game,
                surface: &mut surface,
            };
            let mut faces = [None; 6];
            // Up, the casing's top-left quarter.
            faces[1] =
                Some(mod_api::CubeFace::new("mymod:block/casing").with_uv([0.0, 0.0, 8.0, 8.0]));
            assert!(drawn.cube([0.0; 3], [16.0; 3], faces, 0xFFFFFF));
            assert_eq!(surface.vertices.len(), 4, "one face");
            let (mid_u, mid_v) = ((casing.u0 + casing.u1) / 2.0, (casing.v0 + casing.v1) / 2.0);
            for v in &surface.vertices {
                assert_eq!(v.pos[1], 1.0, "a 16-texel box's top, in blocks");
                assert!((casing.u0..=mid_u).contains(&v.uv[0]), "{:?}", v.uv);
                assert!((casing.v0..=mid_v).contains(&v.uv[1]), "{:?}", v.uv);
            }

            let mut surface = draw();
            let mut drawn = GameBlockEntityDrawContext {
                game,
                surface: &mut surface,
            };
            faces[0] = Some(mod_api::CubeFace::new("mymod:block/missing"));
            assert!(!drawn.cube([0.0; 3], [16.0; 3], faces, 0xFFFFFF));
            assert_eq!(surface.vertices.len(), 4, "the casing face alone");
        });
    }

    #[test]
    fn the_pose_stack_turns_about_its_pivot_and_pops_back() {
        let mut d = draw();
        d.push();
        d.rotate_about([0.0, 1.0, 0.0], 90.0, [0.5, 0.5, 0.5]);
        // (1, 0, 0.5) turns a quarter about the block's centre to (0.5, 0, 0).
        let p = d.pose().transform_point3(Vec3::new(1.0, 0.0, 0.5));
        assert!(p.abs_diff_eq(Vec3::new(10.5, 0.0, 0.0), 1e-5), "{p}");
        d.pop();
        d.pop();
        // Popping past the block's own pose keeps it.
        let p = d.pose().transform_point3(Vec3::ZERO);
        assert_eq!(p, Vec3::new(10.0, 0.0, 0.0));
        d.translate([0.0, 2.0, 0.0]);
        d.scale([2.0, 2.0, 2.0]);
        let p = d.pose().transform_point3(Vec3::ONE);
        assert_eq!(p, Vec3::new(12.0, 4.0, 2.0));
    }

    /// An arm a block east of the frame's origin, turned a quarter about z,
    /// with a hand a block below its pivot: `translateAndRotate` turns each
    /// part about its own pivot, then moves it, and a child goes with its
    /// parent. Expected corners are worked out by hand from JOML's
    /// `rotationZYX` (a right-handed quarter turn takes +x to +y).
    #[test]
    fn a_model_part_draws_turned_about_its_pivot_and_carries_its_children() {
        use horizon_core::geometry::Direction as Face;
        use mod_api::{CubeListBuilder, LayerDefinition, MeshDefinition, PartPose};
        let mut mesh = MeshDefinition::new();
        let root = mesh.root();
        let cube = |face| CubeListBuilder::create().add_box_faces([0.0; 3], [16.0; 3], &[face]);
        let arm = mesh.add_or_replace_child(
            root,
            "arm",
            cube(Face::South),
            PartPose::offset_and_rotation(16.0, 0.0, 0.0, 0.0, 0.0, std::f32::consts::FRAC_PI_2),
        );
        mesh.add_or_replace_child(
            arm,
            "hand",
            cube(Face::North),
            PartPose::offset(0.0, 16.0, 0.0),
        );
        let mut model = LayerDefinition::create(mesh, 64, 64).bake_root();
        let drawn = |model: &ModelPart| {
            let mut d = draw();
            draw_model_part(&mut d, model, sprite(), 0xFF_FFFF);
            d.into_vertices()
        };
        let near = |v: &Vertex, at: [f32; 3]| {
            assert!(
                Vec3::from(v.pos).abs_diff_eq(Vec3::from(at), 1e-5),
                "{:?} not {at:?}",
                v.pos
            );
        };

        let all = drawn(&model);
        assert_eq!(all.len(), 8);
        // The arm's south face, (0, 0, 1) (1, 0, 1) (1, 1, 1) (0, 1, 1) in
        // its frame, turned and moved a block east, then the frame's 10.
        for (v, at) in all.iter().zip([
            [11.0, 0.0, 1.0],
            [11.0, 1.0, 1.0],
            [10.0, 1.0, 1.0],
            [10.0, 0.0, 1.0],
        ]) {
            near(v, at);
        }
        // Its net's last strip, 48 to 64 across and 16 to 32 down, in the sprite.
        assert_eq!(all[0].uv, [0.75, 0.3125]);
        // The hand's north face starts at its (1, 0, 0), the arm's (1, 1, 0).
        near(&all[4], [10.0, 1.0, 0.0]);
        near(&all[5], [10.0, 0.0, 0.0]);

        let arm = model.get_child_mut("arm").unwrap();
        arm.skip_draw = true;
        let hand_only = drawn(&model);
        assert_eq!(hand_only.len(), 4);
        near(&hand_only[0], [10.0, 1.0, 0.0]);
        model.get_child_mut("arm").unwrap().visible = false;
        assert!(drawn(&model).is_empty());
    }

    /// A mod registers a layer (`register_layer_definitions`) at start: the game bakes it by its
    /// id and draws it, before and after a resource reload, beside vanilla's layers. The cube's
    /// south face, (0, 0, 1) to (1, 1, 1) in its part's frame, sits a block east of the part's
    /// origin and then the frame's 10.
    #[test]
    #[ignore = "daily"]
    fn a_registered_layer_bakes_and_draws_before_and_after_a_reload() {
        use horizon_core::geometry::Direction as Face;
        use mod_api::{CubeListBuilder, LayerDefinition, MeshDefinition, PartPose};
        struct Golem;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Golem {
            fn register_layer_definitions(
                &self,
                _: &mod_api::RegistrationContext,
                event: &mut mod_api::RegisterLayerDefinitionsEvent<'_>,
            ) {
                let mut mesh = MeshDefinition::new();
                let root = mesh.root();
                mesh.add_or_replace_child(
                    root,
                    "body",
                    CubeListBuilder::create().add_box_faces([0.0; 3], [16.0; 3], &[Face::South]),
                    PartPose::offset(16.0, 0.0, 0.0),
                );
                event.layers.push((
                    "golem_mod:golem#main".into(),
                    LayerDefinition::create(mesh, 64, 64),
                ));
            }
        }
        let drawn = |game: &Game<'_>| {
            let part = game
                .bake_layer("golem_mod:golem#main")
                .expect("the mod's layer bakes");
            let mut d = draw();
            let mut ctx = GameBlockEntityDrawContext::new(game, &mut d);
            assert!(ctx.model_part(&part, "entity/zombie/zombie", 0xFF_FFFF));
            d.into_vertices().iter().map(|v| v.pos).collect::<Vec<_>>()
        };
        let face = [
            [11.0, 0.0, 1.0],
            [12.0, 0.0, 1.0],
            [12.0, 1.0, 1.0],
            [11.0, 1.0, 1.0],
        ];
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("golem_mod", Box::new(Golem))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                crate::game::mods::register_layer_definitions(
                    crate::game::execution_role::ExecutionRole::Client,
                    std::path::Path::new("."),
                );
                assert_eq!(drawn(game), face);
                assert!(game.bake_layer("golem_mod:other#main").is_none());
                assert!(game.bake_layer("minecraft:zombie#main").is_some());
                game.spawn_pack_reload(crate::game::packs::ReloadKind::Selection)
                    .unwrap();
                let started = std::time::Instant::now();
                while game.pack_reload.is_some() {
                    assert!(
                        started.elapsed().as_secs() < 300,
                        "the reload never finished"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    game.drive_pack_reload();
                }
                assert_eq!(drawn(game), face, "the same layer after the reload");
            });
        });
    }

    #[test]
    fn a_quad_lands_in_its_sprite_lit_and_shaded() {
        let mut d = draw();
        // An upward face: full brightness under vanilla's level lights is
        // below 1 (two lights), so the colour is shaded but opaque.
        d.quad(
            [
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, 0.0],
            ],
            [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
            sprite(),
            0xFFFFFF,
        );
        assert_eq!(d.vertices.len(), 4);
        let v = d.vertices[2];
        assert_eq!(v.pos, [11.0, 1.0, 1.0]);
        assert_eq!(v.uv, [0.75, 0.5]);
        assert_eq!(v.light, 0xF0F0);
        let up = diffuse(Vec3::Y, diffuse_lights(false));
        assert_eq!(v.color, shaded(0xFFFFFF, up));
        assert_eq!(v.color >> 24, 0xFF);
    }

    /// Each face of a block, with what vanilla's entity lighting leaves of a colour on it:
    /// `minecraft_mix_light` (`min(1, 0.4 + 0.6 * (max(0, l0.n) + max(0, l1.n)))`) under
    /// `Lighting`'s level lights `l0 = (0.2, 1, -0.7)` and `l1 = (-0.2, 1, 0.7)`, normalised:
    /// down 0.4, up 1 (clamped), north and south 0.4 + 0.6 * 0.7 / sqrt(1.53), east and west
    /// 0.4 + 0.6 * 0.2 / sqrt(1.53). Worked by hand, not by the code under test.
    const VANILLA_SHADE: [(Direction, [f32; 3], f32); 6] = [
        (Direction::Down, [0.0, -1.0, 0.0], 0.4),
        (Direction::Up, [0.0, 1.0, 0.0], 1.0),
        (Direction::North, [0.0, 0.0, -1.0], 0.739_567),
        (Direction::South, [0.0, 0.0, 1.0], 0.739_567),
        (Direction::West, [-1.0, 0.0, 0.0], 0.497_014),
        (Direction::East, [1.0, 0.0, 0.0], 0.497_014),
    ];

    /// A whole block's face towards `direction`, as `FaceBakery` bakes a model element's.
    fn block_face(direction: Direction) -> horizon_assets::bake::ModelQuad {
        let (from, to) = ([0.0; 3], [16.0; 3]);
        let material = Material {
            sprite: String::new(),
            force_translucent: false,
        };
        bake_flat_face(
            from,
            to,
            default_uv(from, to, direction),
            direction,
            material,
            -1,
        )
        .unwrap()
    }

    /// `draw` with its block's six faces drawn, one quad each, in `VANILLA_SHADE`'s order: as
    /// `quad` draws them (`model` set), or as `model` and `block` draw a model's faces.
    fn six_faces(draw: &mut BlockEntityDraw, model: bool) {
        for (direction, _, _) in VANILLA_SHADE {
            let quad = block_face(direction);
            let start = draw.vertices.len();
            if model {
                let face = PreparedModelFace::new(&quad, sprite());
                super::super::minecarts::emit_model_faces(
                    [(face, draw.light)],
                    draw.pose(),
                    true,
                    |_| None,
                    &mut draw.vertices,
                );
                draw.shade_from(start);
            } else {
                draw.quad(quad.positions, quad.uv, sprite(), 0xFFFFFF);
            }
        }
    }

    /// `set_shade(false)` (`RenderTypes.text`): a quad keeps its tint whichever way it faces, and
    /// a model's faces lose the normal the entity shader shades by, while shaded ones keep
    /// vanilla's entity shading; an unshaded model is never handed to the prepared (GPU
    /// instance) path, which shades its copies by their normals.
    #[test]
    fn an_unshaded_face_is_lit_by_its_light_alone_whichever_way_it_faces() {
        let mut shaded_draw = draw();
        six_faces(&mut shaded_draw, false);
        for (i, (direction, _, shade)) in VANILLA_SHADE.into_iter().enumerate() {
            let v = shaded_draw.vertices[i * 4];
            let want = 255.0 * shade;
            for channel in v.color.to_le_bytes()[..3].iter() {
                assert!(
                    (f32::from(*channel) - want).abs() <= 1.0,
                    "{direction:?}: {:#x} for {want}",
                    v.color
                );
            }
        }
        let mut model = draw();
        six_faces(&mut model, true);
        assert!(
            model
                .vertices
                .iter()
                .all(|v| horizon_client::mesher::culls_back(v.normal)),
            "block model faces cull their back faces"
        );

        let mut unshaded = draw();
        unshaded.shade = false;
        six_faces(&mut unshaded, false);
        six_faces(&mut unshaded, true);
        assert_eq!(unshaded.vertices.len(), 48);
        for (i, v) in unshaded.vertices.iter().enumerate() {
            assert_eq!(v.color, u32::MAX);
            assert_eq!(
                v.normal[3],
                if i < 24 { 0 } else { 1 },
                "no direction shading; model faces stay culled with the baked colour"
            );
            assert_eq!(v.light, 0xF0F0);
        }
        // The model faces keep their outward normal for a shader pack's own lighting.
        assert_eq!(unshaded.vertices[24].normal[..3], [0, -127, 0]);

        unshaded.prepared = true;
        assert!(!unshaded.defer_model(0, 1, u32::MAX));
        unshaded.shade = true;
        assert!(unshaded.defer_model(0, 1, u32::MAX));
    }

    /// The pixels vanilla draws a full-bright white face in, shaded (an entity render type) and
    /// not (`RenderTypes.text`), facing each way, through the real entity shader: the texel
    /// times the light map's colour (the test frame's is 128, 192, 255), times `VANILLA_SHADE`
    /// when shaded. Both routes: `quad`'s baked colour and a model's shader-lit normal.
    #[test]
    #[ignore = "daily"]
    fn unshaded_faces_draw_the_texel_and_shaded_ones_vanillas_entity_shading() {
        const LIGHT_MAP: [f32; 3] = [128.0, 192.0, 255.0];
        let white = [255u8; 16 * 16 * 4];
        let full = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        for model in [false, true] {
            for shade in [true, false] {
                let mut d = draw();
                d.poses = vec![Mat4::IDENTITY];
                d.shade = shade;
                for (direction, normal, vanilla) in VANILLA_SHADE {
                    let quad = block_face(direction);
                    d.vertices.clear();
                    if model {
                        let face = PreparedModelFace::new(&quad, full);
                        super::super::minecarts::emit_model_faces(
                            [(face, d.light)],
                            Mat4::IDENTITY,
                            true,
                            |_| None,
                            &mut d.vertices,
                        );
                        d.shade_from(0);
                    } else {
                        d.quad(quad.positions, quad.uv, full, 0xFFFFFF);
                    }
                    // Look straight at the face: its outward normal turned towards the viewer.
                    let normal = Vec3::from_array(normal);
                    let centre = Vec3::splat(0.5) + normal * 0.5;
                    let view = Mat4::from_translation(Vec3::new(0.0, 0.0, 0.5))
                        * Mat4::from_scale(Vec3::new(1.5, 1.5, 0.1))
                        * Mat4::from_quat(Quat::from_rotation_arc(normal, Vec3::Z))
                        * Mat4::from_translation(-centre);
                    let pixels = horizon_client::gfx::entity_pixel_test::render(
                        &d.vertices,
                        [16, 16],
                        &white,
                        view,
                        false,
                    )
                    .expect("software Vulkan entity pixels");
                    let at = (32 * 64 + 32) * 4;
                    let factor = if shade { vanilla } else { 1.0 };
                    for (got, light) in pixels[at..at + 3].iter().zip(LIGHT_MAP) {
                        let want = light * factor;
                        assert!(
                            (f32::from(*got) - want).abs() <= 1.0,
                            "model {model}, shade {shade}, {direction:?}: {got} for {want}"
                        );
                    }
                }
            }
        }
    }

    /// A frustum that sees nothing.
    struct Blind;
    impl Cull for Blind {
        fn intersects(&self, _: Vec3, _: Vec3) -> bool {
            false
        }
        fn contains(&self, _: Vec3, _: Vec3) -> bool {
            false
        }
    }

    #[test]
    fn infinite_bounds_and_frames_without_a_frustum_are_never_culled() {
        let origin = Vec3::new(1.0e6, 0.0, 0.0);
        let infinite = [f32::NEG_INFINITY, 0.0, 0.0, f32::INFINITY, 1.0, 1.0];
        assert!(!in_frustum(Some(&Blind), origin, DEFAULT_BOUNDS));
        assert!(in_frustum(Some(&Blind), origin, infinite));
        assert!(in_frustum(None::<&Blind>, origin, DEFAULT_BOUNDS));
    }

    #[test]
    fn a_tint_keeps_its_channels_in_vertex_order() {
        // The vertex colour is RGBA8 read little-endian: red in the low byte.
        assert_eq!(shaded(0x10_20_30, 1.0), 0xFF_30_20_10);
    }

    fn machine() -> ModRevision {
        ModBlockEntity::new("mymod:machine".into(), Default::default()).revision()
    }

    fn vertex(x: f32) -> Vertex {
        Vertex {
            pos: [x, 0.0, 0.0],
            ..bytemuck::Zeroable::zeroed()
        }
    }

    const KEY: KeptKey = KeptKey {
        dim: Dim::Overworld,
        state: 7,
        light: 0xF0F0,
        glyphs: 0,
    };

    /// A part drawn after `spin` turns about its pivot by the animation clock
    /// (90 degrees a tick about +y takes +x to -z, by the right
    /// hand), its normal with it; what is drawn after `still` and before the
    /// spin stays; all of it is moved by the origin.
    #[test]
    fn a_spinning_part_turns_with_the_animation_clock_and_the_rest_stays() {
        let mut draw = draw();
        let at = |x: f32, y: f32, z: f32, normal: [i8; 4]| Vertex {
            pos: [x, y, z],
            normal,
            ..bytemuck::Zeroable::zeroed()
        };
        draw.vertices.push(at(1.0, 0.5, 0.5, [0; 4]));
        draw.spin([0.0, 1.0, 0.0], [0.5, 0.5, 0.5], 90.0, 0.0);
        draw.vertices.push(at(1.0, 0.5, 0.5, [127, 0, 0, 127]));
        draw.still();
        draw.vertices.push(at(0.0, 0.0, 0.0, [0; 4]));
        let origin = Vec3::new(10.0, 0.0, 0.0);
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
        // A tick and a half: 135 degrees.
        let mut out = Vec::new();
        place_turning(&draw.vertices, &draw.spins, 1.5, origin, &mut out);
        assert!(close(out[0].pos, [11.0, 0.5, 0.5]), "{:?}", out[0].pos);
        let h = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
        assert!(
            close(out[1].pos, [10.5 - h, 0.5, 0.5 - h]),
            "{:?}",
            out[1].pos
        );
        assert!(close(out[2].pos, [10.0, 0.0, 0.0]), "{:?}", out[2].pos);
        // One tick: a quarter turn, +x to -z, the normal along.
        out.clear();
        place_turning(&draw.vertices, &draw.spins, 1.0, origin, &mut out);
        assert!(close(out[1].pos, [10.5, 0.5, 0.0]), "{:?}", out[1].pos);
        assert_eq!(out[1].normal, [0, 0, -127, 127]);
        // Four ticks: all the way round, and a long session's late clock is no
        // less exact.
        out.clear();
        place_turning(
            &draw.vertices,
            &draw.spins,
            4_000_000_000.0,
            origin,
            &mut out,
        );
        assert!(close(out[1].pos, [11.0, 0.5, 0.5]), "{:?}", out[1].pos);
    }

    /// An unshaded model face (`set_shade(false)`: `w` 0, its normal kept for a shader pack)
    /// turns its normal with a spinning part, and stays unshaded.
    #[test]
    fn an_unshaded_spinning_face_turns_its_normal_and_stays_unshaded() {
        let mut draw = draw();
        draw.spin([0.0, 1.0, 0.0], [0.5, 0.5, 0.5], 90.0, 0.0);
        draw.vertices.push(Vertex {
            pos: [1.0, 0.5, 0.5],
            normal: [127, 0, 0, 0],
            ..bytemuck::Zeroable::zeroed()
        });
        let mut out = Vec::new();
        // One tick: a quarter turn about +y takes +x to -z.
        place_turning(&draw.vertices, &draw.spins, 1.0, Vec3::ZERO, &mut out);
        assert_eq!(out[0].normal, [0, 0, -127, 0]);
    }

    /// A `terrain_model` vertex keeps its normal as floats, and a fluid its sprite in the same
    /// field: a spinning part turns the one and leaves the other.
    #[test]
    fn a_spinning_terrain_model_turns_its_float_normal() {
        let mut draw = draw();
        draw.spin([0.0, 1.0, 0.0], [0.5; 3], 90.0, 0.0);
        let vertex = |layer, glint_uv| Vertex {
            pos: [1.0, 0.5, 0.5],
            layer,
            glint_uv,
            ..bytemuck::Zeroable::zeroed()
        };
        draw.vertices.push(vertex(
            gfx::TERRAIN_MODEL_SOLID_OVERLAY | 7 << 16,
            [0.6, 0.8],
        ));
        draw.vertices.push(vertex(gfx::FLUID_OVERLAY, [41.0, 0.0]));
        let mut out = Vec::new();
        // One tick: a quarter turn about +y takes +x to -z.
        place_turning(&draw.vertices, &draw.spins, 1.0, Vec3::ZERO, &mut out);
        let turned = terrain_model_normal(&out[0]).unwrap();
        assert!(
            turned.abs_diff_eq(Vec3::new(0.0, 0.8, -0.6), 1e-6),
            "{turned}"
        );
        assert_eq!(out[1].glint_uv, [41.0, 0.0]);
        assert_eq!(terrain_model_normal(&out[1]), None);
    }

    /// An unshaded spinning `quad` (likewise `cube`/`model_part`, which draw through it or
    /// keep a model's normal) keeps its outward normal turned for a shader pack, with `w` 0
    /// so the entity shader still does not shade it: east turned a quarter about +y faces -z.
    #[test]
    fn an_unshaded_spinning_quad_keeps_a_turning_normal_for_a_shader_pack() {
        let mut draw = draw();
        draw.shade = false;
        draw.spin([0.0, 1.0, 0.0], [0.5; 3], 90.0, 0.0);
        let east = [
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 1.0, 1.0],
            [1.0, 0.0, 1.0],
        ];
        draw.quad(east, [[0.0; 2]; 4], sprite(), 0xFFFFFF);
        assert!(
            draw.vertices
                .iter()
                .all(|v| v.normal == [127, 0, 0, 0] && v.color == u32::MAX),
            "{:?}",
            draw.vertices.iter().map(|v| v.normal).collect::<Vec<_>>()
        );
        let mut out = Vec::new();
        place_turning(&draw.vertices, &draw.spins, 1.0, Vec3::ZERO, &mut out);
        assert!(out.iter().all(|v| v.normal == [0, 0, -127, 0]));
    }

    #[test]
    fn kept_geometry_is_drawn_again_until_what_it_was_drawn_with_changes() {
        let mut kept = KeptGeometry::default();
        let pos = [1, 2, 3];
        let mut entity = ModBlockEntity::new(
            "mymod:machine".into(),
            ModBlockEntityFields {
                data: vec![0],
                ..Default::default()
            },
        );
        let drawn = entity.revision();
        kept.keep(
            pos,
            KEY,
            drawn,
            DEFAULT_BOUNDS,
            &[vertex(0.5)],
            Vec::new(),
            0,
        );
        let entry = kept.get(pos, KEY, entity.revision(), 1).expect("kept");
        assert_eq!(entry.vertices.len(), 1);
        assert_eq!(entry.vertices[0].pos, [0.5, 0.0, 0.0]);
        assert_eq!(entry.bounds, DEFAULT_BOUNDS);
        // New data from the server, another state, light or dimension, or
        // another position: none of them is the kept geometry.
        entity.data[0] = 1;
        assert!(kept.get(pos, KEY, entity.revision(), 1).is_none());
        for changed in [
            KeptKey { state: 8, ..KEY },
            KeptKey {
                light: 0x00F0,
                ..KEY
            },
            KeptKey {
                dim: Dim::Nether,
                ..KEY
            },
            KeptKey { glyphs: 1, ..KEY },
        ] {
            assert!(kept.get(pos, changed, drawn, 1).is_none());
        }
        assert!(kept.get([1, 2, 4], KEY, drawn, 1).is_none());
        // Another block entity in its place, as the old one was: not it.
        let replaced = ModBlockEntity::new(
            "mymod:machine".into(),
            ModBlockEntityFields {
                data: vec![0],
                ..Default::default()
            },
        );
        assert!(kept.get(pos, KEY, replaced.revision(), 1).is_none());
        // Drawn again and kept with the new data, it replaces the old.
        kept.keep(
            pos,
            KEY,
            entity.revision(),
            DEFAULT_BOUNDS,
            &[vertex(0.25)],
            Vec::new(),
            2,
        );
        assert!(kept.get(pos, KEY, drawn, 2).is_none());
        let entry = kept
            .get(pos, KEY, entity.revision(), 2)
            .expect("kept again");
        assert_eq!(entry.vertices[0].pos, [0.25, 0.0, 0.0]);
        // Drawn without keeping: forgotten.
        kept.forget(pos);
        assert!(kept.get(pos, KEY, entity.revision(), 3).is_none());
    }

    #[test]
    fn kept_geometry_out_of_view_for_its_ticks_is_swept() {
        let mut kept = KeptGeometry::default();
        let (seen, gone) = ([0, 0, 0], [5, 0, 0]);
        let m = machine();
        kept.keep(seen, KEY, m, DEFAULT_BOUNDS, &[vertex(0.0)], Vec::new(), 0);
        kept.keep(gone, KEY, m, DEFAULT_BOUNDS, &[vertex(0.0)], Vec::new(), 0);
        kept.get(gone, KEY, m, 50);
        // A sweep at 100 keeps both: each was drawn in the last 100 ticks.
        kept.sweep(100);
        assert!(kept.entries.contains_key(&gone));
        assert!(kept.entries.contains_key(&seen));
        kept.get(seen, KEY, m, 150);
        // At 199 no sweep is due yet; at 200 the one last drawn at 50 goes.
        kept.sweep(199);
        assert!(kept.entries.contains_key(&gone));
        kept.sweep(200);
        assert!(!kept.entries.contains_key(&gone));
        assert!(kept.get(seen, KEY, m, 200).is_some());
    }

    /// A block entity drawn inside another frame comes out under that
    /// frame's pose, its normals turned (by the inverse transpose, so a
    /// nonuniform scale keeps them across their faces) and unit again,
    /// whole finite quads only; its quads keep their normals for the shader
    /// and it inherits the outer frame's glint; a second such draw inside
    /// it is refused until the first ends, and a refused entry does not
    /// free the first guard.
    #[test]
    fn a_block_entity_drawn_inside_a_frame_is_posed_and_never_nests() {
        let mut outer = draw();
        outer.translate([0.0, 1.0, 0.0]);
        outer.scale([0.5, 0.5, 0.5]);
        outer.rotate_about([0.0, 1.0, 0.0], 90.0, [0.0; 3]);
        outer.glint = true;
        let mut inner = outer.nested();
        assert_eq!(inner.pose(), Mat4::IDENTITY);
        assert!(inner.glint, "the nested frame starts with the outer glint");
        assert!(inner.shader_lit, "its quads keep their normals");
        let tint = 0x80_40_20;
        inner.quad(
            [
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, 0.0],
            ],
            [[0.0; 2]; 4],
            sprite(),
            tint,
        );
        assert!(
            inner
                .vertices
                .iter()
                .all(|v| v.normal == [0, 127, 0, 127] && v.color == shaded(tint, 1.0)),
            "a nested quad is lit by the shader where the outer pose turns it"
        );
        inner.glint_from(0);
        assert!(
            inner
                .vertices
                .iter()
                .all(|v| v.layer & 0xFFFF == horizon_client::mobs::render::ARMOR_GLINT)
        );
        let corner = Vertex {
            pos: [1.0, 0.0, 0.0],
            normal: [127, 0, 0, 127],
            ..bytemuck::Zeroable::zeroed()
        };
        let quad = [corner; 4];
        let mut five = quad.to_vec();
        five.push(corner);
        outer.append_posed(&five);
        assert_eq!(outer.vertices.len(), 4, "a part of a quad is left out");
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
        // +x turned a quarter about +y is -z, then halved, lifted a block and
        // moved to the frame's origin (10 blocks along +x)
        assert!(
            close(outer.vertices[0].pos, [10.0, 1.0, -0.5]),
            "{:?}",
            outer.vertices[0].pos
        );
        assert_eq!(outer.vertices[0].normal, [0, 0, -127, 127]);
        // A quad that is not finite under the pose is left out whole.
        let bad = Vertex {
            pos: [f32::NAN, 0.0, 0.0],
            ..bytemuck::Zeroable::zeroed()
        };
        assert_eq!(outer.append_posed(&[bad; 4]), 0);
        assert_eq!(outer.vertices.len(), 4);
        let flat = Vertex {
            normal: [127, 0, 0, 0],
            ..corner
        };
        assert_eq!(outer.append_posed(&[flat; 4]), 4);
        assert_eq!(outer.vertices[4].normal, [0, 0, -127, 0]);
        // Under a nonuniform scale a normal takes the inverse transpose:
        // (1, 1, 0) scaled by (2, 1, 1) heads (2, 1, 0) directly and
        // (1, 2, 0) across its face.
        let mut stretched = draw();
        stretched.scale([2.0, 1.0, 1.0]);
        let diagonal = Vertex {
            normal: [90, 90, 0, 127],
            ..bytemuck::Zeroable::zeroed()
        };
        assert_eq!(stretched.append_posed(&[diagonal; 4]), 4);
        assert_eq!(stretched.vertices[0].normal, [57, 114, 0, 127]);
        let first = NestedBlockEntity::enter().expect("nothing is drawn inside yet");
        assert!(NestedBlockEntity::enter().is_none());
        assert!(
            NestedBlockEntity::enter().is_none(),
            "a refused entry does not free the first guard"
        );
        drop(first);
        assert!(NestedBlockEntity::enter().is_some());
    }

    #[test]
    fn a_faded_item_moves_to_the_translucent_item_sheet_with_its_colours_multiplied() {
        use horizon_client::gfx::{
            FADED_GLINT_ITEM_OVERLAY, OIT_ENTITY, TRANSLUCENT_GLINT_ITEM_OVERLAY,
            TRANSLUCENT_ITEM_OVERLAY,
        };
        let tier = 3u32 << 16;
        let special_overlay = horizon_client::gfx::WATER_MASK_OVERLAY;
        let mk = |layer: u32, color: u32| Vertex {
            pos: [0.0; 3],
            uv: [0.0; 2],
            color,
            light: 0x00F0_00F0,
            normal: [0; 4],
            layer,
            glint_uv: [0.0; 2],
        };
        // Vertex colors are ABGR: A=0xFF, B=0x40, G=0x80, R=0xC0 -> 0xFF_40_80_C0.
        let base_color = 0xFF_40_80_C0;
        let translucent_base = 0x80_40_80_C0;

        // Opaque tint (A = 0xFF): multiplies RGB in ABGR order without changing layers or OIT.
        let mut opaque = vec![
            mk(tier | OIT_ENTITY, base_color),
            mk(7 | tier | OIT_ENTITY, base_color),
            mk(TRANSLUCENT_ITEM_OVERLAY | tier, translucent_base),
        ];
        // ARGB: A=0xFF, R=0x80, G=0xFF, B=0x40.
        tint_item_vertices(&mut opaque, 0xFF_80_FF_40);
        // Expected ABGR: A=0xFF, B=0x40*0x40/255=0x10, G=0x80*0xFF/255=0x80, R=0xC0*0x80/255=0x60.
        assert_eq!(opaque[0].color, 0xFF_10_80_60);
        assert_eq!(opaque[0].layer, tier | OIT_ENTITY);
        assert_eq!(opaque[1].color, 0xFF_10_80_60);
        assert_eq!(opaque[1].layer, 7 | tier | OIT_ENTITY);
        assert_eq!(opaque[2].color, 0x80_10_80_60);
        assert_eq!(opaque[2].layer, TRANSLUCENT_ITEM_OVERLAY | tier);

        // Translucent tint (A = 0x80 < 255): plain (0) moves to the translucent item overlay
        // and foil (7, and an already-translucent glint quad) to the faded glint overlay, all
        // preserving HDR tier bits and clearing OIT_ENTITY; already-translucent plain and
        // special overlays keep their layer unchanged while multiplying colour + alpha.
        let mut faded = vec![
            mk(tier | OIT_ENTITY, base_color),
            mk(7 | tier | OIT_ENTITY, base_color),
            mk(TRANSLUCENT_ITEM_OVERLAY | tier, translucent_base),
            mk(TRANSLUCENT_GLINT_ITEM_OVERLAY | tier, translucent_base),
            mk(special_overlay | tier, base_color),
        ];
        tint_item_vertices(&mut faded, 0x80_80_FF_40);
        assert_eq!(faded[0].color, 0x80_10_80_60);
        assert_eq!(faded[0].layer, TRANSLUCENT_ITEM_OVERLAY | tier);
        assert_eq!(faded[1].color, 0x80_10_80_60);
        assert_eq!(faded[1].layer, FADED_GLINT_ITEM_OVERLAY | tier);
        // 0x80 * 0x80 / 255 = 16384 / 255 = 64 = 0x40.
        assert_eq!(faded[2].color, 0x40_10_80_60);
        assert_eq!(faded[2].layer, TRANSLUCENT_ITEM_OVERLAY | tier);
        assert_eq!(faded[3].color, 0x40_10_80_60);
        assert_eq!(faded[3].layer, FADED_GLINT_ITEM_OVERLAY | tier);
        assert_eq!(faded[4].color, 0x80_10_80_60);
        assert_eq!(faded[4].layer, special_overlay | tier);
    }

    #[test]
    fn special_light_inverts_vertex_light_for_every_packed_byte() {
        for packed in 0..=u8::MAX {
            let light = horizon_client::block_entity_render::vertex_light(packed);
            assert_eq!(super::super::minecarts::special_light(light), packed);
        }
    }

    #[test]
    fn has_special_model_covers_special_blocks_and_excludes_plain_blocks() {
        use super::super::text_displays::has_special_model;
        for special in [
            "chest",
            "trapped_chest",
            "ender_chest",
            "copper_chest",
            "oxidized_copper_chest",
            "shulker_box",
            "red_shulker_box",
            "white_banner",
            "white_wall_banner",
            "skeleton_skull",
            "zombie_head",
            "bell",
            "conduit",
            "decorated_pot",
            "enchanting_table",
            "copper_golem_statue",
            "end_portal",
            "end_gateway",
        ] {
            assert!(has_special_model(special), "{special} should be special");
        }
        for plain in ["stone", "oak_planks", "piston_head", "air", "furnace"] {
            assert!(!has_special_model(plain), "{plain} should not be special");
        }
    }

    /// `item` drawn unlit is the item's own colours at full light: no face shaded by the level's
    /// lights (a lit block item's side faces are), whatever light the draw has.
    #[test]
    #[ignore = "daily"]
    fn an_unlit_item_is_unshaded_at_full_light() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.gui.atlas = horizon_client::hud::HudAtlas::build(
                &horizon_assets::resource_source::ResourceSource::directory(
                    game.options.resources.to_path_buf(),
                ),
            )
            .unwrap();
            let stack = ItemStack::new("minecraft:white_concrete", 1);
            let drawn = |unlit: bool| {
                let mut surface = draw();
                surface.light = 0;
                game.native_draw_unlit(&mut surface, unlit);
                assert!(game.native_draw_item(
                    &mut surface,
                    &stack,
                    DisplayContext::Ground,
                    None,
                    0
                ));
                surface.vertices
            };
            let lit = drawn(false);
            assert!(!lit.is_empty());
            assert!(lit.iter().all(|v| v.light == 0));
            assert!(
                lit.iter().any(|v| v.color != u32::MAX),
                "a lit cube's side faces are shaded"
            );
            let unlit = drawn(true);
            assert_eq!(unlit.len(), lit.len());
            for v in &unlit {
                assert_eq!(v.color, u32::MAX, "white, opaque, unshaded");
                assert_eq!(v.light, 0xF0F0);
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn draw_block_draws_special_renderer_blocks_with_default_data() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.gui.atlas = horizon_client::hud::HudAtlas::build(
                &horizon_assets::resource_source::ResourceSource::directory(
                    game.options.resources.to_path_buf(),
                ),
            )
            .unwrap();
            let key = |name: &str| {
                use crate::game::api_values::TryIntoApi;
                let id = game.pack.assets.registry.default_state(name).unwrap();
                id.try_into_api().unwrap().block()
            };
            let plain_count = |name: &str, props: &[(&str, &str)]| {
                let registry = &game.pack.assets.registry;
                let mut state = registry
                    .default_state(name)
                    .and_then(|id| registry.state(id))
                    .cloned()
                    .unwrap();
                for (k, v) in props {
                    *state.properties.get_mut(*k).unwrap() = (*v).to_owned();
                }
                let id = registry.id(&state).unwrap();
                let mut out = Vec::new();
                game.block_model_vertices(id, 42, Mat4::IDENTITY, 0xF0F0, true, &mut out);
                out.len()
            };

            // Chest (single and double half), banner, and head draw special-renderer geometry
            // with no block entity in the world.
            for (name, props) in [
                ("minecraft:chest", &[][..]),
                ("minecraft:chest", &[("type", "left")][..]),
                ("minecraft:white_banner", &[][..]),
                ("minecraft:zombie_head", &[][..]),
            ] {
                let mut surface = draw();
                let mut ctx = GameBlockEntityDrawContext {
                    game,
                    surface: &mut surface,
                };
                assert!(ctx.block(key(name), props), "{name} {props:?}");
                assert!(
                    surface.vertices.len() > plain_count(name, props),
                    "{name} {props:?} should append special-renderer vertices"
                );
            }

            // Enchanting table draws BOTH its plain blockstate faces and its special-renderer book.
            let table_plain = plain_count("minecraft:enchanting_table", &[]);
            assert!(table_plain > 0);
            let mut table_surface = draw();
            {
                let mut ctx = GameBlockEntityDrawContext {
                    game,
                    surface: &mut table_surface,
                };
                assert!(ctx.block(key("minecraft:enchanting_table"), &[]));
            }
            assert!(
                table_surface.vertices.len() > table_plain,
                "enchanting table should emit plain faces plus special book geometry"
            );

            // Plain block emits only its baked faces.
            let stone_plain = plain_count("minecraft:stone", &[]);
            let mut stone_surface = draw();
            {
                let mut ctx = GameBlockEntityDrawContext {
                    game,
                    surface: &mut stone_surface,
                };
                assert!(ctx.block(key("minecraft:stone"), &[]));
            }
            assert_eq!(stone_surface.vertices.len(), stone_plain);

            // Exercise the special geometry through the host, including changes made while unlit.
            let mut chest = draw();
            chest.light = 0;
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut chest,
            };
            let chest_key = key("minecraft:chest");
            assert!(ctx.block(chest_key, &[]));
            ctx.unlit(true);
            ctx.set_shade(false);
            assert!(ctx.block(chest_key, &[]));
            ctx.unlit(false);
            assert!(ctx.block(chest_key, &[]));
            let (lit, rest) = chest.vertices.split_at(chest.vertices.len() / 3);
            let (bright, flat) = rest.split_at(lit.len());
            assert!(lit.iter().any(|v| v.normal[3].unsigned_abs() >= 64));
            assert!(
                bright
                    .iter()
                    .all(|v| v.light == horizon_client::mobs::render::FULL_BRIGHT
                        && v.normal[3].unsigned_abs() < 64)
            );
            assert!(
                flat.iter()
                    .all(|v| v.light == 0 && v.normal[3].unsigned_abs() < 64)
            );

            // Glint applies to the special-renderer geometry as well.
            let mut glinted = draw();
            {
                let mut ctx = GameBlockEntityDrawContext {
                    game,
                    surface: &mut glinted,
                };
                ctx.set_glint(true);
                assert!(ctx.block(key("minecraft:chest"), &[]));
            }
            assert!(!glinted.vertices.is_empty());
            assert!(
                glinted
                    .vertices
                    .iter()
                    .all(|v| v.layer & 0xFFFF == horizon_client::mobs::render::ARMOR_GLINT),
                "glint must cover special-renderer vertices"
            );

            // Unknown property keeps the false contract and emits nothing.
            let mut bad = draw();
            {
                let mut ctx = GameBlockEntityDrawContext {
                    game,
                    surface: &mut bad,
                };
                assert!(!ctx.block(key("minecraft:chest"), &[("not_a_prop", "true")]));
            }
            assert!(bad.vertices.is_empty());
        });
    }

    /// A mod block entity whose block no part draws for is skipped before its bounds and
    /// submit calls (and not collected at all), while the block a part draws for collects
    /// and draws as before, kept geometry included.
    #[test]
    #[ignore = "daily"]
    fn unhandled_mod_block_entities_are_skipped_and_handled_ones_still_draw() {
        use crate::game::execution_role::ExecutionRole;
        use horizon_client::chunk::Chunk;
        use mod_api::{
            BlockEntityPart, BlockEntityRenderBoundingBoxEvent, BlockEntitySubmitEvent, BlockPart,
            BlocksEvent, ClientHost, Hooks, Registrar, RegistrationContext,
        };
        use std::sync::{Arc, Mutex};

        const BLOCK: &str = "draw_skip_machine:casing";
        const KIND: &str = "draw_skip_machine:rotor";
        static SUBMITS: Mutex<Vec<[i32; 3]>> = Mutex::new(Vec::new());
        static BOUNDS: Mutex<Vec<[i32; 3]>> = Mutex::new(Vec::new());

        struct Rotor;
        #[mod_api::horizon_part]
        impl BlockPart for Rotor {}
        #[mod_api::horizon_part]
        impl BlockEntityPart for Rotor {
            fn block_entity_submit(
                &self,
                _: &dyn ClientHost,
                event: &mut BlockEntitySubmitEvent<'_>,
            ) {
                SUBMITS.lock().unwrap().push(event.pos);
                let draw = &mut *event.draw;
                assert!(draw.quad(
                    "block/stone",
                    [
                        [0.0, 0.75, 0.0],
                        [0.0, 0.25, 0.0],
                        [0.125, 0.25, 0.0],
                        [0.125, 0.75, 0.0],
                    ],
                    [0.0, 0.0, 16.0, 16.0],
                    0xFF_0000,
                ));
                draw.keep();
            }
            fn block_entity_render_bounding_box(
                &self,
                _: &dyn ClientHost,
                event: &mut BlockEntityRenderBoundingBoxEvent<'_>,
            ) {
                BOUNDS.lock().unwrap().push(event.pos);
            }
        }
        struct Machine;
        #[mod_api::__subscriptions]
        impl Hooks for Machine {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                let kind = r.block_entity_type("rotor").blocks(&[BLOCK]).build();
                r.block_entity_part(&kind, Rotor).unwrap();
            }
            fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
                event
                    .blocks
                    .push(mod_api::Block::new(BLOCK, "minecraft:stone"));
            }
        }

        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::native_block_entity_draw::tests::unhandled_mod_block_entities_are_skipped_and_handled_ones_still_draw",
            "HORIZON_BE_DRAW_SKIP_CHILD",
            &["game"],
        ) {
            return;
        }
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "draw_skip_machine",
            Box::new(Machine),
        )]
        .into();
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = crate::game::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
        super::super::native_entity_refs::tests::with_game_role(
            root,
            ExecutionRole::Client,
            |game| {
                let state = game.pack.assets.registry.default_state(BLOCK).unwrap();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                game.world.set(0, 64, 0, state).unwrap();
                game.world.set(2, 64, 0, stone).unwrap();
                for pos in [[0, 64, 0], [2, 64, 0]] {
                    game.world.block_entities.insert(
                        (pos[0], pos[1], pos[2]),
                        BlockEntity::Mod(Box::new(ModBlockEntity::new(
                            KIND.into(),
                            Default::default(),
                        ))),
                    );
                }
                let camera = DVec3::new(0.5, 64.5, 0.5);
                // Both blocks' templates have no block entity, so both would be collected
                // for drawing; only the handled one's block has a draw part.
                assert_eq!(
                    game.untemplated_mod_block_entities(camera),
                    vec![([0, 64, 0], state.0)]
                );
                let blocks = [([0, 64, 0], state.0), ([2, 64, 0], stone.0)];
                let mut out = Vec::new();
                game.mod_block_entity_geometry(blocks.iter(), camera, 0.0, &mut out);
                assert_eq!(out.len(), 4, "the handled block's quad");
                assert_eq!(*SUBMITS.lock().unwrap(), [[0, 64, 0]]);
                assert_eq!(*BOUNDS.lock().unwrap(), [[0, 64, 0]]);
                // Kept: the next pass draws the kept quad with no new submit or bounds call.
                let mut out = Vec::new();
                game.mod_block_entity_geometry(blocks.iter(), camera, 0.0, &mut out);
                assert_eq!(out.len(), 4);
                assert_eq!(SUBMITS.lock().unwrap().len(), 1);
                assert_eq!(BOUNDS.lock().unwrap().len(), 1);
            },
        );
    }

    #[test]
    fn prepared_model_gpu_vertex_encodes_baked_face_color() {
        let mut quad = bake_flat_face(
            [0.0; 3],
            [16.0; 3],
            [0.0, 0.0, 16.0, 16.0],
            Direction::South,
            Material {
                sprite: String::new(),
                force_translucent: false,
            },
            -1,
        )
        .unwrap();
        let white = PreparedModelFace::new(&quad, sprite()).gpu_vertex(0);
        assert_eq!(white.flags[2], 0);
        assert_eq!(white.flags[2] ^ u32::MAX, u32::MAX);

        quad.color = Some(0xFF80_4020u32 as i32);
        let tinted = PreparedModelFace::new(&quad, sprite()).gpu_vertex(0);
        assert_eq!(
            tinted.flags[2] ^ u32::MAX,
            horizon_client::hud_layout::abgr(0xFF80_4020)
        );

        quad.color = Some(0);
        let zero = PreparedModelFace::new(&quad, sprite()).gpu_vertex(0);
        assert_eq!(zero.flags[2] ^ u32::MAX, 0);
    }
}
