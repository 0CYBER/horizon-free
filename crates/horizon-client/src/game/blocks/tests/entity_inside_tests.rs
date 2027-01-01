//! `ServerLevel.tick` ticks only the entities in entity-ticking chunks, and
//! `Entity.applyEffectsFromBlocks` runs in the entity's own tick: a boat past
//! the simulation distance breaks no lily pad, however long it stands on it.
//! (Main's `game::entity_inside_tests` has the mob and the plate.)

use crate::game::boats::Boat;
use crate::game::native_machines::tests::server_game;
use horizon_client::chunk::Chunk;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn a_boat_breaks_a_lily_pad_only_inside_the_simulation_distance() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.settings.simulation_distance = 4;
    game.settings.render_distance = 12;
    let registry = &game.pack.assets.registry;
    let water = registry.default_state("minecraft:water").unwrap();
    let pad = registry.default_state("minecraft:lily_pad").unwrap();
    let air = registry.default_state("minecraft:air").unwrap();
    // The player in chunk (0, 0); a boat floating on a pad in chunk (2, 0),
    // inside the simulation distance, and another in chunk (8, 0): loaded and
    // in view, but past it.
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)).unwrap(),
    );
    for (cx, x, id) in [(2, 40, 1), (8, 136, 2)] {
        game.world
            .chunks
            .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
        game.load_ticking_neighbourhood(cx, 0);
        game.world.set(x, 63, 8, water).unwrap();
        game.world.set(x, 64, 8, pad).unwrap();
        // The hull's top 0.5125 of its 0.5625 is inside the pad's cell, as a
        // floating boat's is.
        game.boats.push(Boat::new(
            id,
            "oak".into(),
            Vec3::new(f64::from(x) + 0.5, 63.95, 8.5),
            0.0,
        ));
    }
    game.update_chunk_tickets();
    let ticking = game.entity_ticking_area();
    assert!(ticking(40, 8), "chunk (2, 0) ticks entities");
    assert!(
        !ticking(136, 8),
        "chunk (8, 0) is past the simulation distance"
    );
    for _ in 0..3 {
        game.tick_blocks().unwrap();
        game.tick_entity_contacts().unwrap();
    }
    assert_eq!(
        game.world.block(40, 64, 8),
        air,
        "the ticking boat did not break the pad"
    );
    assert_eq!(
        game.world.block(136, 64, 8),
        pad,
        "the boat past the simulation distance broke the pad"
    );
}

#[test]
#[ignore = "daily"]
fn a_cart_sees_a_plate_added_by_the_previous_contact_in_the_same_chunk() {
    use crate::game::minecarts::{CartKind, Minecart};
    use mod_api::{
        BlockPart, BlockUpdateFlags, Hooks, LevelWriteHost, ModEntry, Mods, NeighborChangedV2Event,
        Registrar, RegistrationContext,
    };

    struct PlacePlate;
    #[mod_api::horizon_part]
    impl BlockPart for PlacePlate {
        fn neighbor_changed_v2(
            &self,
            level: &mut dyn LevelWriteHost,
            _: &mut NeighborChangedV2Event,
        ) {
            let plate = level
                .block_state_id("minecraft:oak_pressure_plate")
                .unwrap();
            level.set_block([4, 64, 8], plate, BlockUpdateFlags::CLIENTS);
        }
    }
    struct PlacePlateMod;
    #[mod_api::__subscriptions]
    impl Hooks for PlacePlateMod {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let glass = r.block_key("minecraft:glass");
            r.block_part(glass, PlacePlate);
        }
    }
    let mods: Mods = vec![ModEntry::new("plate_test", Box::new(PlacePlateMod))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = game.pack.assets.registry.clone();
            let [glass, plate, stone] = [
                "minecraft:glass",
                "minecraft:stone_pressure_plate",
                "minecraft:stone",
            ]
            .map(|name| registry.default_state(name).unwrap());
            game.world.set(8, 79, 8, glass).unwrap();
            game.world.set(8, 80, 8, plate).unwrap();
            game.world.set(4, 63, 8, stone).unwrap();
            // The host presses the upper plate. Its neighbour adds the first sensor
            // in the cart's section, at a position earlier in coordinate order.
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 80.0, 8.5))
                    .unwrap(),
            );
            game.carts.push(Minecart::new(
                42,
                CartKind::Rideable,
                Vec3::new(4.5, 64.0, 8.5),
            ));
            game.tick_blocks().unwrap();
            game.tick_entity_contacts().unwrap();
            let lower = registry.state(game.world.block(4, 64, 8)).unwrap();
            assert_eq!(lower.name, "minecraft:oak_pressure_plate");
            assert_eq!(
                lower.properties.get("powered").map(String::as_str),
                Some("true")
            );
        });
    });
}

/// A server's game with a lit, ticking floor of stone at y 63 in chunk (0, 0).
fn floor_game<'a>(resources: &'a mut Option<Arc<crate::game::Resources>>) -> crate::game::Game<'a> {
    let mut game = server_game(resources);
    game.settings.simulation_distance = 4;
    game.settings.render_distance = 8;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(2.5, 80.0, 2.5)).unwrap(),
    );
    game.load_ticking_neighbourhood(0, 0);
    let stone = game.pack.assets.registry.default_state("minecraft:stone");
    for x in 0..16 {
        for z in 0..16 {
            game.world.set(x, 63, z, stone.unwrap()).unwrap();
        }
    }
    game.update_chunk_tickets();
    game
}

