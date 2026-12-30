//! A cart's landing (`Entity.updateFallDistanceAndCheckFallDamage`): its riders take the fall
//! (`propagateFallToPassengers`), water it ends in takes the fall away, and a boat hands on none.
use super::*;
use crate::game::{
    boats::Boat,
    native_entity_refs::tests::{with_client_game, with_game},
    native_guest_turn_tests::with_guests,
};

const CONN: u32 = 12;
const VEHICLE: u32 = 70;

/// A stone floor at y 63, `landing` on it.
fn floor(game: &mut Game<'_>, landing: &str) {
    let empty = horizon_client::chunk::Chunk::empty(0, 0);
    game.world.chunks.insert((0, 0), Arc::new(empty));
    let registry = &game.pack.assets.registry;
    for (y, name) in [(63, "minecraft:stone"), (64, landing)] {
        let state = registry.default_state(name).unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, y, z, state).unwrap();
            }
        }
    }
}
/// Seats the guest in the vehicle and gives back its health.
fn seat(game: &mut Game<'_>, at: Vec3) -> f32 {
    let motion = horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap();
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.update_guest(CONN, |g| {
        g.motion = Some(Box::new(motion));
        g.position = [at.x, at.y, at.z];
        g.loaded = true;
        // PlayerLoaded came in: until then nothing hurts it.
        g.load_timeout = 0;
        (g.vehicle, g.vehicle_order) = (Some(VEHICLE), 1);
    })
    .unwrap();
    health(game)
}
fn health(game: &Game<'_>) -> f32 {
    game.lan.as_ref().unwrap().hub.guest(CONN).unwrap().health
}

#[test]
#[ignore = "daily"]
fn a_minecart_that_falls_ten_blocks_hurts_its_rider() {
    with_guests(|game| {
        floor(game, "minecraft:air");
        let at = Vec3::new(8.5, 74.0, 8.5);
        game.carts
            .push(Minecart::new(VEHICLE, CartKind::Rideable, at));
        assert_eq!(seat(game, at), 20.0);
        for _ in 0..60 {
            let mut cart = game.carts[0].clone();
            assert!(game.tick_cart(&mut cart, [0.0; 2], 0, &mut CartIndex::default()));
            assert!(game.store_cart_back(0, cart));
            game.cart_rider_falls(VEHICLE, 0);
        }
        assert_eq!(game.carts[0].position.y, 64.0);
        // Under OldMinecartBehavior's gravity (0.04) and drag (0.95) it fell 9.606 blocks before
        // the landing tick: floor(9.606 - 3). That tick's own 0.394 comes separately.
        assert_eq!(health(game), 14.0);
    });
}

#[test]
#[ignore = "daily"]
fn a_boat_that_falls_ten_blocks_does_not_hurt_its_rider() {
    with_guests(|game| {
        floor(game, "minecraft:air");
        let at = Vec3::new(8.5, 74.0, 8.5);
        game.boats.push(Boat::new(VEHICLE, "oak".into(), at, 0.0));
        assert_eq!(seat(game, at), 20.0);
        for _ in 0..60 {
            let boat = game.tick_boat(game.boats[0].clone(), false);
            game.boats.update(0, |b| *b = boat);
        }
        assert_eq!(game.boats[0].position.y, 64.0);
        assert_eq!(health(game), 20.0);
    });
}

/// NewMinecartBehavior applies effects twice, first for the recorded move,
/// then from the old position. Each pass counts the drop, even off rails.
#[test]
#[ignore = "daily"]
fn an_experimental_cart_counts_the_drop_on_both_passes() {
    with_game(|game| {
        let mut features = game.level.enabled_features.to_vec();
        features.push("minecraft:minecart_improvements".into());
        game.level.enabled_features = features.into();
        game.ui.rules =
            horizon_client::gamerules::GameRules::with_features(&game.level.enabled_features);
        for (block, first, second) in [
            ("minecraft:air", 4.08, 4.235_999_999_046),
            ("minecraft:lava", 2.04, 0.284_249_999_821),
        ] {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let state = game.pack.assets.registry.default_state(block).unwrap();
            game.world.set(8, 64, 8, state).unwrap();
            let mut cart = Minecart::new(VEHICLE, CartKind::Rideable, Vec3::new(8.5, 64.0, 8.5));
            cart.fall_distance = 4.0;
            // Values from AbstractMinecart.tick on the pinned 26.4.1 server.
            for expected in [first, second] {
                assert!(game.tick_cart(&mut cart, [0.0; 2], 0, &mut CartIndex::default()));
                assert!(
                    (cart.fall_distance - expected).abs() < 1e-9,
                    "{block}: expected {expected}, got {}",
                    cart.fall_distance
                );
            }
        }
    });
}

