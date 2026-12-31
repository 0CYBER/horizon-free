use super::*;

/// `AbstractPiglinModel.setupAnim`: the ears flap around their default angle
/// (30 degrees for adults, 5 for babies).
pub fn ears(p: &mut Poses, s: &State) {
    use horizon_core::geometry::trig::DEG_TO_RAD;
    let default = if s.baby { 5.0 } else { 30.0 } * DEG_TO_RAD;
    let freq = s.age * 0.1 + s.pos * 0.5;
    let amp = 0.08 + s.speed * 0.4;
    p.zrot("left_ear", -default - (freq * 1.2).mcos() * amp);
    p.zrot("right_ear", default + freq.mcos() * amp);
}

/// `PiglinAi.isLovedItem` for the off-hand stack. The client sees equipment
/// changes, not the server's admire activity or an item-use flag for it.
pub fn extract_admiration(m: &mut Mob, items: &crate::items::Items) {
    if m.species() == Species::Piglin {
        m.extra.piglin_loved_offhand = m
            .extra
            .slot_stack(horizon_items::equipment::OFFHAND)
            .is_some_and(|stack| {
                !stack.is_empty() && items.item_in_tag("minecraft:piglin_loved", &stack.item)
            });
    }
}
/// Piglins' and brutes' ears flap (`AbstractPiglinModel`), arms follow the
/// arm pose (`PiglinModel`).
pub fn piglin_anim(m: &Mob, s: &State, p: &mut Poses) {
    // HumanoidMobRenderer.getArmPose: the main arm holding a spear (at rest
    // too), which charges while a spear is in use (an admired item is not).
    let spear = m
        .extra
        .main_hand_id()
        .and_then(crate::spear::Kinetic::of)
        .map(|kinetic| {
            let using = m.extra.using_item > 0 && m.extra.off_hand_id().is_none();
            (
                kinetic,
                if using {
                    m.extra.using_item as f32 + s.partial
                } else {
                    0.0
                },
            )
        });
    let pose = piglin_arm_pose(m);
    piglin_pose_humanoid(
        p,
        s,
        pose,
        // PiglinRenderState.maxCrossbowChageDuration and
        // LivingEntity.getTicksUsingItem(partialTicks).
        (
            m.extra.ints[5].max(1) as f32,
            m.extra.using_item as f32 + s.partial,
        ),
        (m.main_arm_left(), m.extra.passenger),
        spear,
        Some(m),
    );
}
/// `PiglinArmPose`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PiglinPose {
    Default,
    Dancing,
    MeleeWeapon,
    CrossbowHold,
    CrossbowCharge,
    AdmiringItem,
}
/// `PiglinModel.setupAnim`; `left` when the piglin's main arm is the left one
/// and `passenger` when it rides something (`HumanoidModel`'s riding pose).
pub fn piglin_pose(
    p: &mut Poses,
    s: &State,
    pose: PiglinPose,
    max_charge: f32,
    ticks: f32,
    left: bool,
    passenger: bool,
) {
    piglin_pose_holding(p, s, pose, (max_charge, ticks), left, passenger, None);
}
/// `piglin_pose` for a piglin whose main arm holds a spear (`spear`: the
/// spear and the ticks the arm has used it, 0 at rest).
pub fn piglin_pose_holding(
    p: &mut Poses,
    s: &State,
    pose: PiglinPose,
    (max_charge, ticks): (f32, f32),
    left: bool,
    passenger: bool,
    spear: Option<(crate::spear::Kinetic, f32)>,
) {
    piglin_pose_humanoid(
        p,
        s,
        pose,
        (max_charge, ticks),
        (left, passenger),
        spear,
        None,
    );
}

