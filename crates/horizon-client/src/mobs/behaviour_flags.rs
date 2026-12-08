//! Per-mob behaviour switches a mod sets through the host (`entity_set_targetable`,
//! `entity_set_leashable`, `mob_set_navigation_ticks`, `entity_set_tracking_range`,
//! `entity_set_activation_range`). They are Horizon's own, vanilla has none of them, and they
//! are transient: nothing here is saved with the mob, so a mod sets them again when the mob loads.

/// What a mod switched on one mob. The default is vanilla's behaviour.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BehaviourFlags {
    /// Other mobs' target selection skips this mob (`entity_set_targetable(false)`).
    pub untargetable: bool,
    /// A player's lead is refused for this mob (`entity_set_leashable(false)`), whatever
    /// `Mob.canBeLeashed` would say.
    pub unleashable: bool,
    /// A `NoAI` mob still runs its navigation and move control and travels
    /// (`mob_set_navigation_ticks`).
    pub navigation_ticks: bool,
    /// Entity tracking range in blocks, replacing the type's (`entity_set_tracking_range`).
    pub tracking_range: Option<f64>,
    /// The distance, in blocks, within which the mob keeps its full AI under dynamic activation
    /// of brain (`entity_set_activation_range`), replacing the setting's start distance.
    pub activation_range: Option<f64>,
}

/// Whether a range a mod hands in can be used: finite and not negative.
pub fn range_accepted(blocks: f64) -> bool {
    blocks.is_finite() && blocks >= 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_is_vanilla() {
        let f = BehaviourFlags::default();
        assert!(!f.untargetable && !f.unleashable && !f.navigation_ticks);
        assert_eq!((f.tracking_range, f.activation_range), (None, None));
    }

    /// A data-free mob of `species`, as the dolphin's target tests make one.
    fn mob(id: u32, species: crate::mobs::Species, name: &str) -> crate::mobs::Mob {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = std::sync::Arc::make_mut(&mut kind);
        k.id = name.into();
        k.species = species;
        crate::mobs::Mob::new(id, kind, horizon_core::geometry::Vec3::ZERO, 0.0)
    }

    /// An untargetable mob is spared as a target by every other mob (`spares_target`, the rule
    /// `valid_target`, the hurt-by goal and a target's `canContinueToUse` ask), and a
    /// targetable one is not.
    #[test]
    #[ignore = "daily"]
    fn an_untargetable_mob_is_spared_as_a_target() {
        use crate::mobs::{Species, Who};
        let items = crate::items::Items::empty();
        let mut prey = mob(7, Species::Pig, "minecraft:pig");
        let hunter = mob(8, Species::Zombie, "minecraft:zombie");
        let seen = prey.seen(None, &items);
        assert!(seen.targetable, "a mob is targetable by default");
        prey.behaviour.untargetable = true;
        let hidden = prey.seen(None, &items);
        assert!(!hidden.targetable);
        let ran = crate::mobs::world::with_test_world(&[seen], |w, _| {
            assert!(!hunter.spares_target(w, Who::Mob(7)));
        });
        assert!(ran, "vanilla data is missing");
        let ran = crate::mobs::world::with_test_world(&[hidden], |w, _| {
            assert!(hunter.spares_target(w, Who::Mob(7)));
            assert!(
                !hunter.spares_target(w, Who::Mob(99)),
                "an unseen mob is not spared"
            );
        });
        assert!(ran, "vanilla data is missing");
    }

    /// A lead a mod refused is refused whatever the species says, and allowing it again gives
    /// vanilla's answer back: a calm pig takes a lead, a villager never does.
    #[test]
    #[ignore = "daily"]
    fn a_lead_a_mod_refused_is_refused_and_allowing_it_restores_the_species_rule() {
        use crate::mobs::{Species, leash::can_be_leashed};
        let mut pig = mob(1, Species::Pig, "minecraft:pig");
        let mut villager = mob(2, Species::Villager, "minecraft:villager");
        assert!(can_be_leashed(&pig));
        assert!(!can_be_leashed(&villager));
        pig.behaviour.unleashable = true;
        villager.behaviour.unleashable = true;
        assert!(!can_be_leashed(&pig));
        assert!(!can_be_leashed(&villager));
        pig.behaviour.unleashable = false;
        villager.behaviour.unleashable = false;
        assert!(can_be_leashed(&pig));
        assert!(!can_be_leashed(&villager), "allowing is not forcing");
    }

    #[test]
    fn a_range_is_finite_and_not_negative() {
        for ok in [0.0, 1.5, 4096.0] {
            assert!(range_accepted(ok), "{ok}");
        }
        for bad in [-0.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!range_accepted(bad), "{bad}");
        }
    }
}
