//! `LivingEntity.canFreeze` and the powder-snow test behind it.
use super::{Mob, MobWorld};

/// `Entity.isInPowderSnow`: the mob's box, shrunk by `1.0E-5` as in
/// `checkInsideBlocks`, touches powder snow.
pub(crate) fn in_powder_snow(m: &Mob, w: &MobWorld) -> bool {
    touches(m, w, horizon_items::blocks::contact::POWDER_SNOW)
}

/// Whether a cell of the mob's box, shrunk by `1.0E-5`, holds a block whose
/// contact bits meet `mask`; a box whose sections hold none reads no cell.
pub(crate) fn touches(m: &Mob, w: &MobWorld, mask: u16) -> bool {
    let near = crate::block_contact::contacts_around(w.world, w.facts, m.bounds());
    touches_in(m, w, mask, near)
}

/// [`touches`] with the box's [`crate::block_contact::contacts_around`] known.
pub(crate) fn touches_in(m: &Mob, w: &MobWorld, mask: u16, near: u16) -> bool {
    if near & mask == 0 {
        return false;
    }
    let (lo, hi) = crate::block_contact::cells(m.bounds(), 1e-5);
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                if w.facts.contact(w.world.block(x, y, z)) & mask != 0 {
                    return true;
                }
            }
        }
    }
    false
}

/// `LivingEntity.canFreeze`: not an `#immune_to_freezing` mob and no worn
/// piece in `#freeze_immune_wearables`.
pub fn can_freeze(m: &Mob, w: &MobWorld) -> bool {
    // Skeleton.canFreeze: a skeleton never freezes, so powder snow builds no
    // frozen ticks on it and deals it no freeze damage. Only `Skeleton`
    // overrides it: the bogged, parched, wither skeleton and stray extend
    // `AbstractSkeleton` and are in `#immune_to_freezing` through `#undead`.
    if m.species() == super::Species::Skeleton {
        return false;
    }
    // Entity.canFreeze: a burning entity never freezes.
    if m.is_on_fire() {
        return false;
    }
    // SulfurCube.canFreeze: a cube carrying a block in its body does not freeze
    // either; without one it takes the tags below like any other mob.
    if m.species() == super::Species::SulfurCube && crate::mobs::sulfur_cube::has_body(m) {
        return false;
    }
    if w.data
        .entity_has("minecraft:immune_to_freezing", &m.kind.id)
    {
        return false;
    }
    !wears_freeze_immune(m, w)
}

/// `LivingEntity.isWearingFreezeImmuneWearables`: a worn piece in
/// `#freeze_immune_wearables` (`EquipmentSlotGroup.ARMOR`, a wolf's body slot
/// included).
pub(crate) fn wears_freeze_immune(m: &Mob, w: &MobWorld) -> bool {
    let immune = w
        .items
        .and_then(|i| i.item_tags.get("minecraft:freeze_immune_wearables"));
    // A wolf's armor (its body slot) is `#freeze_immune_wearables`.
    [
        m.extra.body_id(),
        m.extra.head_id(),
        m.extra.slot_id(horizon_items::equipment::CHEST),
        m.extra.slot_id(horizon_items::equipment::LEGS),
        m.extra.slot_id(horizon_items::equipment::FEET),
    ]
    .into_iter()
    .flatten()
    .any(|item| immune.is_some_and(|t| t.contains(item)))
}

/// The player's HEAD item belongs to vanilla's gaze disguise tag.
pub fn wears_gaze_disguise(head: Option<&str>, w: &MobWorld) -> bool {
    head.is_some_and(|item| {
        w.items
            .and_then(|items| items.item_tags.get("minecraft:gaze_disguise_equipment"))
            .is_some_and(|tag| tag.contains(item))
    })
}
