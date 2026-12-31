//! Item frames and glow item frames: `ItemFrameItem` placement on any face,
//! `ItemFrame.survives`, `interact` (put an item in, then rotate it),
//! `hurtServer` (take the item out, then break the frame) and
//! `ItemFrameRenderer` (the frame model and the item at a 45 degree step).
use super::{Game, Hit, InteractTarget};
use horizon_assets::{
    bake::bake_model, item_model::OwnerState, model::CuboidModel, resolve::ModelLibrary,
};
use horizon_client::gfx::native_entity::EntityKind;
use horizon_client::{entities::ItemFrame, items::ItemStack, mesher::Vertex};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
/// A baked frame model: (corners in block units, unit UVs, sprite) per quad.
pub(super) type FrameModel = Vec<([[f32; 3]; 4], [[f32; 2]; 4], String)>;

/// Item-frame variants prepared together for one resource generation.
pub(super) fn bake_frames(
    source: &horizon_assets::resource_source::ResourceSource,
) -> [FrameModel; 4] {
    [
        "item_frame",
        "glow_item_frame",
        "item_frame_map",
        "glow_item_frame_map",
    ]
    .map(|name| bake_frame(source, name))
}

/// Bake `block/<name>` (item_frame / glow_item_frame) from the resources.
pub(super) fn bake_frame(
    root: &horizon_assets::resource_source::ResourceSource,
    name: &str,
) -> FrameModel {
    let mut models = std::collections::BTreeMap::new();
    let mut pending = vec![format!("minecraft:block/{name}")];
    while let Some(model) = pending.pop() {
        let Some((ns, path)) = model.split_once(':') else {
            continue;
        };
        let Ok(text) = root.read_to_string(&format!("assets/{ns}/models/{path}.json")) else {
            continue;
        };
        let Ok(m) = CuboidModel::from_json(&text) else {
            continue;
        };
        if let Some(parent) = &m.parent {
            pending.push(parent.clone());
        }
        models.insert(model, m);
    }
    let Ok(library) = ModelLibrary::new(models) else {
        return Vec::new();
    };
    let Ok(resolved) = library.resolve(&format!("minecraft:block/{name}")) else {
        return Vec::new();
    };
    let Ok(quads) = bake_model(&resolved) else {
        return Vec::new();
    };
    let unit = if quads
        .iter()
        .flat_map(|q| q.positions)
        .any(|p| p.iter().any(|v| *v > 1.5))
    {
        16.0
    } else {
        1.0
    };
    quads
        .into_iter()
        .map(|q| {
            (
                q.positions.map(|p| p.map(|v| v / unit)),
                q.uv,
                q.material
                    .sprite
                    .trim_start_matches("minecraft:")
                    .to_owned(),
            )
        })
        .collect()
}
fn facing_of(face: [i32; 3]) -> u8 {
    match face {
        [0, -1, 0] => 0,
        [0, 1, 0] => 1,
        [0, 0, -1] => 2,
        [0, 0, 1] => 3,
        [-1, 0, 0] => 4,
        _ => 5,
    }
}
fn sound(f: &ItemFrame, what: &str) -> String {
    let prefix = if f.glow {
        "glow_item_frame"
    } else {
        "item_frame"
    };
    format!("minecraft:entity.{prefix}.{what}")
}
fn center(f: &ItemFrame) -> [f64; 3] {
    let (lo, hi) = f.bounds();
    std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0)
}
/// `HangingEntity.spawnAtLocation`: drops sit 0.15 out from the wall.
pub(super) fn hanging_drop_position(center: [f64; 3], step: [i32; 3]) -> [f64; 3] {
    [
        center[0] + f64::from(step[0]) * 0.15,
        center[1],
        center[2] + f64::from(step[2]) * 0.15,
    ]
}
/// Atlas slots go to the closest visible maps, independent of frame submission order.
#[derive(Default)]
pub(super) struct FrameScratch {
    cache: Option<PreparedFrameCache>,
    layers: Vec<horizon_client::item_render::LayerRender>,
    maps: Vec<FramedMap>,
    map_vertices: Vec<Vertex>,
}

struct FramedMap {
    id: i32,
    pose: glam::Mat4,
    light: u32,
    owner: u32,
    culling: super::entity_culling::EntityCullDecision,
    vertices: std::ops::Range<usize>,
    distance: f32,
    /// Blocks hide the face, and it draws only because a pack may move it (`frame_culling`).
    behind: bool,
    order: usize,
}

/// Who takes the atlas's slots first: the maps seen where they hang, nearest first, then those
/// only a pack can bring into view. Join order on ties.
fn sort_for_slots(maps: &mut [FramedMap]) {
    maps.sort_unstable_by(|a, b| {
        (a.behind.cmp(&b.behind))
            .then(a.distance.total_cmp(&b.distance))
            .then(a.order.cmp(&b.order))
    });
}

/// The map's corners in `pose`, for the occlusion test of its face alone.
fn map_outline(pose: glam::Mat4) -> [Vertex; 4] {
    [[0.0, 0.0], [128.0, 0.0], [128.0, 128.0], [0.0, 128.0]].map(|[x, y]| Vertex {
        pos: pose.transform_point3(glam::Vec3::new(x, y, 0.0)).to_array(),
        ..bytemuck::Zeroable::zeroed()
    })
}

struct PreparedFrameQuad {
    /// Block-centered corners pre-rotated by the frame's facing matrix.
    corners: [glam::DVec3; 4],
    uv: [[f32; 2]; 4],
    normal: [i8; 4],
    /// True when the quad sits flush on the backing block face pointing into it.
    back_face: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreparedFrameCacheKey {
    pack_generation: u64,
    sprites_ptr: usize,
    sprites_len: usize,
    models: [(usize, usize); 4],
}

/// A frame model stored on the GPU (`SkinModels::append`) with one backing.
#[derive(Clone, Copy)]
struct StoredFrame {
    epoch: u32,
    first: u32,
    count: u32,
    bounds: (glam::Vec3, glam::Vec3),
}

struct PreparedFrameCache {
    key: PreparedFrameCacheKey,
    /// Per variant and facing, with and without the faces against an opaque backing.
    stored: [[[Option<StoredFrame>; 2]; 6]; 4],
    /// Lazily prepared quads per `[variant: 0..4][facing: 0..6]`.
    variants: [[Option<Vec<PreparedFrameQuad>>; 6]; 4],
}

impl PreparedFrameCache {
    fn new(key: PreparedFrameCacheKey) -> Self {
        Self {
            key,
            variants: std::array::from_fn(|_| std::array::from_fn(|_| None)),
            stored: [[[None; 2]; 6]; 4],
        }
    }

    fn quads(
        &mut self,
        variant: usize,
        facing: usize,
        model: &FrameModel,
        sprites: &std::collections::HashMap<String, horizon_client::hud::Rect>,
    ) -> &[PreparedFrameQuad] {
        self.variants[variant][facing].get_or_insert_with(|| {
            prepare_frame_quads(model, facing, frame_facing_rotations()[facing], sprites)
        })
    }
}

fn frame_facing_rotation_for(facing: usize) -> glam::DMat4 {
    let step_y = match facing {
        0 => -1,
        1 => 1,
        _ => 0,
    };
    let (x_rot, y_rot) = if step_y == 0 {
        let to_y = match facing {
            3 => 0.0,
            4 => 90.0,
            2 => 180.0,
            _ => 270.0,
        };
        (0.0f64, 180.0f64 - to_y)
    } else {
        (-90.0 * f64::from(step_y), 180.0)
    };
    glam::DMat4::from_rotation_x(x_rot.to_radians())
        * glam::DMat4::from_rotation_y(y_rot.to_radians())
}

fn frame_facing_rotations() -> &'static [glam::DMat4; 6] {
    static ROTATIONS: std::sync::OnceLock<[glam::DMat4; 6]> = std::sync::OnceLock::new();
    ROTATIONS.get_or_init(|| std::array::from_fn(frame_facing_rotation_for))
}

fn frame_item_rotations() -> &'static [glam::DMat4; 8] {
    static ROTATIONS: std::sync::OnceLock<[glam::DMat4; 8]> = std::sync::OnceLock::new();
    ROTATIONS.get_or_init(|| {
        std::array::from_fn(|r| glam::DMat4::from_rotation_z((r as f64 * 45.0).to_radians()))
    })
}

