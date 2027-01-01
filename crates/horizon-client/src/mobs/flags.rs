/// Per-type behaviour switches derived from vanilla classes and tags.
#[derive(Clone, Copy, Debug, Default)]
pub struct Flags {
    /// WaterAnimal / fish: not affected by fluid physics (swims with its own control).
    pub aquatic_swimmer: bool,
    /// EntityTypeTags.FALL_DAMAGE_IMMUNE, resolved at load. A mod's type also
    /// has its template's answer.
    pub fall_immune: bool,
    /// FlyingMob-style travel (ghast, phantom): travelFlying without gravity.
    pub flying: bool,
    /// Spiders: onClimbable while colliding horizontally.
    pub climber: bool,
    /// Striders stand on lava.
    pub lava_walker: bool,
    /// EntityTypeTags.POWDER_SNOW_WALKABLE_MOBS, resolved at load.
    pub powder_snow_walkable: bool,
    /// EntityTypeTags.NO_ANGER_FROM_WIND_CHARGE, resolved at load: a wind
    /// charge's hit does not name its shooter as the mob's attacker.
    pub no_anger_from_wind_charge: bool,
    /// EntityTypeTags.CANNOT_BE_DISMOUNTED_BY_ITEM_USAGE, resolved at load:
    /// a kinetic spear's stab does not dismount this type (the struck
    /// passenger stays on its vehicle; damage and knockback still apply).
    pub cannot_be_dismounted_by_item_usage: bool,
    /// LivingEntity.omnidirectionalAirMover (bees and parrots).
    pub omnidirectional: bool,
    pub fire_immune: bool,
    pub undead: bool,
    pub breathes_water: bool,
    /// Drowns out of water (fish, squid, dolphins after their air runs out).
    pub needs_water: bool,
    /// Hurt by water (endermen, blazes, striders out of lava, snow golems).
    pub water_sensitive: bool,
    pub animal: bool,
    /// `!EntityType.isAllowedInPeaceful`: false by default so `Flags::default()`
    /// allows Peaceful; set from the species table or a content declaration's
    /// `allowed_in_peaceful`.
    pub not_allowed_in_peaceful: bool,
    /// A content type can replace its template's `isPushable` with a constant.
    pub is_pushable: Option<bool>,
    /// Empty `doPush`. The mob still checks for cramming and can be pushed by others.
    pub skip_do_push: bool,
}

impl Flags {
    /// Applies the content type's overrides from its `entity-types.json` row.
    pub(super) fn apply_overrides(&mut self, row: &serde_json::Value) {
        self.is_pushable = row["is_pushable"].as_bool();
        self.skip_do_push = row["do_push"].as_bool() == Some(false);
        if let Some(allowed) = row["allowed_in_peaceful"].as_bool() {
            self.not_allowed_in_peaceful = !allowed;
        }
    }
}

impl super::MobType {
    /// `EntityType.isAllowedInPeaceful`: the registered flag for this type.
    pub fn allowed_in_peaceful(&self) -> bool {
        !self.flags.not_allowed_in_peaceful
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Mob, Species, ai, sensor_scan_tests};
    use horizon_core::geometry::Vec3;

    #[test]
    fn check_despawn_honors_registered_peaceful_flag_over_species() {
        let mut evil_pig_kind = (*sensor_scan_tests::kind()).clone();
        evil_pig_kind.species = Species::Pig;
        evil_pig_kind.flags.not_allowed_in_peaceful = true;
        let mut evil_pig = Mob::new(1, std::sync::Arc::new(evil_pig_kind), Vec3::ZERO, 0.0);
        evil_pig.persistent = true;
        evil_pig.no_ai = true;
        assert!(
            !ai::check_despawn_at(&mut evil_pig, true, None),
            "disallowed persistent/NoAI mob must despawn in Peaceful"
        );
        let mut friendly_zombie_kind = (*sensor_scan_tests::kind()).clone();
        friendly_zombie_kind.species = Species::Zombie;
        friendly_zombie_kind.flags.not_allowed_in_peaceful = false;
        let mut friendly_zombie = Mob::new(
            2,
            std::sync::Arc::new(friendly_zombie_kind),
            Vec3::ZERO,
            0.0,
        );
        assert!(
            ai::check_despawn_at(&mut friendly_zombie, true, None),
            "allowed_in_peaceful override must keep mob alive in Peaceful"
        );
    }
}
