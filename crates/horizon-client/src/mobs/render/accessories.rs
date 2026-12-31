use super::*;

/// `CapeLayer.submit` with `PlayerCapeModel`: the player model's body posed
/// as the player's, its cape turned by `ModelPart.rotateBy` with the cape's
/// flap and leans. `base` is the player's root transform (moved out over a
/// chestplate); `uv` the cape texture.
pub fn cape(
    m: &Mob,
    alpha: f32,
    base: glam::Mat4,
    uv: [f32; 4],
    light: u32,
    data: &MobData,
    uv_of: &dyn Fn(&str) -> Option<[f32; 4]>,
    out: &mut Vec<Vertex>,
) {
    // Read the upper-body bend before holding the CEM read guard (upper_body reads it too).
    let upper = upper_body(m, data);
    let cem = data
        .cem
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let custom = (!cem.is_empty())
        .then(|| cem.layer_of("player#cape", m))
        .flatten();
    let Some(model) = custom
        .map(|c| &c.model)
        .or_else(|| m.kind.layer("player#cape"))
    else {
        return;
    };
    let s = anim::state(m, alpha);
    let mut poses = Poses::pooled();
    poses.reset(model);
    anim::setup(m, &s, &mut poses, &data.animations);
    let at = m.presentation_pose().position(alpha).components();
    let body = anim::body_rot(m, alpha);
    // LivingEntityRenderState.fallFlyingScale.
    let ticks = m.extra.fall_fly_ticks as f32 + alpha;
    let gliding = (ticks * ticks / 100.0).clamp(0.0, 1.0);
    let [flap, lean, lean2] = m.extra.avatar.cape(alpha, at, body, gliding);
    let pose = poses.get("cape");
    let by = glam::Quat::from_rotation_y(-PI)
        * glam::Quat::from_rotation_x((6.0 + lean / 2.0 + flap).to_radians())
        * glam::Quat::from_rotation_z((lean2 / 2.0).to_radians())
        * glam::Quat::from_rotation_y((180.0 - lean2 / 2.0).to_radians());
    let now = glam::Quat::from_euler(glam::EulerRot::ZYX, pose[5], pose[4], pose[3]);
    let (z, y, x) = (now * by).to_euler(glam::EulerRot::ZYX);
    (pose[3], pose[4], pose[5]) = (x, y, z);
    // It hangs from the shoulders: a body a mod bent (`set_player_pose`) carries it on its chest.
    if let Some(upper) = upper {
        *pose = anim::carried(upper, *pose);
    }
    if let Some(animation) = custom.and_then(|c| c.animation.as_ref()) {
        animation.run(m, &s, &mut poses);
    }
    fire_living_model_posed(m, alpha, "player#cape", model, &mut poses);
    // A `.jem`'s bones with a texture of their own draw in it, as other CEM layers do.
    let textured = if custom.is_some_and(|c| !c.borrowed) {
        part_textures(custom, &|t| uv_of(t).map(|uv| (uv, None)))
    } else {
        Vec::new()
    };
    if textured.is_empty() {
        // RenderTypes.entitySolid with OverlayTexture.NO_OVERLAY.
        draw(model, base, &poses, uv, 0xFFFF_FFFF, light, 0, out);
        return;
    }
    let mut layer_painters = Vec::new();
    painters(model, &textured, &mut layer_painters);
    let mut main = Poses::pooled();
    only_painted_by(model, &layer_painters, None, &poses, &mut main);
    draw(model, base, &main, uv, 0xFFFF_FFFF, light, 0, out);
    let mut painted = Poses::pooled();
    for (j, bone) in textured.iter().enumerate() {
        let Some(bone_uv) = bone.uv else { continue };
        only_painted_by(model, &layer_painters, Some(j), &poses, &mut painted);
        draw(model, base, &painted, bone_uv, 0xFFFF_FFFF, light, 0, out);
    }
}
/// The matrix (in blocks) of the upper half of `m`'s body in the body's space when a mod bent it
/// at the waist (`set_player_pose`), for what hangs from the shoulders: the elytra's wings.
/// `None` when the body model drawn for `m` (a CEM custom model, a 3D skin layer, or its type's
/// own) has no split upper half for the bend to turn, as in [`anim::upper_body`]: a body that
/// cannot bend carries nothing.
pub fn upper_body(m: &Mob, data: &MobData) -> Option<glam::Mat4> {
    let (model_key, _) = body(m);
    let cem = data
        .cem
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !cem.is_empty()
        && let Some(custom) = cem.layer_of(cem_key(&model_key), m)
    {
        return anim::upper_body(m.mod_pose.as_deref(), &custom.model);
    }
    drop(cem);
    if let Some(skin_3d) = &m.skin_3d {
        return anim::upper_body(m.mod_pose.as_deref(), skin_3d);
    }
    let model = match m.kind.layer(&model_key) {
        Some(layer) => layer,
        None => &m.kind.model,
    };
    anim::upper_body(m.mod_pose.as_deref(), model)
}
/// `Deadmau5EarsLayer.submit` with `PlayerEarsModel`: the player model's
/// head carrying two 6x6x1 ears (the model's other cubes are cleared),
/// drawn with the player's skin as `RenderTypes.entitySolid`. The caller has
/// checked `showExtraEars`; an invisible avatar draws no ears.
pub fn ears(
    m: &Mob,
    alpha: f32,
    base: glam::Mat4,
    uv: [f32; 4],
    light: u32,
    data: &MobData,
    out: &mut Vec<Vertex>,
) {
    if m.is_invisible() {
        return;
    }
    let Some(model) = m.kind.layer("player#ears") else {
        return;
    };
    let s = anim::state(m, alpha);
    let mut poses = Poses::pooled();
    poses.reset(model);
    anim::setup(m, &s, &mut poses, &data.animations);
    // LivingEntityRenderer.getOverlayCoords(state, 0.0F).
    draw(
        model,
        base,
        &poses,
        uv,
        0xFFFF_FFFF,
        light,
        body_overlay(m, alpha),
        out,
    );
}
/// `PlayerModel.bodyParts`: what `getRandomBodyPart` picks from.
pub(super) const BODY_PARTS: [&str; 6] = [
    "head",
    "body",
    "left_arm",
    "right_arm",
    "left_leg",
    "right_leg",
];