fn frame_item_pose(
    origin: glam::DVec3,
    facing: usize,
    rotation: i8,
    invisible: bool,
) -> glam::Mat4 {
    // The item axes do not depend on the camera or on the depth of the backing.
    // Keep both signs of Java's remainder, including their trigonometric rounding.
    static AXES: std::sync::OnceLock<[[glam::Mat4; 15]; 6]> = std::sync::OnceLock::new();
    let faces = frame_facing_rotations();
    let axes = |face: usize, r: i8| {
        let turn = if (0..8).contains(&r) {
            frame_item_rotations()[r as usize]
        } else {
            glam::DMat4::from_rotation_z((f64::from(r) * 45.0).to_radians())
        };
        (faces[face] * turn * glam::DMat4::from_scale(glam::DVec3::splat(0.5))).as_mat4()
    };
    let mut m = if (-7..=7).contains(&rotation) {
        let table = AXES
            .get_or_init(|| std::array::from_fn(|f| std::array::from_fn(|i| axes(f, i as i8 - 7))));
        table[facing][(rotation + 7) as usize]
    } else {
        axes(facing, rotation)
    };
    let depth = if invisible { 0.5 } else { 0.4375 };
    m.w_axis = (origin + faces[facing].z_axis.truncate() * depth)
        .as_vec3()
        .extend(1.0);
    m
}

fn frame_facing_step(facing: usize) -> glam::DVec3 {
    match facing {
        0 => glam::DVec3::NEG_Y,
        1 => glam::DVec3::Y,
        2 => glam::DVec3::NEG_Z,
        3 => glam::DVec3::Z,
        4 => glam::DVec3::NEG_X,
        _ => glam::DVec3::X,
    }
}

fn prepare_frame_quads(
    model: &FrameModel,
    facing: usize,
    rot: glam::DMat4,
    sprites: &std::collections::HashMap<String, horizon_client::hud::Rect>,
) -> Vec<PreparedFrameQuad> {
    let step = frame_facing_step(facing);
    let mut out = Vec::with_capacity(model.len());
    for (corners, uv, sprite) in model {
        let Some(r) = sprites.get(sprite) else {
            continue;
        };
        let rotated = corners.map(|c| {
            rot.transform_point3(glam::DVec3::new(
                f64::from(c[0]) - 0.5,
                f64::from(c[1]) - 0.5,
                f64::from(c[2]) - 0.5,
            ))
        });
        let mut n = (rotated[1] - rotated[0])
            .cross(rotated[2] - rotated[0])
            .normalize_or_zero();
        // A facing's quarter turns leave an axis normal a rounding short of 1, which packs to
        // 126 and would keep the model off the GPU path (`gpu_frame_axis`).
        if (n - n.round()).abs().max_element() < 1.0e-9 {
            n = n.round();
        }
        let normal = [
            (n.x.clamp(-1.0, 1.0) * 127.0) as i8,
            (n.y.clamp(-1.0, 1.0) * 127.0) as i8,
            (n.z.clamp(-1.0, 1.0) * 127.0) as i8,
            -127,
        ];
        let within_backing = rotated.iter().all(|p| {
            p.x.abs() <= 0.5 + 1.0e-5 && p.y.abs() <= 0.5 + 1.0e-5 && p.z.abs() <= 0.5 + 1.0e-5
        });
        let back_face = within_backing && n.dot(-step) > 0.99 && rotated[0].dot(step) <= -0.49;
        let mapped_uv = uv.map(|[u, v]| [r.u0 + u * (r.u1 - r.u0), r.v0 + v * (r.v1 - r.v0)]);
        out.push(PreparedFrameQuad {
            corners: rotated,
            uv: mapped_uv,
            normal,
            back_face,
        });
    }
    out
}

/// The axis of a packed axis normal (`SkinVertex::axis`), `None` for a turned face.
fn gpu_frame_axis(normal: [i8; 4]) -> Option<u32> {
    match normal {
        [127, 0, 0, -127] => Some(0),
        [0, 127, 0, -127] => Some(1),
        [0, 0, 127, -127] => Some(2),
        [-127, 0, 0, -127] => Some(3),
        [0, -127, 0, -127] => Some(4),
        [0, 0, -127, -127] => Some(5),
        _ => None,
    }
}

impl Game<'_> {
    /// Draws a frame's model at `origin` from its copy on the GPU: the same vertices the CPU
    /// would push. `None`, with nothing drawn, when a face is not along an axis.
    fn skin_frame_model(
        &self,
        stored: &mut Option<StoredFrame>,
        shared: &mut Option<u32>,
        quads: &[PreparedFrameQuad],
        backing_opaque: bool,
        (origin, layer, light): (glam::Vec3, u32, u32),
    ) -> crate::game::creatures::Skinned {
        use horizon_client::gfx::entity_skin::{SkinJob, SkinPart, SkinVertex};
        let mut models = self.skin_models.borrow_mut();
        let mut frame = self.skin_frame.borrow_mut();
        let epoch = models.generation();
        if stored.is_none_or(|s| s.epoch != epoch) {
            let kept = || quads.iter().filter(|q| !(backing_opaque && q.back_face));
            if kept().any(|q| gpu_frame_axis(q.normal).is_none()) {
                return None;
            }
            let mut lo = glam::Vec3::INFINITY;
            let mut hi = glam::Vec3::NEG_INFINITY;
            let vertices = kept().flat_map(|q| {
                let axis = gpu_frame_axis(q.normal).unwrap_or_default();
                q.corners
                    .into_iter()
                    .zip(q.uv)
                    .map(move |(corner, uv)| SkinVertex {
                        pos: corner.as_vec3().to_array(),
                        uv,
                        axis,
                        part: 0,
                    })
            });
            let (first, count) = models.append(
                &mut frame,
                vertices.inspect(|v| {
                    lo = lo.min(v.pos.into());
                    hi = hi.max(v.pos.into());
                }),
            );
            *stored = Some(StoredFrame {
                epoch,
                first,
                count,
                bounds: (lo, hi),
            });
        }
        let stored = (*stored)?;
        if stored.count == 0 {
            return None;
        }
        let mark = frame.mark();
        // Facing and backing are already baked into the stored vertices.
        // A culled draw may have returned this slot to an unrelated model.
        let identity = SkinPart::new(glam::Mat4::IDENTITY, glam::Mat3::IDENTITY);
        let part = shared
            .filter(|&i| {
                frame
                    .parts
                    .get(i as usize)
                    .is_some_and(|p| p.matrix == identity.matrix && p.normal == identity.normal)
            })
            .unwrap_or_else(|| {
                let i = frame.parts.len() as u32;
                frame.parts.push(identity);
                *shared = Some(i);
                i
            });
        let job = SkinJob {
            first: stored.first,
            count: stored.count,
            part,
            dst: frame.vertices,
            // The stored UVs are the atlas's already.
            rect: [0.0, 0.0, 1.0, 1.0],
            color: 0xFFFF_FFFF,
            light,
            overlay: layer,
            mode: SkinJob::MODEL,
            ..Default::default()
        };
        frame.jobs.push(job.placed(origin));
        frame.vertices += stored.count;
        let (lo, hi) = stored.bounds;
        Some((mark, Some((origin + lo, origin + hi))))
    }
}

