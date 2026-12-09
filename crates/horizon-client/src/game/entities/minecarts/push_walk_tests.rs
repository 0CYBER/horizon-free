//! The players' push of the carts with the prefilter (the players no cart is near are not looked at) gives
//! the walk over every player's result: each cart's velocity bit for bit. Needs prepared resources
//! (`HORIZON_TEST_RESOURCES`), like the other guest tests.
use super::*;
use crate::game::lan_mobs::view_tests::{game_of, rec};

/// The carts' velocities (as bits) after one push, with the prefilter on or off.
fn pushed(prefilter: bool) -> Vec<(u32, [u64; 3])> {
    CART_PREFILTER_OFF.set(!prefilter);
    let names: Vec<String> = (0..60).map(|i| format!("G{i}")).collect();
    let guests: Vec<(u32, &str, f64)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (i as u32 + 2, n.as_str(), 2.5 + i as f64 * 0.5))
        .collect();
    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &guests);
    for _ in 0..3 {
        game.tick_lan_packets();
        game.tick_guests();
    }
    // Carts in the middle of the crowd, at its edge, off to the side, and far away; two players ride one.
    for (id, at) in [
        (7_000, [10.2, 100.0, 8.4]),
        (7_001, [20.7, 100.0, 8.6]),
        (7_002, [40.0, 100.0, 8.5]),
        (7_003, [5.0, 100.0, 60.0]),
        (7_004, [900.0, 100.0, 8.5]),
    ] {
        game.carts.push(Minecart::new(
            id,
            CartKind::Rideable,
            Vec3::new(at[0], at[1], at[2]),
        ));
    }
    rec(&mut game, 12, |g| g.vehicle = Some(7_001));
    rec(&mut game, 30, |g| g.vehicle = Some(7_004));
    // One in spectator mode, one dead: neither pushes.
    rec(&mut game, 14, |g| g.game_mode = 3);
    rec(&mut game, 16, |g| g.dead = true);
    game.push_carts();
    let velocities = game
        .carts
        .iter()
        .map(|c| {
            (
                c.id,
                [c.velocity.x, c.velocity.y, c.velocity.z].map(f64::to_bits),
            )
        })
        .collect();
    CART_PREFILTER_OFF.set(false);
    velocities
}

#[test]
#[ignore = "daily"]
fn the_prefiltered_push_of_the_carts_is_the_walk_over_every_player() {
    let walked = pushed(false);
    let filtered = pushed(true);
    assert_eq!(filtered, walked);
    assert!(
        walked.iter().any(|(_, v)| v.iter().any(|&b| b != 0)),
        "a player pushed a cart"
    );
}
