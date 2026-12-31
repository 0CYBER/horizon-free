use super::*;

/// A mob of `kind` in a pool, its eyes under, after `ticks` base ticks.
fn air_after(kind: &str, air: i32, ticks: u32) -> Option<i32> {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let water = registry.default_state("minecraft:water").unwrap();
        for x in 0..=4 {
            for z in 0..=4 {
                for y in 0..=8 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
    };
    let mut out = None;
    crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let kind = std::sync::Arc::new(types.types[kind].clone());
        let mut m = Mob::new(1, kind, Vec3::new(2.5, 3.0, 2.5), 0.0);
        m.air = air;
        let mut events = Vec::new();
        let mut test_level = crate::health::TestLevel::new(0);
        for _ in 0..ticks {
            base_tick(&mut m, w, &mut test_level.level(), &mut events);
        }
        out = Some(m.air);
    });
    out
}

/// `LivingEntity.canBreatheUnderwater` on the drown path: the
/// `can_breathe_under_water` tag (a guardian and a copper golem are in it, an
/// iron golem is not), with the baby happy ghast and the sulfur cube holding a
/// block on top of it and the golem's own `decreaseAirSupply` holding its air.
/// 300 ticks take the air from 300 to 0 and 20 more deal the drown's 2.
#[test]
#[ignore = "daily"]
fn the_types_the_jar_lists_breathe_under_water() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let water = registry.default_state("minecraft:water").unwrap();
        for x in 0..=4 {
            for z in 0..=4 {
                for y in 0..=8 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
    };
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let drowned = |id: &str, baby: bool, body: Option<&str>| {
            let kind = std::sync::Arc::new(types.types[id].clone());
            let mut m = Mob::new(1, kind, Vec3::new(2.5, 3.0, 2.5), 0.0);
            if baby {
                m.extra.age = -24000;
            }
            m.extra.set_body(body.map(Into::into));
            let start = m.health;
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            for _ in 0..320 {
                base_tick(&mut m, w, &mut test_level.level(), &mut events);
            }
            (start - m.health, m.air)
        };
        // The tag itself, from the shipped data: the golems differ.
        assert!(types.types["minecraft:copper_golem"].flags.breathes_water);
        assert!(!types.types["minecraft:iron_golem"].flags.breathes_water);
        assert_eq!(drowned("minecraft:guardian", false, None), (0.0, 300));
        assert_eq!(drowned("minecraft:copper_golem", false, None), (0.0, 300));
        // Not in the tag, and still no drowning damage: its decreaseAirSupply
        // is the identity, so its air stays at 300 and it never refills.
        assert_eq!(drowned("minecraft:iron_golem", false, None), (0.0, 300));
        assert_eq!(drowned("minecraft:happy_ghast", false, None), (2.0, 0));
        assert_eq!(drowned("minecraft:happy_ghast", true, None), (0.0, 300));
        assert_eq!(drowned("minecraft:sulfur_cube", false, None), (2.0, 0));
        assert_eq!(
            drowned("minecraft:sulfur_cube", false, Some("minecraft:stone")),
            (0.0, 300)
        );
    });
    // Without the extracted vanilla data the world cannot be built.
    assert!(ran, "vanilla data is missing");
}

/// `LivingEntity.canBreatheUnderwater` reads the world's loaded
/// `#can_breathe_under_water`, so a data pack changes who drowns: with the tag
/// `{"values":["minecraft:cow"]}` a cow keeps its air under water, and with
/// `{"replace":true,"values":[]}` a zombie (undead) loses it and takes the drown's 2.
/// The baby happy ghast's override holds either way.
#[test]
#[ignore = "daily"]
fn a_data_packs_breathe_tag_decides_who_drowns() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let water = registry.default_state("minecraft:water").unwrap();
        for x in 0..=4 {
            for z in 0..=4 {
                for y in 0..=8 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
    };
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let drowned = |tag: &[&str], id: &str, baby: bool| {
            let mut tags = std::collections::HashMap::new();
            tags.insert(
                CAN_BREATHE_UNDER_WATER.to_owned(),
                tag.iter().map(|id| (*id).to_owned()).collect(),
            );
            let w = MobWorld {
                entity_tags: Some(&tags),
                ..w.clone()
            };
            let kind = std::sync::Arc::new(types.types[id].clone());
            let mut m = Mob::new(1, kind, Vec3::new(2.5, 3.0, 2.5), 0.0);
            if baby {
                m.extra.age = -24000;
            }
            let start = m.health;
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            for _ in 0..320 {
                base_tick(&mut m, &w, &mut test_level.level(), &mut events);
            }
            (start - m.health, m.air)
        };
        let cow = ["minecraft:cow"];
        assert_eq!(drowned(&cow, "minecraft:cow", false), (0.0, 300));
        assert_eq!(drowned(&cow, "minecraft:zombie", false), (2.0, 0));
        assert_eq!(drowned(&[], "minecraft:zombie", false), (2.0, 0));
        assert_eq!(drowned(&[], "minecraft:cow", false), (2.0, 0));
        assert_eq!(drowned(&[], "minecraft:happy_ghast", true), (0.0, 300));
    });
    assert!(ran, "vanilla data is missing");
}

