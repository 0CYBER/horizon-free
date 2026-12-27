use super::*;

/// `Drowned.isPushedByFluid`: a drowned answers `!isSwimming()`, so the current
/// of a stream pushes a drowned walking its bottom and leaves one swimming after
/// its target alone, where every land mob feels it.
#[test]
fn a_swimming_drowned_is_not_pushed_by_the_current() {
    use crate::mobs::Species;
    let mob = |species| {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0)
    };
    // Drowned.updateSwimming keeps `isSwimming` on `extra.flag`.
    let mut swimming = mob(Species::Drowned);
    swimming.extra.flag = true;
    assert!(
        !swimming.pushed_by_fluid(),
        "a swimming drowned holds still"
    );
    swimming.extra.flag = false;
    assert!(swimming.pushed_by_fluid(), "one on the bottom is pushed");
    // The water mobs answer false either way.
    for quiet in [
        Species::Cod,
        Species::Squid,
        Species::Turtle,
        Species::Nautilus,
    ] {
        assert!(!mob(quiet).pushed_by_fluid(), "{quiet:?}");
    }
    // A land mob is pushed.
    assert!(mob(Species::Zombie).pushed_by_fluid());
}

/// `Entity.getFluidInteractionBox` with `AbstractBoat.modifyPassengerFluidInteractionBox`:
/// a drowned sitting in a boat on a lake, its legs below the water's surface,
/// isn't in the water (so it burns in daylight), while the same drowned
/// without the boat, in a boat that sank, or with a boat it has since left, is.
/// A boat reaching above its head keeps all fluids off it.
#[test]
#[ignore = "daily"]
fn a_mob_in_a_boat_on_water_is_not_in_the_water() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let water = registry.default_state("minecraft:water").unwrap();
        for x in 0..=4 {
            for z in 0..=4 {
                // Sources up to y 3: the surface is at 3 + 8/9.
                for y in 1..=3 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
    };
    let boat = |under_water, max_y| crate::motion::RiddenBoat { under_water, max_y };
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:drowned"].clone());
        let wet = |mount: Option<u32>, ridden: Option<crate::motion::RiddenBoat>| {
            let mut m = Mob::new(1, kind.clone(), Vec3::new(2.5, 3.5, 2.5), 0.0);
            m.extra.mount = mount;
            m.fluids.boat = ridden.map(|b| (7, b));
            m.update_fluids(w, &mut Vec::new());
            (m.fluids.in_water, m.fluids.water)
        };
        assert!(
            wet(None, None).0,
            "its legs are in the water without a boat"
        );
        assert_eq!(
            wet(Some(7), Some(boat(false, 3.95))),
            (false, 0.0),
            "a boat afloat keeps only what is above its top, clear of the water"
        );
        assert_eq!(
            wet(Some(7), Some(boat(false, 6.0))),
            (false, 0.0),
            "a boat reaching above its head keeps all of it out"
        );
        assert!(
            wet(Some(7), Some(boat(true, 3.95))).0,
            "a boat under water shelters nothing"
        );
        assert!(
            wet(None, Some(boat(false, 3.95))).0,
            "a boat it no longer rides shelters nothing"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `Strider.checkFallDamage`: in lava the fall is reset before the base runs, so
/// a strider that drops into a lava sea lands with no damage and no dust — and
/// walks out owing nothing — while a pig in the same lava takes the fall, and a
/// strider landing on stone takes it too.
#[test]
#[ignore = "daily"]
fn a_strider_landing_in_lava_takes_no_fall_damage() {
    use std::sync::Arc;
    // A stone floor with a lava pool on it: the mob stands at y = 1.
    let landed = |id: &str, lava: bool| -> (f32, f64, bool) {
        let mut out = None;
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            move |world, registry| {
                let stone = registry.default_state("minecraft:stone").unwrap();
                let lava_state = registry.default_state("minecraft:lava").unwrap();
                for cx in -1..1 {
                    for cz in -1..1 {
                        world
                            .chunks
                            .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                    }
                }
                for x in -4..4 {
                    for z in -4..4 {
                        world.set(x, 1, z, stone).unwrap();
                    }
                }
                if lava {
                    for x in -4..4 {
                        for z in -4..4 {
                            for y in 2..=4 {
                                world.set(x, y, z, lava_state).unwrap();
                            }
                        }
                    }
                }
            },
            |w, types| {
                let kind = Arc::new(types.types[id].clone());
                let mut m = Mob::new(1, kind, Vec3::new(0.5, 2.0, 0.5), 0.0);
                m.on_ground = true;
                m.update_fluids(w, &mut Vec::new());
                assert_eq!(m.fluids.in_lava, lava);
                // Lava halves the fall before the safe distance of three is subtracted.
                m.fall_distance = 12.0;
                let start = m.health;
                let mut events = Vec::new();
                m.check_fall_damage(
                    w,
                    &mut crate::health::TestLevel::new(0).level(),
                    Vec3::ZERO,
                    &mut events,
                );
                let dust = events
                    .iter()
                    .any(|e| matches!(e, MobEvent::LandingDust { .. }));
                out = Some((start - m.health, m.fall_distance, dust));
            },
        );
        assert!(ran, "vanilla data is missing");
        out.unwrap()
    };
    let (strider_lava, rest, dust) = landed("minecraft:strider", true);
    assert_eq!(strider_lava, 0.0, "a strider in lava takes no fall damage");
    assert_eq!(rest, 0.0, "and its fall is reset");
    assert!(!dust, "and no dust is sent up");
    let (pig_lava, _, _) = landed("minecraft:pig", true);
    assert_eq!(pig_lava, 3.0, "a pig in the same lava takes the fall");
    let (strider_stone, _, _) = landed("minecraft:strider", false);
    assert_eq!(
        strider_stone, 9.0,
        "a strider landing on stone takes it too"
    );
}