/// The cubes of a part as `ModelPart.cubes` has them: min and max corners in
/// model units. The part keeps six faces per cube, in cube order.
pub(super) fn cube_bounds(part: &Part) -> Vec<[f32; 6]> {
    // A player limb or body split at the joint (`Part::split_limbs`) is still the one cube.
    if let Some(limb) = crate::mobs::LIMBS.iter().find(|l| l.part == part.name)
        && let Some(half) = part.children.iter().find(|c| c.name == limb.half)
    {
        let mut b = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
        for v in part
            .polygons
            .iter()
            .chain(&half.polygons)
            .flat_map(|f| f.vertices)
        {
            for k in 0..3 {
                b[k] = b[k].min(v[k]);
                b[3 + k] = b[3 + k].max(v[k]);
            }
        }
        return vec![b];
    }
    let size = if part.polygons.len().is_multiple_of(6) {
        6
    } else {
        part.polygons.len().max(1)
    };
    part.polygons
        .chunks(size)
        .map(|faces| {
            let mut b = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
            for v in faces.iter().flat_map(|f| f.vertices) {
                for k in 0..3 {
                    b[k] = b[k].min(v[k]);
                    b[3 + k] = b[3 + k].max(v[k]);
                }
            }
            b
        })
        .collect()
}

/// `StuckInBodyLayer.snapToFace`.
pub(super) fn snap_to_face(value: f32) -> f32 {
    if value > 0.5 { 1.0 } else { 0.5 }
}