/// `Dolphin.handleAirSupply` is empty and the dolphin isn't in
/// `#can_breathe_under_water`: under water it loses a breath a tick from
/// its 4800, as `LivingEntity.baseTick` takes it, so it must surface.
#[test]
#[ignore = "daily"]
fn a_dolphin_holds_its_breath_under_water() {
    let Some(air) = air_after("minecraft:dolphin", 4800, 10) else {
        return;
    };
    assert_eq!(air, 4790);
}

/// `Dolphin.increaseAirSupply` hands back the whole 4800 maximum, so under Water
/// Breathing a submerged dolphin is at 4800 on the next tick. An ordinary mob
/// still climbs four at a time to 300, and a fish's own handler fills it to
/// 300 in water. Air above the maximum is left alone.
#[test]
#[ignore = "daily"]
fn a_dolphin_refills_to_its_own_maximum() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let water = registry.default_state("minecraft:water").unwrap();
        for x in 0..=4 {
            for z in 0..=4 {
                for y in 0..=8 {
                    world.set(x, y, z, water).unwrap();
                }
            }
        }
    };
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let after = |id: &str, start: i32, breathing: bool| {
            let kind = std::sync::Arc::new(types.types[id].clone());
            let mut m = Mob::new(1, kind, Vec3::new(2.5, 3.0, 2.5), 0.0);
            if breathing {
                m.add_effect("minecraft:water_breathing", 100, 0);
            }
            m.air = start;
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            base_tick(&mut m, w, &mut test_level.level(), &mut events);
            (m.air, m.health)
        };
        assert_eq!(after("minecraft:dolphin", 100, true), (4800, 10.0));
        assert_eq!(after("minecraft:dolphin", 4800, false).0, 4799);
        assert_eq!(after("minecraft:dolphin", 5000, true).0, 5000);
        assert_eq!(after("minecraft:zombie", 100, true).0, 104);
        assert_eq!(after("minecraft:zombie", 299, true).0, 300);
        assert_eq!(after("minecraft:cod", 100, false).0, 300);
    });
    assert!(ran, "vanilla data is missing");
}

/// `WaterAnimal.handleAirSupply` asks `shouldTakeDrowningDamage`, which is
/// `getAirSupply() <= -20`: a cod out of water with `{Air:-25}` still drowns, is
/// reset to 0 and takes the 2.
#[test]
#[ignore = "daily"]
fn a_water_creature_below_minus_twenty_still_drowns() {
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        let drowned = |start: i32| {
            let kind = std::sync::Arc::new(types.types["minecraft:cod"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            m.air = start;
            let health = m.health;
            let mut events = Vec::new();
            let mut test_level = crate::health::TestLevel::new(0);
            base_tick(&mut m, w, &mut test_level.level(), &mut events);
            (health - m.health, m.air)
        };
        assert_eq!(drowned(-25), (2.0, 0));
        assert_eq!(drowned(-20), (2.0, 0));
    });
    assert!(ran, "vanilla data is missing");
}

/// A copper golem is in `#can_breathe_under_water`: its air stays full.
#[test]
#[ignore = "daily"]
fn a_copper_golem_breathes_under_water() {
    let Some(air) = air_after("minecraft:copper_golem", 300, 10) else {
        return;
    };
    assert_eq!(air, 300);
}
