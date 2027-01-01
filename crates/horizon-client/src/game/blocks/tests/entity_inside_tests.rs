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

/// Each kind's move through x 6 in one tick, as a summon at `z`.
fn summon_fast(game: &mut crate::game::Game<'_>, kind: &str, x: f64, z: i32) {
    let data = "Item:{id:\"minecraft:stone\",count:1},BlockState:{Name:\"minecraft:sand\"},Time:1";
    assert!(
        game.run_command(&format!(
            "summon {kind} {x} 64.1 {z}.5 {{{data},Motion:[2.5d,0d,0d]}}"
        )),
        "{kind}"
    );
}

const FAST_KINDS: [(&str, i32); 6] = [
    ("item", 1),
    ("tnt", 3),
    ("falling_block", 5),
    ("snowball", 7),
    ("trident", 9),
    ("oak_boat", 12),
];

/// `checkInsideBlocks` starts at the box the body moved from.
#[test]
#[ignore = "daily"]
fn a_short_step_off_a_tripwire_presses_it() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    let mut resources = None;
    let mut game = floor_game(&mut resources);
    let registry = &game.pack.assets.registry;
    let wire = registry.default_state("minecraft:tripwire").unwrap();
    game.world.set(6, 64, 8, wire).unwrap();
    let mut shot = Projectile::new(ProjectileKind::Snowball, Vec3::new(7.1, 64.2, 8.5), None);
    shot.velocity = Vec3::new(0.2, 0.0, 0.0);
    game.creatures.projectiles.push(shot);
    game.tick_creature_entities().unwrap();
    assert!(game.creatures.projectiles[0].position.x > 7.2);
    game.tick_entity_contacts().unwrap();
    assert_eq!(property(&game, [6, 64, 8], "powered"), "true");
}

/// `ExperienceOrb.tick` ages out after `applyEffectsFromBlocks`.
#[test]
#[ignore = "daily"]
fn an_orb_that_ages_out_on_a_plate_presses_it() {
    let mut resources = None;
    let mut game = floor_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let registry = &game.pack.assets.registry;
    let plate = registry
        .default_state("minecraft:oak_pressure_plate")
        .unwrap();
    game.world.set(8, 64, 8, plate).unwrap();
    assert!(game.run_command("summon experience_orb 8.5 64.1 8.5 {Age:5999,Value:1}"));
    game.tick_world(true).unwrap();
    assert!(game.orbs.is_empty());
    assert_eq!(property(&game, [8, 64, 8], "powered"), "true");
}

/// A body ticks where it starts, so it presses what it passes on its way out
/// of the ticking chunks, once.
#[test]
#[ignore = "daily"]
fn a_body_that_leaves_the_ticking_chunks_presses_once() {
    let mut resources = None;
    let mut game = floor_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.load_ticking_neighbourhood(4, 0);
    game.update_chunk_tickets();
    let edge = (1..6)
        .map(|chunk| chunk * 16)
        .find(|&x| !game.entity_ticking_area()(x, 8))
        .unwrap();
    assert!(game.world.loaded(edge, 8));
    let x = edge - 1;
    let registry = &game.pack.assets.registry;
    let wire = registry.default_state("minecraft:tripwire").unwrap();
    for (kind, z) in FAST_KINDS {
        game.world.set(x, 64, z, wire).unwrap();
        summon_fast(&mut game, kind, f64::from(x) - 0.8, z);
    }
    game.tick_world(true).unwrap();
    for (kind, z) in FAST_KINDS {
        assert_eq!(property(&game, [x, 64, z], "powered"), "true", "{kind}");
        game.world.set(x, 64, z, wire).unwrap();
    }
    game.tick_world(true).unwrap();
    for (kind, z) in FAST_KINDS {
        assert_eq!(property(&game, [x, 64, z], "powered"), "false", "{kind}");
    }
}