/// The most arrows or stingers drawn stuck in one body. Vanilla draws the
/// whole count, which only grows by one per hit and drains over time, so a
/// player rarely carries more than a few dozen; past that more copies look
/// alike, while a count a server or mod sets (up to 2^31) would cost a frame
/// that many models.
pub const MAX_STUCK_DRAWN: i32 = 128;

/// One copy `StuckInBodyLayer.submit` places: an index into `BODY_PARTS`, a
/// cube of that part and the point in it (`snapToFace`d on the surface).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StuckPlacement {
    pub(super) part: usize,
    pub(super) cube: usize,
    pub(super) mid: [f32; 3],
}

/// `StuckInBodyLayer.submit`'s random draws for the first `count` copies
/// (at most `MAX_STUCK_DRAWN`), from a random seeded by the entity id `id`:
/// a body part, one of its `cubes(part)` cubes, a point in it. A part with no
/// cube ends the copies.
pub(super) fn stuck_placements(
    id: i32,
    count: i32,
    on_surface: bool,
    cubes: impl Fn(usize) -> usize,
) -> impl Iterator<Item = StuckPlacement> {
    use horizon_core::random::{LegacyRandom, RandomSource};
    let mut random = LegacyRandom::new(i64::from(id));
    std::iter::from_fn(move || {
        let part = random.next_int_bound(BODY_PARTS.len() as i32).unwrap_or(0) as usize;
        let cube = random.next_int_bound(cubes(part) as i32).ok()? as usize;
        let mut mid = [
            random.next_float(),
            random.next_float(),
            random.next_float(),
        ];
        if on_surface {
            let plane = random.next_int_bound(3).unwrap_or(0) as usize;
            if plane < 3 {
                mid[plane] = snap_to_face(mid[plane]);
            }
        }
        Some(StuckPlacement { part, cube, mid })
    })
    .take(count.clamp(0, MAX_STUCK_DRAWN) as usize)
}

/// The part that carries what is stuck at height `y` of the cube `cube` (`cube_bounds`) of the
/// part `name`: the half that turns (`Limb::half`) of a limb or body split at the joint, half way
/// down, when `y` lies on that half's side (below the joint for a limb, above it for the body),
/// so it moves with a bent forearm, shin or chest; else `name` itself.
pub(super) fn stuck_part(name: &str, cube: [f32; 6], y: f32) -> &str {
    let Some(limb) = crate::mobs::LIMBS.iter().find(|l| l.part == name) else {
        return name;
    };
    let joint = (cube[1] + cube[4]) * 0.5;
    let turns = if limb.upper_turns {
        y < joint
    } else {
        y > joint
    };
    if turns { limb.half } else { name }
}

