//! A few blocks drawn in a screen as a small scene seen from an angle: what
//! Create's Ponder shows its machines in (docs/native-mods.md, "Scenes in
//! screens"). The blocks' models and their mod block entities' drawing are
//! projected into the GUI with their own depth, as the smithing screen draws
//! its armour stand.
use super::Game;
use super::native_block_entity_draw::{BlockEntityDraw, place_turning};
use super::native_scene_live::LiveBlockEntity;
use glam::{Affine3A, EulerRot, Mat4, Quat, Vec3};
use horizon_client::{
    block_entity_render::diffuse_lights,
    hud::{HudAtlas, HudBatch, OverlayDepth},
    hud_layout::abgr,
    mesher::Vertex,
};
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

#[allow(clippy::too_many_arguments)]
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
            uv: face.quad.uv.map(|uv| {
                [
                    sprite.u0 + uv[0] * (sprite.u1 - sprite.u0),
                    sprite.v0 + uv[1] * (sprite.v1 - sprite.v0),
                ]
            }),
            color,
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

impl Game<'_> {
    /// Draws `blocks`, a scene of block states at positions of its own (not
    /// the world's), into the box `rect` (x0, y0, x1, y1, GUI pixels) of a
    /// screen's `batch`, seen as `view` says: Create's Ponder scenes. Each
    /// block is drawn with its model, shaded by face and full bright or, with
    /// `light`, times this frame's lightmap at its levels (full bright while
    /// the window has no lightmap yet), a face
    /// against a solid neighbour in the scene left out; a block with an
    /// `entity` (a mod's) is drawn by `native_block_entity_submit` as in the
    /// world too. Its animation follows the scene clock for a kept ticking copy,
    /// and otherwise the client clock. What lies outside the box is cut off, and
    /// the scene has a depth of its own, so
    /// it never covers the screen's other drawing or is covered by it but in
    /// the order drawn. `extra` adds quads in the scene's coordinates before
    /// the scene is seen and sorted (a living scene's entities and particles,
    /// `native_scene_live`). Nothing is drawn when a quad seen through the
    /// view isn't finite. API 422.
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
        let mut quads = Vec::new();
        let (tick, partial, kept) = animation.unwrap_or((0, 0.0, &[]));
        let mut kept = kept.iter().peekable();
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
                |layer| {
                    self.pack
                        .layer_names
                        .get(&layer)
                        .and_then(|name| self.gui.atlas.sprites.get(name))
                        .copied()
                },
                |tint_index| tables.default_tint(block.state, tint_index, grass),
            );
            if let Some(seed) = block.entity {
                let original;
                let (entity, partial, game_time, animation_time) =
                    if let Some((_, entity)) = ticking {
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
                let name = &*self.res.facts().get(block.state).name;
                let mut draw = BlockEntityDraw::posed(
                    partial,
                    game_time,
                    240 | 240 << 8,
                    block.pos,
                    Mat4::IDENTITY,
                    diffuse_lights(false),
                    Vec::new(),
                )
                .animated(animation_time);
                self.native_block_entity_submit(block.pos, name, block.state, entity, &mut draw);
                // Its text's new glyphs upload with this screen's batch.
                batch.patches.append(&mut self.text_patches.borrow_mut());
                let time = draw.animation();
                let (drawn, spins) = draw.into_turning();
                let mut placed: Vec<Vertex> = Vec::with_capacity(drawn.len());
                place_turning(&drawn, &spins, time, at, &mut placed);
                for q in placed.as_chunks::<4>().0 {
                    let corners = q.each_ref().map(|v| Vec3::from_array(v.pos));
                    let [nx, ny, nz, w] = q[0].normal;
                    let mut normal = (corners[1] - corners[0])
                        .cross(corners[2] - corners[0])
                        .normalize_or_zero();
                    if normal == Vec3::ZERO {
                        normal = Vec3::new(f32::from(nx), f32::from(ny), f32::from(nz))
                            .normalize_or_zero();
                    }
                    let normal = direction(normal);
                    // `entity.wgsl`: |w| >= 0.5 is shaded by the normal; smaller
                    // keeps the colour baked in (quads, cubes, items, text).
                    let unbaked = w.unsigned_abs() >= 64;
                    quads.push(SceneQuad {
                        corners: corners.map(point),
                        uv: q.each_ref().map(|v| v.uv),
                        color: if unbaked {
                            shaded(q[0].color, face_shade(normal))
                        } else {
                            q[0].color
                        },
                        normal,
                        cull: horizon_client::mesher::culls_back(q[0].normal),
                    });
                }
            }
            if let (Some(light), Some(lightmap)) = (block.light, lightmap) {
                for q in &mut quads[first..] {
                    q.color = lit(q.color, lightmap, light);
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
}
