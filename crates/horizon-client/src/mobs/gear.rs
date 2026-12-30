//! Enchantments on the gear mobs wear and hold (`Mob.populateDefaultEquipmentEnchantments`,
//! raid buffs): the side table kept beside the stacks in `Extra::equipment`,
//! its saved form, and the combat numbers the enchantments give (Sharpness,
//! Smite, Bane of Arthropods, Fire Aspect, Knockback, Power, Punch, Flame,
//! Quick Charge and the protections).
use super::{DamageKind, Mob, Species};
use std::sync::Arc;

/// Equipment slots in the order `Extra` keeps them.
pub const MAIN: usize = 0;
pub const OFF: usize = 1;
pub const HEAD: usize = 2;
pub const CHEST: usize = 3;
pub const LEGS: usize = 4;
pub const FEET: usize = 5;
pub const ARMOR: [usize; 4] = [HEAD, CHEST, LEGS, FEET];
/// The `equipment` keys of each slot.
pub const KEYS: [&str; 6] = ["mainhand", "offhand", "head", "chest", "legs", "feet"];

pub type Levels = Vec<(Arc<str>, u32)>;
/// The same named/direct armor-trim holders as the full item stack.
pub type Trim = crate::item_data::Trim;

/// The enchantments and trims of each equipment slot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gear {
    pub slots: [Levels; 6],
    /// The `minecraft:trim` of each slot's item (a loot table's set_components).
    pub trims: [Option<Trim>; 6],
}
impl Gear {
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Vec::is_empty) && self.trims.iter().all(Option::is_none)
    }
    pub fn level(&self, slot: usize, id: &str) -> u32 {
        self.slots[slot]
            .iter()
            .find(|(e, _)| &**e == id)
            .map_or(0, |(_, l)| *l)
    }
    /// `ItemEnchantments.Mutable.upgrade`: keep the higher level.
    pub fn upgrade(&mut self, slot: usize, id: &str, level: u32) {
        match self.slots[slot].iter_mut().find(|(e, _)| &**e == id) {
            Some((_, l)) => *l = (*l).max(level),
            None => self.slots[slot].push((Arc::from(id), level)),
        }
    }
}

/// What the worn enchantments' location-based effects (`minecraft:location_changed`:
/// Frost Walker, Soul Speed) remember of a mob that wears one: `LivingEntity.lastPos`,
/// the equipment they last saw (`lastEquipmentItems`, by `EquipmentSlot` ordinal) and
/// Soul Speed's attribute modifiers while they are active
/// (`activeLocationDependentEnchantments`). None of it is saved, as in vanilla: a
/// loaded mob runs its effects again on its first tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocationEffects {
    pub block: Option<[i32; 3]>,
    pub seen: [Option<crate::items::ItemStack>; 8],
    /// `checkFallDamage` on the ground with a fall behind it: the mob landed
    /// since the effects last ran.
    pub landed: bool,
    /// Soul Speed's level while its attributes apply, 0 when they don't.
    pub soul_speed: u32,
    /// Its `add_value` modifiers of `movement_speed` and `movement_efficiency`.
    pub speed: f64,
    pub efficiency: f64,
}

