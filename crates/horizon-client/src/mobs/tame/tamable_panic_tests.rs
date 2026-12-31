use super::*;
use crate::mobs::world::with_built_test_world;
use crate::mobs::{Damage, DamageKind};
use std::sync::Arc;

/// Whether the mob's `TamePanic` starts after `damage`, or `None` when
/// the extracted data is missing.
fn panics(name: &str, setup: fn(&mut Mob), damage: DamageKind) -> Option<bool> {
    let mut outcome = None;
    let ran = with_built_test_world(
        &[],
        |world, registry| {
            for x in -2..=1 {
                for z in -2..=1 {
                    world
                        .chunks
                        .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -8..=8 {
                for z in -8..=8 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |w, types| {
            let kind = Arc::new(types.types[name].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            setup(&mut m);
            m.on_ground = true;
            m.last_damage = Some((Damage::of(damage), i64::from(m.age)));
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            let mut cx = Cx {
                w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goals = std::mem::take(&mut m.ai.goals);
            goals.tick(&mut m, &mut cx);
            outcome = Some(goals.is_running("TamePanic"));
            m.ai.goals = goals;
        },
    );
    ran.then_some(outcome).flatten()
}

/// `TamableAnimal.TamableAnimalPanicGoal` is built with a damage tag: a
/// cat's and a parrot's take the default `#panic_causes` (any damage that
/// makes a mob panic), a wolf's `#panic_environmental_causes` (fire,
/// freezing, cactus, lightning, lava...).
#[test]
#[ignore = "daily"]
fn tamable_animals_panic_from_the_damage_they_fear() {
    // Needs the extracted mob data (`with_built_test_world`); CI has none.
    let (Some(cat), Some(frozen), Some(hit)) = (
        panics("minecraft:cat", register_cat, DamageKind::PlayerAttack),
        panics("minecraft:wolf", register, DamageKind::Freeze),
        panics("minecraft:wolf", register, DamageKind::PlayerAttack),
    ) else {
        eprintln!("skipped: no extracted mob data");
        return;
    };
    assert!(cat, "a cat hit by a player runs");
    assert!(frozen, "a freezing wolf runs");
    assert!(!hit, "a wolf hit by a player does not panic");
}