/// `StuckInBodyLayer.submit` (with `submitStuckItem`) for a player: `count`
/// copies of `item` (`ArrowLayer`'s arrow model, `BeeStingerLayer`'s stinger)
/// stuck in random cubes of the posed body, placed from a random source
/// seeded by the entity id `id`. `on_surface` is `PlacementStyle.ON_SURFACE`.
pub fn stuck_in_body(
    m: &Mob,
    id: i32,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    count: i32,
    on_surface: bool,
    item: &Part,
    uv: [f32; 4],
    light: u32,
    out: &mut Vec<Vertex>,
) {
    if count <= 0 {
        return;
    }
    let base = base_transform(m, alpha, camera);
    let s = anim::state(m, alpha);
    let (model_key, _) = body(m);
    let model = m
        .kind
        .layer(&model_key)
        .cloned()
        .unwrap_or_else(|| m.kind.model.clone());
    let mut poses = Poses::new(&model);
    anim::setup(m, &s, &mut poses, &data.animations);
    // A part the model lacks has no cubes, which ends the copies as before.
    let cubes = BODY_PARTS.map(|name| find_part(&model, name).map(cube_bounds).unwrap_or_default());
    for stuck in stuck_placements(id, count, on_surface, |part| cubes[part].len()) {
        let name = BODY_PARTS[stuck.part];
        let cube = cubes[stuck.part][stuck.cube];
        let mid = stuck.mid;
        let lerp = |k: usize| cube[k] + mid[k] * (cube[3 + k] - cube[k]);
        let Some(mut t) = part_matrix(&model, base, &poses, stuck_part(name, cube, lerp(1)), 0.0)
            .or_else(|| part_matrix(&model, base, &poses, name, 0.0))
        else {
            return;
        };
        t *= glam::Mat4::from_translation(glam::Vec3::new(lerp(0), lerp(1), lerp(2)) / 16.0);
        let (dx, dy, dz) = (
            -(mid[0] * 2.0 - 1.0),
            -(mid[1] * 2.0 - 1.0),
            -(mid[2] * 2.0 - 1.0),
        );
        let dxz = f64::from(dx * dx + dz * dz).sqrt() as f32;
        let degrees = |y: f32, x: f32| {
            (horizon_core::jmath::atan2(f64::from(y), f64::from(x))
                * f64::from(horizon_core::geometry::trig::RAD_TO_DEG)) as f32
        };
        let y_rot = degrees(dx, dz);
        let x_rot = degrees(dy, dxz);
        t *= glam::Mat4::from_rotation_y((y_rot - 90.0).to_radians())
            * glam::Mat4::from_rotation_z(x_rot.to_radians());
        crate::mobs::render_model(item, t, &|p| p.pose, uv, light, 0, out);
    }
}
/// `ParrotOnShoulderLayer.submitOnShoulder`: a parrot of `variant` on the
/// avatar's left or right shoulder, in `ParrotModel.Pose.ON_SHOULDER` with
/// the avatar's walk animation, age and head turn. `base` is the avatar's
/// root transform; `parrot` the parrot's entity type (its model).
pub fn shoulder_parrot(
    avatar: &Mob,
    parrot: &crate::mobs::MobType,
    variant: i32,
    left: bool,
    alpha: f32,
    base: glam::Mat4,
    atlas: Atlas,
    light: u32,
    out: &mut Vec<Vertex>,
) {
    let Some(uv) = atlas(&shoulder_parrot_texture(variant)) else {
        return;
    };
    let model = parrot.layer(&parrot.model_key()).unwrap_or(&parrot.model);
    let s = anim::State {
        baby: false,
        ..anim::state(avatar, alpha)
    };
    let mut poses = Poses::new(model);
    // ParrotRenderState.flapAngle stays 0.
    crate::mobs::body_anim::parrot(
        &mut poses,
        &s,
        crate::mobs::body_anim::ParrotPose::OnShoulder,
        0.0,
    );
    let y = shoulder_parrot_y(avatar.extra.crouching, anim::legacy_crouch_attachment_y());
    let x = if left { 0.4 } else { -0.4 };
    let base = base * glam::Mat4::from_translation(glam::Vec3::new(x, y, 0.0));
    // ParrotModel's cutout render type with OverlayTexture.NO_OVERLAY.
    draw(model, base, &poses, uv, 0xFFFF_FFFF, light, 0, out);
}
/// `ParrotOnShoulderLayer.submitOnShoulder`'s shoulder height. 1.8.9's crouch
/// pose leaves the body where it stands, so the parrot follows the body down
/// 3.2 model pixels (0.2 blocks) from vanilla's -1.3 to -1.5. `attachment_y`
/// is in model pixels; the translation is in blocks.
pub(super) fn shoulder_parrot_y(crouching: bool, attachment_y: f32) -> f32 {
    if crouching {
        -1.3 + attachment_y / 16.0
    } else {
        -1.5
    }
}
/// `ParrotRenderer.getVariantTexture` for `Parrot.Variant.byId` (an id out
/// of range is clamped).
pub(super) fn shoulder_parrot_texture(variant: i32) -> String {
    const NAMES: [&str; 5] = ["red_blue", "blue", "green", "yellow_blue", "grey"];
    let name = usize::try_from(variant)
        .ok()
        .and_then(|i| NAMES.get(i))
        .unwrap_or(if variant < 0 { &NAMES[0] } else { &NAMES[4] });
    format!("entity/parrot/parrot_{name}")
}
