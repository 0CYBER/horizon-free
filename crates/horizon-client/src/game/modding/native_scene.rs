//! A few blocks drawn in a screen as a small scene seen from an angle: what
//! Create's Ponder shows its machines in (docs/native-mods.md, "Scenes in
//! screens"). The blocks' models and their mod block entities' drawing are
//! projected into the GUI with their own depth, as the smithing screen draws
//! its armour stand.
use super::Game;
use super::native_block_entity_draw::{BlockEntityDraw, place_turning, terrain_model_normal};
use super::native_scene_live::LiveBlockEntity;
use glam::{Affine3A, DVec3, EulerRot, Mat4, Quat, Vec3};
use horizon_client::{
    block_entity_render::{
        BlockAnim, END_GATEWAY_LAYER, END_PORTAL_LAYER, Scene as BlockEntityScene, diffuse,
        diffuse_lights, vertex_light,
    },
    containers::BlockEntity,
    gfx,
    hud::{HudAtlas, HudBatch, OverlayDepth},
    hud_layout::abgr,
    mesher::Vertex,
    world::World,
};
use horizon_core::nbt::Tag;
use horizon_world::level::data::state_flags;
use mod_api::{
    SCENE_MAX_OVERLAYS, SCENE_MAX_TEXTURED_QUADS, SceneDepth, SceneError, SceneOverlay,
    SceneOverlayError, SceneSection, SceneSectionError, SceneTexturedQuad, SceneView,
    SceneWithQuadsError,
};
/// Prepared scene data. Entity fields remain borrowed for the duration of the draw.
pub(super) struct SceneBlock<'a> {
    pub pos: [i32; 3],
    pub state: horizon_world::registry::BlockStateId,
    pub entity: Option<&'a mod_api::SceneBlockEntity>,
    /// Sky and block light levels, or none for full bright.
    pub light: Option<[u8; 2]>,
}

struct SectionPose {
    range: std::ops::Range<usize>,
    transform: Affine3A,
}

pub(super) struct SceneBlocks<'a, 'b> {
    pub(super) cells: &'a [SceneBlock<'b>],
    poses: Vec<SectionPose>,
}

impl<'a, 'b> SceneBlocks<'a, 'b> {
    pub(super) fn stationary(cells: &'a [SceneBlock<'b>]) -> Self {
        Self {
            cells,
            poses: Vec::new(),
        }
    }

    pub(super) fn posed(
        cells: &'a [SceneBlock<'b>],
        sections: &[SceneSection],
    ) -> Result<Self, SceneSectionError> {
        let mut poses = Vec::with_capacity(sections.len().min(cells.len()));
        let mut previous_end = 0;
        for (index, section) in (0u32..).zip(sections) {
            let invalid = SceneSectionError::BadSection { index };
            let start = section.first as usize;
            let end = start.checked_add(section.count as usize).ok_or(invalid)?;
            if start < previous_end || start == end || end > cells.len() {
                return Err(invalid);
            }
            let [x, y, z] = section.rotation.map(f32::to_radians);
            let pivot = Vec3::from_array(section.pivot);
            let translation = Vec3::from_array(section.translation);
            if ![x, y, z].into_iter().all(f32::is_finite)
                || !pivot.is_finite()
                || !translation.is_finite()
            {
                return Err(invalid);
            }
            let rotation = Quat::from_euler(EulerRot::ZYX, z, y, x);
            let transform = Affine3A::from_rotation_translation(
                rotation,
                translation + (pivot - rotation * pivot),
            );
            if !transform.is_finite() {
                return Err(invalid);
            }
            poses.push(SectionPose {
                range: start..end,
                transform,
            });
            previous_end = end;
        }
        Ok(Self { cells, poses })
    }

    /// Blocks and their culling group, in the original order; group 0 is stationary.
    fn iter(&self) -> impl Iterator<Item = (&SceneBlock<'b>, usize, Option<&Affine3A>)> {
        let mut sections = self.poses.iter().enumerate().peekable();
        self.cells.iter().enumerate().map(move |(index, block)| {
            if sections
                .peek()
                .is_some_and(|(_, pose)| pose.range.end <= index)
            {
                sections.next();
            }
            match sections.peek() {
                Some((group, pose)) if pose.range.contains(&index) => {
                    (block, group + 1, Some(&pose.transform))
                }
                _ => (block, 0, None),
            }
        })
    }
}

/// A scene block's light as the level packs it, `sky << 4 | block`: full bright without one.
fn packed_light(light: Option<[u8; 2]>) -> u8 {
    light.map_or(0xFF, |[sky, block]| sky.min(15) << 4 | block.min(15))
}

/// A vanilla block entity supplied by a scene, kept beside the temporary scene world.
/// Mod block entities stay in the API callback path and are not decoded here.
fn scene_vanilla_block_entity(
    entity: &mod_api::SceneBlockEntity,
    pos: [i32; 3],
    block: &str,
) -> Option<BlockEntity> {
    if entity.id.namespace() != "minecraft" {
        return None;
    }
    let id = entity.id.to_string();
    let mut tag = entity.fields.nbt.clone();
    tag.insert("id".into(), Tag::String(id.as_str().into()));
    tag.insert("x".into(), Tag::Int(pos[0]));
    tag.insert("y".into(), Tag::Int(pos[1]));
    tag.insert("z".into(), Tag::Int(pos[2]));
    let items = entity
        .fields
        .items
        .iter()
        .map(|stack| {
            stack
                .as_ref()
                .and_then(|stack| crate::game::api_values::stack_value(stack).ok())
        })
        .collect::<Vec<_>>();
    if !entity.fields.items.is_empty() {
        tag.insert(
            "Items".into(),
            horizon_items::item_nbt::encode_items(&items),
        );
    }
    let tag = Tag::Compound(tag);
    crate::save::decode_block_entity_for_block(&tag, block)
        .map(|(_, entity)| entity)
        .or_else(|| BlockEntity::for_block(block))
}

/// Read the four decoration item ids used by the built-in decorated-pot renderer.
fn scene_pot_sherds(entity: &mod_api::SceneBlockEntity) -> [Option<String>; 4] {
    let sherds = entity.fields.nbt.get(&"sherds".into());
    ["back", "left", "right", "front"].map(|side| match sherds.and_then(|s| s.get(side)) {
        Some(Tag::String(id)) => Some(id.to_string_lossy()),
        Some(stack) => crate::save::item_from_nbt(stack).map(|stack| stack.item.to_string()),
        None => None,
    })
}

/// The most vertices a screen's batch may hold once a scene's built-in block entities are
/// added: signs full of glowing text would otherwise outgrow the GPU's largest buffer.
pub(super) const SCENE_MAX_VERTICES: usize = 1 << 21;
/// The widest and tallest scene the built-in block entity renderers draw, in blocks: a
/// level's height.
pub(super) const SCENE_MAX_SPAN: i64 = 384;