/// `ItemFrameRenderer.extractRenderState`'s `ItemOwner` (`updateForNonLiving`
/// with the frame entity): `ItemFrame.position` and
/// `ItemFrame.getVisualRotationYInDegrees`.
fn frame_owner(f: &ItemFrame) -> OwnerState {
    super::item_draw::owner_at(center(f), visual_rotation_y_degrees(f), f.kind())
}
/// `ItemFrame.getVisualRotationYInDegrees`: the frame's own yaw, as an item
/// model's owner reads it (a framed compass's needle turns with it).
fn visual_rotation_y_degrees(f: &ItemFrame) -> f32 {
    // `Direction.get2DDataValue` of a wall frame, and the axis direction's
    // step for the two flat ones.
    let s = f.step();
    let (two_d, correction) = match (s[0], s[1], s[2]) {
        (0, 0, 1) => (0, 0),
        (-1, 0, 0) => (1, 0),
        (0, 0, -1) => (2, 0),
        (1, 0, 0) => (3, 0),
        (0, y, _) => (-1, 90 * y),
        _ => (0, 0),
    };
    crate::camera::wrap_degrees(
        180.0 + (two_d * 90) as f32 + f32::from(f.rotation) * 45.0 + correction as f32,
    )
}
impl Game<'_> {
    /// `ItemFrame.survives` (not fixed): no collision, a solid block behind
    /// (or a diode for wall frames), no overlapping hanging entity.
    fn frame_survives(&self, f: &ItemFrame) -> bool {
        if f.fixed {
            return true;
        }
        let (lo, hi) = f.bounds();
        let bounds = Aabb::new(
            Vec3::new(lo[0], lo[1], lo[2]),
            Vec3::new(hi[0], hi[1], hi[2]),
        );
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        if !scene.unobstructed(bounds).unwrap_or(false) {
            return false;
        }
        let s = f.step();
        let behind = self.res.facts().get(self.world.block(
            f.pos[0] - s[0],
            f.pos[1] - s[1],
            f.pos[2] - s[2],
        ));
        let supported = behind.legacy_solid || (s[1] == 0 && behind.has_class("DiodeBlock"));
        // canCoexist(true): only hanging entities facing the same way block it.
        supported && super::paintings::frame_coexists(f, &self.item_frames, &self.paintings)
    }
    /// Asks the mods whether the acting guest may place a hanging entity
    /// of type `kind` at `pos` (`native_hanging_place`): true when one
    /// cancelled it. A game's own player is not asked.
    pub(super) fn hanging_place_cancelled(&mut self, kind: &str, pos: [i32; 3]) -> bool {
        let (Some(uuid), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) else {
            return false;
        };
        let mut cancel = false;
        self.native_hanging_place(uuid, &name, kind, pos, &mut cancel);
        cancel
    }
    /// Asks the mods whether a hanging entity of type `kind` at `pos` may
    /// break (`native_hanging_break`): true when one cancelled it. A break by
    /// a player is asked only for the acting guest, with them as the player;
    /// a break by anything else is asked with none.
    pub(super) fn hanging_break_cancelled(
        &mut self,
        kind: &str,
        pos: [i32; 3],
        by_player: bool,
    ) -> bool {
        let player = if by_player {
            let Some(uuid) = self.lan_acting_uuid else {
                return false;
            };
            Some(uuid)
        } else {
            None
        };
        let mut cancel = false;
        let dimension = self.dim.id();
        self.native_hanging_break(dimension, player, kind, pos, &mut cancel);
        cancel
    }
    /// `ItemFrameItem.useOn`.
    pub(super) fn place_item_frame(&mut self, hit: &Hit, stack: &ItemStack) -> bool {
        let glow = match &*stack.item {
            "minecraft:item_frame" => false,
            "minecraft:glow_item_frame" => true,
            _ => return false,
        };
        let pos: [i32; 3] = std::array::from_fn(|i| hit.pos[i] + hit.face[i]);
        // `ItemFrameItem.mayPlace`: `Level.isInsideBuildHeight(blockPos)`, so a frame is not
        // placed on the top face of the highest block or under the lowest one.
        if !(horizon_client::chunk::MIN_Y
            ..horizon_client::chunk::MIN_Y + horizon_client::chunk::HEIGHT)
            .contains(&pos[1])
        {
            // ItemFrameItem.mayPlace's FAIL.
            self.use_failed = true;
            return true;
        }
        let mut frame = ItemFrame {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: self.next_entity + 1,
            pos,
            facing: facing_of(hit.face),
            glow,
            item: None,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval: 0,
            // `applyComponentsFromItemStack` sets `CUSTOM_NAME`.
            custom_name: stack.data().and_then(|d| d.custom_name.clone()),
            random: horizon_core::random::EntityRandom::own(horizon_client::random_source::entity()),
            size_answer: None,
        };
        // `EntityType.createDefaultStackConfig`: the item's `custom_data`, then its
        // `entity_data` merged over the frame (`TypedEntityData.loadInto`), before
        // `survives` runs on the configured frame.
        let kind = frame.kind();
        let own = horizon_client::entity_nbt::item_frame_to_nbt(&frame, [0; 4], None);
        let configured = horizon_client::block_entity_item::stack_configured_entity_by(
            stack,
            world_items!(self).get(&stack.item),
            kind,
            &own,
            false,
        );
        if let Some(mut loaded) =
            horizon_client::entity_nbt::item_frame_from_nbt(&configured, frame.id)
        {
            loaded.glow = glow;
            frame = loaded;
        }
        // HangingEntity.survives false: CONSUME, which ItemStack.useOn still counts as a use.
        if !self.frame_survives(&frame) {
            self.award_stat("used", &stack.item, 1);
            return true;
        }
        if self.hanging_place_cancelled(kind, pos) {
            return true;
        }
        self.next_entity += 1;
        self.audio
            .play(&sound(&frame, "place"), Some(center(&frame)), 1.0, 1.0);
        // HangingEntityItem.useOn: ENTITY_PLACE at the frame, by the player, before it is
        // added; ItemStack.useOn then counts the use.
        let ctx = self.player_context(None);
        self.post_game_event("minecraft:entity_place", center(&frame), ctx);
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        // The unmodelled rest of the loaded data (`data`, `Tags`...) stays with the frame.
        let mut raw = configured;
        if let horizon_core::nbt::Tag::Compound(map) = &mut raw {
            map.remove(&"UUID".into());
        }
        // The item's `entity_data` is a compound `Entity.load` reads, `Tags` included.
        Self::normalize_loaded_tags(&mut raw);
        self.persist.raw.insert(frame.id, raw);
        self.item_frames.push(frame);
        if !self.creative {
            self.consume_held_for_transfer();
        }
        self.award_stat("used", &stack.item, 1);
        true
    }
    /// The frame under the crosshair within reach and its distance.
    pub(super) fn frame_hit(&self) -> Option<(usize, f64)> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(usize, f64)> = None;
        let in_chain = self.camera_chain();
        for (i, f) in self.item_frames.iter().enumerate() {
            let mut canceled = in_chain(f.id);
            if !canceled {
                self.native_client_targeting(
                    if f.glow {
                        "glow_item_frame"
                    } else {
                        "item_frame"
                    },
                    f.id as i32,
                    &mut canceled,
                );
            }
            if canceled {
                continue;
            }
            let (lo, hi) = f.bounds();
            let (mut t0, mut t1) = (0.0f64, reach);
            let mut hit = true;
            for a in 0..3 {
                if dir[a].abs() < 1e-9 {
                    hit &= eye[a] >= lo[a] && eye[a] <= hi[a];
                    continue;
                }
                let (mut ta, mut tb) = ((lo[a] - eye[a]) / dir[a], (hi[a] - eye[a]) / dir[a]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if hit && t0 <= t1 && best.is_none_or(|b| t0 < b.1) {
                best = Some((i, t0));
            }
        }
        best
    }
    pub(super) fn block_distance(&self) -> Option<f64> {
        if self.native_window() && self.targeting().hit_through_walls {
            return None;
        }
        self.pick_unfiltered().map(|h| {
            let eye = self.aim().map(|(eye, _)| eye).unwrap_or_default();
            (0..3)
                .map(|a| (h.point[a] - eye[a]).powi(2))
                .sum::<f64>()
                .sqrt()
        })
    }
    /// Nearer than the targeted block?
    pub(super) fn before_block(&self, distance: f64) -> bool {
        self.block_distance().is_none_or(|block| block > distance)
    }
    /// `ItemFrame.interact` for the frame under the crosshair, or the one a
    /// guest's interact packet named.
    pub(super) fn interact_frame(&mut self, target: Option<InteractTarget>) -> bool {
        let Some((i, d)) = (match target {
            Some(t) => Self::named_entity(&self.item_frames, t.id, |f| f.id).map(|i| (i, 0.0)),
            None => self.frame_hit(),
        }) else {
            return false;
        };
        // Only a client's own pick is stopped by a block: the range check passed.
        if (target.is_none() && !self.before_block(d)) || self.item_frames[i].fixed {
            return false;
        }
        let at = center(&self.item_frames[i]);
        let entity_id = self.item_frames[i].id;
        let used = self.held().cloned();
        let action;
        if self.item_frames[i].item.is_none() {
            let Some(held) = self.held().cloned() else {
                return false;
            };
            // A map tracking more than 256 counted markers stays in the hand
            // (InteractionResult.FAIL): nothing else is tried, no swing (#11383).
            if let Some(id) = super::maps::map_id(&held)
                && self.map(id).is_some_and(|m| m.tracked_over_limit(256))
            {
                return true;
            }
            // A hand that keeps the stack keeps its ID.
            let one = if self.creative {
                ItemStack {
                    stack_id: horizon_core::provenance::StackId::NONE,
                    ..held
                }
            } else {
                Self::one_of(&held)
            };
            self.item_frames[i].set_item(Some(one));
            action = "put";
            self.audio
                .play(&sound(&self.item_frames[i], "add_item"), Some(at), 1.0, 1.0);
        } else {
            let s = sound(&self.item_frames[i], "rotate_item");
            self.audio.play(&s, Some(at), 1.0, 1.0);
            let f = &mut self.item_frames[i];
            f.rotation = (f.rotation + 1) % 8;
            action = "rotate";
        }
        let p = self.item_frames[i].pos;
        self.world.mark_dirty((p[0] >> 4, p[2] >> 4));
        self.frame_output_changed(p);
        // ItemFrame.interact: BLOCK_CHANGE by the player after setItem or
        // setRotation, then the held item is consumed.
        let ctx = self.who_context(Some(horizon_client::mobs::Who::Player), None);
        self.post_game_event("minecraft:block_change", at, ctx);
        if action == "put" && !self.creative {
            self.consume_held_for_transfer();
        }
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            let frame = self.item_frames.iter().find(|f| f.id == entity_id);
            let item = frame
                .and_then(|f| f.item.as_ref())
                .map_or_else(String::new, |s| s.item.to_string());
            let rotation = frame.map_or(0, |f| f.rotation);
            self.native_player_item_frame_change(
                player,
                &name,
                entity_id,
                action,
                &item,
                rotation.rem_euclid(8) as u8,
            );
        }
        self.entity_took_click(super::commands::Target::Frame(entity_id), used.as_ref());
        self.swing_arm();
        true
    }
    /// `ItemFrame.hurtServer` from the player: the item comes out first.
    pub(super) fn attack_frame(&mut self) -> bool {
        let Some((i, d)) = self.frame_hit() else {
            return false;
        };
        if !self.before_block(d) || self.mob_hit().is_some_and(|m| m.1 < d) {
            return false;
        }
        self.strike_frame(i)
    }

    pub(super) fn strike_frame(&mut self, i: usize) -> bool {
        // Quarantine keeps a held stack in the frame.
        if (self.item_frames[i].item.as_ref()).is_some_and(|stack| self.quarantine_holds(stack)) {
            return true;
        }
        // BlockAttachedEntity.skipAttackInteraction: `mayInteract` refuses the
        // hit before the frame is asked, fixed or not.
        let at = self.item_frames[i].pos;
        if !self.may_interact_at(BlockPos::new(at[0], at[1], at[2])) {
            return true;
        }
        if self.item_frames[i].fixed {
            // A fixed frame refuses the hit of a player who isn't in creative
            // (canHurtWhenFixed), so skipAttackInteraction is false and
            // Player.attack goes on to onAttack.
            if !self.creative {
                self.attack_ticks = 0;
            }
            return true;
        }
        // `isInvulnerableToBase`: a refused hit goes on to onAttack, as a fixed frame's does.
        if self.native_player_hit_invulnerable(self.item_frames[i].id, self.item_frames[i].kind()) {
            self.attack_ticks = 0;
            return true;
        }
        self.hit_frame(i, true, self.creative, false);
        true
    }
    /// `ItemFrame.hurtServer` from a projectile (`AbstractArrow.onHitEntity`,
    /// `Snowball`, `ThrownEgg`, `ThrownEnderpearl`, `SmallFireball`...): the
    /// damage source's entity is the projectile's owner. A fixed frame only
    /// gives way to a creative player's shot (`canHurtWhenFixed`), and then
    /// breaks whole (`BlockAttachedEntity.hurtServer`). `creative`: that player
    /// has infinite materials. False when the frame refused the hit.
    pub(super) fn projectile_hurts_frame_from(
        &mut self,
        id: u32,
        source: Option<super::commands::Target>,
        creative: bool,
        damage_type: &str,
    ) -> bool {
        use super::commands::Target;
        let Some(i) = self.item_frames.iter().position(|f| f.id == id) else {
            return false;
        };
        // `BlockAttachedEntity.hurtServer`: `isInvulnerableToBase` refuses the hit.
        if self.saved_refuses_damage(id, damage_type, creative) {
            return false;
        }
        let fixed = self.item_frames[i].fixed;
        if fixed && !creative {
            return false;
        }
        // `BlockAttachedEntity.hurtServer`: without `mobGriefing` a mob's hit
        // is refused when the frame itself would break, not when only its
        // item comes out (`ItemFrame.dropItem` before the super call).
        let mob_refused = !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
            && matches!(source, Some(Target::Mob(_)));
        if mob_refused && (fixed || self.item_frames[i].item.is_none()) {
            return false;
        }
        // A fixed frame keeps its item until the frame breaks whole
        // (`ItemFrame.dropItem` does nothing for it); a filled non-fixed
        // frame only gives its item up.
        let with_frame = fixed || self.item_frames[i].item.is_none();
        self.hit_frame_from(i, with_frame, source, creative)
    }
    /// `ItemFrame.hurtServer`'s non-fixed part: a filled frame gives its item
    /// up (`shouldDamageDropItem`), an empty or exploded one breaks whole
    /// (`BlockAttachedEntity.hurtServer`). `by_player`: the damage source's
    /// entity is the acting player, `creative` when they have infinite
    /// materials (no drops). `whole`: the frame breaks even with an item in it
    /// (a fixed frame hurt by a creative player keeps its item until the
    /// break hook lets the whole frame go).
    fn hit_frame(&mut self, i: usize, by_player: bool, creative: bool, whole: bool) {
        let with_frame = whole || self.item_frames[i].item.is_none();
        let source = by_player.then_some(super::commands::Target::Player);
        self.hit_frame_from(i, with_frame, source, creative);
    }
    /// `hit_frame` with the damage source's entity: a filled frame gives its
    /// item up, an empty or exploded one breaks whole. A fixed frame keeps its
    /// item until the frame is removed. True when the frame took the hit.
    pub(super) fn hit_frame_from(
        &mut self,
        mut i: usize,
        with_frame: bool,
        source: Option<super::commands::Target>,
        creative: bool,
    ) -> bool {
        use super::commands::Target;
        let by_player = matches!(source, Some(Target::Player | Target::Guest(_)));
        let entity_id = self.item_frames[i].id;
        if with_frame {
            let had_item = self.item_frames[i].item.is_some();
            let (kind, pos) = (self.item_frames[i].kind(), self.item_frames[i].pos);
            if self.hanging_break_cancelled(kind, pos, by_player) {
                return false;
            }
            // The hook had `&mut self`: find the frame again by id.
            let Some(now) = self.item_frames.iter().position(|f| f.id == entity_id) else {
                return false;
            };
            i = now;
            // A hook that filled an empty frame keeps it: only a frame that
            // held its item when the hit came (a fixed frame or an explosion)
            // breaks with it.
            if self.item_frames[i].item.is_some() && !had_item {
                return false;
            }
        }
        let old_item = self.item_frames[i]
            .item
            .as_ref()
            .map_or("", |s| &*s.item)
            .to_owned();
        let rotation = self.item_frames[i].rotation;
        let at = center(&self.item_frames[i]);
        let mut f = if with_frame {
            self.item_frames.remove(i)
        } else {
            self.item_frames[i].clone()
        };
        if !with_frame {
            self.item_frames[i].item = None;
        } else {
            // BlockAttachedEntity.kill precedes ItemFrame.dropItem's break sound.
            self.entity_killed_event_by(at, source);
            self.audio.play(&sound(&f, "break"), Some(at), 1.0, 1.0);
        }
        // ItemFrame.dropItem clears the item (updating comparators) before drops;
        // a fixed frame's dropItem does nothing.
        if !f.fixed && f.item.is_some() {
            self.frame_output_changed(f.pos);
        }
        self.drop_frame_items(&mut f, with_frame, by_player, creative);
        if !with_frame && let Some(now) = self.item_frames.iter().position(|g| g.id == entity_id) {
            self.item_frames[now].random = f.random.clone();
        }
        // BLOCK_CHANGE by the attacker after the drops: ItemFrame.hurtServer
        // for the item, ItemFrame.dropItem(level, causedBy) for the frame.
        self.entity_event_by("minecraft:block_change", at, source);
        if !with_frame {
            // ItemFrame.hurtServer plays this after the event.
            self.audio
                .play(&sound(&f, "remove_item"), Some(at), 1.0, 1.0);
        }
        self.world.mark_dirty((f.pos[0] >> 4, f.pos[2] >> 4));
        if by_player
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            self.native_player_item_frame_change(
                player,
                &name,
                entity_id,
                if with_frame { "break" } else { "remove_item" },
                // The item that was in the frame, dropped with it or taken out.
                &old_item,
                rotation.rem_euclid(8) as u8,
            );
        }
        true
    }
    /// `ItemFrame.setItem(stack, true)`: keeps one item, plays the add sound
    /// for a non-empty stack and updates the comparators.
    pub(super) fn set_frame_item(&mut self, i: usize, stack: Option<ItemStack>) {
        let f = &mut self.item_frames[i];
        f.set_item(stack);
        let (pos, filled) = (f.pos, f.item.is_some());
        if filled {
            let (name, at) = (
                sound(&self.item_frames[i], "add_item"),
                center(&self.item_frames[i]),
            );
            self.audio.play(&name, Some(at), 1.0, 1.0);
        }
        self.frame_output_changed(pos);
    }
    /// `ItemFrame.readAdditionalSaveData`: `setItem(stack, false)` on a fresh
    /// load. The caller already clamped the stack to one with
    /// `ItemFrame::set_item`, the old stack is empty so `removeFramedMap`
    /// does nothing, and `false` skips the neighbour update — only the add
    /// sound for a held item remains, after the clamp.
    pub(in crate::game) fn play_loaded_frame_add_item(&mut self, f: &ItemFrame) {
        if f.item.is_some() {
            self.audio
                .play(&sound(f, "add_item"), Some(center(f)), 1.0, 1.0);
        }
    }
    /// `ItemFrame.setItem` / `setRotation`: `updateNeighbourForOutputSignal`, so
    /// the comparators reading the frame take its new signal.
    pub(in crate::game) fn frame_output_changed(&mut self, pos: [i32; 3]) {
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.update_neighbour_for_output_signal(level, ticks, at));
    }
    /// `ItemFrame.dropItem`: the frame (when breaking) and the held item.
    fn drop_frame_items(
        &mut self,
        f: &mut ItemFrame,
        with_frame: bool,
        by_player: bool,
        creative: bool,
    ) {
        // `ItemFrame.dropItem(level, causedBy, withFrame)` does nothing at all
        // for a fixed frame.
        if f.fixed {
            return;
        }
        // The framed map forgets the frame, except when the drops are off and
        // something caused the break (`removeFramedMap` runs only for a null
        // `causedBy` then).
        if self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
            || !by_player
        {
            self.remove_framed_map(f);
        }
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
            || (by_player && creative)
        {
            return;
        }
        let c = center(f);
        let mut at = hanging_drop_position(c, f.step());
        // `ItemFrame.dropItem`'s `yItemOffset`: a frame on a ceiling (`Direction.DOWN`).
        if f.step()[1] < 0 {
            at[1] -= 0.25;
        }
        let mut drops = Vec::new();
        if with_frame {
            // `ItemFrame.getFrameItemStackWithData` (glow frames share it).
            drops.push(f.item_stack_with_data());
        }
        if let Some(item) = f.item.clone()
            && f.random.next_float() < f.drop_chance
        {
            drops.push(item);
        }
        if by_player && !drops.is_empty() {
            let tool = self.held().cloned();
            let player = Some(self.native_acting_id());
            self.native_use_drops(
                "",
                c,
                None,
                Some((f.id, f.kind())),
                player,
                tool.as_ref(),
                &mut drops,
            );
        }
        for stack in drops {
            self.spawn_item_own(stack, at, 10);
        }
    }
    /// `ServerExplosion.hurtEntities` for item frames: a frame within the blast
    /// is killed and dropped with its item (`BlockAttachedEntity.hurtServer`).
    /// A fixed frame resists an explosion unless the blast was caused by a
    /// creative player (`ItemFrame.canHurtWhenFixed`), and
    /// `blast_spares_decorations` keeps every frame without `mobGriefing`.
    pub(super) fn explosion_breaks_frames(
        &mut self,
        blast: [f64; 3],
        diameter: f64,
        interaction: super::explosion::BlockInteraction,
    ) {
        if self.blast_spares_decorations(interaction) {
            return;
        }
        // DamageSource.isCreativePlayer: a creative player's blast can hurt
        // a fixed frame; another player's, a mob's or an ownerless one cannot.
        // The causing entity is the kill credit (`DamageSource.getEntity`),
        // whose crystal fallback names the player who broke the crystal
        // (`EndCrystal.hurtServer` builds its blast from that player):
        // `blast_attacker` names no one there, and the hanging path already
        // credits the crystal player.
        let creative = self.creative_source_of(self.explosion_kill_credit());
        let mut i = 0;
        while i < self.item_frames.len() {
            let c = center(&self.item_frames[i]);
            let dist =
                ((c[0] - blast[0]).powi(2) + (c[1] - blast[1]).powi(2) + (c[2] - blast[2]).powi(2))
                    .sqrt()
                    / diameter;
            if dist > 1.0 || !self.combat.visits(self.item_frames[i].id) {
                i += 1;
                continue;
            }
            // No `isInvulnerableToBase` refusal here: vanilla's blast kills
            // blocklike entities without going through `hurtServer`, so a
            // saved-`Invulnerable` frame breaks to an ownerless blast too
            // (the frame-projectile parity harness's blast lanes).
            let gone = if self.item_frames[i].fixed {
                if !creative {
                    i += 1;
                    continue;
                }
                // A fixed frame breaks whole and drops neither itself nor its
                // item, as on the projectile path (`projectile_hurts_frame_from`).
                let before = self.item_frames.len();
                self.hit_frame(i, true, true, true);
                self.item_frames.len() < before
            } else {
                self.break_frame_by(i, self.explosion_kill_credit())
            };
            if !gone {
                i += 1;
            }
        }
    }
    /// `BlockAttachedEntity.kill`, then `ItemFrame.dropItem(level, causedBy)`
    /// for the frame at `index`, the kill credited to `source`: the break
    /// sound, the frame and its item, then `BLOCK_CHANGE`. False when a mod
    /// kept it (`native_hanging_break`): it stays at `index`.
    pub(super) fn break_frame_by(
        &mut self,
        index: usize,
        source: Option<super::commands::Target>,
    ) -> bool {
        let frame_id = self.item_frames[index].id;
        let (kind, pos) = (self.item_frames[index].kind(), self.item_frames[index].pos);
        if self.hanging_break_cancelled(kind, pos, false) {
            return false;
        }
        // The hook had `&mut self`: find the frame again by id.
        let Some(index) = self.item_frames.iter().position(|g| g.id == frame_id) else {
            return false;
        };
        let mut f = self.item_frames.remove(index);
        self.entity_killed_event_by(center(&f), source);
        self.audio
            .play(&sound(&f, "break"), Some(center(&f)), 1.0, 1.0);
        self.drop_frame_items(&mut f, true, false, false);
        // ItemFrame.dropItem(level, causedBy): BLOCK_CHANGE after the drops.
        let ctx = self.who_context(None, None);
        self.post_game_event("minecraft:block_change", center(&f), ctx);
        self.world.mark_dirty((f.pos[0] >> 4, f.pos[2] >> 4));
        if f.item.is_some() {
            self.frame_output_changed(f.pos);
        }
        true
    }
    /// BlockAttachedEntity.tick for frames.
    pub(super) fn tick_item_frames(&mut self) {
        self.native_item_frame_sizes();
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        let mut round = self.native_tick_round();
        let ids: Vec<u32> = self.item_frames.iter().map(|f| f.id).collect();
        let mut hint = 0;
        for id in ids {
            let Some(i) = (if self.item_frames.get(hint).is_some_and(|f| f.id == id) {
                Some(hint)
            } else {
                self.item_frames.iter().position(|f| f.id == id)
            }) else {
                continue;
            };
            hint = i + 1;
            let at = center(&self.item_frames[i]);
            if !ticking(at[0].floor() as i32, at[2].floor() as i32) {
                continue;
            }
            let kind = self.item_frames[i].kind();
            if !self.native_tick_pre_one(&mut round, id, kind) {
                continue;
            }
            // The hook had `&mut self`: find the frame again by id.
            let Some(i) = (if self.item_frames.get(i).is_some_and(|f| f.id == id) {
                Some(i)
            } else {
                self.item_frames.iter().position(|f| f.id == id)
            }) else {
                continue;
            };
            hint = i + 1;
            // A Pre hook may have discarded this frame: removal is only
            // queued, so it is still listed. A discard promises no loot,
            // so skip its tick body and Post and leave it for the sweep.
            if self
                .persist
                .removals
                .contains(&super::commands::Target::Frame(id))
            {
                continue;
            }
            // `Entity.checkBelowWorld`: discarded silently every tick, before
            // the 100-tick survival check below (no drop, no sound).
            if at[1] < self.world.below_world_y() {
                let f = self.item_frames.remove(i);
                self.world.modified.insert((f.pos[0] >> 4, f.pos[2] >> 4));
                if f.item.is_some() {
                    self.frame_output_changed(f.pos);
                }
                continue;
            }
            self.item_frames[i].check_interval = self.item_frames[i].check_interval.wrapping_add(1);
            if self.item_frames[i].check_interval.is_multiple_of(100) {
                let mut f = self.item_frames[i].clone();
                if !self.frame_survives(&f) && !self.hanging_break_cancelled(f.kind(), f.pos, false)
                {
                    if let Some(rm) = self.item_frames.iter().position(|g| g.id == id) {
                        self.item_frames.remove(rm);
                        hint = rm;
                    }
                    // BlockAttachedEntity.tick discards without a death event.
                    self.audio
                        .play(&sound(&f, "break"), Some(center(&f)), 1.0, 1.0);
                    if f.item.is_some() {
                        self.frame_output_changed(f.pos);
                    }
                    self.drop_frame_items(&mut f, true, false, false);
                    // ItemFrame.dropItem(level, null): sound, drops, then event.
                    let ctx = self.who_context(None, None);
                    self.post_game_event("minecraft:block_change", center(&f), ctx);
                    continue;
                }
            }
            if self.item_frames.get(i).is_some_and(|f| f.id == id)
                || self.item_frames.iter().any(|f| f.id == id)
            {
                self.native_tick_post_one(&round, id, kind);
            }
        }
    }
    /// ItemFrameRenderer: the frame model, then the item half size on its face.
    pub(super) fn frame_geometry<'a>(
        &'a self,
        camera: glam::DVec3,
        scratch: &'a mut FrameScratch,
    ) -> impl FnMut(&ItemFrame, &mut Vec<Vertex>) + 'a {
        let sprites = &self.gui.atlas.sprites;
        let cache_key = PreparedFrameCacheKey {
            pack_generation: self.pack.item_renderer.generation(),
            sprites_ptr: std::ptr::from_ref(sprites) as usize,
            sprites_len: sprites.len(),
            models: [
                (self.frame_model.as_ptr() as usize, self.frame_model.len()),
                (
                    self.glow_frame_model.as_ptr() as usize,
                    self.glow_frame_model.len(),
                ),
                (
                    self.map_frame_model.as_ptr() as usize,
                    self.map_frame_model.len(),
                ),
                (
                    self.glow_map_frame_model.as_ptr() as usize,
                    self.glow_map_frame_model.len(),
                ),
            ],
        };
        let FrameScratch {
            cache,
            layers,
            maps,
            map_vertices,
        } = scratch;
        let mut maps = maps.iter().peekable();
        let frame_cache = cache.get_or_insert_with(|| PreparedFrameCache::new(cache_key));
        if frame_cache.key != cache_key {
            *frame_cache = PreparedFrameCache::new(cache_key);
        }
        let mut frame_part = None;
        // Each with its frame's type: a pack tells a glow frame and what it holds apart by its
        // `entityId` (`glow_item_frame` in entity.properties), the item drawn within its frame.
        // ItemFrame.shouldRenderAtSqrDistance: 1024 blocks at a view scale
        // of 1.
        let range = 16.0 * 64.0 * self.view_scale();
        // `extractRenderState`: FIXED, seeded by the frame entity.
        let skinning = self.skinning();
        let lights = horizon_client::block_entity_render::diffuse_lights(self.nether_lighting());
        let hdr_on = self.renderer.as_ref().is_some_and(|r| r.hdr_on());
        let mut plain_items = super::item_draw::PlainItems::default();
        // A pack that draws entities reads the CPU's vertices, as ray tracing does.
        let core = self.gui.atlas.core_models();
        let gpu_models = skinning
            && self.pack_ids.is_none()
            && self.native_shaders.picked.is_empty()
            && self.native_shaders.ray_reach.is_none()
            && !core.item
            && !core.entity;
        move |f, out| {
            // LevelExtractor: the camera entity is not drawn from its own eyes.
            if self.hides_as_camera(f.id) {
                return;
            }
            let entity_start = out.len();
            self.mark_entity(entity_start, f.kind());
            let map = f.item.as_ref().and_then(super::maps::map_id);
            let (culling, prepared) = if map.is_some() {
                let Some(prepared) = maps.next_if(|m| m.owner == f.id) else {
                    return;
                };
                (prepared.culling, Some(prepared))
            } else {
                (self.frame_culling(f, camera, range, false), None)
            };
            if culling.hides_entity() {
                return;
            }
            let light = self.world.light(f.pos[0], f.pos[1], f.pos[2]);
            // ItemFrameRenderer.getBlockLightLevel: a glow frame's model is at least 5 bright.
            let frame_light = if f.glow {
                (light & 0xF0) | (light & 15).max(5)
            } else {
                light
            };
            let frame_packed =
                (u32::from(frame_light >> 4) * 16) | ((u32::from(frame_light & 15) * 16) << 8);
            self.mark_motion(out.len(), Self::MOTION_OBJECT | u64::from(f.id));
            if !self.mod_entity_pre(camera, out, || {
                let at = center(f).into();
                super::native_thing_draw::Thing::new(
                    f.id,
                    f.kind(),
                    self.frame_partial_ticks().0,
                    at,
                    at,
                )
                .turned(
                    None,
                    [visual_rotation_y_degrees(f), -90.0 * f.step()[1] as f32],
                )
                .lit(frame_packed)
                .culled(culling)
            }) {
                return;
            }
            let entity_start = out.len();
            let facing_idx = usize::from(f.facing.min(5));
            let origin = glam::DVec3::new(
                f64::from(f.pos[0]) + 0.5,
                f64::from(f.pos[1]) + 0.5,
                f64::from(f.pos[2]) + 0.5,
            ) - camera;
            if let Some(resolved) = super::native_entity_renderers::item_frame_renderer(f.glow) {
                let c = center(f);
                let partial = self.frame_partial_ticks().0;
                let pitch = -90.0 * f.step()[1] as f32;
                let mut entity: mod_api::EntityRenderState =
                    mod_api::__private::built::EntityRenderState {
                        id: f.id,
                        partial,
                        age: f.check_interval as f32 + partial,
                        yaw: visual_rotation_y_degrees(f),
                        pitch,
                        living: None,
                        item: None,
                        values: Default::default(),
                    }
                    .into();
                if let Some(entity_ref) = self.entity(f.id) {
                    super::native_entity_render_state_modifiers::apply(
                        self,
                        entity_ref,
                        f.kind(),
                        &mut entity,
                    );
                }
                // A frame never moves or turns between ticks: its pose is its centre at
                // every partial tick.
                let rotation = [visual_rotation_y_degrees(f), pitch];
                let transform = mod_api::EntityTransform::new(c, c, rotation, Some(rotation));
                if self.mod_entity_renderer_geometry(
                    &resolved,
                    &entity,
                    transform,
                    glam::DVec3::from(c) - camera,
                    f.pos,
                    frame_packed,
                    out,
                ) {
                    self.finish_lit_entity(culling, f, out, entity_start);
                    self.lit_entity(entity_start..out.len());
                    return;
                }
            }
            if !f.invisible {
                let (variant, model) = match (f.glow, map.is_some()) {
                    (false, false) => (0, &self.frame_model),
                    (true, false) => (1, &self.glow_frame_model),
                    (false, true) => (2, &self.map_frame_model),
                    (true, true) => (3, &self.glow_map_frame_model),
                };
                // HDR output: a glow frame shines softly (entity.wgsl hdr_entity_mark); the item
                // in it is only lit, as vanilla draws it.
                let layer = if f.glow {
                    u32::from(horizon_client::mesher::INCANDESCENT) << 16
                } else {
                    0
                };
                let s = f.step();
                let backing_opaque = horizon_client_gameplay::occlusion_culling::opaque(
                    self.res.facts().get(self.world.block(
                        f.pos[0] - s[0],
                        f.pos[1] - s[1],
                        f.pos[2] - s[2],
                    )),
                );
                frame_cache.quads(variant, facing_idx, model, sprites);
                let PreparedFrameCache {
                    variants, stored, ..
                } = &mut *frame_cache;
                let quads = variants[variant][facing_idx].as_deref().unwrap_or_default();
                let posed = self.posed_vertices();
                let skinned = (gpu_models && !culling.rays_only())
                    .then(|| {
                        self.skin_frame_model(
                            &mut stored[variant][facing_idx][usize::from(backing_opaque)],
                            &mut frame_part,
                            quads,
                            backing_opaque,
                            (origin.as_vec3(), layer, frame_packed),
                        )
                    })
                    .flatten();
                if skinned.is_some() {
                    if culling.checks_vertices()
                        && !super::entity::RenderEntityBounds::render_glowing(f, self)
                    {
                        self.cull_skinned(out, entity_start, skinned);
                    }
                } else {
                    out.reserve(quads.len() * 4);
                    for q in quads {
                        if backing_opaque && q.back_face {
                            continue;
                        }
                        for (corner, uv) in q.corners.into_iter().zip(q.uv) {
                            out.push(Vertex {
                                normal: q.normal,
                                pos: (origin + corner).as_vec3().to_array(),
                                uv,
                                layer,
                                color: 0xFFFF_FFFF,
                                light: frame_packed,
                                glint_uv: [0.0, 0.0],
                            });
                        }
                    }
                    self.finish_lit_entity(culling, f, out, entity_start);
                }
                // The frame; what it shows is an item or a map, Horizon's to light: not the
                // layer's.
                self.lit_posed_entity(entity_start..out.len(), posed);
            } else {
                self.finish_lit_entity(culling, f, out, entity_start);
                self.lit_entity(entity_start..out.len());
            }
            if culling.rays_only() {
                return;
            }
            let cull_contents = culling.checks_vertices();
            if let Some(stack) = &f.item {
                let mut canceled = false;
                self.native_render_item_in_frame(f.id, f.pos, stack, &mut canceled);
                if canceled {
                    return;
                }
            }
            let Some(stack) = f.item.as_ref() else {
                return;
            };
            // Past Simplify Decorations Past a frame shows nothing but a map.
            let frame_far = prepared.is_none()
                && self.distant_entities.borrow_mut().is_far(
                    f.id,
                    origin.length_squared(),
                    self.settings.horizon.simple_distant_decorations,
                );
            if frame_far {
                return;
            }
            if let Some(prepared) = prepared {
                out.extend_from_slice(&map_vertices[prepared.vertices.clone()]);
                return;
            }
            // `GlowItemFrame` items render full bright (15728880).
            let item_light = if f.glow { 0xFF } else { light };
            let use_static = stack.count > 0
                && stack.damage == 0
                && stack.data().is_none()
                && !Self::item_looks_change();
            let matrix = frame_item_pose(origin, facing_idx, f.rotation, f.invisible);
            let entity_start = out.len();
            self.mark_entity(entity_start, f.kind());
            self.mark_motion(entity_start, Self::MOTION_FRAME_ITEM | u64::from(f.id));
            self.mark_material(entity_start, &stack.item, EntityKind::Item);
            let posed = self.posed_vertices();
            let light = horizon_client::block_entity_render::vertex_light(item_light);
            let mut dynamic_state: Option<horizon_client::item_render::ItemRenderState> = None;
            let mut plain_item = use_static
                .then(|| {
                    self.plain_item(
                        &mut plain_items,
                        &stack.item,
                        horizon_assets::item_model::DisplayContext::Fixed,
                        hdr_on,
                    )
                })
                .flatten()
                .map(|kind| kind.draw_parts());
            let (state, hdr) = if let Some((cached, hdr, _)) = &plain_item {
                (&cached.state, *hdr)
            } else {
                let owner = frame_owner(f);
                let resolved = self.resolve_item_uncached_into(
                    stack,
                    horizon_assets::item_model::DisplayContext::Fixed,
                    Some(&owner),
                    f.id as i32,
                    horizon_client::cit::Hand::Main,
                    std::mem::take(layers),
                );
                let hdr = (resolved.hdr_tier, resolved.hdr_light);
                let state_ref = dynamic_state.insert(resolved);
                (&*state_ref, hdr)
            };
            // Posed on the GPU when every layer can be.
            let skinned = skinning
                .then(|| match &mut plain_item {
                    Some((_, _, plan)) => {
                        self.submit_plain_item_skinned((state, hdr, plan), &[matrix], light, lights)
                    }
                    None => self.submit_item_skinned_hdr(state, hdr, &[matrix], light, lights),
                })
                .flatten();
            if skinned.is_none() {
                self.submit_item_world_hdr(state, hdr, matrix, light, out);
            }
            if cull_contents {
                self.cull_skinned(out, entity_start, skinned);
            }
            self.lit_item(entity_start..out.len(), posed);
            if let Some(owned) = dynamic_state {
                *layers = owned.layers;
            }
        }
    }

    fn frame_culling(
        &self,
        f: &ItemFrame,
        camera: glam::DVec3,
        range: f64,
        map: bool,
    ) -> super::entity_culling::EntityCullDecision {
        // EntityRenderer.shouldRender: its box (a block wide with a map),
        // measured from the box's centre.
        let (lo, hi) = f.bounds();
        let (mut lo, mut hi) = (glam::DVec3::from(lo), glam::DVec3::from(hi));
        if map {
            let s = f.step();
            for i in 0..3 {
                if s[i] == 0 {
                    let c = (lo[i] + hi[i]) / 2.0;
                    (lo[i], hi[i]) = (c - 0.5, c + 0.5);
                }
            }
        }
        let Some(sight) = self.entity_sight(camera, (lo + hi) / 2.0, range, lo, hi) else {
            return super::entity_culling::EntityCullDecision::Hidden;
        };
        // Occlusion culling holds only for what draws where it hangs: a pack's `core/text`
        // draws maps, and may move them anywhere (servers' menus fill the screen with them).
        let moved = map && self.gui.atlas.text_shaders.has_normal();
        self.sighted_decision(sight, || {
            if moved {
                super::entity_culling::EntityCullDecision::Bypass
            } else {
                self.entity_cull_decision(f, 1.0)
            }
        })
    }

    /// Atlas admission needs mutable access before the joined pass borrows the
    /// lists. Stage only map pixels and decorations; the frame owns submission,
    /// its motion and the native render hooks, even when its backing is invisible.
    pub(super) fn framed_maps(&mut self, camera: glam::DVec3, scratch: &mut FrameScratch) {
        let maps = &mut scratch.maps;
        maps.clear();
        let out = &mut scratch.map_vertices;
        out.clear();
        let range = 16.0 * 64.0 * self.view_scale();
        let facing_rotations = frame_facing_rotations();
        let moved = self.gui.atlas.text_shaders.has_normal();
        for f in &self.item_frames {
            let Some(id) = f.item.as_ref().and_then(super::maps::map_id) else {
                continue;
            };
            if self.hides_as_camera(f.id) {
                continue;
            }
            let culling = self.frame_culling(f, camera, range, true);
            if culling.hides_entity() {
                continue;
            }
            let facing_idx = usize::from(f.facing.min(5));
            let origin = glam::DVec3::new(
                f64::from(f.pos[0]) + 0.5,
                f64::from(f.pos[1]) + 0.5,
                f64::from(f.pos[2]) + 0.5,
            ) - camera;
            let light = self.world.light(f.pos[0], f.pos[1], f.pos[2]);
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let pose = glam::DMat4::from_translation(origin) * facing_rotations[facing_idx];
            // ItemFrameRenderer: the map fills the face, in 90-degree steps.
            let depth = if f.invisible { 0.5 } else { 0.4375 };
            // A glow frame's map is 15728850 = 0xF000D2 (sky coordinate 240,
            // block coordinate 210), not full bright.
            let item_light = if f.glow { 240 | 210 << 8 } else { packed };
            let m = pose
                * glam::DMat4::from_translation(glam::DVec3::new(0.0, 0.0, depth))
                * glam::DMat4::from_rotation_z((f64::from(f.rotation % 4 * 2) * 45.0).to_radians())
                * glam::DMat4::from_rotation_z(std::f64::consts::PI)
                * glam::DMat4::from_scale(glam::DVec3::splat(0.0078125))
                * glam::DMat4::from_translation(glam::DVec3::new(-64.0, -64.0, -1.0));
            let pose = m.as_mat4();
            let behind = moved && {
                let hanging = self.entity_cull_decision(f, 1.0);
                hanging.hides_entity()
                    || hanging.checks_vertices()
                        && self.occlusion_hidden(Some(&map_outline(pose)), 0, None)
            };
            maps.push(FramedMap {
                id,
                pose,
                light: item_light,
                owner: f.id,
                culling,
                vertices: 0..0,
                distance: pose
                    .transform_point3(glam::Vec3::new(64.0, 64.0, 0.0))
                    .length_squared(),
                behind,
                order: maps.len(),
            });
        }
        sort_for_slots(maps);
        for map in maps.iter_mut() {
            if map.culling.rays_only() {
                continue;
            }
            let cull = map.culling.checks_vertices();
            let m = map.pose;
            let entity_start = out.len();
            // Its outline first: a map out of sight takes no slot in the atlas, or with
            // more maps around than slots, the ones in view lost theirs to it.
            if cull {
                out.extend(map_outline(m));
                self.cull_entity_vertices(out, entity_start);
                if out.len() == entity_start {
                    continue;
                }
                out.truncate(entity_start);
            }
            self.map_vertices(map.id, true, m, map.light, out);
            if cull {
                self.cull_entity_vertices(out, entity_start);
            }
            map.vertices = entity_start..out.len();
        }
        maps.sort_unstable_by_key(|map| map.order);
    }
}

