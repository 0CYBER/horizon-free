//! A mob among boats and minecarts takes cramming damage in the server's mob tick, as in a
//! minecart kill chamber (#29206).
use crate::game::native_machines::tests::server_game;
use horizon_client::{chunk::Chunk, gamerules::Value};
use horizon_core::position::ChunkPos;

/// How much of its health a cow loses at first, within 40 ticks, with `maxEntityCramming` at 3 and
/// what the `summon` lines put on it.
fn first_hurt(summons: &[&str]) -> f32 {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 99 0 15 99 15 minecraft:stone"));
    assert!(game.ui.rules.set("max_entity_cramming", Value::Int(3)));
    for summon in summons {
        assert!(game.run_command(&format!("summon {summon}")), "{summon}");
    }
    let cow = |game: &crate::game::Game<'_>| {
        let is_cow = |m: &&horizon_client::mobs::Mob| m.kind.id == "minecraft:cow";
        game.mobs.iter().find(is_cow).unwrap().health
    };
    let full = cow(&game);
    for _ in 0..40 {
        game.world.game_time += 1;
        game.tick_creatures().unwrap();
        if cow(&game) != full {
            break;
        }
    }
    full - cow(&game)
}

#[test]
#[ignore = "daily"]
fn a_crowd_of_vehicles_hurts_a_mob() {
    let cow = "minecraft:cow 8.5 100 8.5 {NoAI:1b,Age:0}";
    let cart = "minecraft:minecart 8.5 100 8.5";
    let boat = "minecraft:oak_boat 8.5 100 8.5";
    let ridden = "minecraft:minecart 8.5 100 8.5 {Passengers:[{id:\"minecraft:pig\",NoAI:1b}]}";
    let riding =
        "minecraft:minecart 8.5 100 8.5 {Passengers:[{id:\"minecraft:cow\",NoAI:1b,Age:0}]}";
    let carrier = "minecraft:pig 8.5 100 8.5 {NoAI:1b,Passengers:[{id:\"minecraft:minecart\"}]}";
    for (name, summons, hurt) in [
        ("two minecarts", vec![cow, cart, cart], 0.0),
        ("three minecarts", vec![cow, cart, cart, cart], 6.0),
        ("two boats", vec![cow, boat, boat], 0.0),
        ("three boats", vec![cow, boat, boat, boat], 6.0),
        ("a rider is left out", vec![cow, cart, ridden], 0.0),
        ("its minecart is not", vec![cow, cart, cart, ridden], 6.0),
        ("nor the mob's own", vec![riding, cart, cart], 6.0),
        ("a minecart that rides is", vec![cow, cart, carrier], 0.0),
    ] {
        assert_eq!(first_hurt(&summons), hurt, "{name}");
    }
}