/// What to take off a scene's positions so that its temporary world holds them all: zero
/// for a scene that fits as it is. `None` for a scene wider or taller than
/// [`SCENE_MAX_SPAN`].
fn scene_origin(positions: impl Iterator<Item = [i32; 3]>) -> Option<[i64; 3]> {
    let mut bounds = [[i64::MAX, i64::MIN]; 3];
    for pos in positions {
        for ([min, max], at) in bounds.iter_mut().zip(pos.map(i64::from)) {
            *min = (*min).min(at);
            *max = (*max).max(at);
        }
    }
    let mut origin = [0; 3];
    for (axis, [min, max]) in bounds.into_iter().enumerate() {
        if max - min >= SCENE_MAX_SPAN {
            return None;
        }
        // The overworld's height, and its border.
        let (low, high) = if axis == 1 {
            (-64, 319)
        } else {
            (-30_000_000, 30_000_000)
        };
        if min < low || max > high {
            origin[axis] = min - low;
        }
    }
    Some(origin)
}

struct SceneWorldKeyBlock {
    pos: [i32; 3],
    state: horizon_world::registry::BlockStateId,
    light: Option<[u8; 2]>,
    entity: Option<mod_api::SceneBlockEntity>,
}

struct PreparedSceneWorld {
    key: Vec<SceneWorldKeyBlock>,
    /// [`scene_origin`]: `world` and `pot_sherds` are keyed by [`Self::local`] positions.
    origin: [i64; 3],
    world: World,
    pot_sherds: std::collections::HashMap<(i32, i32, i32), [Option<String>; 4]>,
}

#[derive(Default)]
pub(super) struct SceneWorldCache {
    prepared: Option<std::sync::Arc<PreparedSceneWorld>>,
}

impl SceneWorldCache {
    pub(super) fn clear(&mut self) {
        self.prepared = None;
    }

    fn get_or_build(
        &mut self,
        air: horizon_world::registry::BlockStateId,
        facts: &horizon_client::blocks::BlockFacts,
        blocks: &SceneBlocks<'_, '_>,
    ) -> Result<std::sync::Arc<PreparedSceneWorld>, SceneError> {
        let matches = self
            .prepared
            .as_ref()
            .is_some_and(|prepared| prepared.matches(blocks));
        if !matches {
            let origin =
                scene_origin(blocks.cells.iter().map(|b| b.pos)).ok_or(SceneError::BadView)?;
            self.prepared = Some(std::sync::Arc::new(PreparedSceneWorld::build(
                air, facts, blocks, origin,
            )));
        }
        Ok(self
            .prepared
            .as_ref()
            .expect("scene world cache was just prepared")
            .clone())
    }
}

impl PreparedSceneWorld {
    /// Where the temporary world holds the scene's block at `pos`.
    fn local(origin: [i64; 3], pos: [i32; 3]) -> [i32; 3] {
        std::array::from_fn(|axis| (i64::from(pos[axis]) - origin[axis]) as i32)
    }

    fn entity_key(entity: Option<&mod_api::SceneBlockEntity>) -> Option<mod_api::SceneBlockEntity> {
        entity.and_then(|entity| (entity.id.namespace() == "minecraft").then(|| (*entity).clone()))
    }

    fn matches(&self, blocks: &SceneBlocks<'_, '_>) -> bool {
        self.key.len() == blocks.cells.len()
            && self.key.iter().zip(blocks.cells).all(|(cached, block)| {
                let entity = block
                    .entity
                    .filter(|entity| entity.id.namespace() == "minecraft");
                cached.pos == block.pos
                    && cached.state == block.state
                    && cached.light == block.light
                    && cached.entity.as_ref() == entity
            })
    }

    fn build(
        air: horizon_world::registry::BlockStateId,
        facts: &horizon_client::blocks::BlockFacts,
        blocks: &SceneBlocks<'_, '_>,
        origin: [i64; 3],
    ) -> Self {
        let mut world = World::new(air, 0);
        let mut section_lights = std::collections::HashMap::<_, Box<[u8; 4096]>>::new();
        let mut pot_sherds = std::collections::HashMap::new();
        let mut key = Vec::with_capacity(blocks.cells.len());
        for (block, _, _) in blocks.iter() {
            key.push(SceneWorldKeyBlock {
                pos: block.pos,
                state: block.state,
                light: block.light,
                entity: Self::entity_key(block.entity),
            });
            let [x, y, z] = Self::local(origin, block.pos);
            let at = (x >> 4, z >> 4);
            if world.chunks.get(&at).is_none() {
                world.chunks.insert(
                    at,
                    std::sync::Arc::new(horizon_client::chunk::Chunk::empty(at.0, at.1)),
                );
            }
            let _ = world.set_stored(x, y, z, block.state);
            if let Some(chunk) = world.chunks.get(&at)
                && let Some(section) = chunk.section_index(y)
            {
                let lights = section_lights.entry((at, section)).or_insert_with(|| {
                    Box::new(std::array::from_fn(|i| {
                        chunk.sections[section].light.get(i)
                    }))
                });
                lights[horizon_client::chunk::index(x, y, z)] = packed_light(block.light);
            }
            if let Some(seed) = block.entity
                && seed.id.namespace() == "minecraft"
            {
                let name = &*facts.get(block.state).name;
                let pos = (x, y, z);
                let entity = scene_vanilla_block_entity(seed, [x, y, z], name)
                    .or_else(|| BlockEntity::for_block(name));
                if name == "minecraft:decorated_pot" {
                    pot_sherds.insert(pos, scene_pot_sherds(seed));
                }
                if let Some(entity) = entity {
                    world.block_entities.insert(pos, entity);
                }
            }
        }
        for ((at, section), lights) in section_lights {
            let _ = world.chunks.mutate_chunk(at, |chunk| {
                let chunk = std::sync::Arc::make_mut(chunk);
                std::sync::Arc::make_mut(&mut chunk.sections[section]).light =
                    horizon_client::chunk::Light::from_slice(&lights);
            });
        }
        Self {
            key,
            origin,
            world,
            pot_sherds,
        }
    }
}