pub fn gear(m: &Mob) -> Option<&Gear> {
    m.extra.gear.as_deref()
}
/// The level of an enchantment on what `m` wears or holds in `slot`.
pub fn level(m: &Mob, slot: usize, id: &str) -> u32 {
    gear(m).map_or(0, |g| g.level(slot, id))
}
/// Whether the item in `slot` is enchanted (the glint).
pub fn enchanted(m: &Mob, slot: usize) -> bool {
    gear(m).is_some_and(|g| !g.slots[slot].is_empty())
}
/// Whether what `m` wears in `slot` (a `gear` slot) has a trim layer, read
/// from the effective stack (`finalize::item_stack`: the kept stack with
/// the gear store's trim and enchantments overlaid), the same stack the
/// worn layers and their trims are resolved from. A baby's
/// `humanoid_baby` layers draw no trim (`EquipmentLayerRenderer` forces
/// `hasTrim` false there), so a baby never reports one — its glint stays
/// on the base layer.
pub fn trimmed(m: &Mob, slot: usize) -> bool {
    if m.is_baby() {
        return false;
    }
    use horizon_items::equipment::{CHEST as ECHEST, FEET as EFEET, HEAD as EHEAD, LEGS as ELEGS};
    let equipment = match slot {
        HEAD => EHEAD,
        CHEST => ECHEST,
        LEGS => ELEGS,
        FEET => EFEET,
        _ => return false,
    };
    super::finalize::item_stack(m, equipment).is_some_and(|s| {
        let drawn = super::render::drawn_armor(slot - HEAD, &s);
        drawn.data().and_then(|d| d.trim.as_ref()).is_some()
    })
}
/// Replace the enchantments of a slot; an empty list removes them. The slot's
/// item is new, so its trim goes too (`set_trim` puts one back).
pub fn set(m: &mut Mob, slot: usize, levels: Levels) {
    // Clearing a slot of a mob with no gear side table at all (every
    // `set_item` of a fresh spawn) leaves it without one, as it was.
    if m.extra.gear.is_none() && levels.is_empty() {
        return;
    }
    let g = m.extra.gear.get_or_insert_with(Box::default);
    g.slots[slot] = levels;
    g.trims[slot] = None;
    if g.is_empty() {
        m.extra.gear = None;
    }
}
/// Set (None removes) the trim of a slot's item.
pub fn set_trim(m: &mut Mob, slot: usize, trim: Option<Trim>) {
    if m.extra.gear.is_none() && trim.is_none() {
        return;
    }
    let g = m.extra.gear.get_or_insert_with(Box::default);
    g.trims[slot] = trim;
    if g.is_empty() {
        m.extra.gear = None;
    }
}
pub fn upgrade(m: &mut Mob, slot: usize, id: &str, level: u32) {
    m.extra
        .gear
        .get_or_insert_with(Box::default)
        .upgrade(slot, id, level);
}