/// A body whose tick a mod cancels passes only what the mod moves it through.
#[test]
#[ignore = "daily"]
fn a_canceled_tick_does_not_repeat_the_last_move() {
    use mod_api::{EntityTickListenedEvent, EntityTickPreEvent, Flow, Hooks, ModEntry, ServerHost};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Cancel(Arc<AtomicBool>);
    #[mod_api::__subscriptions]
    impl Hooks for Cancel {
        fn entity_tick_listened(
            &self,
            _: &mut dyn ServerHost,
            event: &mut EntityTickListenedEvent,
        ) {
            event.listened = true;
        }
        fn entity_tick_pre(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityTickPreEvent<'_>,
        ) -> Flow {
            if !self.0.load(Ordering::Relaxed) {
                return Flow::Continue;
            }
            let entity = event.entity_ref(host).unwrap();
            assert!(entity.move_self(host, [2.5, 0.0, 0.0]));
            Flow::Cancel
        }
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let hook = Box::new(Cancel(cancel.clone()));
    let mods: mod_api::Mods = vec![ModEntry::new("cancel", hook)].into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut game = floor_game(&mut resources);
        game.options.dedicated = Some(Vec::new());
        game.build_registries();
        game.set_allow_commands(true);
        let registry = &game.pack.assets.registry;
        let wire = registry.default_state("minecraft:tripwire").unwrap();
        for (kind, z) in FAST_KINDS {
            summon_fast(&mut game, kind, 5.0, z);
        }
        game.tick_world(true).unwrap();
        for (_, z) in FAST_KINDS {
            game.world.set(6, 64, z, wire).unwrap();
            game.world.set(9, 64, z, wire).unwrap();
        }
        cancel.store(true, Ordering::Relaxed);
        game.tick_world(true).unwrap();
        for (kind, z) in FAST_KINDS {
            assert_eq!(property(&game, [6, 64, z], "powered"), "false", "{kind}");
            assert_eq!(property(&game, [9, 64, z], "powered"), "true", "{kind}");
        }
    });
}

/// An orb that ticked before another absorbs it has pressed what it passed;
/// one absorbed before its turn has not moved.
#[test]
#[ignore = "daily"]
fn a_merged_orb_presses_only_what_it_passed_in_its_own_tick() {
    for (mover_first, pressed) in [(true, "true"), (false, "false")] {
        let mut resources = None;
        let mut game = floor_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        let registry = &game.pack.assets.registry;
        let wire = registry.default_state("minecraft:tripwire").unwrap();
        game.world.set(6, 64, 8, wire).unwrap();
        // The other orb waits where the mover ends its step.
        let (mover, other) = ("5.3 64.1 8.5 {Motion:[2.0d,0d,0d]", "7.3 64.1 8.5 {");
        let order = if mover_first {
            [mover, other]
        } else {
            [other, mover]
        };
        for orb in order {
            let end = if orb.ends_with('{') { "" } else { "," };
            assert!(game.run_command(&format!("summon experience_orb {orb}{end}Value:3}}")));
        }
        assert_eq!(game.orbs.len(), 2);
        let (first, second) = (game.orbs[0].id, game.orbs[1].id);
        assert!(first < second);
        for (i, orb) in game.orbs.iter_mut().enumerate() {
            orb.id = if i == 0 { 1 } else { 41 };
            // Only the second orb scans for merges in its next tick.
            orb.ticks = u32::from(i == 0);
        }
        if !mover_first {
            // The waiting orb scans first, beside an orb whose last step crossed the string.
            (game.orbs[0].ticks, game.orbs[1].ticks) = (0, 1);
            game.orbs[1].previous = Vec3::new(5.3, 64.1, 8.5);
            game.orbs[1].position = Vec3::new(7.3, 64.1, 8.5);
        }
        game.tick_world(true).unwrap();
        assert_eq!(game.orbs.len(), 1, "merged, mover first: {mover_first}");
        assert_eq!(
            property(&game, [6, 64, 8], "powered"),
            pressed,
            "mover first: {mover_first}"
        );
    }
}
