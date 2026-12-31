use super::*;

/// A ridden mount uses the controlling player's known movement for the
/// powder-snow roll, even when the mount's own delta is zero.
#[test]
#[ignore = "daily"]
fn a_controlled_mount_uses_its_riders_known_movement() {
    let seed = (0..1000)
        .find(|seed| {
            let mut random = horizon_core::random::LegacyRandom::new(*seed);
            random.next_boolean()
        })
        .unwrap();
    let player_movement = Vec3::new(0.2, 0.0, 0.0);
    let mut expected_random = horizon_core::random::LegacyRandom::new(seed);
    let expected = powder_snow_particle_velocity(player_movement, &mut expected_random).unwrap();

    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            for cx in -1..1 {
                for cz in -1..1 {
                    world.chunks.insert(
                        (cx, cz),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                    );
                }
            }
            world
                .set(
                    0,
                    64,
                    0,
                    registry.default_state("minecraft:powder_snow").unwrap(),
                )
                .unwrap();
        },
        |w, types| {
            let mut w = w.clone();
            w.controlling_player_movement = Some(player_movement);
            let kind = std::sync::Arc::new(types.types["minecraft:horse"].clone());
            let mut horse = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            horse.extra.set_saddled(true);
            horse.rider = Some(crate::mobs::equine::Rider::default());
            let mut level = crate::health::TestLevel::new(seed);
            let mut events = Vec::new();

            effects_from_blocks(&mut horse, &w, &mut level.level(), &mut events);

            assert!(events.iter().any(|event| matches!(
                event,
                MobEvent::PowderSnowParticle { velocity, .. } if *velocity == expected
            )));
        },
    );
    assert!(ran, "the vanilla test resources must be available");
}