/// `#sensitive_to_smite` and `#sensitive_to_bane_of_arthropods`.
fn undead(s: Species) -> bool {
    matches!(
        s,
        Species::Zombie
            | Species::Husk
            | Species::Drowned
            | Species::Frostbite
            | Species::ZombieVillager
            | Species::ZombifiedPiglin
            | Species::Skeleton
            | Species::Stray
            | Species::Bogged
            | Species::Parched
            | Species::WitherSkeleton
            | Species::Wither
            | Species::Phantom
            | Species::Zoglin
            | Species::SkeletonHorse
            | Species::ZombieHorse
            | Species::CamelHusk
            | Species::ZombieNautilus
    )
}
fn arthropod(s: Species) -> bool {
    matches!(
        s,
        Species::Spider
            | Species::CaveSpider
            | Species::Silverfish
            | Species::Endermite
            | Species::Bee
    )
}
/// The `minecraft:damage` bonus of a weapon's levels against `target`.
pub fn damage_bonus(levels: &[(Arc<str>, u32)], target: Option<Species>) -> f32 {
    let mut bonus = 0.0;
    for (id, l) in levels {
        let l = *l as f32;
        match &**id {
            "minecraft:sharpness" => bonus += 1.0 + 0.5 * (l - 1.0),
            "minecraft:smite" if target.is_some_and(undead) => bonus += 2.5 * l,
            "minecraft:bane_of_arthropods" if target.is_some_and(arthropod) => bonus += 2.5 * l,
            _ => {}
        }
    }
    bonus
}
/// `Mob.doHurtTarget`'s `getAttributeValue(ATTACK_DAMAGE)`: the mob's own
/// value plus the `attack_damage` modifiers of the stack in its main hand
/// (an iron axe adds 8, a sword 4 to 7, a trident 8) — the stack's own
/// `attribute_modifiers`, components included, or its item's, as
/// `item_attribute_modifier` leaves them (arismoko/horizon#941). Vanilla applies them to the
/// attribute map when the item is equipped; the live map reads the same rows.
pub fn attack_damage(m: &Mob, items: Option<&crate::items::Items>) -> f32 {
    let base = f64::from(m.attrs.attack_damage);
    let Some(items) = items else {
        return base as f32;
    };
    let Some(stack) = m.extra.slot_stack(horizon_items::equipment::MAINHAND) else {
        return base as f32;
    };
    super::equip::attribute_with(
        &crate::item_attributes::attribute_modifiers(stack, items),
        "minecraft:attack_damage",
        base,
        super::equip::Slot::MainHand,
        None,
    ) as f32
}
/// The extra damage of the mob's held weapon against a target species.
pub fn melee_bonus(m: &Mob, target: Option<Species>) -> f32 {
    gear(m).map_or(0.0, |g| damage_bonus(&g.slots[MAIN], target))
}
/// `MaceItem.canSmashAttack` for a mob: it holds a mace, has fallen more
/// than one and a half blocks and is not fall flying. The damage bonus and
/// the fall stop themselves run in the game, which reads the weapon's
/// enchantments from the registry.
pub fn can_smash_attack(m: &Mob) -> bool {
    m.extra.main_hand_id() == Some("minecraft:mace")
        && m.fall_distance > 1.5
        && !m.extra.fall_flying
}
/// Whether the mob's main hand carries enchantments the tick cannot read
/// (a `post_piercing_attack` effect's): the game runs those after the blow.
/// Both stores count: the gear side table and the kept stack's own
/// enchantments, which a whole stored stack can carry without the table.
pub fn main_hand_enchanted(m: &Mob) -> bool {
    gear(m).is_some_and(|g| !g.slots[MAIN].is_empty())
        || m.extra
            .slot_stack(horizon_items::equipment::MAINHAND)
            .is_some_and(|s| !s.all_enchantments().is_empty())
}
/// Seconds of fire a melee hit sets (`Fire Aspect`: 4 per level).
pub fn fire_aspect(m: &Mob) -> i32 {
    4 * level(m, MAIN, "minecraft:fire_aspect") as i32
}
/// `minecraft:knockback` of the held weapon.
pub fn knockback(m: &Mob) -> u32 {
    level(m, MAIN, "minecraft:knockback")
}
/// What a bow adds to its arrows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ArrowBonus {
    /// Power: 1 + 0.5 per level above the first.
    pub damage: f32,
    /// Punch: knockback levels.
    pub punch: u32,
    /// Piercing: entities an arrow passes through.
    pub pierce: u32,
}
pub fn arrow_bonus(m: &Mob) -> ArrowBonus {
    arrow_bonus_in(m, MAIN)
}
/// What the weapon in `slot` adds to its arrows: a crossbow fired from the
/// off hand brings its own Piercing, not the main hand's.
pub fn arrow_bonus_in(m: &Mob, slot: usize) -> ArrowBonus {
    let power = level(m, slot, "minecraft:power");
    ArrowBonus {
        damage: if power > 0 {
            1.0 + 0.5 * (power as f32 - 1.0)
        } else {
            0.0
        },
        punch: level(m, slot, "minecraft:punch"),
        pierce: level(m, slot, "minecraft:piercing"),
    }
}
/// Enchantment protection points of the worn armour against a damage kind
/// (`damage_protection`: 1 per level of Protection, 2 for the specialist
/// ones, 3 for Feather Falling), capped at 20. Vanilla's own enchantments only:
/// a hit in a level with the registry runs `Mob::enchantment_protection`.
pub fn protection(m: &Mob, kind: DamageKind) -> f32 {
    let Some(g) = gear(m) else { return 0.0 };
    protection_points(g, kind).min(20.0)
}
pub fn protection_points(g: &Gear, kind: DamageKind) -> f32 {
    // getDamageAfterMagicAbsorb returns before enchantments for #bypasses_effects;
    // Protection itself skips #bypasses_invulnerability. Plain generic is protected.
    if kind.bypasses_invulnerability() || kind.bypasses_effects() {
        return 0.0;
    }
    let source = super::Damage::of(kind);
    let fire = source.is_fire();
    let projectile = source.is_projectile();
    let explosion = matches!(kind, DamageKind::Explosion | DamageKind::Fireworks)
        || matches!(kind, DamageKind::Named(n) if n.has(super::NamedDamage::IS_EXPLOSION));
    let fall = matches!(kind, DamageKind::Fall | DamageKind::Stalagmite)
        || matches!(kind, DamageKind::Named(n) if n.has(super::NamedDamage::IS_FALL));
    let mut total = 0.0;
    for slot in ARMOR {
        for (id, l) in &g.slots[slot] {
            let l = *l as f32;
            total += match &**id {
                "minecraft:protection" => l,
                "minecraft:fire_protection" if fire => 2.0 * l,
                "minecraft:blast_protection" if explosion => 2.0 * l,
                "minecraft:projectile_protection" if projectile => 2.0 * l,
                "minecraft:feather_falling" if fall => 3.0 * l,
                _ => 0.0,
            };
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(list: &[(&str, u32)]) -> Levels {
        list.iter().map(|(e, l)| (Arc::from(*e), *l)).collect()
    }
    #[test]
    fn sharpness_adds_half_a_heart_per_level_above_one() {
        let s = levels(&[("minecraft:sharpness", 3)]);
        assert_eq!(damage_bonus(&s, Some(Species::Cow)), 2.0);
    }
    #[test]
    fn smite_and_bane_need_the_right_target() {
        let l = levels(&[("minecraft:smite", 2), ("minecraft:bane_of_arthropods", 1)]);
        assert_eq!(damage_bonus(&l, Some(Species::Zombie)), 5.0);
        assert_eq!(damage_bonus(&l, Some(Species::Spider)), 2.5);
        assert_eq!(damage_bonus(&l, None), 0.0);
        for s in [Species::CamelHusk, Species::ZombieNautilus] {
            assert_eq!(damage_bonus(&l, Some(s)), 5.0);
        }
    }
    #[test]
    fn protections_count_by_damage_kind() {
        let mut g = Gear::default();
        g.upgrade(HEAD, "minecraft:protection", 4);
        g.upgrade(FEET, "minecraft:feather_falling", 4);
        g.upgrade(CHEST, "minecraft:fire_protection", 2);
        assert_eq!(protection_points(&g, DamageKind::MobAttack), 4.0);
        assert_eq!(protection_points(&g, DamageKind::Fall), 16.0);
        assert_eq!(protection_points(&g, DamageKind::OnFire), 8.0);
        assert_eq!(protection_points(&g, DamageKind::Generic), 4.0);
        assert_eq!(protection_points(&g, DamageKind::GenericKill), 0.0);
        assert_eq!(protection_points(&g, DamageKind::OutOfWorld), 0.0);
    }
    #[test]
    fn a_smash_needs_a_mace_and_a_fall_past_one_and_a_half_blocks() {
        let mut m = Mob::new(
            1,
            crate::mobs::sensor_scan_tests::kind(),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        m.extra.set_main_hand(Some(Arc::from("minecraft:mace")));
        m.fall_distance = 1.5;
        assert!(!can_smash_attack(&m), "exactly the threshold is no smash");
        m.fall_distance = 1.51;
        assert!(can_smash_attack(&m));
        m.extra.fall_flying = true;
        assert!(!can_smash_attack(&m), "fall flying never smashes");
        m.extra.fall_flying = false;
        m.extra
            .set_main_hand(Some(Arc::from("minecraft:iron_sword")));
        assert!(!can_smash_attack(&m), "only a mace smashes");
    }
    #[test]
    fn upgrading_keeps_the_higher_level() {
        let mut g = Gear::default();
        g.upgrade(MAIN, "minecraft:power", 2);
        g.upgrade(MAIN, "minecraft:power", 1);
        assert_eq!(g.level(MAIN, "minecraft:power"), 2);
        assert!(!g.is_empty());
    }
}