pub(super) fn piglin_pose_humanoid(
    p: &mut Poses,
    s: &State,
    pose: PiglinPose,
    (max_charge, ticks): (f32, f32),
    (left, passenger): (bool, bool),
    spear: Option<(crate::spear::Kinetic, f32)>,
    selected: Option<&Mob>,
) {
    use crate::mobs::anim::{ArmPose, Hum, crossbow_charge, crossbow_hold, humanoid};
    let mut h = Hum::new(ArmPose::Empty, ArmPose::Empty);
    if let Some((kinetic, ticks_using)) = spear {
        let side = usize::from(left);
        if left {
            h.left = ArmPose::Spear;
        } else {
            h.right = ArmPose::Spear;
        }
        h.spear[side] = Some((&kinetic).into());
        h.spear_ticks[side] = ticks_using;
    }
    if let Some(m) = selected {
        let [main, off] = crate::mobs::anim::humanoid_arm_poses(m, m.extra.held_arm_pose, s.swing);
        (h.right, h.left) = if left { (off, main) } else { (main, off) };
        let main_ticks = h.spear_ticks[usize::from(left)];
        crate::mobs::anim::humanoid_spears(m, &mut h, s.partial);
        // An admired off-hand item leaves the main-hand spear at rest.
        h.spear_ticks[usize::from(left)] = main_ticks;
    }
    h.weapon_swing = pose == PiglinPose::MeleeWeapon;
    h.left_main = left;
    h.passenger = passenger;
    h.charge = (max_charge, ticks);
    humanoid(p, s, &h);
    ears(p, s);
    let (hy, hx) = (s.y_rot.to_radians(), s.x_rot.to_radians());
    let rad = |v: f64| v as f32;
    let deg = horizon_core::geometry::trig::DEG_TO_RAD;
    match pose {
        PiglinPose::Dancing => {
            let dance = s.age / 60.0;
            p.zrot(
                "right_ear",
                rad(std::f64::consts::PI / 6.0) + deg * (dance * 30.0).msin() * 10.0,
            );
            p.zrot(
                "left_ear",
                rad(-std::f64::consts::PI / 6.0) - deg * (dance * 30.0).mcos() * 10.0,
            );
            p.get("head")[0] += (dance * 10.0).msin();
            p.get("head")[1] += (dance * 40.0).msin() + 0.4;
            let z = deg * (70.0 + (dance * 40.0).mcos() * 10.0);
            p.zrot("right_arm", z);
            p.zrot("left_arm", -z);
            p.get("right_arm")[1] += (dance * 40.0).msin() * 0.5 - 0.5;
            p.get("left_arm")[1] += (dance * 40.0).msin() * 0.5 + 0.5;
            p.get("body")[1] += (dance * 40.0).msin() * 0.35;
        }
        // holdWeaponHigh
        PiglinPose::MeleeWeapon if s.swing == 0.0 => {
            p.xrot(if left { "left_arm" } else { "right_arm" }, -1.8)
        }
        PiglinPose::CrossbowHold => crossbow_hold(p, hx, hy, !left),
        PiglinPose::CrossbowCharge => crossbow_charge(p, max_charge, ticks, !left),
        PiglinPose::AdmiringItem => {
            p.xrot("head", 0.5);
            p.yrot("head", 0.0);
            if left {
                p.yrot("right_arm", -0.5);
                p.xrot("right_arm", -0.9);
            } else {
                p.yrot("left_arm", 0.5);
                p.xrot("left_arm", -0.9);
            }
        }
        _ => {}
    }
}
/// `Hoglin.handleEntityEvent` and `Zoglin`'s event 4 on a client: the
/// headbutt, which `aiStep` then counts down.
pub fn client_event(m: &mut Mob, event: u8) {
    if event == 4 {
        m.extra.anim_ticks = 10;
    }
}
/// The headbutt's countdown (`Hoglin.aiStep`, `Zoglin.aiStep`) on a client.
pub fn client_tick(m: &mut Mob) {
    if m.extra.anim_ticks > 0 {
        m.extra.anim_ticks -= 1;
    }
}
/// `HoglinModel.setupAnim`.
pub fn hoglin_anim(m: &Mob, s: &State, p: &mut Poses) {
    let (pos, sp) = (s.pos, s.speed);
    p.zrot("right_ear", -PI * 2.0 / 9.0 - sp * pos.msin());
    p.zrot("left_ear", PI * 2.0 / 9.0 + sp * pos.msin());
    p.yrot("head", s.y_rot.to_radians());
    let remaining = m.extra.anim_ticks as f32;
    let f = 1.0 - (10.0 - 2.0 * remaining).abs() / 10.0;
    p.xrot("head", 0.872_664_63 + (-PI / 9.0 - 0.872_664_63) * f);
    if s.baby {
        p.get("head")[1] += f * 2.5;
    }
    p.xrot("right_front_leg", pos.mcos() * 1.2 * sp);
    p.xrot("left_front_leg", (pos + PI).mcos() * 1.2 * sp);
    p.xrot("right_hind_leg", (pos + PI).mcos() * 1.2 * sp);
    p.xrot("left_hind_leg", pos.mcos() * 1.2 * sp);
}

