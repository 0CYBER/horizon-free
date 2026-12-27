//! How visible a mob is to the mob that looks for it
//! (`LivingEntity.getVisibilityPercent`).

use super::{MobWorld, Seen};
use crate::items::{ItemStack, Items, MobVisibility};
use horizon_items::equipment::{ARMOR, BODY, Equipment, SADDLE, SLOT_NAMES};
use std::sync::Arc;

/// The `mob_visibility` components in effect on an entity.
pub type Worn = Vec<Arc<MobVisibility>>;

/// What decides how visible a mob is to another: its armour cover and the
/// `mob_visibility` of what it wears.
#[derive(Clone, Debug, Default)]
pub struct Cover {
    /// The share of armour slots filled (`getArmorCoverPercentage`), which
    /// scales how visible an invisible mob is.
    pub armor: f32,
    pub worn: Worn,
}

/// The [`Cover`] of `m`: its armour slots and what it wears.
pub fn cover(m: &super::Mob, items: &Items) -> Cover {
    let equipment = &m.extra.equipment;
    if equipment.is_empty() {
        return Cover::default();
    }
    let filled = ARMOR
        .iter()
        .filter(|slot| equipment.get(**slot).is_some())
        .count();
    Cover {
        armor: filled as f32 / 4.0,
        worn: worn(items, equipment.iter().map(Option::as_ref)),
    }
}

/// The `mob_visibility` of each stack in `equipment` (by `EquipmentSlot`
/// ordinal) that its `equippable` puts in the slot it is in, as
/// `LivingEntity.getVisibilityPercent` counts them: a skull held in the hand
/// does not.
pub fn worn<'a>(items: &Items, equipment: impl IntoIterator<Item = Option<&'a ItemStack>>) -> Worn {
    equipment
        .into_iter()
        .zip(SLOT_NAMES)
        .filter_map(|(stack, slot)| {
            let stack = stack?;
            let visibility = items.mob_visibility(stack)?;
            super::equip::equippable(items, stack)
                .is_some_and(|equippable| equippable.slot == slot)
                .then_some(visibility)
        })
        .collect()
}

/// [`worn`] for a player, whose hands and armour (head to feet) are apart from
/// its body and saddle.
pub fn player_worn(
    items: &Items,
    main_hand: Option<&ItemStack>,
    off_hand: Option<&ItemStack>,
    armor: &[Option<ItemStack>; 4],
    equipment: &Equipment,
) -> Worn {
    let armor = armor.iter().rev().map(Option::as_ref);
    worn(
        items,
        [main_hand, off_hand]
            .into_iter()
            .chain(armor)
            .chain([equipment.get(BODY), equipment.get(SADDLE)]),
    )
}

/// How visible a wearer of `worn` is to an entity of type `looking`: the
/// product of every `visibility` that targets the type, 1 without any.
pub fn worn_visibility(worn: &[Arc<MobVisibility>], looking: &str) -> f64 {
    worn.iter()
        .filter(|worn| worn.targeting.contains(looking))
        .fold(1.0, |all, worn| all * f64::from(worn.visibility))
}

impl Seen {
    /// `LivingEntity.getVisibilityPercent(level, looking)` of a mob before the
    /// visibility event and the clamp: invisibility by armour cover, and the
    /// `mob_visibility` of what it wears for the `looking` mob's type. Sneaking
    /// is left out: vanilla reads it through `isDiscrete`, which a mob lacks.
    pub fn visibility_percent(&self, looking: &str) -> f64 {
        let mut visibility = 1.0;
        if self.invisible {
            visibility *= 0.7 * f64::from(self.cover.armor.max(0.1));
        }
        visibility * worn_visibility(&self.cover.worn, looking)
    }
}

