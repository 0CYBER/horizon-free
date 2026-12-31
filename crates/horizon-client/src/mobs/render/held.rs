use super::*;

/// The transform of a named part (ModelPart.translateAndRotate down the tree):
/// the first part of that name, depth first.
pub fn part_matrix(
    part: &Part,
    parent: glam::Mat4,
    poses: &Poses,
    name: &str,
    x_offset: f32,
) -> Option<glam::Mat4> {
    /// A part and the parts above it.
    struct Chain<'a> {
        part: &'a Part,
        above: Option<&'a Chain<'a>>,
    }
    // Matrices are composed only once the part is found, and only down to it:
    // an armed crowd asks for each arm every frame.
    fn compose(chain: &Chain, parent: glam::Mat4, poses: &Poses, x_offset: f32) -> glam::Mat4 {
        let parent = chain
            .above
            .map_or(parent, |above| compose(above, parent, poses, 0.0));
        let mut p = poses.pose(chain.part);
        p[0] += x_offset;
        parent
            * glam::Mat4::from_translation(glam::Vec3::new(p[0], p[1], p[2]) / 16.0)
            * glam::Mat4::from_quat(glam::Quat::from_euler(
                glam::EulerRot::ZYX,
                p[5],
                p[4],
                p[3],
            ))
            * glam::Mat4::from_scale(glam::Vec3::new(p[6], p[7], p[8]))
    }
    fn find(
        chain: Chain,
        parent: glam::Mat4,
        poses: &Poses,
        name: &str,
        x_offset: f32,
    ) -> Option<glam::Mat4> {
        if chain.part.name == name {
            return Some(compose(&chain, parent, poses, x_offset));
        }
        chain.part.children.iter().find_map(|part| {
            let below = Chain {
                part,
                above: Some(&chain),
            };
            find(below, parent, poses, name, x_offset)
        })
    }
    let root = Chain { part, above: None };
    find(root, parent, poses, name, x_offset)
}
/// The first part named `name`, depth first.
pub(in crate::mobs) fn find_part<'a>(part: &'a Part, name: &str) -> Option<&'a Part> {
    if part.name == name {
        return Some(part);
    }
    part.children.iter().find_map(|c| find_part(c, name))
}
/// The matrix up to a part that declares an item anchor (`attachments` in the pack's file,
/// EMF's `EMFAttachment`): the walk the positioner takes — every part on the way applies its
/// pose, like `part_matrix` — then the anchor's own offset, in model pixels.
pub(super) fn attachment_matrix(
    part: &Part,
    parent: glam::Mat4,
    poses: &Poses,
    anchors: &[(String, String, [f32; 3])],
    key: &str,
) -> Option<glam::Mat4> {
    if anchors.is_empty() {
        return None;
    }
    let p = poses.pose(part);
    let m = parent
        * glam::Mat4::from_translation(glam::Vec3::new(p[0], p[1], p[2]) / 16.0)
        * glam::Mat4::from_quat(glam::Quat::from_euler(
            glam::EulerRot::ZYX,
            p[5],
            p[4],
            p[3],
        ))
        * glam::Mat4::from_scale(glam::Vec3::new(p[6], p[7], p[8]));
    if let Some((_, _, [x, y, z])) = anchors
        .iter()
        .find(|(bone, kind, _)| *kind == key && part.name == *bone)
    {
        return Some(m * glam::Mat4::from_translation(glam::Vec3::new(*x, *y, *z) / 16.0));
    }
    part.children
        .iter()
        .find_map(|c| attachment_matrix(c, m, poses, anchors, key))
}
/// `AllayModel.translateToHand`: the root and body, then the right arm's
/// pitch, a 0.7 scale and a shift. Both hands use the right arm's pitch.
pub(super) fn allay_hand(model: &Part, base: glam::Mat4, poses: &Poses) -> Option<glam::Mat4> {
    let body = part_matrix(model, base, poses, "body", 0.0)?;
    let x_rot = poses.pose(find_part(model, "right_arm")?)[3];
    Some(
        body * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0625, 0.1875))
            * glam::Mat4::from_rotation_x(x_rot)
            * glam::Mat4::from_scale(glam::Vec3::splat(0.7))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0625, 0.0, 0.0)),
    )
}
/// The hand of a mob in model space, up to the item's own transform
/// (`ItemInHandLayer.submitArmWithItem`).
pub(super) fn hand_base(
    m: &Mob,
    model: &Part,
    base: glam::Mat4,
    poses: &Poses,
    anchors: &[(String, String, [f32; 3])],
    left: bool,
    skin: Option<&crate::mobs::skin::Skin>,
) -> Option<glam::Mat4> {
    // A pack's `attachments` anchor (`right_handheld_item`...) replaces the whole hand
    // anchor: the walk to the part that declares it and its offset, none of the vanilla
    // hand's own transforms — EMF's one-off override during `translateToHand`. Without one
    // the vanilla anchor stays.
    if let Some(t) = attachment_matrix(
        model,
        base,
        poses,
        anchors,
        if left {
            "left_handheld_item"
        } else {
            "right_handheld_item"
        },
    ) {
        return Some(t);
    }
    let skeleton = matches!(
        m.species(),
        Species::Skeleton
            | Species::Stray
            | Species::Bogged
            | Species::Parched
            | Species::WitherSkeleton
    );
    let arm = if left { "left_arm" } else { "right_arm" };
    // `SkeletonModel.translateToHand` shifts the arm by 1, `PlayerModel.translateToHand`
    // by 0.5 for slim arms: the hand is the middle of the arm.
    let offset = if skeleton {
        if left { -1.0 } else { 1.0 }
    } else if avatar(m) && m.slim {
        if left { -0.5 } else { 0.5 }
    } else {
        0.0
    };
    let mut t = if m.species() == Species::Allay {
        allay_hand(model, base, poses)?
    } else {
        skin.and_then(|skin| skin.arm_matrix(model, base, poses, left, offset))
            .or_else(|| part_matrix(model, base, poses, arm, offset))?
    };
    // A bent arm (`set_player_pose`) carries the item on its forearm, about the arm's own
    // joint: the hand's offset stays the one the arm gives it.
    if avatar(m) {
        let limb = &crate::mobs::LIMBS[usize::from(left)];
        if let Some(lower) = poses.pose_of(limb.half)
            && lower != find_part(model, limb.half).map_or(lower, |p| p.pose)
        {
            let arm_m = part_matrix(model, base, poses, arm, 0.0)?;
            // A zero scale (the arm's or the whole model's) leaves no arm to turn about: the
            // matrix has no inverse, and the item stays where the arm has it.
            let inverse = arm_m.inverse();
            if inverse.is_finite() {
                t = arm_m * posed(glam::Mat4::IDENTITY, lower) * inverse * t;
            }
        }
    }
    if m.species() == Species::Vex {
        // `VexModel.translateToHand`: the held item is drawn at 0.55 scale.
        t *= glam::Mat4::from_scale(glam::Vec3::splat(0.55));
        t *= glam::Mat4::from_translation(glam::Vec3::new(
            if left { -0.046_875 } else { 0.046_875 },
            -0.156_25,
            0.078_125,
        ));
    }
    if m.species() == Species::CopperGolem {
        // `CopperGolemModel.translateToHand`: a still golem holds the item
        // across the arm, a working one scaled down in front of it.
        if m.extra.variant3 == crate::mobs::copper_golem::IDLE {
            t *= glam::Mat4::from_rotation_y((if left { 90.0f32 } else { -90.0 }).to_radians())
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, 0.125));
        } else {
            t *= glam::Mat4::from_scale(glam::Vec3::splat(0.55))
                * glam::Mat4::from_translation(glam::Vec3::new(-0.125, 0.3125, -0.1875));
        }
    }
    let (ox, oy, oz) = if m.is_baby() {
        (0.0, 1.0, -4.5)
    } else {
        (1.0, 2.0, -10.0)
    };
    t *= glam::Mat4::from_rotation_x((-90.0f32).to_radians()) * glam::Mat4::from_rotation_y(PI);
    t *= glam::Mat4::from_translation(glam::Vec3::new(
        if left { -ox } else { ox } / 16.0,
        oy / 16.0,
        oz / 16.0,
    ));
    Some(t)
}
/// The transform of one of a mob's model parts, in camera space
/// (`ModelPart.translateAndRotate` down the tree).
pub fn part_transform(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    part: &str,
) -> Option<glam::Mat4> {
    scaled_part_transform(m, alpha, camera, data, part, glam::Vec3::ONE)
}
/// [`part_transform`] under a layer's own scale before the model's root, as
/// `CustomHeadLayer.submit` scales by its `Transforms` (`horizontalScale`,
/// `verticalScale`, `horizontalScale`) before `root().translateAndRotate`.
pub fn scaled_part_transform(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    part: &str,
    scale: glam::Vec3,
) -> Option<glam::Mat4> {
    let base = base_transform(m, alpha, camera) * glam::Mat4::from_scale(scale);
    let (model, poses, _) = posed_body(m, alpha, data);
    part_matrix(&model, base, &poses, part, 0.0)
}
/// `PlayerItemInHandLayer.renderItemHeldToEye` up to the item: the root and
/// the head with its pitch clamped to -30 to 90 degrees, `translateToHead`
/// (`CustomHeadLayer.translateToHead`), then the hand's side of the eye.
pub fn held_to_eye_matrix(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    left: bool,
) -> Option<glam::Mat4> {
    use glam::{Mat4, Vec3};
    let base = base_transform(m, alpha, camera);
    let (model, mut poses, _) = posed_body(m, alpha, data);
    let pitch =
        poses.get("head")[3].clamp(-std::f32::consts::FRAC_PI_6, std::f32::consts::FRAC_PI_2);
    poses.xrot("head", pitch);
    let head = part_matrix(&model, base, &poses, "head", 0.0)?;
    let side = if left { -2.5 / 16.0 } else { 2.5 / 16.0 };
    Some(
        head * Mat4::from_translation(Vec3::new(0.0, -0.25, 0.0))
            * Mat4::from_rotation_y(std::f32::consts::PI)
            * Mat4::from_scale(Vec3::new(0.625, -0.625, -0.625))
            * Mat4::from_translation(Vec3::new(side, -0.0625, 0.0)),
    )
}
/// `FoxHeldItemLayer`: the item sits at the head's position under the render
/// state's head roll, yaw and pitch (not the posed head's, which differ while
/// it sleeps), pushed out to the mouth.
pub(super) fn fox_item_transform(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
) -> glam::Mat4 {
    use glam::{Mat4, Vec3};
    let s = anim::state(m, alpha);
    let (model, mut poses, anchors) = posed_body(m, alpha, data);
    let head = *poses.get("head");
    let fox = crate::mobs::fox::pose(m, alpha);
    let baby = m.is_baby();
    let base = base_transform(m, alpha, camera);
    // A pack's `fox_item` anchor (Fresh Animations' fox declares one under its rebuilt
    // head) stands in for the head: EMF's `Mixin_Fox_BlockOffset` runs the positioner, the
    // walk from the model's root to the part that declares it and its offset, in place of
    // the layer's head translate, and drops the head roll, yaw and pitch after it. The baby
    // scale, the mouth offset and the item's upright turns apply either way.
    let anchor = attachment_matrix(&model, base, &poses, &anchors, "fox_item");
    let mut t = anchor.unwrap_or_else(|| {
        base * Mat4::from_translation(Vec3::new(head[0], head[1], head[2]) / 16.0)
    });
    if baby {
        t *= Mat4::from_scale(Vec3::splat(0.75));
    }
    if anchor.is_none() {
        t *= Mat4::from_rotation_z(fox.head_roll_angle)
            * Mat4::from_rotation_y(s.y_rot.to_radians())
            * Mat4::from_rotation_x(s.x_rot.to_radians());
    }
    let (x, y, z) = match (baby, fox.sleeping) {
        (true, true) => (0.4, 0.26, 0.15),
        (true, false) => (0.06, 0.26, -0.5),
        (false, true) => (0.46, 0.26, 0.22),
        (false, false) => (0.06, 0.27, -0.5),
    };
    t *= Mat4::from_translation(Vec3::new(x, y, z));
    t *= Mat4::from_rotation_x(90.0f32.to_radians());
    if fox.sleeping {
        t *= Mat4::from_rotation_z(90.0f32.to_radians());
    }
    t
}
/// `CrossedArmsItemLayer.applyTranslation`: `translateToArms`, then the item's
/// placement over the folded arms.
pub(super) fn crossed_arms_matrix(
    model: &Part,
    base: glam::Mat4,
    poses: &Poses,
) -> Option<glam::Mat4> {
    let arms = part_matrix(model, base, poses, "arms", 0.0)?;
    Some(
        arms * glam::Mat4::from_rotation_x(0.75)
            * glam::Mat4::from_scale(glam::Vec3::splat(1.07))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.13, -0.34))
            * glam::Mat4::from_rotation_x(std::f32::consts::PI),
    )
}
/// The pose a mob's held item is submitted under (`ItemInHandLayer`:
/// `translateToHand`, then the hand offset; the item model adds its own
/// display transform), or `None` when the mob shows no held items.
pub fn held_item_transform(
    m: &Mob,
    alpha: f32,
    camera: glam::DVec3,
    data: &MobData,
    left: bool,
) -> Option<glam::Mat4> {
    // PandaHoldsItemLayer: the main hand's item in its mouth.
    if m.species() == Species::Panda {
        return crate::mobs::panda::item_offset(m, alpha)
            .filter(|_| !left)
            .map(|offset| base_transform(m, alpha, camera) * offset);
    }
    // FoxHeldItemLayer: the main hand's item in its mouth.
    if m.species() == Species::Fox {
        return (!left).then(|| fox_item_transform(m, alpha, camera, data));
    }
    // DolphinCarryingItemLayer: the main hand's item at the snout, lifted and
    // pulled in as the dolphin pitches (up or down) toward 60 degrees.
    if m.species() == Species::Dolphin {
        return (!left).then(|| {
            let pitch = anim::state(m, alpha).x_rot;
            let percent = pitch.abs() / 60.0;
            let offset = if pitch < 0.0 {
                glam::Vec3::new(0.0, 1.0 - percent * 0.5, -1.0 + percent * 0.5)
            } else {
                glam::Vec3::new(0.0, 1.0 + percent * 0.8, -1.0 + percent * 0.2)
            };
            base_transform(m, alpha, camera) * glam::Mat4::from_translation(offset)
        });
    }
    if !crate::mobs::illager::shows_item(m) {
        return None;
    }
    // Species whose vanilla renderer adds no held-item layer (EndermanRenderer,
    // IronGolemRenderer, SnowGolemRenderer, WardenRenderer, CreakingRenderer)
    // never draw held items (#20924).
    if matches!(
        m.species(),
        Species::Enderman
            | Species::IronGolem
            | Species::SnowGolem
            | Species::Warden
            | Species::Creaking
    ) {
        return None;
    }
    let base = base_transform(m, alpha, camera);
    let s = anim::state(m, alpha);
    let (model, poses, anchors) = posed_body(m, alpha, data);
    // WitchItemLayer.applyTranslation: a potion is held at the nose, any other
    // item as CrossedArmsItemLayer holds it; only the main hand's item is drawn.
    if m.species() == Species::Witch {
        let item = m.extra.main_hand_id()?;
        if left != m.main_arm_left() {
            return None;
        }
        if crate::mobs::witch::holds_potion(item) {
            let nose = part_matrix(&model, base, &poses, "nose", 0.0)?;
            return Some(
                nose * glam::Mat4::from_translation(glam::Vec3::new(0.0625, 0.25, 0.0))
                    * glam::Mat4::from_rotation_z(180.0f32.to_radians())
                    * glam::Mat4::from_rotation_x(140.0f32.to_radians())
                    * glam::Mat4::from_rotation_z(10.0f32.to_radians())
                    * glam::Mat4::from_rotation_x(180.0f32.to_radians()),
            );
        }
        return crossed_arms_matrix(&model, base, &poses);
    }
    // CrossedArmsItemLayer (villagers and wandering traders): the main hand's
    // item over the folded arms.
    if matches!(m.species(), Species::Villager | Species::WanderingTrader) {
        m.extra.main_hand_id()?;
        if left != m.main_arm_left() {
            return None;
        }
        return crossed_arms_matrix(&model, base, &poses);
    }
    let t = hand_base(m, &model, base, &poses, &anchors, left, None)?;
    Some(posed_hand(m, &s, t, left))
}

