//! `LivingEntity.rideTick` ends a server player's fall: boarding in mid-air saves it (#24871).
use super::*;
use crate::game::{
    minecarts::{CartKind, Minecart},
    native_guest_turn_tests::with_guests,
};
use horizon_client::motion::PlayerMotion;

const CONN: u32 = 12;
const BOAT: u32 = 70;
const CART: u32 = 71;

/// Puts the guest in `vehicle` after a 20 block fall, holding `input`, and ticks it once:
/// its vehicle and the fall it still has.
fn ride(game: &mut Game<'_>, vehicle: Option<u32>, input: u8) -> (Option<u32>, f64) {
    let at = Vec3::new(8.5, 100.0, 8.5);
    let mut motion = PlayerMotion::new(game.motion, at).unwrap();
    motion.fall_distance = 20.0;
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.update_guest(CONN, |g| {
        g.motion = Some(Box::new(motion));
        g.position = [at.x, at.y, at.z];
        (g.vehicle, g.vehicle_order, g.input) = (vehicle, 1, input);
    })
    .unwrap();
    game.guest_vehicle_tick(CONN);
    let g = game.lan.as_ref().unwrap().hub.guest(CONN).unwrap();
    (g.vehicle, g.motion.as_ref().unwrap().fall_distance)
}

#[test]
#[ignore = "daily"]
fn riding_a_boat_or_a_minecart_ends_a_server_players_fall() {
    /// `PlayerInput`'s shift flag.
    const SHIFT: u8 = 32;
    with_guests(|game| {
        let empty = horizon_client::chunk::Chunk::empty(0, 0);
        game.world.chunks.insert((0, 0), Arc::new(empty));
        let at = Vec3::new(8.5, 100.0, 8.5);
        game.boats.push(Boat::new(BOAT, "oak".into(), at, 0.0));
        game.carts.push(Minecart::new(CART, CartKind::Rideable, at));

        assert_eq!(ride(game, None, 0), (None, 20.0), "no vehicle");
        assert_eq!(ride(game, Some(BOAT), 0), (Some(BOAT), 0.0));
        assert_eq!(ride(game, Some(CART), 0), (Some(CART), 0.0));
        // Player.rideTick: a sneaking rider gets out instead, and falls on.
        assert_eq!(ride(game, Some(BOAT), SHIFT), (None, 20.0));
    });
}
