//! `EndGatewayBlock.entityInside` comes from the entity's own tick
//! (`Entity.applyEffectsFromBlocks`), and `ServerLevel.tick` ticks only the
//! entities in entity-ticking chunks: past the simulation distance an item in
//! an End gateway stays where it is, and only the ticking one goes in.

use crate::game::Dim;
use crate::game::game_tests::tests::server_game;
use horizon_client::chunk::Chunk;
use horizon_client::entities::ItemEntity;
use horizon_client::items::ItemStack;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

fn item(id: u32, at: Vec3) -> ItemEntity {
    ItemEntity {
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        random: horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        no_gravity: true,
        id,
        thrower: None,
        target: None,
        stack: ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: Arc::from("minecraft:white_carpet"),
            count: 1,
            damage: 0,
            extra: None,
        },
        health: 5,
        destroyed: false,
        fire_ticks: 0,
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        on_ground: false,
        support: Default::default(),
        vertical_collision: false,
        horizontal_collision: false,
        age: 97,
        pickup_delay: 0,
        bob_offset: 0.0,
        ticks: 97,
        needs_sync: false,
        stuck: Vec3::ZERO,
        was_touching_water: false,
        size_answer: None,
        last_move: None,
    }
}

#[test]
#[ignore = "daily"]
fn items_past_the_simulation_distance_enter_no_end_gateway() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.dim = Dim::End;
    game.settings.simulation_distance = 4;
    game.settings.render_distance = 12;
    let gateway = game
        .pack
        .assets
        .registry
        .default_state("minecraft:end_gateway")
        .unwrap();
    // The player in chunk (0, 0); chunk (2, 0) is inside the simulation
    // distance, chunk (8, 0) loaded and in view but past it. In each, an item
    // lies in an End gateway block.
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)).unwrap(),
    );
    for (id, cx, x) in [(1, 2, 40), (2, 8, 136)] {
        game.world
            .chunks
            .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
        game.load_ticking_neighbourhood(cx, 0);
        game.world.set(x, 64, 8, gateway).unwrap();
        // Every placement path makes the gateway's block entity beside its block
        // (`EndGatewayFeature.place`, the block edits); the per-tick sweep skips
        // entities in a level with none.
        game.world
            .block_entities
            .get_or_insert_with((x, 64, 8), || {
                horizon_client::containers::BlockEntity::EndGateway(Default::default())
            });
        game.dropped
            .push(item(id, Vec3::new(f64::from(x) + 0.5, 64.2, 8.5)));
    }
    game.update_chunk_tickets();
    let ticking = game.entity_ticking_area();
    assert!(ticking(40, 8), "chunk (2, 0) ticks entities");
    assert!(
        !ticking(136, 8),
        "chunk (8, 0) is past the simulation distance"
    );
    game.find_end_gateway_portals();
    assert!(
        game.end.travel.travellers.contains_key(&1),
        "the ticking item went into its gateway"
    );
    assert!(
        !game.end.travel.travellers.contains_key(&2),
        "the item past the simulation distance never entered its gateway"
    );
    // It waits there: the gateways' pass leaves it alone.
    game.handle_item_gateway_portals();
    assert!(game.dropped.iter().any(|d| d.id == 2));
}

/// #14221 follow-up: the gateway pass traces items from their
/// start-of-tick position, so a loaded gateway with no nether/End portal
/// anywhere must still take the snapshot — a fast item that ends the
/// tick past the gateway (inside no portal block) still crossed it.
#[test]
#[ignore = "daily"]
fn a_fast_item_crosses_an_end_gateway_with_no_other_portal_loaded() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.dim = Dim::End;
    game.settings.simulation_distance = 4;
    game.settings.render_distance = 12;
    let gateway = game
        .pack
        .assets
        .registry
        .default_state("minecraft:end_gateway")
        .unwrap();
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)).unwrap(),
    );
    game.world
        .chunks
        .insert((2, 0), Arc::new(Chunk::empty(2, 0)));
    game.load_ticking_neighbourhood(2, 0);
    game.world.set(40, 64, 8, gateway).unwrap();
    // The block entity every placement path makes beside the gateway block.
    game.world
        .block_entities
        .get_or_insert_with((40, 64, 8), || {
            horizon_client::containers::BlockEntity::EndGateway(Default::default())
        });
    game.dropped.push(item(1, Vec3::new(38.5, 64.2, 8.5)));
    game.update_chunk_tickets();
    assert!(
        game.entity_ticking_area()(40, 8),
        "chunk (2, 0) ticks entities"
    );
    // The tick opens: portal passes snapshot start-of-tick positions.
    game.handle_vehicle_portals();
    game.handle_entity_portals();
    // The item flies through the gateway block and lands past it.
    game.dropped.update(0, |e| e.position.x = 41.5);
    game.find_end_gateway_portals();
    assert!(
        game.end.travel.travellers.contains_key(&1),
        "the fast item crossed the gateway this tick"
    );
}

