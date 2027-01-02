//! What a mod's world fluid does to the players and mobs in it: with water's values they move as
//! in water, value by value it can differ, and a fluid that sets none leaves them as in air.
use crate::health::TestLevel;
use crate::mobs::world::{TestResources, run_test_world};
use crate::mobs::{Mob, MobWorld};
use crate::motion::{MotionWorld, PlayerMotion};
use crate::sprint::Keys;
use crate::test_fixtures::Vanilla;
use horizon_core::geometry::Vec3;
use horizon_mod_package::{Package, content::Content, enabled::EnabledMods};
use horizon_world::{chunk::BlockState, registry::BlockRegistry};
use std::sync::{Arc, OnceLock};

/// Each fluid of the `pool` mod, and what its file's `world` sets.
const FLUIDS: [(&str, &str); 5] = [
    ("like_water", r#"{"can_swim": true}"#),
    (
        "tar",
        r#"{"motion_scale": 0.007, "can_swim": false, "can_drown": false,
            "can_extinguish": false, "fall_distance_modifier": 0.5}"#,
    ),
    ("still", r#"{"can_push_entity": false}"#),
    ("thick", r#"{"fall_distance_modifier": 0.25}"#),
    ("plain", "{}"),
];
const WATER: &str = "minecraft:water";
const AIR: &str = "minecraft:air";
const START: Vec3 = Vec3::new(8.5, 66.0, 4.5);

/// The vanilla data with the `pool` mod's fluids; `None` without prepared data.
fn resources() -> Option<&'static Vanilla> {
    static POOL: OnceLock<Option<Vanilla>> = OnceLock::new();
    POOL.get_or_init(|| {
        let base = crate::test_fixtures::vanilla()?.root.clone();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pool.hmod");
        let manifest = "id = \"pool\"\nname = \"Pool\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n";
        let files = FLUIDS.map(|(id, world)| {
            let file = format!(
                r#"{{"sprite": "minecraft:block/water_still", "world": {world}}}"#
            );
            (format!("data/pool/horizon/fluid/{id}.json"), file)
        });
        let files: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(name, file)| (name.as_str(), file.as_bytes()))
            .collect();
        std::fs::write(&path, Package::write_files(manifest, &files).unwrap()).unwrap();
        let package = Package::read(&path).unwrap();
        let mods = [crate::mod_content::ContentMod {
            id: "pool".into(),
            content: Content::read(&path, &package.manifest).unwrap(),
            jars: vec![],
        }];
        crate::mod_content::register_world_fluids(&mods).unwrap();
        let enabled = EnabledMods::new([("pool".into(), mod_api::Side::Both)]);
        let root =
            crate::mod_content::resource_root(&base, dir.path(), &mods, dir.path(), &enabled)
                .unwrap();
        let loaded = Vanilla::load(root);
        // The root is read again for the mobs.
        std::mem::forget(dir);
        loaded
    })
    .as_ref()
}

