//! Observe the complete species invulnerability predicate once per living hit attempt.
use super::*;

impl Mob {
    pub(super) fn remember_accepted_hit(
        &mut self,
        level: &DamageLevel<'_>,
        source: &Damage,
        accepted: bool,
    ) {
        if accepted {
            self.death_canceled = false;
            self.accepted_hit = level.accepted_hit(crate::health::Hurting::Mob(self, source));
        }
    }
    /// WitherBoss refuses its friends after asking isInvulnerableTo, not at the caller: the
    /// causing entity's type against the level's `#wither_friends`.
    pub(super) fn attacker_allows_damage(&self, level: &DamageLevel<'_>, source: &Damage) -> bool {
        if self.species() != Species::Wither {
            return true;
        }
        let attacker = match (source.attacker_species, source.attacker) {
            (Some(species), _) => species::vanilla_id(species),
            (None, Some(Who::Player)) => "minecraft:player",
            (None, _) => return true,
        };
        !wither::shielded_from(level.tags(), self.species(), attacker)
    }

    /// `LivingEntity.isInvulnerableTo` for one hit attempt, with the overrides of the Warden
    /// (digging) and the Ghast (a reflected fireball), told to the invulnerability hook.
    pub(super) fn invulnerable_to_attempt(
        &self,
        level: &mut DamageLevel<'_>,
        source: &Damage,
        reflected: bool,
    ) -> bool {
        let bypasses = source.kind.bypasses_invulnerability();
        let flagged = self.is_invulnerable_to(source, level.attack());
        let digging =
            self.species() == Species::Warden && warden::digging_or_emerging(self) && !bypasses;
        // Ghasts check the raw flag even when a creative player caused the damage.
        let ghast_flagged = self.is_invulnerable() && !bypasses;
        // Ghast's override can short-circuit the base predicate. Its final answer is still
        // the one observation for this attempt, including a reflected fireball.
        let vanilla = digging
            || if self.species() == Species::Ghast && (ghast_flagged || reflected) {
                self.removed || ghast_flagged
            } else {
                self.removed
                    || flagged
                    || self.immune_by_type(source, level.tags())
                    // LivingEntity.isInvulnerableTo: then EnchantmentHelper.isImmuneToDamage.
                    || level.tags().is_some_and(|items| {
                        let attack = level.attack();
                        self.immune_by_enchantment(items, source, attack, level.random())
                    })
            };
        level.invulnerability_check(crate::health::Hurting::Mob(self, source), vanilla)
    }
}
