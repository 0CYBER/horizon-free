//! Who may hurt a mob: `LivingEntity.isInvulnerableTo`'s `Entity.isInvulnerableToBase` term,
//! and the dead-or-removed guard every damage hook runs after (`LivingIncomingDamageEvent`);
//! and what its enchantments make of a hit (`isImmuneToDamage`, `getDamageProtection`).
use super::{Damage, Mob, Species, Who, gear};
use crate::health::{Attack, NO_ATTACK};
use crate::items::Items;
use horizon_core::equipment_slot::EquipmentSlot;
use horizon_items::equipment::SLOT_NAMES;

impl Mob {
    /// `Ghast.isReflectedFireball`: the player must be the source's cause.
    /// Ordinarily that is the owner, but `/damage ... from` can name another.
    pub(super) fn reflected_fireball(&self, source: &Damage, attack: &Attack) -> bool {
        if self.species() != Species::Ghast || !attack.projectile_is_large_fireball {
            return false;
        }
        let entities = attack.mob_entities(source);
        entities.projectile && entities.causing == Some(Who::Player)
    }

    /// `Entity.isInvulnerableToBase`'s invulnerability term: `Invulnerable` or
    /// `invulnerable_time` left, which only #bypasses_invulnerability or a blow a creative
    /// player caused (`DamageSource.isCreativePlayer`) gets past.
    pub fn is_invulnerable_to(&self, source: &Damage, attack: &Attack) -> bool {
        self.is_invulnerable() && !attack.creative_player && !source.kind.bypasses_invulnerability()
    }
    /// `Entity.isInvulnerableToBase`'s type terms: fire for the fire immune, `#is_fall`
    /// for `#fall_damage_immune`.
    pub(super) fn immune_by_type(&self, source: &Damage, items: Option<&Items>) -> bool {
        (source.is_fire() && self.kind.flags.fire_immune)
            || (source.is_fall() && self.fall_immune(items))
    }
    /// `LivingEntity.isInvulnerableTo` and dead or removed, asked without an attacker. The
    /// guard every damage hook runs after (`LivingIncomingDamageEvent`).
    pub fn refuses_damage(&self, source: &Damage, items: Option<&Items>) -> bool {
        self.extra.client_side
            || !self.alive()
            || self.removed
            || self.is_invulnerable_to(source, &NO_ATTACK)
            || self.immune_by_type(source, items)
    }
}

/// `EquipmentSlotGroup.test`: whether an enchantment's slot group `group` covers `slot`.
/// `armor` is `EquipmentSlot.isArmor`: the humanoid pieces and an animal's body.
fn slot_group_covers(group: &str, slot: EquipmentSlot) -> bool {
    use EquipmentSlot as S;
    match group {
        "any" => true,
        "hand" => matches!(slot, S::MainHand | S::OffHand),
        "armor" => matches!(slot, S::Feet | S::Legs | S::Chest | S::Head | S::Body),
        _ => group == SLOT_NAMES[slot as usize],
    }
}

impl Mob {
    /// The enchantments on what the mob has in `slot` (`getItemBySlot(slot)`'s
    /// `minecraft:enchantments`): the hands' and armour's from `gear` over the kept stack,
    /// as `finalize::stored_stack` overlays them, the body's and saddle's from their stacks.
    fn slot_enchantment_levels(&self, slot: EquipmentSlot) -> &[(std::sync::Arc<str>, u32)] {
        let index = slot as usize;
        if index <= horizon_items::equipment::HEAD
            && let Some(levels) = gear::gear(self)
                .map(|g| &g.slots[super::finalize::gear_slot(index)])
                .filter(|levels| !levels.is_empty())
        {
            return levels;
        }
        self.extra
            .slot_stack(index)
            .map_or(&[], crate::items::ItemStack::enchantments)
    }