/// A walled pool of `fluid` from y 60 to 69 on a stone floor; with `flowing`, its blocks fall
/// off along z instead, so a current runs that way. `a/b` fills it with `a` down to y 67 and
/// with `b` below.
fn pool(world: &mut crate::world::World, registry: &BlockRegistry, fluid: &str, flowing: bool) {
    for cx in -1..=1 {
        for cz in -1..=1 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    let stone = registry.default_state("minecraft:stone").unwrap();
    let (top, bottom) = fluid.split_once('/').unwrap_or((fluid, fluid));
    for x in 0..=15 {
        for z in 0..=15 {
            for y in 59..=69 {
                let fluid = if y < 67 { bottom } else { top };
                let wall = y == 59 || [0, 15].contains(&x) || [0, 15].contains(&z);
                let state = if wall {
                    stone
                } else if fluid == AIR || !flowing {
                    registry.default_state(fluid).unwrap()
                } else {
                    registry
                        .resolve(&BlockState {
                            name: fluid.into(),
                            properties: [("level".to_string(), (z / 2).to_string())].into(),
                        })
                        .unwrap()
                };
                world.set(x, y, z, state).unwrap();
            }
        }
    }
}

/// A player's ticks in a pool of `fluid`, holding `keys`.
fn player_ticks(
    fluid: &str,
    flowing: bool,
    ticks: usize,
    keys: Keys,
    setup: impl FnOnce(&mut PlayerMotion),
) -> Option<(Vec<Vec3>, PlayerMotion)> {
    let v = resources()?;
    let mut scene = crate::world::World::new(v.assets.registry.default_state(AIR).unwrap(), 0);
    pool(&mut scene, &v.assets.registry, fluid, flowing);
    let mut player = PlayerMotion::new(&v.motion, START).unwrap();
    setup(&mut player);
    let mut path = Vec::new();
    for _ in 0..ticks {
        MotionWorld {
            tag_items: None,
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
            entities: &[],
            player: &mut player,
            scene: &mut scene,
            assets: &v.assets,
            collision_binding: &v.collision,
            resources: &v.motion,
            health: &v.motion.health,
        }
        .controlled_simulation_tick(keys)
        .unwrap();
        path.push(player.position);
    }
    Some((path, player))
}

/// Runs `f` with a cow in a pool of `fluid`.
fn with_cow(fluid: &str, flowing: bool, f: impl FnOnce(&MobWorld<'_>, Mob)) -> bool {
    with_mob("minecraft:cow", fluid, flowing, f)
}

/// Runs `f` with a `mob` in a pool of `fluid`.
fn with_mob(mob: &str, fluid: &str, flowing: bool, f: impl FnOnce(&MobWorld<'_>, Mob)) -> bool {
    let Some(v) = resources() else {
        return false;
    };
    static MOBS: OnceLock<TestResources> = OnceLock::new();
    run_test_world(
        MOBS.get_or_init(|| TestResources::load(&v.root).unwrap()),
        &[],
        true,
        true,
        |world, registry| pool(world, registry, fluid, flowing),
        |w, types| {
            let kind = Arc::new(types.types[mob].clone());
            f(w, Mob::new(1, kind, START, 0.0));
        },
    )
}

/// A cow's ticks in a pool of `fluid`: the fluids, then the jump and the travel.
fn cow_ticks(fluid: &str, flowing: bool, jumping: bool) -> Option<Vec<Vec3>> {
    let mut path = Vec::new();
    with_cow(fluid, flowing, |w, mut m| {
        let mut events = Vec::new();
        let mut level = TestLevel::new(0);
        for _ in 0..20 {
            m.update_fluids(w, &mut events);
            m.ai.jumping = jumping;
            m.handle_jumping(w);
            m.travel(w, &mut level.level(), Vec3::ZERO, &mut events);
            path.push(m.position);
        }
    })
    .then_some(path)
}

fn held(jump: bool, forward: bool, sprint: bool) -> Keys {
    Keys {
        jump,
        forward,
        sprint,
        ..Default::default()
    }
}

#[test]
#[ignore = "daily"]
fn a_player_moves_in_a_mod_fluid_with_waters_values_as_in_water() {
    for (what, flowing, keys) in [
        ("sinking", false, held(false, false, false)),
        ("rising", false, held(true, false, false)),
        ("walking", false, held(false, true, false)),
        ("swimming", false, held(false, true, true)),
        ("drifting", true, held(false, false, false)),
    ] {
        let run = |fluid| player_ticks(fluid, flowing, 30, keys, |_| {});
        let Some((water, swimmer)) = run(WATER) else {
            return;
        };
        let (modded, player) = run("pool:like_water").unwrap();
        assert_eq!(modded, water, "{what}");
        assert_eq!(player.swimming, swimmer.swimming, "{what}");
        assert_eq!(player.air, swimmer.air, "{what}");
        assert!(!player.fluids.was_touching_water, "{what}: it is no water");
        let (air, _) = run(AIR).unwrap();
        assert_ne!(modded, air, "{what}: the pool does something");
        // A fluid that sets nothing is air to the player.
        let (plain, player) = run("pool:plain").unwrap();
        assert_eq!(plain, air, "{what}");
        assert_eq!(player.air, 300, "{what}");
    }
}

#[test]
#[ignore = "daily"]
fn each_value_of_a_mod_fluid_acts_on_the_player() {
    let still = held(false, false, false);
    let burning = |fluid| {
        player_ticks(fluid, false, 3, still, |p| {
            p.fire_ticks = 100;
            p.fall_distance = 8.0;
        })
    };
    let Some((_, player)) = burning("pool:like_water") else {
        return;
    };
    assert!(player.fire_ticks <= 0, "put out");
    assert_eq!(player.fall_distance, 0.0);
    assert_eq!(player.air, 297);
    let (_, player) = burning("pool:tar").unwrap();
    assert!(player.fire_ticks > 0, "still burning");
    assert!((0.5..2.5).contains(&player.fall_distance), "halved a tick");
    assert_eq!(player.air, 300);
    let (_, player) = burning("pool:plain").unwrap();
    assert!(player.fire_ticks > 0);
    assert!(player.fall_distance >= 8.0);

    // `can_swim` false: a jump doesn't lift, the sink is water's.
    let jump = held(true, false, false);
    let sunk = player_ticks("pool:tar", false, 10, still, |_| {})
        .unwrap()
        .0;
    let jumped = player_ticks("pool:tar", false, 10, jump, |_| {}).unwrap().0;
    assert_eq!(sunk, jumped);
    assert_eq!(
        sunk,
        player_ticks(WATER, false, 10, still, |_| {}).unwrap().0
    );

    // Half the motion scale pushes half as far in the first tick, `can_push_entity` false never.
    let drift = |fluid| player_ticks(fluid, true, 1, still, |_| {}).unwrap().0[0].z - START.z;
    assert!(drift(WATER) > 0.0);
    assert!((drift("pool:tar") * 2.0 - drift(WATER)).abs() < 1e-9);
    assert_eq!(drift("pool:still"), 0.0);
    assert_eq!(drift("pool:plain"), 0.0);
}

#[test]
#[ignore = "daily"]
fn a_mob_moves_in_a_mod_fluid_with_waters_values_as_in_water() {
    for (flowing, jumping) in [(false, false), (false, true), (true, false)] {
        let Some(water) = cow_ticks(WATER, flowing, jumping) else {
            return;
        };
        let like_water = cow_ticks("pool:like_water", flowing, jumping).unwrap();
        assert_eq!(like_water, water, "flowing {flowing}, jumping {jumping}");
        let air = cow_ticks(AIR, flowing, jumping).unwrap();
        assert_ne!(water, air);
        assert_eq!(cow_ticks("pool:plain", flowing, jumping).unwrap(), air);
    }
    let z = |fluid| cow_ticks(fluid, true, false).unwrap()[19].z;
    assert!(z("pool:tar") > START.z && z("pool:tar") < z(WATER));
    assert_eq!(z("pool:still"), START.z);
}

#[test]
#[ignore = "daily"]
fn each_value_of_a_mod_fluid_acts_on_a_mob() {
    // (fluid, air after a tick, still burning, floats, fall distance after a tick at 8)
    for (fluid, air, burning, floats, fall) in [
        (WATER, 299, false, true, 0.0),
        ("pool:like_water", 299, false, true, 0.0),
        ("pool:tar", 300, true, false, 4.0),
        ("pool:plain", 300, true, false, 8.0),
    ] {
        with_cow(fluid, false, |w, mut m| {
            m.fire_ticks = 100;
            m.fall_distance = 8.0;
            let (mut events, mut level) = (Vec::new(), TestLevel::new(0));
            let burnt = crate::mobs::ai::base_tick(&mut m, w, &mut level.level(), &mut events);
            crate::mobs::ai::extinguish_if_wet(&mut m, w, burnt, &mut events);
            assert_eq!(m.air, air, "{fluid}");
            assert_eq!(m.fire_ticks > 0, burning, "{fluid}");
            assert_eq!(m.floats(), floats, "{fluid}");
            assert_eq!(m.fluids.in_water, fluid == WATER, "{fluid}");
            m.travel(w, &mut level.level(), Vec3::ZERO, &mut events);
            let fell = m.fall_distance;
            assert!((fell - fall).abs() < 0.2, "{fluid}: {fell}");
        });
    }
}

/// The mobs with a swimming or flying travel of their own.
#[test]
#[ignore = "daily"]
fn mobs_with_their_own_travel_move_in_a_mod_fluid_as_in_water() {
    for mob in [
        "frog", "turtle", "guardian", "nautilus", "axolotl", "cod", "dolphin", "drowned", "allay",
        "ghast",
    ] {
        let id = format!("minecraft:{mob}");
        let ticks = |fluid: &str| {
            let mut path = Vec::new();
            with_mob(&id, fluid, false, |w, mut m| {
                // A drowned looking for land swims.
                m.extra.flag2 = mob == "drowned";
                let (mut events, mut level) = (Vec::new(), TestLevel::new(0));
                for _ in 0..10 {
                    m.update_fluids(w, &mut events);
                    m.ai.speed = 0.2;
                    m.travel(w, &mut level.level(), Vec3::new(0.0, 0.0, 1.0), &mut events);
                    path.push(m.position);
                }
            })
            .then_some(path)
        };
        let Some(water) = ticks(WATER) else {
            return;
        };
        assert_eq!(ticks("pool:like_water").unwrap(), water, "{mob}");
        let air = ticks(AIR).unwrap();
        assert_ne!(water, air, "{mob}");
        assert_eq!(ticks("pool:plain").unwrap(), air, "{mob}");
    }
}

/// Tar, which halves a fall and doesn't drown, over a fluid that quarters it and does.
#[test]
#[ignore = "daily"]
fn two_mod_fluids_at_once_keep_their_own_surface_and_the_smaller_fall() {
    let layers = "pool:tar/pool:thick";
    let Some((_, player)) = player_ticks(layers, false, 1, held(false, false, false), |p| {
        p.fall_distance = 8.0;
    }) else {
        return;
    };
    let fell = player.fall_distance;
    assert!((fell - 2.0).abs() < 0.2, "player: {fell}");
    with_cow(layers, false, |w, mut m| {
        let (mut events, mut level) = (Vec::new(), TestLevel::new(0));
        // The lower fluid's surface is at 66 + 8/9, though the upper one is right above it.
        for (eye, drowning) in [(66.8, true), (66.95, false)] {
            m.position.y = eye - m.eye_height();
            m.update_fluids(w, &mut events);
            assert_eq!(m.fluids.eye_in_modded, drowning, "eyes at {eye}");
            assert_eq!(m.fluids.eye_in_drowning, drowning, "eyes at {eye}");
        }
        m.fall_distance = 8.0;
        m.travel(w, &mut level.level(), Vec3::ZERO, &mut events);
        let fell = m.fall_distance;
        assert!((fell - 2.0).abs() < 0.2, "cow: {fell}");
    });
}

/// Standing in fire with the head in the fluid: the fire hurts, and burns on only where the
/// fluid doesn't put it out.
#[test]
#[ignore = "daily"]
fn a_mod_fluid_that_extinguishes_keeps_fire_beside_it_from_igniting() {
    for (fluid, burning) in [
        (WATER, false),
        ("pool:like_water", false),
        ("pool:tar", true),
    ] {
        let layers = format!("{fluid}/minecraft:fire");
        let Some((_, player)) = player_ticks(&layers, false, 2, held(false, false, false), |p| {
            p.fire_ticks = 100;
        }) else {
            return;
        };
        assert_eq!(player.fire_ticks > 0, burning, "{fluid}");
    }
}
