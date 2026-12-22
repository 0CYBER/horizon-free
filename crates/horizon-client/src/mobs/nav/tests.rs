use super::*;
#[test]
#[ignore = "daily"]
fn surface_search_uses_the_world_build_range() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    assert!(crate::mobs::world::with_resource_test_world(
        &root,
        &[],
        true,
        true,
        |world, _| world.shape = crate::chunk::LevelShape::new(0, 128, 128, true, false).unwrap(),
        |world, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
            let mob = Mob::new(1, kind, Vec3::ZERO, 0.0);
            assert_eq!(
                mob.surface_position(world, [0, 2_000_000_000, 0]),
                [0, 2_000_000_001, 0]
            );
            assert_eq!(
                mob.surface_position(world, [0, -2_000_000_000, 0]),
                [0, 128, 0]
            );
            assert_eq!(mob.surface_position(world, [0, 127, 0]), [0, 128, 0]);
            assert_eq!(mob.surface_position(world, [0, 0, 0]), [0, 128, 0]);
        },
    ));
}

#[test]
#[ignore = "daily"]
fn surface_search_from_above_keeps_the_top_nonsolid_block() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    assert!(crate::mobs::world::with_resource_test_world(
        &root,
        &[],
        true,
        true,
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            world
                .set(
                    0,
                    319,
                    0,
                    registry.default_state("minecraft:torch").unwrap(),
                )
                .unwrap();
        },
        |world, types| {
            let mob = Mob::new(
                1,
                std::sync::Arc::new(types.types["minecraft:zombie"].clone()),
                Vec3::ZERO,
                0.0,
            );
            assert_eq!(mob.surface_position(world, [0, 321, 0]), [0, 320, 0]);
            assert_eq!(mob.surface_position(world, [0, 319, 0]), [0, 319, 0]);
        },
    ));
}

/// `Frog.FrogPathNavigation.prefersShallowSwimming` has to reach the path
/// finder, or the shallow-water malus never applies to a frog.
#[test]
fn the_amphibious_navigation_keeps_its_shallow_preference() {
    let mut nav = Navigation::default();
    assert!(
        matches!(nav.evaluator(), Evaluator::Walk),
        "ground by default"
    );
    nav.kind = NavKind::Amphibious {
        prefers_shallow: true,
    };
    assert!(matches!(
        nav.evaluator(),
        Evaluator::Amphibious {
            prefers_shallow: true
        }
    ));
    nav.kind = NavKind::Amphibious {
        prefers_shallow: false,
    };
    assert!(matches!(
        nav.evaluator(),
        Evaluator::Amphibious {
            prefers_shallow: false
        }
    ));
}

/// `Creeper.getMaxFallDistance` replaces the shared
/// `health - a third` formula with its own `health - 1`: a creeper
/// chasing something drops 22 blocks at full health and 6 at four,
/// where the shared formula would have given 3.
#[test]
#[ignore = "daily"]
fn a_creeper_falls_by_its_own_health_while_it_has_a_target() {
    // Skipped without the extracted vanilla data (CI's verify has none).
    crate::mobs::world::with_test_world(&[], |_, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:creeper"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        assert_eq!(m.max_fall_distance(2), 3, "no target");
        m.ai.target = Some(crate::mobs::Who::Player);
        m.health = 20.0;
        assert_eq!(m.max_fall_distance(2), 22, "full health, has a target");
        m.health = 4.0;
        assert_eq!(m.max_fall_distance(2), 6, "hurt, has a target");
    });
}

/// `Mob.getMaxFallDistance` takes `(3 - difficulty) * 4` off the drop a
/// chasing mob accepts: a full-health 20 HP zombie keeps
/// `(int)(20 - 6.6) = 13`, so it drops 4 blocks on Peaceful, 8 on Easy,
/// 12 on Normal and 16 on Hard (#20715). Without a target the drop is 3
/// on every difficulty.
#[test]
fn a_chasing_mob_drops_further_on_a_harder_difficulty() {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = std::sync::Arc::make_mut(&mut kind);
    k.species = crate::mobs::Species::Zombie;
    k.max_health = 20.0;
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    m.attrs.max_health = 20.0;
    m.health = 20.0;
    for difficulty in 0..=3 {
        assert_eq!(m.max_fall_distance(difficulty), 3, "no target");
    }
    m.ai.target = Some(crate::mobs::Who::Player);
    let drops: Vec<i32> = (0..=3).map(|d| m.max_fall_distance(d)).collect();
    assert_eq!(drops, [4, 8, 12, 16]);
    let catalog = std::sync::Arc::new(
        horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [],
            "entities": {}
        }))
        .unwrap(),
    );
    assert_eq!(m.path_mob(&catalog, 3).max_fall_distance, 16);
}

/// `GroundPathNavigation.canUpdatePath`: `onGround() || isInLiquid() ||
/// isPassenger()`. A pig riding a vehicle - a chicken jockey, a husk on a
/// camel, a piglin on a hoglin - can still ask for a path and follow it.
#[test]
fn a_mob_riding_a_vehicle_keeps_its_ground_navigation() {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    std::sync::Arc::make_mut(&mut kind).species = crate::mobs::Species::Pig;
    let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
    m.on_ground = true;
    assert!(m.can_update_path(), "standing on the ground");
    m.on_ground = false;
    assert!(
        !m.can_update_path(),
        "in the air with no vehicle: no path is made or followed"
    );
    m.extra.mount = Some(7);
    assert!(m.can_update_path(), "riding a vehicle: isPassenger()");
    m.extra.mount = None;
    m.fluids.in_water = true;
    assert!(m.can_update_path(), "in a liquid");
}
