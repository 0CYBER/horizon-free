//! `LivingEntity.resolveMobResponsibleForDamage` skips `setLastHurtByMob` for
//! a `wind_charge` hit on a mob in `#no_anger_from_wind_charge`, so its
//! `HurtByTargetGoal` never turns it on the shooter; the player credit
//! (`resolvePlayerResponsibleForDamage`) has no such clause.
use crate::health::TestLevel;
use crate::mobs::world::with_test_world;
use crate::mobs::{Damage, DamageKind, Mob, Species, Who};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

const BREEZE: u32 = 9;

fn charge(owner: Who) -> Damage {
    Damage {
        kind: DamageKind::WindCharge,
        attacker: Some(owner),
        from: Some([3.5, 64.0, 0.5]),
        attacker_species: (owner == Who::Mob(BREEZE)).then_some(Species::Breeze),
        direct: false,
        direct_on_fire: false,
    }
}

/// A player's and a breeze's wind charge hit each mob of the vanilla tag and
/// two that are not in it: only the latter blame the shooter, and the
/// player's hit still credits the player either way.
#[test]
#[ignore = "daily"]
fn a_wind_charge_angers_no_mob_in_no_anger_from_wind_charge() {
    let tagged = [
        "minecraft:breeze",
        "minecraft:skeleton",
        "minecraft:bogged",
        "minecraft:stray",
        "minecraft:zombie",
        "minecraft:husk",
        "minecraft:spider",
        "minecraft:cave_spider",
        "minecraft:slime",
    ];
    let untagged = ["minecraft:creeper", "minecraft:drowned"];
    let mut outcomes = Vec::new();
    let ran = with_test_world(&[], |_, types| {
        for id in tagged.iter().chain(&untagged) {
            for owner in [Who::Player, Who::Mob(BREEZE)] {
                // `Breeze.isInvulnerableTo`: its own kind's charges.
                if *id == "minecraft:breeze" && owner == Who::Mob(BREEZE) {
                    continue;
                }
                let mut m = Mob::new(
                    2,
                    Arc::new(types.types[*id].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                m.age = 100;
                let mut test_level = TestLevel::new(0);
                let hurt = m.damage(&mut test_level.level(), 1.0, charge(owner));
                outcomes.push((
                    *id,
                    owner,
                    hurt,
                    m.ai.last_hurt_by,
                    m.ai.last_hurt_by_player,
                ));
            }
        }
    });
    if !ran {
        return;
    }
    for (id, owner, hurt, by, player_credit) in outcomes {
        assert!(hurt, "{id} takes the charge from {owner:?}");
        let expected = (!tagged.contains(&id)).then_some(owner);
        assert_eq!(by, expected, "{id} hit by {owner:?}'s charge");
        let credit = if owner == Who::Player { 100 } else { 0 };
        assert_eq!(player_credit, credit, "{id}'s player credit from {owner:?}");
    }
}
