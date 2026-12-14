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

/// A guest-ridden cart's first tick runs in the guest's turn, before
/// `tick_carts`' lava pass: `Entity.isInLava` is still false on that tick, so
/// the tick-end hurt and fall halving wait for its second, while the
/// `entityInside` hurt lands on the first.
#[test]
#[ignore = "daily"]
fn a_guest_ridden_carts_first_tick_in_lava_hurts_once() {
    let guests: Vec<(u32, &str, f64)> = vec![(2, "Rider", 8.5)];
    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &guests);
    for _ in 0..3 {
        game.tick_lan_packets();
        game.tick_guests();
    }
    let lava = game
        .pack
        .assets
        .registry
        .default_state("minecraft:lava")
        .unwrap();
    game.world.set(8, 64, 8, lava).unwrap();
    game.carts.push(Minecart::new(
        7_001,
        CartKind::Tnt,
        Vec3::new(8.5, 64.0, 8.5),
    ));
    game.carts.update(0, |c| c.fall_distance = 4.0);
    rec(&mut game, 2, |g| {
        g.vehicle = Some(7_001);
        g.position = [8.5, 64.0, 8.5];
    });
    // The guest's turn ticks the cart (its first tick); the cart pass after
    // it runs the lava hurts.
    game.tick_guests();
    game.tick_carts();
    let cart = &game.carts[0];
    assert_eq!(cart.damage, 40.0, "one lava hurt on the first tick");
    assert!(cart.fuse >= 0, "the hurt primed the TNT cart");
    // The fall only grew by the tick's own drop (gravity over one tick);
    // halving would have put it near 2.
    assert!(
        (4.0..4.1).contains(&cart.fall_distance),
        "no halving on the first tick: {}",
        cart.fall_distance
    );
    game.tick_guests();
    game.tick_carts();
    let cart = &game.carts[0];
    // The second tick counts the first hurt down by one, then both hurts
    // land (40 + 40 over the remaining 39) and the fall halves.
    assert_eq!(cart.damage, 119.0, "both lava hurts on the second tick");
    assert!(
        (2.0..2.2).contains(&cart.fall_distance),
        "the second tick halves the fall: {}",
        cart.fall_distance
    );
}

/// `AbstractMinecart.push`'s guard is `hasPassenger` on the cart pushed:
/// a guest riding one cart pushes the neighbouring cart its box reaches,
/// and never its own.
#[test]
#[ignore = "daily"]
fn a_rider_pushes_the_neighbouring_cart_but_not_its_own() {
    let guests: Vec<(u32, &str, f64)> = vec![(2, "Rider", 10.55)];
    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &guests);
    for _ in 0..3 {
        game.tick_lan_packets();
        game.tick_guests();
    }
    // Two carts side by side under the rider: its own (7001) and the next.
    for (id, at) in [(7_001, [10.2, 100.0, 8.4]), (7_002, [10.9, 100.0, 8.4])] {
        game.carts.push(Minecart::new(
            id,
            CartKind::Rideable,
            Vec3::new(at[0], at[1], at[2]),
        ));
    }
    rec(&mut game, 2, |g| {
        g.vehicle = Some(7_001);
        g.position = [10.55, 100.0, 8.4];
    });
    game.push_carts();
    let pushed = game
        .carts
        .iter()
        .map(|c| (c.id, c.velocity.x, c.velocity.z))
        .collect::<Vec<_>>();
    assert_eq!(
        pushed[0].1.abs() + pushed[0].2.abs(),
        0.0,
        "the rider's own cart is not pushed: {pushed:?}"
    );
    assert!(
        pushed[1].1.abs() + pushed[1].2.abs() > 0.0,
        "the neighbouring cart is pushed: {pushed:?}"
    );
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
