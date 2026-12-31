use super::*;

/// The pose `m` interpolates between this frame, beside its render state: its current and
/// previous position and rotation, for `BlockEntityDrawContext::entity_transform`.
pub fn entity_transform(m: &Mob) -> mod_api::EntityTransform {
    mod_api::EntityTransform::new(
        [m.position.x, m.position.y, m.position.z],
        [m.previous.x, m.previous.y, m.previous.z],
        [m.yaw, m.head_pitch],
        Some([m.previous_yaw, m.previous_head_pitch]),
    )
}

/// The frame of `m` at `partial` an entity renderer, layer, or `living_model_posed` listener
/// reads, told as entity `id`: `LivingEntityRenderer.extractRenderState`'s
/// `LivingEntityRenderState`.
pub fn entity_render_state(m: &Mob, id: u32, partial: f32) -> mod_api::EntityRenderState {
    let body_rot = anim::body_rot(m, partial);
    let pose = anim::state(m, partial);
    // `isEntityUpsideDown` turns the head's angles over with the body.
    let upside_down = anim::upside_down(m);
    let flip = if upside_down { -1.0 } else { 1.0 };
    let baby = m.is_baby();
    let living = mod_api::__private::built::LivingRenderState {
        body_rot,
        y_rot: pose.y_rot * flip,
        x_rot: pose.x_rot * flip,
        death_time: if m.death_time > 0 {
            m.death_time as f32 + partial
        } else {
            0.0
        },
        walk_animation_pos: pose.pos,
        walk_animation_speed: pose.speed,
        scale: m.model_scale(),
        age_scale: if baby { 0.5 } else { 1.0 },
        is_upside_down: upside_down,
        is_baby: baby,
        is_in_water: m.fluids.in_water,
        has_red_overlay: red_overlay(m),
        pose: m.pose(),
        // A sleeping villager, or a player or mannequin lying in a bed, as the model lays it.
        bed_orientation: (m.species() == Species::Villager || avatar(m))
            .then(|| crate::mobs::villager::bed_orientation(m))
            .flatten(),
    };
    mod_api::__private::built::EntityRenderState {
        id,
        partial,
        age: pose.age,
        yaw: m.previous_yaw + crate::mobs::living::wrap(m.yaw - m.previous_yaw) * partial,
        pitch: pose.x_rot,
        living: Some(living.into()),
        item: None,
        values: Default::default(),
    }
    .into()
}

pub(super) fn layer_location_name(model_key: &str) -> Cow<'_, str> {
    let key = cem_key(model_key);
    if key.contains(':') {
        Cow::Borrowed(key)
    } else {
        interned(format_args!("minecraft:{key}"))
    }
}

pub(super) fn build_pose_edit(part: &Part, poses: &Poses) -> mod_api::FrameModelPoseEdit {
    fn walk(
        p: &Part,
        poses: &Poses,
        out: &mut Vec<(String, mod_api::PartPose, mod_api::PartPose)>,
    ) {
        if !out.iter().any(|(name, _, _)| name == &p.name) {
            let current = poses.pose_of(&p.name).unwrap_or(p.pose);
            out.push((
                p.name.clone(),
                mod_api::PartPose::from_array(current),
                mod_api::PartPose::from_array(p.pose),
            ));
        }
        for child in &p.children {
            walk(child, poses, out);
        }
    }
    let mut out = Vec::new();
    walk(part, poses, &mut out);
    mod_api::FrameModelPoseEdit::new(out)
}

pub fn fire_living_model_posed(
    m: &Mob,
    alpha: f32,
    model_key: &str,
    part: &Part,
    poses: &mut Poses,
) {
    if !mod_api::__private::listened(mod_api::HookId::LivingModelPosed) {
        return;
    }
    let Some((context, id_override)) = MODEL_POSED_SCOPE.with_borrow(|scope| {
        scope
            .as_ref()
            .map(|s| (s.context.clone(), s.entity_id_override))
    }) else {
        return;
    };
    let id = id_override.unwrap_or(m.id);
    let entity = entity_render_state(m, id, alpha);
    let layer = layer_location_name(model_key);
    let mut edit = build_pose_edit(part, poses);
    native_living_model_posed(&context, &entity, &layer, &mut edit);
    if edit.is_modified() {
        for (name, pose) in edit.edited() {
            if pose.is_finite() && poses.has(name) {
                *poses.get(name) = pose.to_array();
            }
        }
    }
}
/// A vertex colour (RGBA8, red in the low byte) times a mod's tint `rgb` (`0xRRGGBB`), each
/// channel times the tint's over 255; the alpha stays.
pub fn tinted(color: u32, rgb: u32) -> u32 {
    if rgb & 0xFF_FFFF == 0xFF_FFFF {
        return color;
    }
    let channel = |c: u32, t: u32| (c & 0xFF) * (t & 0xFF) / 255;
    color & 0xFF00_0000
        | channel(color >> 16, rgb) << 16
        | channel(color >> 8, rgb >> 8) << 8
        | channel(color, rgb >> 16)
}
/// [`tinted`] on every vertex of a slot's draws.
pub fn tint_vertices(vertices: &mut [Vertex], rgb: u32) {
    if rgb & 0xFF_FFFF != 0xFF_FFFF {
        for v in vertices {
            v.color = tinted(v.color, rgb);
        }
    }
}
/// One draw of `slot` in `color` with `overlay`, its base or its trim (`part`), as `shown` lets
/// it be drawn: None when it is hidden, else its colour tinted and its overlay without the
/// armour glint when the glint is hidden.
pub fn shown_draw(
    shown: &mod_api::EquipmentRender,
    slot: mod_api::EquipmentRenderSlot,
    part: mod_api::EquipmentRenderPart,
    color: u32,
    overlay: u32,
) -> Option<(u32, u32)> {
    if shown.hides(slot, part) {
        return None;
    }
    let overlay =
        if overlay == ARMOR_GLINT && shown.hides(slot, mod_api::EquipmentRenderPart::Glint) {
            0
        } else {
            overlay
        };
    Some((tinted(color, shown.tint_color(slot)), overlay))
}