/// A scene-local block entity renderer context. The renderer reads only this world and these
/// callbacks, so a GUI scene never reaches into the client's live block entities or animation maps.
fn scene_block_entity_context<'a>(
    game: &'a Game<'_>,
    world: &'a World,
    camera: DVec3,
    partial: f32,
    game_time: i64,
    anim: &'a dyn Fn([i32; 3], horizon_client::block_entity_render::AnimKind) -> BlockAnim,
    lid: &'a dyn Fn([i32; 3]) -> f32,
    sign: &'a dyn Fn([i32; 3]) -> Option<&'a horizon_client::signs::SignData>,
    banner: &'a dyn Fn([i32; 3], &mut dyn FnMut(&str, u32)),
    skull: &'a dyn Fn([i32; 3]) -> Option<String>,
    glyph: &'a dyn Fn(char) -> horizon_client::font::Glyph,
) -> BlockEntityScene<'a> {
    BlockEntityScene {
        camera,
        spyglass_outline: false,
        orientation: Quat::IDENTITY,
        anim,
        texts: None,
        partial,
        game_time,
        max_y: world.shape.max_y() - 1,
        world,
        sprites: &game.gui.atlas.sprites,
        emissive: &game.gui.atlas.emissive,
        translucent_sprites: &game.gui.atlas.translucent,
        atlas_revision: game.gui.atlas.revision,
        nether: false,
        lid,
        sign,
        sign_revision: None,
        banner,
        skull,
        glyph,
        glyphs: (
            game.gui.atlas.font.epoch(),
            horizon_client::lang::generation(),
        ),
        font: Some(&game.gui.atlas.font),
        dynamic_visible: None,
        submission: None,
        simple_from: 0,
    }
}

/// A scene quad projected into GUI coordinates, with atlas UVs and ABGR colour.
struct ProjectedQuad {
    depth: f32,
    corners: [[f32; 3]; 4],
    uv: [[f32; 2]; 4],
    color: u32,
}

impl ProjectedQuad {
    fn new(m: Mat4, corners: [Vec3; 4], uv: [[f32; 2]; 4], color: u32) -> Self {
        let pos = corners.map(|c| m.transform_point3(c));
        Self {
            depth: pos.iter().map(|v| v.z).sum::<f32>() / 4.0,
            corners: pos.map(|v| v.to_array()),
            uv,
            color,
        }
    }

    fn finite(&self) -> bool {
        self.depth.is_finite() && self.corners.iter().flatten().all(|v| v.is_finite())
    }
}

/// An overlay projected into GUI coordinates, with its ABGR colour.
struct ProjectedOverlay {
    corners: [[f32; 3]; 4],
    color: u32,
    depth: OverlayDepth,
}

/// The view for one draw, with any textured faces and overlays already resolved
/// and projected.
pub(super) struct SceneFrame {
    pub(super) rect: [f32; 4],
    pub(super) view: SceneView,
    matrix: Mat4,
    projected: Vec<ProjectedQuad>,
    overlays: Vec<ProjectedOverlay>,
}

impl SceneFrame {
    pub(super) fn new(rect: [f32; 4], view: SceneView) -> Self {
        Self {
            rect,
            view,
            matrix: scene_matrix(rect, view),
            projected: Vec::new(),
            overlays: Vec::new(),
        }
    }

    /// Project the entire overlay list before a living scene advances or any
    /// geometry is emitted.
    pub(super) fn with_overlays(
        mut self,
        overlays: &[SceneOverlay],
    ) -> Result<Self, SceneOverlayError> {
        if !self.view.scale.is_finite() || self.view.scale <= 0.0 {
            return Err(SceneError::BadView.into());
        }
        if overlays.len() > SCENE_MAX_OVERLAYS {
            return Err(SceneOverlayError::TooManyOverlays);
        }
        let m = self.matrix;
        self.overlays.reserve_exact(overlays.len());
        let point = |p| m.transform_point3(Vec3::from_array(p));
        for (index, overlay) in (0u32..).zip(overlays) {
            let bad = SceneOverlayError::BadOverlay { index };
            let (corners, argb, depth) = match *overlay {
                SceneOverlay::Line {
                    from,
                    to,
                    width,
                    argb,
                    depth,
                } => {
                    let (from, to) = (point(from), point(to));
                    if !from.is_finite() || !to.is_finite() || !width.is_finite() || width <= 0.0 {
                        return Err(bad);
                    }
                    // The screen-space perpendicular expands each endpoint without changing
                    // its depth. Use f64 for the direction so large finite deltas don't overflow.
                    let delta = (to.as_dvec3() - from.as_dvec3()).truncate();
                    let length = delta.length();
                    if length == 0.0 {
                        continue;
                    }
                    let offset = (delta.perp() * (f64::from(width) * 0.5 / length))
                        .as_vec2()
                        .extend(0.0);
                    (
                        [from + offset, from - offset, to - offset, to + offset],
                        argb,
                        depth,
                    )
                }
                SceneOverlay::Quad {
                    corners,
                    argb,
                    depth,
                } => (corners.map(point), argb, depth),
                _ => return Err(bad),
            };
            if !corners.iter().all(|p| p.is_finite()) {
                return Err(bad);
            }
            self.overlays.push(ProjectedOverlay {
                corners: corners.map(|p| p.to_array()),
                color: abgr(argb),
                depth: match depth {
                    SceneDepth::Tested => OverlayDepth::Tested,
                    SceneDepth::ThroughWalls => OverlayDepth::ThroughWalls,
                    _ => return Err(bad),
                },
            });
        }
        Ok(self)
    }

    /// Resolve and validate the caller's faces before any draw or live scene work.
    pub(super) fn with_textured_quads(
        mut self,
        atlas: &HudAtlas,
        quads: &[SceneTexturedQuad],
    ) -> Result<Self, SceneWithQuadsError> {
        if quads.len() > SCENE_MAX_TEXTURED_QUADS {
            return Err(SceneWithQuadsError::TooManyTexturedQuads);
        }
        if !self.view.scale.is_finite()
            || self.view.scale <= 0.0
            || !self.matrix.is_finite()
            || !self.rect.iter().all(|v| v.is_finite())
        {
            return Err(SceneWithQuadsError::Scene(SceneError::BadView));
        }
        self.projected.reserve_exact(quads.len());
        for (index, q) in (0u32..).zip(quads) {
            if !q.corners.iter().flatten().all(|v| v.abs() <= 30_000_000.0)
                || !q.uv.iter().flatten().all(|v| (0.0..=1.0).contains(v))
            {
                return Err(SceneWithQuadsError::BadTexturedQuad { index });
            }
            // The atlas packs Minecraft textures by their path and other namespaces verbatim.
            let name = q.sprite.strip_prefix("minecraft:").unwrap_or(&q.sprite);
            let sprite = atlas
                .sprites
                .get(name)
                .ok_or(SceneWithQuadsError::UnknownSprite { index })?;
            let uv = q.uv.map(|[u, v]| {
                [
                    sprite.u0 + u * (sprite.u1 - sprite.u0),
                    sprite.v0 + v * (sprite.v1 - sprite.v0),
                ]
            });
            let quad = ProjectedQuad::new(
                self.matrix,
                q.corners.map(Vec3::from_array),
                uv,
                abgr(q.tint),
            );
            if !quad.finite() {
                return Err(SceneWithQuadsError::Scene(SceneError::BadView));
            }
            self.projected.push(quad);
        }
        Ok(self)
    }
}