impl MobWorld<'_> {
    /// The squared range from which mob `looking` sees the mob `target`, with the
    /// 2-block floor `TargetingConditions.test` keeps: `range` times its
    /// visibility, which a mod's `living_visibility` scales last and which
    /// clamps to 0..=10 as vanilla's does.
    pub fn reach_sqr(&self, target: u32, looking: &super::Mob, range: f64) -> f64 {
        self.seen_reach_sqr(target, looking.id, &looking.kind.id, range)
    }
    /// [`reach_sqr`](Self::reach_sqr) for a looking mob known only by its
    /// snapshot (`Seen`): its id and type are the snapshot's.
    pub(crate) fn seen_reach_sqr(
        &self,
        target: u32,
        looking_id: u32,
        looking: &str,
        range: f64,
    ) -> f64 {
        let Some(seen) = self.seen(target) else {
            return range * range;
        };
        let visibility = seen.visibility_percent(looking);
        let visibility = match self.mob_hooks {
            Some(hooks) => hooks.living_visibility_mob(target, looking_id, visibility),
            None => visibility,
        };
        (range * visibility.clamp(0.0, 10.0)).max(2.0).powi(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::goals::{Cx, Goal, NearestTarget};
    use crate::mobs::world::with_test_world;
    use crate::mobs::{Mob, MobHooks, PlayerView, Species};
    use horizon_core::geometry::Vec3;

    /// A mod's `living_visibility` that hides every zombie from everyone.
    struct HideZombies;
    impl MobHooks for HideZombies {
        fn enderman_anger_suppressed(&self, _: u32, _: &PlayerView) -> bool {
            false
        }
        fn can_grief(&self, _: u32, rule: bool) -> bool {
            rule
        }
        fn grief_hooked(&self) -> bool {
            false
        }
        fn living_visibility(&self, _: &PlayerView, _: u32, visibility: f64) -> f64 {
            visibility
        }
        fn living_visibility_mob(&self, target: u32, _: u32, _: f64) -> f64 {
            if target == 2 { 0.0 } else { 1.0 }
        }
    }

    /// Whether a golem at the origin picks the zombie `distance` blocks away
    /// as prey, with `prepare` changing the zombie and `hooks` set on the world.
    fn golem_targets(
        distance: f64,
        prepare: impl FnOnce(&mut Mob),
        hooks: Option<&dyn MobHooks>,
    ) -> Option<bool> {
        let mut seen = None;
        with_test_world(&[], |_, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
            let mut zombie = Mob::new(2, kind, Vec3::new(0.5 + distance, 64.0, 0.5), 0.0);
            prepare(&mut zombie);
            seen = Some(zombie.seen(None, &crate::items::Items::empty()));
        });
        // No prepared data: the world did not run, as other mob tests skip.
        let seen = seen?;
        let mut result = None;
        with_test_world(&[seen], |w, types| {
            let mut w = w.clone();
            w.mob_hooks = hooks;
            let kind = std::sync::Arc::new(types.types["minecraft:iron_golem"].clone());
            let mut golem = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let mut goal = NearestTarget::species(&[Species::Zombie], false).interval(0);
            let (mut test_level, mut events) = (crate::health::TestLevel::new(0), Vec::new());
            let level = &mut test_level.level();
            let mut cx = Cx {
                w: &w,
                level,
                events: &mut events,
            };
            result = Some(goal.can_use(&mut golem, &mut cx));
        });
        result
    }

    /// `TargetingConditions.test` shrinks the range by the target's
    /// visibility: an invisible zombie with no armour is 7% as visible, so a
    /// golem 10 blocks away does not find it, and one in full armour is.
    #[test]
    #[ignore = "daily"]
    fn an_invisible_mob_is_found_from_less_far() {
        let invisible = |m: &mut Mob| m.invisible = true;
        let Some(visible) = golem_targets(10.0, |_| {}, None) else {
            return;
        };
        assert!(visible, "a visible zombie is found");
        assert_eq!(
            golem_targets(10.0, invisible, None),
            Some(false),
            "16 x 0.07, floored to 2 blocks"
        );
        assert_eq!(
            golem_targets(1.5, invisible, None),
            Some(true),
            "within the 2-block floor"
        );
    }

    /// What a mob wears hides it from the types its `mob_visibility` names.
    #[test]
    #[ignore = "daily"]
    fn a_mobs_armor_hides_it_from_the_types_its_component_names() {
        let hidden_from = |target: &str| {
            let tag = crate::command::snbt::parse_fully(&format!(
                r#"{{id:"minecraft:iron_chestplate",count:1,components:{{"minecraft:mob_visibility":{{targeting_entity_types:"{target}",visibility:0.0f}}}}}}"#
            ))
            .expect("the stack's data");
            let stack = horizon_items::item_nbt::item_from_nbt(&tag).expect("a stack");
            let mut worn = 1.0;
            assert!(with_test_world(&[], |w, types| {
                let kind = Arc::new(types.types["minecraft:zombie"].clone());
                let mut zombie = Mob::new(2, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                let chest = horizon_items::equipment::CHEST;
                zombie.extra.equipment.set(chest, Some(stack));
                worn = zombie
                    .seen(None, w.items.expect("the item table"))
                    .visibility_percent("minecraft:iron_golem");
            }));
            worn
        };
        assert_eq!(hidden_from("minecraft:iron_golem"), 0.0);
        assert_eq!(hidden_from("minecraft:snow_golem"), 1.0);
    }

    /// A mod's visibility answer scales a mob target's range as a player's.
    #[test]
    #[ignore = "daily"]
    fn a_mods_visibility_scales_a_mobs_range_to_a_mob() {
        assert_ne!(golem_targets(10.0, |_| {}, Some(&HideZombies)), Some(true));
        assert_ne!(
            golem_targets(1.5, |_| {}, Some(&HideZombies)),
            Some(false),
            "the floor is 2 blocks"
        );
    }
}