/// SpeleothemBlock.fallOn passes the stalagmite source through the cart
/// to the rider. The combat record chooses the player's death message.
#[test]
#[ignore = "daily"]
fn a_cart_landing_on_a_dripstone_tip_credits_the_stalagmite() {
    with_game(|game| {
        floor(game, "minecraft:air");
        let tip = game
            .pack
            .assets
            .registry
            .id_by_properties(
                "minecraft:pointed_dripstone",
                &[
                    ("thickness", "tip"),
                    ("vertical_direction", "up"),
                    ("waterlogged", "false"),
                ],
            )
            .unwrap();
        game.world.set(8, 64, 8, tip).unwrap();
        let at = Vec3::new(8.5, 65.5, 8.5);
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
        game.riding = Some(VEHICLE);
        let mut cart = Minecart::new(VEHICLE, CartKind::Rideable, at);
        cart.fall_distance = 12.0;
        game.move_cart(&mut cart, Vec3::new(0.0, -2.0, 0.0));
        assert!(cart.on_ground);
        game.carts.push(cart);
        game.cart_rider_falls(VEHICLE, 0);
        let events = std::mem::take(&mut game.player.as_mut().unwrap().events);
        game.record_combat(&events);
        assert_eq!(game.player.as_ref().unwrap().health.health(), 0.0);
        let message = game.combat_death_message_for(horizon_client::text::Text::literal("Rider"));
        assert_eq!(message.translation_key(), Some("death.attack.stalagmite"));
    });
}

/// The fall so far lands before the move's own drop does (`AbstractMinecart.move`).
#[test]
#[ignore = "daily"]
fn water_where_a_cart_lands_takes_its_fall_away() {
    let land = |game: &mut Game<'_>, landing: &str, kind: CartKind| {
        floor(game, landing);
        let mut cart = Minecart::new(VEHICLE, kind, Vec3::new(8.5, 64.5, 8.5));
        cart.fall_distance = 10.0;
        game.move_cart(&mut cart, Vec3::new(0.0, -1.0, 0.0));
        assert!(cart.on_ground);
        let falls: Vec<_> = (cart.rider_falls.iter())
            .map(|fall| (fall.distance, fall.modifier))
            .collect();
        (cart.fall_blast, falls)
    };
    with_game(|game| {
        let falls = vec![(10.0, 1.0), (0.5, 1.0)];
        assert_eq!(
            land(game, "minecraft:air", CartKind::Rideable),
            (None, falls.clone())
        );
        assert_eq!(
            land(game, "minecraft:air", CartKind::Tnt),
            (Some(1.0), falls)
        );
        for kind in [CartKind::Rideable, CartKind::Tnt] {
            assert_eq!(land(game, "minecraft:water", kind), (None, Vec::new()));
        }
    });
    // A server's cart: what it does to its riders is the server's to say.
    with_client_game(|game| {
        assert_eq!(
            land(game, "minecraft:air", CartKind::Rideable),
            (None, Vec::new())
        );
    });
}

/// `propagateFallToPassengers` runs inside the move, before the tick's
/// `pushAndPickupEntities`: a mob the landing cart only just picks up made no fall.
#[test]
#[ignore = "daily"]
fn a_mob_a_cart_picks_up_as_it_lands_takes_no_fall() {
    let land = |game: &mut Game<'_>, aboard: bool| {
        floor(game, "minecraft:air");
        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let at = Vec3::new(8.5, 64.5, 8.5);
        let mut pig = horizon_client::mobs::Mob::new(3, pig, Vec3::new(9.3, 64.0, 8.5), 0.0);
        pig.extra.mount = aboard.then_some(VEHICLE);
        game.mobs.clear();
        game.mobs.push(pig);
        let mut cart = Minecart::new(VEHICLE, CartKind::Rideable, at);
        cart.fall_distance = 7.0;
        cart.velocity = Vec3::new(0.3, -1.0, 0.0);
        game.carts.clear();
        game.carts.push(cart);
        let mut cart = game.carts[0].clone();
        assert!(game.tick_cart(&mut cart, [0.0; 2], 0, &mut CartIndex::default()));
        assert!(cart.on_ground);
        assert!(game.store_cart_back(0, cart));
        assert_eq!(game.mobs[0].extra.mount, Some(VEHICLE));
        let before = game.mobs[0].health;
        game.cart_rider_falls(VEHICLE, 0);
        before - game.mobs[0].health
    };
    with_game(|game| {
        assert_eq!(land(game, true), 4.0, "a rider takes the fall");
        assert_eq!(land(game, false), 0.0, "picked up after the landing");
    });
}
