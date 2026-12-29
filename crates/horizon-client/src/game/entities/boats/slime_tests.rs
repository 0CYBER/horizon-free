use super::Boat;
use crate::game::Game;
use crate::game::game_tests::tests::server_game;
use crate::game::minecarts::{CartKind, Minecart};
use horizon_client::chunk::Chunk;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

fn floor(game: &mut Game<'_>, block: &str) {
    let block = game.pack.assets.registry.default_state(block).unwrap();
    for x in 4..13 {
        game.world.set(x, 63, 8, block).unwrap();
    }
}

/// The speed that a boat and a minecart keep of `along` and `down` after one move from rest on a
/// floor of `block`.
fn moved(game: &mut Game<'_>, block: &str, along: f64, down: f64) -> [[f64; 2]; 2] {
    floor(game, block);
    let at = Vec3::new(8.5, 64.0, 8.5);
    let mut boat = Boat::new(1, Arc::from("oak"), at, 0.0);
    // The boat's own tick adds its gravity.
    boat.velocity = Vec3::new(along, 0.04 - down, 0.0);
    let boat = game.tick_boat(boat, false);
    let mut cart = Minecart::new(2, CartKind::Rideable, at);
    cart.velocity = Vec3::new(along, -down, 0.0);
    let delta = cart.velocity;
    game.move_cart(&mut cart, delta);
    assert!(boat.on_ground && cart.on_ground);
    // AbstractBoat.checkFallDamage runs after the bounce.
    assert_eq!(boat.last_yd, boat.velocity.y);
    [boat.velocity, cart.velocity].map(|v| [v.x, v.y])
}

/// `SlimeBlock.stepOn` keeps 0.4 of a slide, once for each `applyEffectsFromBlocks`: a boat's
/// tick runs it twice, a minecart's move once. A landing faster than gravity bounces off slime
/// with 0.8 of its speed (`Entity.restituteMovementAfterCollisions`), too fast for the drag.
/// The boat alone also has the block's friction: 0.6 on stone, 0.8 on slime.
#[test]
#[ignore = "daily"]
fn slime_drags_and_bounces_boats_and_minecarts() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let empty = Arc::new(Chunk::empty(0, 0));
    game.world.chunks.insert((0, 0), empty);
    let cases = [
        ("minecraft:stone", 0.04, [[0.12, 0.0], [0.2, 0.0]]),
        ("minecraft:slime_block", 0.04, [[0.0256, 0.0], [0.08, 0.0]]),
        ("minecraft:stone", 0.5, [[0.12, 0.0], [0.2, 0.0]]),
        ("minecraft:slime_block", 0.5, [[0.16, 0.4], [0.2, 0.4]]),
    ];
    for (block, down, expected) in cases {
        let kept = moved(&mut game, block, 0.2, down);
        for (kept, expected) in kept.iter().flatten().zip(expected.iter().flatten()) {
            assert!(
                (kept - expected).abs() < 1.0e-6,
                "{block} at {down}: {kept} is not {expected}"
            );
        }
    }
}