pub(super) struct SceneQuad {
    pub(super) corners: [Vec3; 4],
    pub(super) uv: [[f32; 2]; 4],
    pub(super) color: u32,
    /// Per-vertex light for entity geometry; block-model quads use the scene block light.
    pub(super) light: Option<[u8; 2]>,
    pub(super) normal: Vec3,
    /// Dropped when it faces away: block model faces, and the quads a block
    /// entity marks for culling as `entity.wgsl` does (`CULL_BACK`,
    /// `SHADED_CULL_W`). Other quads draw both sides, as in the world.
    pub(super) cull: bool,
}

/// The GUI transform of `view` in the box `rect` (x0, y0, x1, y1): the view's
/// centre at the box's middle, a block `scale` pixels across. Unturned, the
/// scene is seen from the north looking south, as a player at yaw 0 sees it,
/// up the screen's up; `yaw` turns it counterclockwise seen from above, and
/// `pitch` tilts its top towards the viewer. The GUI's y runs down and its z
/// towards the viewer, so the point reflection keeps the picture unmirrored.
pub(super) fn scene_matrix(rect: [f32; 4], view: SceneView) -> Mat4 {
    let middle = Vec3::new((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0, 0.0);
    Mat4::from_translation(middle)
        * Mat4::from_scale(Vec3::splat(-view.scale))
        * Mat4::from_rotation_x(-view.pitch.to_radians())
        * Mat4::from_rotation_y(view.yaw.to_radians())
        * Mat4::from_translation(-Vec3::from_array(view.center))
}

/// The step a model face's direction points: the model's `Direction` lists
/// its sides in the order the game's does.
fn step(direction: horizon_assets::model::Direction) -> [i32; 3] {
    horizon_core::geometry::Direction::ALL[direction as usize].normal()
}

/// Returns the neighbour position one step away along `direction`, or `None` if
/// any axis would overflow `i32`.
fn neighbour_pos(pos: [i32; 3], direction: horizon_assets::model::Direction) -> Option<[i32; 3]> {
    let [dx, dy, dz] = step(direction);
    Some([
        pos[0].checked_add(dx)?,
        pos[1].checked_add(dy)?,
        pos[2].checked_add(dz)?,
    ])
}

fn push_block_model_faces<'a>(
    quads: &mut Vec<SceneQuad>,
    block_pos: [i32; 3],
    group: usize,
    transform: Option<&Affine3A>,
    faces: impl IntoIterator<Item = &'a horizon_client::models::catalog::BakedFace>,
    solid: impl Fn(usize, [i32; 3]) -> bool,
    sprite_for: impl Fn(u32) -> Option<horizon_client::hud::Rect>,
    tint_for: impl Fn(i32) -> Option<u32>,
) {
    let point = |pos| transform.map_or(pos, |pose| pose.transform_point3(pos));
    let direction = |normal| transform.map_or(normal, |pose| pose.transform_vector3(normal));
    let at = Vec3::new(
        block_pos[0] as f32,
        block_pos[1] as f32,
        block_pos[2] as f32,
    );
    for face in faces {
        if face
            .quad
            .cull
            .and_then(|cull| neighbour_pos(block_pos, cull))
            .is_some_and(|pos| solid(group, pos))
        {
            continue;
        }
        let Some(sprite) = sprite_for(face.layer) else {
            continue;
        };
        let [nx, ny, nz] = step(face.quad.facing);
        let normal = direction(Vec3::new(nx as f32, ny as f32, nz as f32));
        let mut color = shaded(0xFFFF_FFFF, face_shade(normal));
        if let Some(t) = tint_for(face.quad.tint_index) {
            color =
                horizon_client::hud_layout::multiply(color, horizon_client::mobs::render::abgr(t));
        }
        quads.push(SceneQuad {
            corners: face.quad.positions.map(|p| point(at + Vec3::from_array(p))),
            uv: face.quad.uv.map(|uv| on_atlas(sprite, uv)),
            color,
            light: None,
            normal,
            cull: true,
        });
    }
}

/// How bright a face is with `normal` (world space, unit), as blocks are
/// shaded: 1 for the top, 0.5 underneath, 0.8 north and south, 0.6 east and
/// west, in between for a slanted face.
pub(super) fn face_shade(normal: Vec3) -> f32 {
    let up = if normal.y > 0.0 { 1.0 } else { 0.5 };
    (normal.x * normal.x * 0.6 + normal.y * normal.y * up + normal.z * normal.z * 0.8).min(1.0)
}

/// `color` (ABGR) with its red, green and blue times the `lightmap`'s texel
/// for sky level `sky` and block level `block` (RGBA rows of sky level by
/// block level, `Renderer::lightmap_pixels`), as terrain samples it.
pub(super) fn lit(color: u32, lightmap: &[u8; 16 * 16 * 4], [sky, block]: [u8; 2]) -> u32 {
    let i = (usize::from(sky.min(15)) * 16 + usize::from(block.min(15))) * 4;
    let ch = |s: u32, l: u8| ((color >> s & 255) * u32::from(l) / 255) << s;
    (color & 0xFF00_0000) | ch(0, lightmap[i]) | ch(8, lightmap[i + 1]) | ch(16, lightmap[i + 2])
}

/// `color` (ABGR) with its red, green and blue times `shade`.
pub(super) fn shaded(color: u32, shade: f32) -> u32 {
    let ch = |s: u32| (((color >> s & 255) as f32 * shade) as u32).min(255) << s;
    (color & 0xFF00_0000) | ch(0) | ch(8) | ch(16)
}

/// Adds a block entity's vertices, already placed at its block, to a scene.
fn append_entity_quads(
    quads: &mut Vec<SceneQuad>,
    vertices: &[Vertex],
    point: &impl Fn(Vec3) -> Vec3,
    direction: &impl Fn(Vec3) -> Vec3,
    sprite_for: &impl Fn(u32) -> Option<horizon_client::hud::Rect>,
    atlas: (u32, u32),
) {
    for q in vertices.as_chunks::<4>().0 {
        // Beacon-style beams (6) and the End portal and gateway cubes need the entity
        // shader: the GUI batch would sample unrelated atlas pixels for them.
        if matches!(
            q[0].layer & 0xFFFF,
            6 | END_PORTAL_LAYER | END_GATEWAY_LAYER
        ) {
            continue;
        }
        let terrain = terrain_sprite(&q[0]);
        let sprite = terrain.and_then(sprite_for);
        if terrain.is_some() && sprite.is_none() {
            continue;
        }
        let local = q.each_ref().map(|v| Vec3::from_array(v.pos));
        let corners = local.map(point);
        let [nx, ny, nz, w] = q[0].normal;
        let mut normal = (local[1] - local[0])
            .cross(local[2] - local[0])
            .normalize_or_zero();
        if normal == Vec3::ZERO {
            normal = Vec3::new(f32::from(nx), f32::from(ny), f32::from(nz)).normalize_or_zero();
        }
        let normal = direction(normal);
        let shade = match terrain {
            // By its own normal, as the world lights it: a mirrored model's corners don't give it.
            Some(_) => terrain_model_normal(&q[0])
                .map(|n| diffuse(direction(n).normalize_or_zero(), diffuse_lights(false))),
            None => (w.unsigned_abs() >= 64).then(|| face_shade(normal)),
        };
        quads.push(SceneQuad {
            corners,
            uv: {
                let uv = q.each_ref().map(|v| v.uv);
                sprite.map_or(uv, |r| in_sprite(r, uv, atlas).map(|uv| on_atlas(r, uv)))
            },
            color: shade.map_or(q[0].color, |shade| shaded(q[0].color, shade)),
            light: Some([
                (q[0].light & 0xFF).min(240) as u8 / 16,
                (q[0].light >> 8 & 0xFF).min(240) as u8 / 16,
            ]),
            normal,
            cull: terrain.is_some() || horizon_client::mesher::culls_back(q[0].normal),
        });
    }
}

