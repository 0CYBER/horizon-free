use super::*;

pub(super) fn write(m: &Mob, tag: &mut Tag) {
    // `Mannequin.addAdditionalSaveData`: the profile whose skin it wears, whether it
    // is `immovable`, and its description (the default is not written; none is `hide_description`).
    // The empty static profile (`DEFAULT_PROFILE`) when it has none.
    let profile = m
        .profile
        .as_ref()
        .map_or_else(|| Tag::Compound(Compound::new()), profile_nbt);
    put(tag, "profile", profile);
    // `LAYERS_CODEC`: the hidden layers, in `PlayerModelPart` order.
    let hidden = MODEL_PARTS
        .iter()
        .enumerate()
        .filter(|(bit, _)| m.extra.hidden_model_parts & (1 << bit) != 0)
        .map(|(_, part)| string(part))
        .collect();
    put(tag, "hidden_layers", Tag::List(hidden));
    let hand = if m.extra.main_hand_left {
        "left"
    } else {
        "right"
    };
    put(tag, "main_hand", string(hand));
    let pose = match m.extra.avatar_pose {
        crate::pose::Pose::Crouching => "crouching",
        crate::pose::Pose::Swimming => "swimming",
        crate::pose::Pose::FallFlying => "fall_flying",
        crate::pose::Pose::Sleeping => "sleeping",
        _ => "standing",
    };
    put(tag, "pose", string(pose));
    put(tag, "immovable", Tag::Byte(i8::from(m.extra.immovable)));
    match &m.extra.description {
        crate::mobs::MannequinDescription::Default => {}
        crate::mobs::MannequinDescription::Hidden => {
            put(tag, "hide_description", Tag::Byte(1));
        }
        crate::mobs::MannequinDescription::Custom(component) => {
            put(tag, "description", component.clone());
        }
    }
}

pub(super) fn read(m: &mut Mob, tag: &Tag) {
    // `Mannequin.readAdditionalSaveData`: the profile comes back with the skin, then
    // validated pose, `immovable`, `hide_description` and `description` (`updateDescription`).
    m.profile = tag.get("profile").and_then(profile_from_nbt);
    // Mannequin.POSE_CODEC accepts only these Avatar poses; an invalid
    // or absent value defaults to standing before the live dimensions read it.
    m.extra.avatar_pose = match text(tag.get("pose")).as_deref() {
        Some("crouching") => crate::pose::Pose::Crouching,
        Some("swimming") => crate::pose::Pose::Swimming,
        Some("fall_flying") => crate::pose::Pose::FallFlying,
        Some("sleeping") => crate::pose::Pose::Sleeping,
        _ => crate::pose::Pose::Standing,
    };
    // `HumanoidArm.CODEC`, right when absent or not an arm.
    m.extra.main_hand_left = text(tag.get("main_hand")).as_deref() == Some("left");
    // `LAYERS_CODEC`: every listed part hidden; an entry that is not a
    // part fails the whole list, which reads as `ALL_LAYERS` (none hidden).
    m.extra.hidden_model_parts = match tag.get("hidden_layers") {
        Some(Tag::List(parts)) => parts
            .iter()
            .try_fold(0u8, |mask, part| {
                let name = text(Some(part))?;
                let bit = MODEL_PARTS.iter().position(|p| *p == name)?;
                Some(mask | 1 << bit)
            })
            .unwrap_or(0),
        _ => 0,
    };
    m.extra.immovable = flag(tag, "immovable");
    m.extra.description = if flag(tag, "hide_description") {
        crate::mobs::MannequinDescription::Hidden
    } else {
        crate::mobs::MannequinDescription::from_component(Some(
            &tag.get("description")
                .cloned()
                .or_else(|| crate::mobs::MannequinDescription::Default.component())
                .unwrap_or(Tag::End),
        ))
    };
}

pub(super) fn strip_mob_fields(map: &mut Compound) {
    // A mannequin is an `Avatar`, not a `Mob`: none of
    // `Mob.addAdditionalSaveData`'s fields are its, written or loaded.
    for key in MOB_ONLY_KEYS {
        map.remove(&horizon_core::nbt::JavaString::from(key));
    }
}

pub(super) fn clear_mob_flags(m: &mut Mob) {
    // A mannequin is an `Avatar`, not a `Mob`: it reads none of
    // `Mob.readAdditionalSaveData`'s flags, after the common reads above.
    m.persistent = false;
    m.extra.pick_up_loot = false;
    m.extra.left_handed = false;
    m.no_ai = false;
}
