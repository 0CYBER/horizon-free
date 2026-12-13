/// Per-type behaviour switches derived from vanilla classes and tags.
#[derive(Clone, Copy, Debug, Default)]
pub struct Flags {
    /// WaterAnimal / fish: not affected by fluid physics (swims with its own control).
    pub aquatic_swimmer: bool,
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
}
