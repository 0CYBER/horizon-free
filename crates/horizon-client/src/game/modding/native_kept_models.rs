//! `DrawClientHost::keep_model`, `keep_model_parts` and `free_model`, and
//! `BlockEntityDrawContext::kept_model`: a client mod's `ModelPart` tree kept by the game
//! (`kept_models`) for the mod whose hook is running (`crash::current_native_mod`, as dynamic
//! textures are owned), drawn by its handle with a pose for each part, as
//! `native_draw_model_part` draws a tree (`ModelPart.render`).
use super::Game;
use super::kept_models::{KeptTree, pose_finite};
use super::native_block_entity_draw::BlockEntityDraw;
use glam::{Mat4, Quat, Vec3};
use horizon_client::hud::Rect;
use mod_api::{
    Identifier, KEPT_MODEL_MAX_PARTS, KeptModel, KeptModelError, KeptModelPart,
    KeptModelPartsError, ModelPart, PartOverride, PartPose,
};

impl Game<'_> {
    /// The calling mod keeps `part` under `id`: the handle that draws it.
    pub(in crate::game) fn keep_model(
        &mut self,
        id: &Identifier,
        part: &ModelPart,
    ) -> Result<KeptModel, KeptModelError> {
        let owner = mod_api::content::crash::current_native_mod();
        self.kept_models.keep(owner, id, part)
    }
    /// The calling mod keeps the list `parts` under `id`: the handle that draws it.
    pub(in crate::game) fn keep_model_parts(
        &mut self,
        id: &Identifier,
        parts: &[KeptModelPart],
    ) -> Result<KeptModel, KeptModelPartsError> {
        let owner = mod_api::content::crash::current_native_mod();
        self.kept_models.keep_parts(owner, id, parts)
    }
    /// The calling mod frees its kept model `id`.
    pub(in crate::game) fn free_model(&mut self, id: &Identifier) -> Result<(), KeptModelError> {
        let owner = mod_api::content::crash::current_native_mod();
        self.kept_models.free(owner, id)
    }
    /// Draws kept model `model` under `draw`'s pose as `native_draw_model_part` draws the same
    /// tree, each part of `parts` at its pose and visibility for this draw. False, with nothing
    /// drawn, for an unknown handle or sprite, an index not below `model.parts` or out of the
    /// tree, too many overrides or a pose that is not finite.
    pub(super) fn native_draw_kept_model(
        &self,
        draw: &mut BlockEntityDraw,
        model: KeptModel,
        parts: &[PartOverride],
        sprite: &str,
        tint: u32,
        hurt: bool,
    ) -> bool {
        let Some(tree) = self.kept_models.tree(model.handle) else {
            return false;
        };
        let Some(overrides) = overrides(tree, model.parts, parts) else {
            return false;
        };
        let Some(rect) = self.gui.atlas.sprites.get(sprite).copied() else {
            return false;
        };
        let start = draw.vertices_mut().len();
        draw_kept_tree(draw, tree, &overrides, rect, tint);
        draw.model_overlay_from(start, hurt);
        true
    }
}

/// The pose and visibility of each part of `tree` for one draw: `parts` over the kept ones, the
/// last entry for a part listed twice. None for an index not below `model_parts` (the count the
/// caller's `KeptModel` carries: re-keeping an id replaces the tree under the same handle, so
/// an earlier `KeptModel` can carry a stale count naming fewer parts than the tree now has),
/// an index out of the tree, too many entries, or a pose that is not finite.
pub(super) fn overrides(
    tree: &KeptTree,
    model_parts: u32,
    parts: &[PartOverride],
) -> Option<Vec<(PartPose, bool)>> {
    if parts.len() > KEPT_MODEL_MAX_PARTS as usize {
        return None;
    }
    let mut out: Vec<_> = tree.parts.iter().map(|p| (p.pose, p.visible)).collect();
    for part in parts {
        if part.index >= model_parts || !pose_finite(&part.pose) {
            return None;
        }
        let slot = *tree.slots.get(part.index as usize)?;
        *out.get_mut(slot as usize)? = (part.pose, part.visible);
    }
    Some(out)
}

/// `ModelPart.render` over a kept tree: each part's faces under its pose (`translateAndRotate`),
/// its children under theirs, with the same steps as `draw_model_part`, so the vertices are
/// the same.
pub(super) fn draw_kept_tree(
    draw: &mut BlockEntityDraw,
    tree: &KeptTree,
    poses: &[(PartPose, bool)],
    sprite: Rect,
    tint: u32,
) {
    let mut open = 0;
    let mut index = 0;
    while let Some(part) = tree.parts.get(index) {
        while open > part.depth {
            draw.pop();
            open -= 1;
        }
        let (pose, visible) = poses[index];
        let leaf = part.end as usize == index + 1;
        if !visible || (part.polygons.is_empty() && leaf) {
            index = part.end as usize;
            continue;
        }
        draw.push();
        open += 1;
        draw.apply(pose_transform(&pose));
        if !part.skip_draw {
            let faces = &tree.polygons[part.polygons.start as usize..part.polygons.end as usize];
            for face in faces {
                draw.quad(face.corners, face.uv, sprite, tint);
            }
        }
        index += 1;
    }
    for _ in 0..open {
        draw.pop();
    }
}

/// `ModelPart.translateAndRotate` of a pose: to the part's place in blocks, turned about z, then
/// y, then x (`rotationZYX`), then scaled; the steps of `part_transform`.
fn pose_transform(pose: &PartPose) -> Mat4 {
    let mut m = Mat4::from_translation(Vec3::new(pose.x, pose.y, pose.z) / 16.0);
    if pose.x_rot != 0.0 || pose.y_rot != 0.0 || pose.z_rot != 0.0 {
        m *= Mat4::from_quat(Quat::from_euler(
            glam::EulerRot::ZYX,
            pose.z_rot,
            pose.y_rot,
            pose.x_rot,
        ));
    }
    if pose.x_scale != 1.0 || pose.y_scale != 1.0 || pose.z_scale != 1.0 {
        m *= Mat4::from_scale(Vec3::new(pose.x_scale, pose.y_scale, pose.z_scale));
    }
    m
}