/// `Brain.Packed`: update the live piglin memories in the saved brain.
/// TTLs are remaining brain turns, not absolute timestamps.
pub fn write_brain(m: &Mob, map: &mut horizon_core::nbt::Compound) {
    use horizon_core::nbt::{Compound, Tag};
    let actor = m.extra.piglin.guarded_angry_at;
    let universal = m.extra.piglin.universal_anger;
    let hunt = m.extra.piglin.hunt_wait;
    if actor.is_none() && universal <= 0 && hunt.is_none() {
        if let Some(Tag::Compound(brain)) = map.get_mut(&"Brain".into())
            && let Some(Tag::Compound(memories)) = brain.get_mut(&"memories".into())
        {
            memories.remove(&"minecraft:hunted_recently".into());
        }
        return;
    }
    let brain = map
        .entry("Brain".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(brain, Tag::Compound(_)) {
        *brain = Tag::Compound(Compound::new());
    }
    let Tag::Compound(brain) = brain else { return };
    let memories = brain
        .entry("memories".into())
        .or_insert_with(|| Tag::Compound(Compound::new()));
    if !matches!(memories, Tag::Compound(_)) {
        *memories = Tag::Compound(Compound::new());
    }
    let Tag::Compound(memories) = memories else {
        return;
    };
    if let Some(ttl) = hunt {
        let memory = if ttl == i64::MAX {
            Tag::compound([("value", Tag::Byte(1))])
        } else {
            Tag::compound([("value", Tag::Byte(1)), ("ttl", Tag::Long(ttl))])
        };
        memories.insert("minecraft:hunted_recently".into(), memory);
    } else {
        memories.remove(&"minecraft:hunted_recently".into());
    }
    // `UNIVERSAL_ANGER`: `true` with the ticks left as its TTL.
    if universal > 0 {
        memories.insert(
            "minecraft:universal_anger".into(),
            Tag::compound([
                ("value", Tag::Byte(1)),
                ("ttl", Tag::Long(i64::from(universal))),
            ]),
        );
    } else {
        memories.remove(&"minecraft:universal_anger".into());
    }
    let Some(actor) = actor else { return };
    if let Some(uuid) = actor.filter(|_| m.extra.anger > 0) {
        // ExpirableValue.codec: the UUID value and optional remaining Long TTL.
        memories.insert(
            "minecraft:angry_at".into(),
            Tag::compound([
                ("value", Tag::IntArray(uuid.to_vec())),
                ("ttl", Tag::Long(i64::from(m.extra.anger))),
            ]),
        );
    } else {
        memories.remove(&"minecraft:angry_at".into());
    }
}

/// `Piglin.readAdditionalSaveData` through `Brain.Packed`. Loading a
/// piglin restores the hunt wait; only finalizeSpawn rolls a fresh one.
pub fn read_brain(m: &mut Mob, tag: &horizon_core::nbt::Tag) {
    use horizon_core::nbt::Tag;
    m.extra.piglin.cannot_hunt = matches!(tag.get("CannotHunt"), Some(Tag::Byte(b)) if *b != 0)
        || matches!(tag.get("CannotHunt"), Some(Tag::Int(i)) if *i != 0);
    let memories = tag.get("Brain").and_then(|b| b.get("memories"));
    let bool_ttl = |name| {
        let memory = memories.and_then(|b| b.get(name))?;
        if !matches!(memory.get("value"), Some(Tag::Byte(b)) if *b != 0) {
            return None;
        }
        Some(match memory.get("ttl") {
            Some(Tag::Long(v)) => (*v).max(0),
            Some(t) => i64::from(crate::nbt_path::int_value(t)?.max(0)),
            None => i64::MAX,
        })
    };
    m.extra.piglin.hunt_wait = bool_ttl("minecraft:hunted_recently");
    m.extra.piglin.universal_anger = bool_ttl("minecraft:universal_anger")
        .unwrap_or(0)
        .min(i64::from(i32::MAX)) as i32;
    let memory = memories.and_then(|b| b.get("minecraft:angry_at"));
    let Some(memory) = memory else { return };
    let Some(uuid) = crate::save::uuid_from_tag(memory.get("value")) else {
        return;
    };
    // The TTL is a long: one past the counter's range holds as long as it can.
    let ttl = match memory.get("ttl") {
        Some(Tag::Long(v)) => (*v).clamp(0, i64::from(i32::MAX)) as i32,
        Some(t) => crate::nbt_path::int_value(t).unwrap_or(i32::MAX),
        None => i32::MAX,
    };
    m.extra.anger = ttl.max(0);
    m.extra.piglin.guarded_angry_at = Some(Some(uuid));
    if m.extra.anger > 0 {
        m.extra.piglin.angry_at = Some(Who::Player);
    }
}