pub(super) fn posed_hand(m: &Mob, s: &anim::State, mut t: glam::Mat4, left: bool) -> glam::Mat4 {
    // ItemInHandLayer: a STAB swing of this arm thrusts its item out
    // (SpearAnimations.thirdPersonAttackItem, the main hand's forward
    // movement), and a spear in use moves with it (ArmPose.SPEAR's
    // animateUseItem).
    use horizon_items::equipment::{MAINHAND, OFFHAND};
    let kinetic = |slot| (m.extra.slot_stack(slot)).and_then(crate::spear::timing);
    let swing_left = m.extra.swing_right_arm.map_or(m.main_arm_left(), |r| !r);
    if m.extra.swing_stab && swing_left == left {
        let forward = kinetic(MAINHAND).map_or(0.0, |k| k.forward_movement);
        t *= crate::spear::third_person_attack_item(s.swing, forward);
    }
    let off_hand = left != m.main_arm_left();
    if crate::mobs::spear_use::is_using_item(m)
        && m.extra.using_off_hand == off_hand
        && let Some(kinetic) = kinetic(if off_hand { OFFHAND } else { MAINHAND })
    {
        let time_held = m.extra.using_item as f32 + s.partial;
        t *= crate::spear::third_person_use_item(&kinetic, time_held, s.swing, 0.0, !left);
    }
    t
}

/// `ArmedEntityRenderState.extractArmedEntityRenderState`: each arm's item
/// model reads the stack held by that arm: each hand has its own slot, so
/// the off hand never inherits the main hand's item or components.
pub fn held_item_stack(
    extra: &crate::mobs::Extra,
    off_hand: bool,
) -> Option<crate::items::ItemStack> {
    use horizon_items::equipment::{MAINHAND, OFFHAND};
    extra
        .slot_stack(if off_hand { OFFHAND } else { MAINHAND })
        .cloned()
}