/// `ThrownEnderpearl.teleport` places a `PORTAL` ticket where the pearl comes
/// out, so a pearl thrown into a gateway falls at the exit with no player near
/// it, and takes its owner there when it lands (#32791).
#[test]
#[ignore = "daily"]
fn a_pearl_lands_at_a_far_gateway_exit_and_takes_its_owner_there() {
    use crate::game::end::{Arriving, GatewayArrival, GatewayJob};
    use horizon_client::mobs::Who;
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.dim = Dim::End;
    let start = Vec3::new(8.5, 65.0, 8.5);
    game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, start).unwrap());
    // The exit: chunk (62, 0), far outside everything the player's own tickets reach.
    game.load_ticking_neighbourhood(62, 0);
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:end_stone")
        .unwrap();
    game.world.set(1000, 70, 8, stone).unwrap();
    game.update_chunk_tickets();
    assert!(
        !game.entity_ticking_area()(1000, 8),
        "nothing ticks at the exit before the pearl comes out"
    );
    game.end.travel.arrivals.push(GatewayArrival {
        traveller: Arriving::Pearl(Box::new(Projectile::new(
            ProjectileKind::EnderPearl,
            Vec3::new(40.5, 64.5, 8.5),
            Some(Who::Player),
        ))),
        job: GatewayJob::Known {
            exit: [1000, 75, 8],
            exact: true,
        },
        target: Vec3::new(1000.5, 75.0, 8.5),
    });
    game.resolve_end_gateway_arrivals().unwrap();
    assert_eq!(game.creatures.projectiles.len(), 1, "the pearl came out");
    for _ in 0..40 {
        game.update_chunk_tickets();
        game.tick_projectiles_now().unwrap();
    }
    assert!(
        game.creatures.projectiles.is_empty(),
        "the pearl landed instead of hanging at the exit: {:?}",
        game.creatures.projectiles.iter().next().map(|p| p.position)
    );
    let owner = game.player.as_ref().unwrap().position;
    assert_eq!(
        (owner.x, owner.z),
        (1000.5, 8.5),
        "the pearl took its owner"
    );
    assert!((71.0..73.0).contains(&owner.y), "onto the stone: {owner:?}");
}

/// `TheEndGatewayBlockEntity.portalTick` counts the Age up in the block entity
/// itself, so `/data get block` reads 0, then 5, then 25 (#13202), also far
/// from the player, where nothing draws the gateway.
#[test]
#[ignore = "daily"]
fn a_ticking_gateway_counts_its_age_in_its_block_entity() {
    use horizon_client::containers::BlockEntity;
    let mut game_resources = None;
    let mut game = server_game(&mut game_resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.dim = Dim::End;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(8.5, 65.0, 8.5)).unwrap(),
    );
    game.world
        .chunks
        .insert((2, 0), Arc::new(Chunk::empty(2, 0)));
    // A dedicated server with nobody on it: the console runs the command, on
    // the command registries (as block_entity_anims' gateway test does).
    game.build_registries();
    assert!(
        game.as_console(|game| game.run_command("setblock 40 64 8 minecraft:end_gateway{Age:0L}"))
    );
    game.update_chunk_tickets();
    assert!(game.block_ticking_at(40, 8));
    // What `/data get block` and the chunk save encode (`TheEndGatewayBlockEntity.saveAdditional`).
    let age = |game: &super::super::Game<'_>| match game.world.block_entities.get(&(40, 64, 8)) {
        Some(BlockEntity::EndGateway(g)) => Some(g.age),
        _ => None,
    };
    assert_eq!(age(&game), Some(0));
    for _ in 0..5 {
        game.tick_block_entities().unwrap();
    }
    assert_eq!(age(&game), Some(5));
    for _ in 0..20 {
        game.tick_block_entities().unwrap();
    }
    assert_eq!(age(&game), Some(25));
}