/// The sprite layer of a quad drawn from the terrain's sprite arrays: `terrain_model` and
/// `fluid_box` give UVs within one sprite, and keep the layer in a field of their own. `None`
/// for a quad with UVs on the shared atlas.
fn terrain_sprite(v: &Vertex) -> Option<u32> {
    if !gfx::is_native_terrain(v.layer) {
        None
    } else if v.layer & 0xFFFF == gfx::FLUID_OVERLAY {
        Some(v.glint_uv[0] as u32)
    } else {
        Some(v.layer >> 16)
    }
}

/// The `uv` of a face with a moved texture, ending at the edges of `sprite`. A face wholly past
/// an edge gets the middle of the last texel there: the edge itself belongs to what is next to
/// the sprite on an atlas of size `atlas`.
fn in_sprite(
    sprite: horizon_client::hud::Rect,
    mut uv: [[f32; 2]; 4],
    atlas: (u32, u32),
) -> [[f32; 2]; 4] {
    let (w, h) = sprite.texels(atlas);
    for (axis, texels) in [w, h].into_iter().enumerate() {
        let half = 0.5 / texels.max(1) as f32;
        let (low, high) = if uv.iter().all(|c| c[axis] >= 1.0) {
            (1.0 - half, 1.0 - half)
        } else if uv.iter().all(|c| c[axis] <= 0.0) {
            (half, half)
        } else {
            (0.0, 1.0)
        };
        for corner in &mut uv {
            corner[axis] = corner[axis].clamp(low, high);
        }
    }
    uv
}

/// `uv` within `sprite` as a place on the atlas.
fn on_atlas(sprite: horizon_client::hud::Rect, uv: [f32; 2]) -> [f32; 2] {
    [
        sprite.u0 + uv[0] * (sprite.u1 - sprite.u0),
        sprite.v0 + uv[1] * (sprite.v1 - sprite.v0),
    ]
}

