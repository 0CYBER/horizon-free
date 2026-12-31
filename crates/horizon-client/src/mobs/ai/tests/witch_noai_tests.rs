use super::*;
use std::sync::Arc;

/// Vanilla 26.3: `LivingEntity.tick` calls `aiStep` whether or not the
/// mob has AI, and `Witch.aiStep` picks a potion (fire resistance while
/// it burns) before `super.aiStep()`. A burning NoAI witch drinks it
/// (#16909's sweep: vanilla holds the potion, Horizon held nothing).
#[test]
#[ignore = "daily"]
fn a_burning_noai_witch_still_drinks_fire_resistance() {
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        let kind = Arc::new(types.types["minecraft:witch"].clone());
        let mut mob = Mob::new(1, kind, Vec3::new(16.5, 101.0, 16.5), 0.0);
        mob.no_ai = true;
        mob.no_gravity = true;
        mob.persistent = true;
        mob.fire_ticks = 300;
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let drank = (1..=200).find(|_| {
            tick(&mut mob, w, &mut test_level.level(), &mut events);
            mob.has_effect("minecraft:fire_resistance")
        });
        assert!(
            drank.is_some(),
            "a burning NoAI witch had no fire resistance after 200 ticks"
        );
    });
    if !ran {
        eprintln!("Prepared mob data unavailable; witch NoAI coverage did not run");
    }
}