    /// `EnchantmentHelper.runIterationOnEquipment`: over `EquipmentSlot.VALUES`, each
    /// enchantment in a slot it works in (`Enchantment.matchingSlot`), with its level.
    fn working_enchantments<'a>(
        &'a self,
        enchantments: &'a crate::enchant::Enchantments,
    ) -> impl Iterator<Item = (&'a str, u32, &'a crate::enchant::Enchantment)> {
        EquipmentSlot::ALL.into_iter().flat_map(move |slot| {
            self.slot_enchantment_levels(slot)
                .iter()
                .filter_map(move |(id, level)| {
                    let def = enchantments.get(id)?;
                    def.slots
                        .iter()
                        .any(|group| slot_group_covers(group, slot))
                        .then_some((&**id, *level, def))
                })
        })
    }

    /// `Enchantment.damageContext`: the victim, the source and its entities, with ORIGIN the
    /// victim's position, so an effect gated on a location can hold.
    fn damage_context<'a>(
        &'a self,
        items: &'a crate::items::Items,
        source: &Damage,
        attack: &Attack,
    ) -> crate::enchant::EffectContext<'a> {
        let hurt = crate::health::mob_source(source, attack);
        let attacker = match source.attacker {
            Some(Who::Player) => Some("minecraft:player"),
            Some(Who::Mob(_)) => source.attacker_species.map(super::species::vanilla_id),
            None => None,
        };
        let is_direct = hurt.causing == hurt.direct;
        let projectile = attack
            .projectile_entity
            .filter(|_| hurt.direct != 0 && attack.projectile == Some(hurt.direct))
            .map(|(kind, _)| kind);
        crate::enchant::EffectContext {
            items: Some(items),
            damage_type: Some(hurt.damage_type),
            is_direct,
            this: Some(&self.kind.id),
            attacker,
            this_motion: Some((self.fall_distance, self.extra.fall_flying)),
            // The projectile that hit, or the attacker of a melee blow.
            direct_attacker: projectile.or(attacker.filter(|_| is_direct)),
            origin: Some([self.position.x, self.position.y, self.position.z]),
            ..Default::default()
        }
    }

    /// `EnchantmentHelper.getDamageProtection`: the `minecraft:damage_protection` effects of
    /// what the mob has on, run over one value from 0. As `Enchantment.modifyDamageProtection`
    /// has it, their requirements draw from the level's random and the effects from the mob's.
    pub(super) fn enchantment_protection(
        &mut self,
        items: &crate::items::Items,
        source: &Damage,
        attack: &Attack,
        level_random: &mut horizon_core::random::LevelRandom,
    ) -> f32 {
        const COMPONENT: &str = "minecraft:damage_protection";
        let mut random = self.random.clone();
        let mut context = None;
        let mut protection = 0.0;
        for (id, level, def) in self.working_enchantments(&items.enchantments) {
            if def.effects[COMPONENT].is_null() {
                continue;
            }
            let ctx = context.get_or_insert_with(|| self.damage_context(items, source, attack));
            protection = items.enchantments.modify_entity_value_with(
                id,
                level,
                COMPONENT,
                ctx,
                level_random,
                &mut random,
                protection,
            );
        }
        self.random = random;
        protection
    }

    /// `EnchantmentHelper.isImmuneToDamage`, the second term of `LivingEntity.isInvulnerableTo`:
    /// each worn enchantment asks `Enchantment.isImmuneToDamage`, whether one of its
    /// `minecraft:damage_immunity` effects' requirements hold for `source` (Frost Walker's
    /// `#burn_from_stepping` outside `#bypasses_invulnerability`: magma, a campfire). The first
    /// immune answer ends the asking, and with it the requirements' draws.
    pub fn immune_by_enchantment(
        &self,
        items: &crate::items::Items,
        source: &Damage,
        attack: &crate::health::Attack,
        random: &mut horizon_core::random::LegacyRandom,
    ) -> bool {
        let enchantments = &items.enchantments;
        let mut context = None;
        for (_, level, def) in self.working_enchantments(enchantments) {
            let Some(effects) = def.effects["minecraft:damage_immunity"].as_array() else {
                continue;
            };
            let ctx = context.get_or_insert_with(|| self.damage_context(items, source, attack));
            if effects.iter().any(|effect| {
                effect
                    .get("requirements")
                    .is_none_or(|r| enchantments.condition(r, level, ctx, random))
            }) {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::DamageKind;
    use std::sync::Arc;

    /// Vanilla's `frost_walker.json`, its `damage_immunity` effect and slots (the frosted-ice
    /// `location_changed` effect left out), and the two damage tags it reads.
    fn frost_walker_items() -> crate::items::Items {
        let frost_walker = serde_json::json!({
            "anvil_cost": 4,
            "description": {"translate": "enchantment.minecraft.frost_walker"},
            "effects": {"minecraft:damage_immunity": [{"effect": {}, "requirements": {
                "type": "minecraft:damage_source_properties",
                "predicate": {"tags": [
                    {"expected": true, "id": "#minecraft:burn_from_stepping"},
                    {"expected": false, "id": "#minecraft:bypasses_invulnerability"}
                ]}
            }}]},
            "max_cost": {"base": 25, "per_level_above_first": 10},
            "max_level": 2,
            "min_cost": {"base": 10, "per_level_above_first": 10},
            "slots": ["feet"],
            "supported_items": "#minecraft:enchantable/foot_armor",
            "weight": 2
        });
        let mut enchantments = crate::enchant::Enchantments::default()
            .with_entries([("minecraft:frost_walker", &frost_walker)])
            .unwrap()
            .unwrap();
        for (tag, types) in [
            (
                "minecraft:burn_from_stepping",
                &[
                    "minecraft:campfire",
                    "minecraft:hot_floor",
                    "minecraft:sulfur_cube_hot",
                ][..],
            ),
            (
                "minecraft:bypasses_invulnerability",
                &["minecraft:out_of_world", "minecraft:generic_kill"][..],
            ),
        ] {
            enchantments.damage_tags.insert(
                tag.to_owned(),
                types.iter().map(|t| (*t).to_owned()).collect(),
            );
        }
        let mut items = crate::items::Items::empty();
        items.enchantments = Arc::new(enchantments);
        items
    }

    fn zombie() -> Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:zombie".into();
        k.species = crate::mobs::Species::Zombie;
        Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0)
    }

    fn zombie_with_frost_walker(slot: usize) -> Mob {
        let mut m = zombie();
        let mut boots = crate::items::ItemStack::new("minecraft:iron_boots", 1);
        boots.data_mut().enchantments = vec![(Arc::from("minecraft:frost_walker"), 1)];
        crate::mobs::finalize::set_item_stack(&mut m, slot, boots);
        m
    }

    /// `LivingEntity.isInvulnerableTo`'s `EnchantmentHelper.isImmuneToDamage`: Frost Walker
    /// boots on the feet refuse magma and campfire damage, not other damage, and boots held
    /// in the hand (a slot Frost Walker doesn't work in) refuse nothing.
    #[test]
    fn frost_walker_on_the_feet_refuses_burn_from_stepping_damage() {
        use crate::mobs::finalize::{FEET, MAINHAND};
        let items = frost_walker_items();
        let mut level = crate::health::TestLevel::new(0);
        for kind in [DamageKind::HotFloor, DamageKind::Campfire] {
            let mut worn = zombie_with_frost_walker(FEET);
            let health = worn.health;
            assert!(
                !worn.damage(&mut level.level_with(&items), 1.0, Damage::of(kind)),
                "{kind:?} hurt the zombie"
            );
            assert_eq!(worn.health, health);
            let mut held = zombie_with_frost_walker(MAINHAND);
            assert!(held.damage(&mut level.level_with(&items), 1.0, Damage::of(kind)));
            assert!(held.health < health);
        }
        let mut worn = zombie_with_frost_walker(FEET);
        assert!(worn.damage(
            &mut level.level_with(&items),
            1.0,
            Damage::of(DamageKind::Cactus)
        ));
    }

    /// `EnchantmentHelper.getDamageProtection`: a data pack's `damage_protection` takes 4% a
    /// point off a hit on a mob, by its level, its slots and its requirements.
    #[test]
    fn a_data_pack_protection_takes_its_points_off_a_hit() {
        use crate::mobs::finalize::{CHEST, MAINHAND};
        let guard = serde_json::json!({
            "slots": ["armor"],
            "effects": {"minecraft:damage_protection": [{"effect": {
                "type": "minecraft:add",
                "value": {"type": "minecraft:linear", "base": 5, "per_level_above_first": 5}
            }}]}
        });
        let fire_guard = serde_json::json!({
            "slots": ["armor"],
            "effects": {"minecraft:damage_protection": [{
                "effect": {"type": "minecraft:add", "value": 10},
                "requirements": {
                    "type": "minecraft:damage_source_properties",
                    "predicate": {"tags": [{"expected": true, "id": "#minecraft:is_fire"}]}
                }
            }]}
        });
        let mut enchantments = crate::enchant::Enchantments::default()
            .with_entries([("test:guard", &guard), ("test:fire_guard", &fire_guard)])
            .unwrap()
            .unwrap();
        enchantments.damage_tags.insert(
            "minecraft:is_fire".to_owned(),
            std::iter::once("minecraft:on_fire".to_owned()).collect(),
        );
        let mut items = crate::items::Items::empty();
        items.enchantments = Arc::new(enchantments);
        let mut level = crate::health::TestLevel::new(0);
        for (slot, id, enchantment_level, kind, left) in [
            (CHEST, "test:guard", 1, DamageKind::Generic, 0.8),
            (CHEST, "test:guard", 2, DamageKind::Generic, 0.6),
            // Points past 20 count as 20.
            (CHEST, "test:guard", 9, DamageKind::Generic, 0.2),
            (MAINHAND, "test:guard", 1, DamageKind::Generic, 1.0),
            (CHEST, "test:fire_guard", 1, DamageKind::OnFire, 0.6),
            (CHEST, "test:fire_guard", 1, DamageKind::Generic, 1.0),
        ] {
            let mut mob = zombie();
            let mut stack = crate::items::ItemStack::new("minecraft:leather_chestplate", 1);
            stack.data_mut().enchantments = vec![(Arc::from(id), enchantment_level)];
            crate::mobs::finalize::set_item_stack(&mut mob, slot, stack);
            let health = mob.health;
            assert!(mob.damage(&mut level.level_with(&items), 1.0, Damage::of(kind)));
            let taken = health - mob.health;
            assert!(
                (taken - left).abs() < 1e-5,
                "{id} {enchantment_level} in slot {slot} against {kind:?} let {taken} through"
            );
        }
    }

    /// `Enchantment.damageContext`: a requirement can ask whether the mob glides and which
    /// projectile hit it, so its opposite does not hold by accident.
    #[test]
    fn protection_requirements_see_the_mobs_flight_and_the_projectile() {
        let guard = |requirements: serde_json::Value| {
            serde_json::json!({
                "slots": ["armor"],
                "effects": {"minecraft:damage_protection": [{
                    "effect": {"type": "minecraft:add", "value": 10},
                    "requirements": requirements
                }]}
            })
        };
        let grounded = serde_json::json!({
            "type": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:flags": {"is_flying": false}}
        });
        let by_arrow = serde_json::json!({
            "type": "minecraft:damage_source_properties",
            "predicate": {"direct_entity": {"minecraft:entity_type": "minecraft:arrow"}}
        });
        let not = |term: &serde_json::Value| {
            guard(serde_json::json!({"type": "minecraft:inverted", "term": term}))
        };
        let mut items = crate::items::Items::empty();
        items.enchantments = Arc::new(
            crate::enchant::Enchantments::default()
                .with_entries([
                    ("test:grounded", &guard(grounded.clone())),
                    ("test:not_grounded", &not(&grounded)),
                    ("test:by_arrow", &guard(by_arrow.clone())),
                    ("test:not_by_arrow", &not(&by_arrow)),
                ])
                .unwrap()
                .unwrap(),
        );
        let arrow = Attack {
            projectile: Some(7),
            projectile_entity: Some(("minecraft:arrow", [0.0; 3])),
            ..Attack::default()
        };
        let mut level = crate::health::TestLevel::new(0);
        for (id, kind, left) in [
            ("test:grounded", DamageKind::Generic, 0.6),
            ("test:not_grounded", DamageKind::Generic, 1.0),
            ("test:by_arrow", DamageKind::Arrow, 0.6),
            ("test:not_by_arrow", DamageKind::Arrow, 1.0),
            // This source has no direct entity, even while the arrow is known.
            ("test:by_arrow", DamageKind::Generic, 1.0),
            ("test:not_by_arrow", DamageKind::Generic, 0.6),
        ] {
            let mut mob = zombie();
            let mut stack = crate::items::ItemStack::new("minecraft:stick", 1);
            stack.data_mut().enchantments = vec![(Arc::from(id), 1)];
            crate::mobs::finalize::set_item_stack(&mut mob, crate::mobs::finalize::CHEST, stack);
            let health = mob.health;
            let mut level = level.level_with(&items).attacked_by(&arrow);
            assert!(mob.damage(&mut level, 1.0, Damage::of(kind)));
            let taken = health - mob.health;
            assert!(
                (taken - left).abs() < 1e-5,
                "{id} against {kind:?} let {taken} through"
            );
        }
    }

    /// A hit that skips the enchantment step (`#bypasses_effects`, `#bypasses_enchantments`)
    /// skips what a hook adds to that step too.
    #[test]
    fn a_hooks_enchantment_reduction_needs_the_enchantment_step() {
        use horizon_world::living_damage::{Reduction, ReductionChange};
        let hooks = crate::health::DamageHooks {
            incoming: Some(|_, _, _, container| {
                container
                    .add_reduction_modifier(Reduction::Enchantments, ReductionChange::Add(0.4));
                false
            }),
            ..crate::health::DamageHooks::NONE
        };
        let mut level = crate::health::TestLevel::with_hooks(0, hooks);
        for (kind, left) in [
            (DamageKind::Generic, 0.6),
            (DamageKind::Starve, 1.0),
            (DamageKind::SonicBoom, 1.0),
        ] {
            let mut mob = zombie();
            let health = mob.health;
            assert!(mob.damage(&mut level.level(), 1.0, Damage::of(kind)));
            let taken = health - mob.health;
            assert!((taken - left).abs() < 1e-5, "{kind:?} let {taken} through");
        }
    }
}