#[cfg(test)]
#[path = "frames/source_tests.rs"]
mod source_tests;

#[cfg(test)]
#[path = "frames/map_limit_tests.rs"]
mod map_limit_tests;

#[cfg(test)]
mod game_event_tests {
    use super::super::game_tests::tests::server_game;
    use super::*;
    use horizon_client::mobs::Who;

    fn frame(id: u32, pos: [i32; 3], item: Option<ItemStack>) -> ItemFrame {
        ItemFrame {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            pos,
            facing: 3,
            glow: false,
            item,
            rotation: 0,
            drop_chance: 1.0,
            fixed: false,
            invisible: false,
            check_interval: 0,
            custom_name: None,
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            size_answer: None,
        }
    }
    fn at(id: u32) -> Option<InteractTarget> {
        Some(InteractTarget {
            id: id as i32,
            location: [0.0; 3],
        })
    }
    /// The events posted since [`reset`].
    fn posted() -> Vec<(&'static str, [f64; 3], Option<Who>)> {
        super::super::sculk::TEST_POSTED_EVENTS.with(|e| e.borrow().clone().unwrap_or_default())
    }
    fn reset() {
        super::super::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));
    }

    /// `ItemFrame.interact`: putting an item in and turning it each post
    /// `GameEvent.BLOCK_CHANGE` from the player, at the frame's position.
    #[test]
    #[ignore = "daily"]
    fn putting_and_rotating_a_frame_item_posts_block_change() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.item_frames.clear();
        game.item_frames.extend(vec![frame(1, [0, 64, 1], None)]);
        let center = [0.5, 64.5, 1.03125];
        *game.held_mut() = Some(ItemStack::new("minecraft:stick", 3));

        let expected = [("minecraft:block_change", center, Some(Who::Player))];
        reset();
        assert!(game.interact_frame(at(1)));
        assert_eq!(posted(), expected);
        assert_eq!(game.held().map(|s| s.count), Some(2), "one goes in");
        assert_eq!(game.item_frames[0].item.as_ref().map(|s| s.count), Some(1));

        reset();
        assert!(game.interact_frame(at(1)));
        assert_eq!(posted(), expected);
        assert_eq!(game.item_frames[0].rotation, 1);
    }

    /// `ItemFrame.hurtServer`: the item coming out posts `BLOCK_CHANGE` from
    /// the player hitting the frame.
    #[test]
    #[ignore = "daily"]
    fn taking_a_frame_item_out_posts_block_change_from_the_player() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.item_frames.clear();
        game.item_frames.extend(vec![frame(
            1,
            [0, 64, 1],
            Some(ItemStack::new("minecraft:stick", 1)),
        )]);
        let center = [0.5, 64.5, 1.03125];
        // A player looking straight at the frame's centre from two blocks away
        // (eye height 1.62 above the feet).
        let feet = Vec3::new(0.5, 64.5 - 1.62, -1.0);
        game.player =
            Some(horizon_client::motion::PlayerMotion::new(game.motion, feet).expect("a player"));
        game.yaw = 0.0;
        game.pitch = 0.0;

        let expected = [("minecraft:block_change", center, Some(Who::Player))];
        reset();
        assert!(game.attack_frame(), "the frame is in reach");
        assert!(game.item_frames[0].item.is_none());
        assert_eq!(posted(), expected);

        // The empty frame itself then breaks (`BlockAttachedEntity.hurtServer`
        // then `ItemFrame.dropItem`), with the same event.
        reset();
        assert!(game.attack_frame());
        assert!(game.item_frames.is_empty());
        assert_eq!(
            posted(),
            [
                ("minecraft:entity_die", center, Some(Who::Player)),
                ("minecraft:block_change", center, Some(Who::Player))
            ]
        );
    }

    /// `ItemFrame.dropItem` from `BlockAttachedEntity.tick`, when a frame
    /// loses the block it hangs on: the event has no source.
    #[test]
    #[ignore = "daily"]
    fn a_frame_that_falls_posts_block_change_without_source() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let mut f = frame(1, [0, 64, 1], None);
        // BlockAttachedEntity.tick checks every 100 ticks.
        f.check_interval = 99;
        game.item_frames.clear();
        game.item_frames.extend(vec![f]);
        let center = [0.5, 64.5, 1.03125];

        reset();
        game.tick_item_frames();
        assert!(game.item_frames.is_empty(), "nothing holds the frame");
        assert_eq!(posted(), [("minecraft:block_change", center, None)]);
    }

    /// `ItemFrame.canHurtWhenFixed`: a creative player's blast breaks a fixed,
    /// filled frame whole and drops nothing (`dropItem` skips a fixed frame);
    /// a survival player's or an ownerless blast leaves it with its item.
    #[test]
    #[ignore = "daily"]
    fn only_a_creative_players_blast_breaks_a_fixed_frame() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let feet = Vec3::new(0.5, 70.0, -1.0);
        game.player =
            Some(horizon_client::motion::PlayerMotion::new(game.motion, feet).expect("a player"));
        game.player.as_mut().expect("a player").entity_id = 1;
        let me = game.own_entity_id() as u32;
        assert_eq!(me, 1, "the blast's owner is this player");
        // (creative, the blast's owner is the player, the frame breaks)
        for (creative, owned, breaks) in [
            (true, true, true),
            (false, true, false),
            (true, false, false),
        ] {
            game.creative = creative;
            game.dropped.clear();
            game.item_frames.clear();
            let mut f = frame(1, [0, 64, 1], Some(ItemStack::new("minecraft:stick", 1)));
            f.fixed = true;
            game.item_frames.extend(vec![f]);
            game.combat = Default::default();
            game.combat.blast_owner =
                owned.then(|| (me, horizon_client::text::Text::literal("Steve")));
            game.combat.blast_owner_player = owned;
            game.explosion_breaks_frames(
                [0.5, 64.5, 1.0],
                2.0,
                super::super::explosion::BlockInteraction::Keep,
            );
            let case = format!("creative={creative} owned={owned}");
            assert_eq!(game.item_frames.is_empty(), breaks, "{case}");
            if !breaks {
                assert!(game.item_frames[0].item.is_some(), "{case}: the item stays");
            }
            assert!(
                game.dropped.is_empty(),
                "{case}: a fixed frame drops nothing"
            );
        }
    }

    /// Vanilla's blast kills blocklike entities without `hurtServer`'s
    /// `isInvulnerableToBase` refusal: an ownerless blast breaks a
    /// saved-`Invulnerable` frame (item included) and drops both.
    #[test]
    #[ignore = "daily"]
    fn an_invulnerable_frame_breaks_to_a_blast() {
        use horizon_core::nbt::Tag;
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.item_frames.clear();
        game.item_frames.extend([frame(
            1,
            [0, 64, 1],
            Some(ItemStack::new("minecraft:stick", 1)),
        )]);
        game.persist
            .raw
            .insert(1, Tag::compound([("Invulnerable", Tag::Byte(1))]));
        game.combat = Default::default();
        game.explosion_breaks_frames(
            [0.5, 64.5, 1.0],
            2.0,
            super::super::explosion::BlockInteraction::Keep,
        );
        assert!(
            game.item_frames.is_empty(),
            "the blast breaks it despite the flag"
        );
        assert_eq!(game.dropped.len(), 2, "frame and item drop");
    }

    /// `EndCrystal.hurtServer`: a crystal's blast carries the player who
    /// broke the crystal as its causing entity (`DamageSource.getEntity`),
    /// so a crystal-credited creative player's blast passes the fixed-frame
    /// gate (`ItemFrame.canHurtWhenFixed`) for frames too; a survival
    /// player's crystal blast does not. `blast_attacker` names no one for a
    /// crystal blast, so the credit must come from the kill credit.
    #[test]
    #[ignore = "daily"]
    fn a_crystal_credited_creative_blast_breaks_a_fixed_frame() {
        use horizon_core::nbt::Tag;
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.item_frames.clear();
        let mut f = frame(1, [0, 64, 1], Some(ItemStack::new("minecraft:stick", 1)));
        f.fixed = true;
        game.item_frames.extend([f]);
        game.persist
            .raw
            .insert(1, Tag::compound([("Invulnerable", Tag::Byte(1))]));
        game.combat = Default::default();
        // No blast owner, no attacker: only the crystal credit names a player.
        game.set_blast_by_player(true);
        game.creative = false;
        game.explosion_breaks_frames(
            [0.5, 64.5, 1.0],
            2.0,
            super::super::explosion::BlockInteraction::Keep,
        );
        assert_eq!(
            game.item_frames.len(),
            1,
            "a survival crystal credit leaves it"
        );
        assert!(game.dropped.is_empty(), "and drops nothing");

        game.creative = true;
        game.explosion_breaks_frames(
            [0.5, 64.5, 1.0],
            2.0,
            super::super::explosion::BlockInteraction::Keep,
        );
        assert!(
            game.item_frames.is_empty(),
            "a creative crystal blast breaks it"
        );
        assert!(game.dropped.is_empty(), "a fixed frame drops nothing");
    }

    /// `Entity.checkBelowWorld`: a frame more than 64 blocks under the level
    /// floor is discarded silently on the next tick, without waiting for the
    /// 100-tick check, without dropping and without a game event.
    #[test]
    #[ignore = "daily"]
    fn a_frame_below_the_world_is_discarded_without_a_drop() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.item_frames.clear();
        game.item_frames.extend([frame(
            1,
            [0, -200, 1],
            Some(ItemStack::new("minecraft:stick", 1)),
        )]);
        reset();
        game.tick_item_frames();
        assert!(
            game.item_frames.is_empty(),
            "below the line it is gone at once"
        );
        assert!(game.dropped.is_empty(), "and no drop");
        assert_eq!(posted(), [], "no game event");
    }
}

#[cfg(test)]
#[path = "tests/lodestone_compass_tests.rs"]
mod lodestone_compass_tests;