impl Game<'_> {
    /// Draws `blocks`, a scene of block states at positions of its own (not
    /// the world's), into the box `rect` (x0, y0, x1, y1, GUI pixels) of a
    /// screen's `batch`, seen as `view` says: Create's Ponder scenes. Each
    /// block is drawn with its model, shaded by face and full bright or, with
    /// `light`, times this frame's lightmap at its levels (full bright while
    /// the window has no lightmap yet), a face
    /// against a solid neighbour in the scene left out; a block with an
    /// `entity` uses the built-in renderer for a `minecraft:` entity and
    /// `native_block_entity_submit` for a mod entity. Its animation follows the
    /// scene clock for a kept ticking copy,
    /// and otherwise the client clock. What lies outside the box is cut off, and
    /// the scene has a depth of its own, so
    /// it never covers the screen's other drawing or is covered by it but in
    /// the order drawn. `extra` adds quads in the scene's coordinates before
    /// the scene is seen and sorted (a living scene's entities and particles,
    /// `native_scene_live`). Nothing is drawn when a quad seen through the
    /// view isn't finite, or built-in block entities make the scene span
    /// [`SCENE_MAX_SPAN`] blocks or fill the batch past [`SCENE_MAX_VERTICES`].
    /// API 422.
    pub(super) fn draw_scene_quads(
        &self,
        batch: &mut HudBatch,
        blocks: &SceneBlocks<'_, '_>,
        frame: SceneFrame,
        animation: Option<(u64, f32, &[LiveBlockEntity])>,
        extra: impl FnOnce(&mut Vec<SceneQuad>),
    ) -> Result<(), mod_api::SceneError> {
        let SceneFrame {
            rect,
            view,
            matrix: m,
            projected: mut seen,
            overlays,
        } = frame;
        if !self.native_window() {
            return Err(mod_api::SceneError::Unavailable);
        }
        if !view.scale.is_finite() || view.scale <= 0.0 {
            return Err(mod_api::SceneError::BadView);
        }
        // The Game boundary prepared every state before any drawing began.
        let occupied: std::collections::HashMap<_, _> = blocks
            .iter()
            .map(|(block, group, _)| ((group, block.pos), block.state))
            .collect();
        let solid = |group, pos| {
            occupied.get(&(group, pos)).is_some_and(|&state| {
                self.res.behaviours().facts(state).flags & state_flags::SOLID_RENDER != 0
            })
        };
        let grass = self.pack.item_renderer.grass_color(0.5, 1.0) as u32;
        let tables = &self.pack.context.tables;
        // All zeros until the first lightmap is built: full bright till then.
        let lightmap = self
            .renderer
            .as_ref()
            .map(|r| &r.lightmap_pixels)
            .filter(|p| p[3] != 0);
        let atlas = (self.gui.atlas.width, self.gui.atlas.height);
        let sprite_for = |layer| {
            self.pack
                .layer_names
                .get(&layer)
                .and_then(|name| self.gui.atlas.sprites.get(name))
                .copied()
        };
        let mut quads = Vec::new();
        let (tick, partial, kept) = animation.unwrap_or((0, 0.0, &[]));
        let mut kept = kept.iter().peekable();
        // Only the built-in renderers read this world: most scenes skip building it. The
        // cache owns the decoded data so repeated draws of an unchanged scene do not rebuild it.
        let vanilla = blocks.iter().any(|(block, _, _)| {
            block
                .entity
                .is_some_and(|entity| entity.id.namespace() == "minecraft")
        });
        let prepared = if vanilla {
            Some(self.scene_world_cache.borrow_mut().get_or_build(
                self.res.facts().air,
                self.res.facts(),
                blocks,
            )?)
        } else {
            None
        };
        let scene_world = prepared.as_ref().map(|prepared| &prepared.world);
        let anim = |pos: [i32; 3], kind: horizon_client::block_entity_render::AnimKind| {
            let prepared = prepared
                .as_ref()
                .expect("vanilla scene world is required for block entities");
            let sherds = if kind == horizon_client::block_entity_render::AnimKind::DecoratedPot {
                prepared
                    .pot_sherds
                    .get(&(pos[0], pos[1], pos[2]))
                    .cloned()
                    .unwrap_or_default()
            } else {
                Default::default()
            };
            BlockAnim {
                sherds,
                ..BlockAnim::default()
            }
        };
        let lid = |_| 0.0;
        let sign = |pos: [i32; 3]| match scene_world
            .expect("vanilla scene world is required for signs")
            .block_entities
            .get(&(pos[0], pos[1], pos[2]))
        {
            Some(BlockEntity::Sign(sign)) => Some(sign),
            _ => None,
        };
        let banner = |pos: [i32; 3], visit: &mut dyn FnMut(&str, u32)| {
            let Some(world) = scene_world else {
                return;
            };
            let Some(BlockEntity::Banner(banner)) =
                world.block_entities.get(&(pos[0], pos[1], pos[2]))
            else {
                return;
            };
            for layer in banner.layers.iter().take(16) {
                let texture = self.stations().banners.layer_texture_cow(layer);
                visit(&texture, horizon_client::banner::dye_rgb(&layer.color));
            }
        };
        let skull = |pos: [i32; 3]| {
            let world = scene_world?;
            let Some(BlockEntity::Skull(skull)) =
                world.block_entities.get(&(pos[0], pos[1], pos[2]))
            else {
                return None;
            };
            let skin = skull.skin.as_ref()?;
            if let Some(texture) = &skin.texture
                && let Some(sprite) = horizon_client::skins::patch_skin(
                    texture,
                    &mut self.skin_downloads.borrow_mut(),
                    |location| self.gui.atlas.sprites.contains_key(location),
                )
            {
                return Some(sprite);
            }
            let download = skin.download.clone().or_else(|| {
                let key = skin.dynamic.as_ref()?;
                let horizon_client::skins::Resolve::Done(Some(profile)) =
                    self.skin_profiles.borrow_mut().state_for_game(key)
                else {
                    return None;
                };
                let (value, signature) =
                    profile.textures(horizon_client::skins::profile_property_keys())?;
                let url = horizon_client::skins::unpack(
                    &value,
                    signature,
                    horizon_client::skins::texture_uris(),
                )
                .skin?;
                let location = horizon_client::skins::skin_location(
                    &horizon_client::skins::texture_hash(&url)?,
                );
                Some((url, location))
            });
            if let Some((url, location)) = download {
                let mut downloads = self.skin_downloads.borrow_mut();
                if self.gui.atlas.sprites.contains_key(&location) {
                    let _ = downloads.state(horizon_client::skins::Kind::Skin, &url);
                    downloads.drawn(&location);
                    return Some(location);
                }
                if downloads.state(horizon_client::skins::Kind::Skin, &url)
                    == horizon_client::skins::Download::Ready
                {
                    downloads.again(&location);
                }
            }
            Some(skin.fallback.to_owned())
        };
        let glyph = |c| self.gui.atlas.glyph_cell(c);
        let scene_camera = Vec3::from_array(view.center);
        for (i, (block, group, transform)) in blocks.iter().enumerate() {
            let ticking = if kept.peek().is_some_and(|entry| entry.index == i) {
                kept.next().and_then(|entry| entry.ticking.as_ref())
            } else {
                None
            };
            let first = quads.len();
            let point = |pos| transform.map_or(pos, |pose| pose.transform_point3(pos));
            let direction =
                |normal| transform.map_or(normal, |pose| pose.transform_vector3(normal));
            let at = Vec3::new(
                block.pos[0] as f32,
                block.pos[1] as f32,
                block.pos[2] as f32,
            );
            let Ok(models) = self
                .pack
                .render
                .model_catalog
                .collect_seeded(block.state, 42)
            else {
                continue;
            };
            push_block_model_faces(
                &mut quads,
                block.pos,
                group,
                transform,
                models.iter().flat_map(|(_, model)| &model.faces),
                solid,
                sprite_for,
                |tint_index| tables.default_tint(block.state, tint_index, grass),
            );
            if let Some(seed) = block.entity {
                let name = &*self.res.facts().get(block.state).name;
                if seed.id.namespace() == "minecraft" {
                    // A posed section moves its blocks after block-entity geometry is emitted.
                    // Give vanilla renderers the camera in that section's local coordinates.
                    let local_camera = transform.map_or(scene_camera, |pose| {
                        pose.inverse().transform_point3(scene_camera)
                    });
                    let prepared = prepared
                        .as_ref()
                        .expect("vanilla scene world is required for block entities");
                    let origin = prepared.origin.map(|v| v as f64);
                    let vanilla_scene = scene_block_entity_context(
                        self,
                        &prepared.world,
                        local_camera.as_dvec3() - DVec3::from_array(origin),
                        partial,
                        i64::try_from(tick).unwrap_or(i64::MAX),
                        &anim,
                        &lid,
                        &sign,
                        &banner,
                        &skull,
                        &glyph,
                    );
                    let mut vertices = Vec::new();
                    self.res.block_entity_render().render_block(
                        &vanilla_scene,
                        PreparedSceneWorld::local(prepared.origin, block.pos),
                        block.state.0,
                        Mat4::from_translation(at),
                        packed_light(block.light),
                        &mut vertices,
                    );
                    append_entity_quads(
                        &mut quads,
                        &vertices,
                        &point,
                        &direction,
                        &sprite_for,
                        atlas,
                    );
                    if batch.vertices.len() + quads.len() * 6 > SCENE_MAX_VERTICES {
                        return Err(SceneError::TooManyBlocks);
                    }
                } else {
                    let original;
                    let (entity, partial, game_time, animation_time) = if let Some((_, entity)) =
                        ticking
                    {
                        (
                            entity,
                            partial,
                            i64::try_from(tick).unwrap_or(i64::MAX),
                            tick as f64 + f64::from(partial),
                        )
                    } else {
                        original =
                            mod_api::ModBlockEntity::new(seed.id.to_string(), seed.fields.clone());
                        (
                            &original,
                            self.clock.fraction() as f32,
                            self.world.game_time,
                            self.animation_time(),
                        )
                    };
                    let mut draw = BlockEntityDraw::posed(
                        partial,
                        game_time,
                        vertex_light(packed_light(block.light)),
                        block.pos,
                        Mat4::IDENTITY,
                        diffuse_lights(false),
                        Vec::new(),
                    )
                    .animated(animation_time);
                    self.native_block_entity_submit(
                        block.pos,
                        name,
                        block.state,
                        entity,
                        &mut draw,
                    );
                    // Its text's new glyphs upload with this screen's batch.
                    batch.patches.append(&mut self.text_patches.borrow_mut());
                    let time = draw.animation();
                    let (drawn, spins) = draw.into_turning();
                    let mut placed: Vec<Vertex> = Vec::with_capacity(drawn.len());
                    place_turning(&drawn, &spins, time, at, &mut placed);
                    append_entity_quads(
                        &mut quads,
                        &placed,
                        &point,
                        &direction,
                        &sprite_for,
                        atlas,
                    );
                }
            }
            // A block with no light of its own is full bright, its entity's quads too.
            if let (Some(light), Some(lightmap)) = (block.light, lightmap) {
                for q in &mut quads[first..] {
                    q.color = lit(q.color, lightmap, q.light.unwrap_or(light));
                }
            }
        }
        extra(&mut quads);
        let projected = quads
            .into_iter()
            .filter(|q| !q.cull || m.transform_vector3(q.normal).z > 0.0)
            .map(|q| ProjectedQuad::new(m, q.corners, q.uv, q.color));
        let textured_count = seen.len();
        if textured_count == 0 {
            seen = projected.collect();
        } else {
            seen.extend(projected);
        }
        // Textured faces were checked before the live scene could advance.
        if !seen[textured_count..].iter().all(ProjectedQuad::finite) {
            return Err(SceneError::BadView);
        }
        // Far to near, for the faces that let others show through.
        seen.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        let start = batch.vertices.len();
        for face in seen {
            batch.quad_3d(face.corners, face.uv, face.color);
        }
        self.finish_scene(batch, start, rect, &overlays);
        Ok(())
    }

    /// Submits the scene's depth and clip, drawing `overlays` after its geometry
    /// in the same isolated depth pass.
    fn finish_scene(
        &self,
        batch: &mut HudBatch,
        start: usize,
        rect: [f32; 4],
        overlays: &[ProjectedOverlay],
    ) {
        if overlays.is_empty() {
            batch.depth_since(start, rect);
            return;
        }
        let overlay_start = batch.vertices.len();
        let uv = horizon_client::gfx::lightning::white_uv(&self.gui.atlas.font.white());
        for overlay in overlays {
            batch.quad_3d(overlay.corners, [uv; 4], overlay.color);
        }
        let runs = overlays
            .chunk_by(|a, b| a.depth == b.depth)
            .scan(overlay_start, |end, run| {
                *end += run.len() * 6;
                Some((*end, run[0].depth))
            });
        batch.depth_overlays_since(start, overlay_start, rect, runs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(yaw: f32, pitch: f32) -> SceneView {
        SceneView::new([0.5, 0.5, 0.5], yaw, pitch, 20.0)
    }

    /// Unturned, the scene is seen from the north as a player at yaw 0 sees
    /// it: the centre in the box's middle, up up the screen, east to the
    /// viewer's left, south away and its north face towards the viewer.
    #[test]
    fn an_unturned_scene_is_seen_from_the_north() {
        let m = scene_matrix([0.0, 0.0, 100.0, 60.0], view(0.0, 0.0));
        let at = |p: [f32; 3]| m.transform_point3(Vec3::from_array(p));
        assert_eq!(at([0.5, 0.5, 0.5]), Vec3::new(50.0, 30.0, 0.0));
        assert!(at([0.5, 1.5, 0.5]).y < 30.0, "up is up the screen");
        assert!(at([1.5, 0.5, 0.5]).x < 50.0, "east is on the left");
        assert!(at([0.5, 0.5, 1.5]).z < 0.0, "south is away");
        assert!(
            m.transform_vector3(Vec3::NEG_Z).z > 0.0,
            "the north face is seen"
        );
        assert!(
            m.transform_vector3(Vec3::Y).z.abs() < 1e-5,
            "the top is edge on"
        );
    }

    /// A tilt shows the top and hides the bottom; a quarter turn brings the
    /// east face round to the viewer (counterclockwise seen from above: east
    /// goes to the north, the side the viewer is on).
    #[test]
    fn pitch_shows_the_top_and_yaw_turns_the_scene() {
        let tilted = scene_matrix([0.0, 0.0, 100.0, 100.0], view(0.0, 30.0));
        assert!(tilted.transform_vector3(Vec3::Y).z > 0.0);
        assert!(tilted.transform_vector3(Vec3::NEG_Y).z < 0.0);
        let turned = scene_matrix([0.0, 0.0, 100.0, 100.0], view(90.0, 0.0));
        assert!(turned.transform_vector3(Vec3::X).z > 0.99);
    }

    /// A quad of the terrain's sprite arrays: its sprite, UVs and normal in their own fields.
    fn terrain_quad(layer: u32, glint_uv: [f32; 2], z: f32) -> [Vertex; 4] {
        let corners = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
        corners.map(|[x, z_pos]| Vertex {
            pos: [x, 0.0, z_pos],
            uv: [x + 0.5, z_pos],
            layer,
            color: u32::MAX,
            light: 0,
            normal: z.to_ne_bytes().map(|b| b as i8),
            glint_uv,
        })
    }

    /// The scene quad made of `vertices` whose sprite is layer 279 at (0.25, 0.5)-(0.5, 1), from
    /// a resource pack with 64 texels where the default one has 16.
    fn scene_quad(vertices: &[Vertex; 4]) -> SceneQuad {
        let sprite = horizon_client::hud::Rect {
            u0: 0.25,
            v0: 0.5,
            u1: 0.5,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        let mut quads = Vec::new();
        let sprite_for = |layer| (layer == 279).then_some(sprite);
        let atlas = (256, 128);
        append_entity_quads(&mut quads, vertices, &|p| p, &|n| n, &sprite_for, atlas);
        quads.pop().unwrap()
    }

    /// A model drawn from the terrain's sprite arrays is shaded by the normal it carries, as in
    /// the world, whichever way its corners go round; a fluid and an unshaded model are not.
    #[test]
    fn a_terrain_model_is_shaded_by_its_own_normal() {
        let model = gfx::TERRAIN_MODEL_CUTOUT_OVERLAY | 279 << 16;
        let red = |layer, xy, z| scene_quad(&terrain_quad(layer, xy, z)).color & 0xFF;
        let up = terrain_quad(model, [0.0, 1.0], 0.0);
        let mut mirrored = up;
        mirrored.reverse();
        assert_eq!(scene_quad(&up).color & 0xFF, 255);
        assert_eq!(scene_quad(&mirrored).color & 0xFF, 255);
        assert_eq!(red(model, [0.0, -1.0], 0.0), 102);
        // Turned 45 degrees about Z, where the block formula gives 0.8.
        let slant = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(red(model, [slant, slant], 0.0), 255);
        assert_eq!(red(model, [0.0; 2], 0.0), 255);
        assert_eq!(red(gfx::FLUID_OVERLAY, [279.0, 0.0], 0.0), 255);
    }

    /// UVs within a sprite are moved to its place on the atlas, and stop at its edge.
    #[test]
    fn a_moved_texture_stays_in_its_sprite() {
        let quad = terrain_quad(
            gfx::TERRAIN_MODEL_SOLID_OVERLAY | 279 << 16,
            [0.0, 1.0],
            0.0,
        );
        assert_eq!(
            scene_quad(&quad).uv,
            [[0.375, 0.5], [0.375, 1.0], [0.5, 1.0], [0.5, 0.5]]
        );
        // The middle of the first and last of its 64 texels: a face wholly past the edge, and
        // one that lies on it.
        let (first, last) = (0.5 + 0.5 / 128.0, 0.5 - 0.25 / 128.0);
        let moved = |u, v| {
            scene_quad(&quad.map(|c| Vertex {
                uv: [c.uv[0] + u, c.uv[1] + v],
                ..c
            }))
        };
        assert_eq!(moved(1.0, -2.0).uv, [[last, first]; 4]);
        let on_edge = quad.map(|c| Vertex {
            uv: [1.0, 0.0],
            ..c
        });
        assert_eq!(scene_quad(&on_edge).uv, [[last, first]; 4]);
    }

    #[test]
    fn faces_are_shaded_as_blocks_are() {
        assert_eq!(face_shade(Vec3::Y), 1.0);
        assert_eq!(face_shade(Vec3::NEG_Y), 0.5);
        assert!((face_shade(Vec3::Z) - 0.8).abs() < 1e-6);
        assert!((face_shade(Vec3::X) - 0.6).abs() < 1e-6);
        assert_eq!(shaded(0xFF80_4020, 0.5), 0xFF40_2010);
    }

    /// A lit block takes the lightmap's colour at its sky and block levels,
    /// its alpha kept; levels past 15 read the brightest row and column.
    #[test]
    fn a_lit_block_takes_the_lightmaps_texel_at_its_levels() {
        let mut lightmap = [0u8; 16 * 16 * 4];
        let at = |sky: usize, block: usize| (sky * 16 + block) * 4;
        lightmap[at(3, 12)..at(3, 12) + 4].copy_from_slice(&[255, 128, 0, 255]);
        lightmap[at(15, 15)..at(15, 15) + 4].copy_from_slice(&[255, 255, 255, 255]);
        assert_eq!(lit(0x80FF_FFFF, &lightmap, [3, 12]), 0x8000_80FF);
        assert_eq!(lit(0xFF80_4020, &lightmap, [0, 0]), 0xFF00_0000);
        assert_eq!(lit(0xFF80_4020, &lightmap, [200, 99]), 0xFF80_4020);
    }

    #[test]
    fn edge_blocks_keep_outward_faces_instead_of_overflowing() {
        use horizon_assets::{
            bake::ModelQuad,
            model::{Direction, Material},
        };
        use horizon_client::{hud::Rect, models::catalog::BakedFace};
        use std::collections::HashSet;

        let all_dirs = [
            Direction::Down,
            Direction::Up,
            Direction::North,
            Direction::South,
            Direction::West,
            Direction::East,
        ];
        let faces: Vec<BakedFace> = all_dirs
            .into_iter()
            .map(|dir| {
                BakedFace::new(
                    ModelQuad {
                        positions: [
                            [0.0, 0.0, 0.0],
                            [1.0, 0.0, 0.0],
                            [1.0, 1.0, 0.0],
                            [0.0, 1.0, 0.0],
                        ],
                        uv: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                        facing: dir,
                        cull: Some(dir),
                        material: Material {
                            sprite: String::new(),
                            force_translucent: false,
                        },
                        tint_index: -1,
                        shade_direction_override: None,
                        light_emission: 0,
                        light: [0, 0],
                        color: None,
                        ambient_occlusion: None,
                        render_type: None,
                        shade: true,
                    },
                    0,
                    true,
                    false,
                    None,
                )
            })
            .collect();
        let sprite = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        let max_corner = [i32::MAX, i32::MAX, i32::MAX];
        let min_corner = [i32::MIN, i32::MIN, i32::MIN];
        let interior = [i32::MAX - 1, i32::MAX, i32::MAX];
        // Both corners present catches wrapping in release builds as well as debug panics.
        let occupied: HashSet<(usize, [i32; 3])> =
            [(0, max_corner), (0, min_corner), (0, interior)]
                .into_iter()
                .collect();
        let solid = |group, pos| occupied.contains(&(group, pos));

        let mut max_quads = Vec::new();
        push_block_model_faces(
            &mut max_quads,
            max_corner,
            0,
            None,
            &faces,
            solid,
            |_| Some(sprite),
            |_| None,
        );
        // Only the interior West (-X) face is culled; outward East/Up/South overflow and stay.
        assert_eq!(max_quads.len(), 5);
        assert!(max_quads.iter().all(|q| q.normal != Vec3::NEG_X));
        assert!(max_quads.iter().any(|q| q.normal == Vec3::X));
        assert!(max_quads.iter().any(|q| q.normal == Vec3::Y));
        assert!(max_quads.iter().any(|q| q.normal == Vec3::Z));

        let mut min_quads = Vec::new();
        push_block_model_faces(
            &mut min_quads,
            min_corner,
            0,
            None,
            &faces,
            solid,
            |_| Some(sprite),
            |_| None,
        );
        // Outward West/Down/North overflow i32::MIN - 1 and stay; none wrap to i32::MAX.
        assert_eq!(min_quads.len(), 6);
        assert!(min_quads.iter().any(|q| q.normal == Vec3::NEG_X));
        assert!(min_quads.iter().any(|q| q.normal == Vec3::NEG_Y));
        assert!(min_quads.iter().any(|q| q.normal == Vec3::NEG_Z));
    }

    #[test]
    fn a_scene_outside_the_world_is_moved_into_it() {
        let origin = |positions: &[[i32; 3]]| scene_origin(positions.iter().copied());
        assert_eq!(origin(&[[0, -64, -5], [3, 319, 2]]), Some([0; 3]));
        // Above the build height: both halves of a double chest land inside it, side by side.
        let pair = [[0, 400, 0], [1, 400, 0]];
        let moved = origin(&pair).unwrap();
        let local = pair.map(|pos| PreparedSceneWorld::local(moved, pos));
        assert_eq!(local, [[0, -64, 0], [1, -64, 0]]);
        let edge = [i32::MAX, 0, i32::MIN];
        let [x, _, z] = PreparedSceneWorld::local(origin(&[edge]).unwrap(), edge);
        assert_eq!([x, z], [-30_000_000; 2]);
        assert_eq!(origin(&[[0, 0, 0], [0, 384, 0]]), None);
        assert_eq!(origin(&[[i32::MIN, 0, 0], [i32::MAX, 0, 0]]), None);
    }
}