/// The value of `property` at `pos`.
fn property(game: &crate::game::Game<'_>, pos: [i32; 3], property: &str) -> String {
    let state = game.world.block(pos[0], pos[1], pos[2]);
    game.pack.assets.registry.state(state).unwrap().properties[property].clone()
}

#[test]
#[ignore = "daily"]
fn a_projectile_presses_a_plate_in_the_tick_it_breaks_on_it() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    let mut resources = None;
    let mut game = floor_game(&mut resources);
    let plate = game
        .pack
        .assets
        .registry
        .default_state("minecraft:oak_pressure_plate")
        .unwrap();
    // `LlamaSpit.tick` has no `applyEffectsFromBlocks`, so its plate stays up.
    for (x, kind, pressed) in [
        (4, ProjectileKind::Snowball, "true"),
        (8, ProjectileKind::EnderPearl, "true"),
        (12, ProjectileKind::LlamaSpit, "false"),
    ] {
        game.world.set(x, 64, 8, plate).unwrap();
        let mut shot = Projectile::new(kind, Vec3::new(f64::from(x) + 0.5, 64.6, 8.5), None);
        shot.velocity = Vec3::new(0.0, -0.9, 0.0);
        game.creatures.projectiles.push(shot);
        game.tick_creature_entities().unwrap();
        assert!(
            game.creatures.projectiles.is_empty(),
            "the one at {x} broke"
        );
        game.tick_entity_contacts().unwrap();
        assert_eq!(property(&game, [x, 64, 8], "powered"), pressed, "at {x}");
    }
}

#[test]
#[ignore = "daily"]
fn a_snowball_presses_a_tripwire_it_passes_within_one_tick() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    let mut resources = None;
    let mut game = floor_game(&mut resources);
    let wire = game
        .pack
        .assets
        .registry
        .default_state("minecraft:tripwire");
    game.world.set(6, 64, 8, wire.unwrap()).unwrap();
    game.world.set(6, 64, 4, wire.unwrap()).unwrap();
    // The first goes through the string's shape (0 to 8 pixels), the second over it.
    for (y, z) in [(64.2, 8.5), (64.7, 4.5)] {
        let mut shot = Projectile::new(ProjectileKind::Snowball, Vec3::new(5.5, y, z), None);
        shot.velocity = Vec3::new(2.5, 0.0, 0.0);
        game.creatures.projectiles.push(shot);
    }
    game.tick_creature_entities().unwrap();
    assert!(
        game.creatures
            .projectiles
            .iter()
            .all(|p| p.position.x > 7.5),
        "both ended past the string"
    );
    game.tick_entity_contacts().unwrap();
    assert_eq!(property(&game, [6, 64, 8], "powered"), "true");
    assert_eq!(property(&game, [6, 64, 4], "powered"), "false");
}

#[test]
#[ignore = "daily"]
fn a_falling_block_tilts_the_leaf_it_drops_on() {
    let mut resources = None;
    let mut game = floor_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let registry = &game.pack.assets.registry;
    let leaf = registry.default_state("minecraft:big_dripleaf").unwrap();
    game.world.set(8, 64, 8, leaf).unwrap();
    assert!(game.run_command(
        "summon falling_block 8.5 65.1 8.5 {BlockState:{Name:\"minecraft:stone\"},Time:1}"
    ));
    for _ in 0..10 {
        if game.falling.is_empty() {
            break;
        }
        game.tick_one_falling(0, &[]).unwrap();
    }
    assert!(game.falling.is_empty(), "it dropped as an item");
    assert_eq!(property(&game, [8, 64, 8], "tilt"), "unstable");
}

#[test]
#[ignore = "daily"]
fn a_world_tick_presses_for_what_moved_in_it() {
    let mut resources = None;
    let mut game = floor_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let registry = &game.pack.assets.registry;
    let wire = registry.default_state("minecraft:tripwire").unwrap();
    for z in [4, 8] {
        game.world.set(6, 64, z, wire).unwrap();
    }
    // Primed TNT first ticks after the other entities.
    for (kind, z) in [("item", 4), ("tnt", 8)] {
        let item = "Item:{id:\"minecraft:stone\",count:1}";
        assert!(game.run_command(&format!(
            "summon {kind} 5.1 64.1 {z}.5 {{{item},Motion:[2.5d,0d,0d]}}"
        )));
    }
    game.tick_world(true).unwrap();
    assert_eq!(property(&game, [6, 64, 4], "powered"), "true", "the item");
    assert_eq!(property(&game, [6, 64, 8], "powered"), "true", "the TNT");
}

#[test]
#[ignore = "daily"]
fn a_body_that_ends_on_a_plate_still_presses_it() {
    let mut resources = None;
    let mut game = floor_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("gamerule tnt_explodes false"));
    let registry = &game.pack.assets.registry;
    let plate = registry
        .default_state("minecraft:oak_pressure_plate")
        .unwrap();
    for x in [4, 8] {
        game.world.set(x, 64, 8, plate).unwrap();
    }
    // `PrimedTnt.tick` and `ItemEntity.tick` both apply the blocks' effects
    // before they check the fuse and the age.
    assert!(game.run_command("summon tnt 4.5 64.1 8.5 {fuse:1}"));
    let item = "Item:{id:\"minecraft:stone\",count:1},Age:5999";
    assert!(game.run_command(&format!("summon item 8.5 64.1 8.5 {{{item}}}")));
    game.tick_world(true).unwrap();
    assert!(game.tnts.is_empty() && game.dropped.is_empty());
    assert_eq!(property(&game, [4, 64, 8], "powered"), "true", "the TNT");
    assert_eq!(property(&game, [8, 64, 8], "powered"), "true", "the item");
}
