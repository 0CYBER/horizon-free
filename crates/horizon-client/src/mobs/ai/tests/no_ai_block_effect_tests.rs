use super::*;

/// `LivingEntity.aiStep` runs `applyEffectsFromBlocks` without AI too (only
/// `serverAiStep` and `travel` are skipped): a NoAI pig in a bubble column over soul
/// sand takes the column's 0.06 lift but does not move with it this tick (vanilla
/// 26.3: Motion y 0.06, Pos unchanged).
#[test]
#[ignore = "daily"]
fn a_no_ai_mob_in_a_bubble_column_takes_its_lift_without_moving() {
    let mut out = None;
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let mut lift = registry
            .state(registry.default_state("minecraft:bubble_column").unwrap())
            .unwrap()
            .clone();
        lift.properties.insert("drag".into(), "false".into());
        let lift = registry.resolve(&lift).unwrap();
        world
            .set(
                1,
                63,
                1,
                registry.default_state("minecraft:soul_sand").unwrap(),
            )
            .unwrap();
        for y in 64..=68 {
            world.set(1, y, 1, lift).unwrap();
        }
    };
    crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
        let at = Vec3::new(1.5, 65.0, 1.5);
        let mut m = Mob::new(1, kind, at, 0.0);
        m.no_ai = true;
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        tick(&mut m, w, level, &mut Vec::new());
        out = Some((m.position, m.velocity));
    });
    let Some((position, velocity)) = out else {
        return;
    };
    assert_eq!(position, Vec3::new(1.5, 65.0, 1.5), "no travel, no move");
    assert!(
        (velocity.y - 0.06).abs() < 1.0e-9,
        "the column's lift: {}",
        velocity.y
    );
}

/// `Entity.isAffectedByBlocks` is false with `noPhysics`: a NoAI mob a mod set to no
/// physics takes no lift from the column and sends no bubbles.
#[test]
#[ignore = "daily"]
fn a_no_ai_mob_without_physics_takes_no_column_effects() {
    let mut out = None;
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let lift = registry.default_state("minecraft:bubble_column").unwrap();
        world
            .set(
                1,
                63,
                1,
                registry.default_state("minecraft:magma_block").unwrap(),
            )
            .unwrap();
        for y in 64..=68 {
            world.set(1, y, 1, lift).unwrap();
        }
    };
    crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(1.5, 68.5, 1.5), 0.0);
        m.no_ai = true;
        m.no_physics = true;
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut events = Vec::new();
        tick(&mut m, w, level, &mut events);
        let bubbles = events
            .iter()
            .filter(|e| matches!(e, MobEvent::BubbleColumnParticles { .. }))
            .count();
        out = Some((m.velocity, bubbles));
    });
    let Some((velocity, bubbles)) = out else {
        return;
    };
    assert_eq!(velocity, Vec3::ZERO, "no lift or drag");
    assert_eq!(bubbles, 0, "no bubbles");
}
