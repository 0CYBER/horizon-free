use super::boats::Boat;
use super::minecarts::{CartKind, Minecart};
use super::trident::ThrownTrident;
use horizon_client::projectiles::{Projectile, ProjectileKind};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

const TOP: f64 = 65.0;

fn with_snow(test: impl FnOnce(&mut super::Game<'_>)) {
    super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        let snow = game
            .pack
            .assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        for y in 60..65 {
            game.world.set(8, y, 8, snow).unwrap();
            game.world.set(12, y, 8, snow).unwrap();
        }
        // The forced chunk ticks entities once its ticket is applied.
        game.tickets.update(None);
        test(game);
    });
}

/// `PowderSnowBlock.entityInside` holds a cart (`makeStuckInBlock`) and forgets
/// its fall, before the drop of that move counts.
#[test]
#[ignore = "daily"]
fn powder_snow_holds_a_cart_and_forgets_its_fall() {
    with_snow(|game| {
        let mut cart = Minecart::new(1, CartKind::Rideable, Vec3::new(8.5, TOP + 0.25, 8.5));
        cart.fall_distance = 2.0;
        game.move_cart(&mut cart, Vec3::new(0.0, -0.5, 0.0));
        assert_eq!(cart.position.y, TOP - 0.25);
        assert_eq!(cart.fall_distance, 0.5);
        game.move_cart(&mut cart, Vec3::new(0.0, -0.5, 0.0));
        assert_eq!(cart.position.y, TOP - 1.0, "1.5 times as far down");
        assert_eq!(cart.velocity, Vec3::ZERO);
    });
}

/// `PowderSnowBlock.getCollisionShape` is 0.9 high for an entity whose
/// `fallDistance` is over 2.5, and empty for one that fell less.
#[test]
#[ignore = "daily"]
fn powder_snow_holds_up_what_fell_far() {
    with_snow(|game| {
        let surface = TOP - 1.0 + f64::from(0.9_f32);
        let at = Vec3::new(8.5, TOP + 0.25, 8.5);
        for (fall, lands) in [(2.5, false), (3.0, true)] {
            let mut cart = Minecart::new(1, CartKind::Rideable, at);
            cart.fall_distance = fall;
            game.move_cart(&mut cart, Vec3::new(0.0, -0.5, 0.0));
            assert_eq!(cart.on_ground, lands, "cart, fall {fall}");
            assert_eq!(cart.position.y == surface, lands, "cart, fall {fall}");

            let mut boat = Boat::new(2, Arc::from("oak"), at, 0.0);
            boat.velocity = Vec3::new(0.0, -0.5, 0.0);
            boat.fall_distance = fall;
            let boat = game.tick_boat(boat, false);
            assert_eq!(boat.on_ground, lands, "boat, fall {fall}");
            assert_eq!(boat.position.y == surface, lands, "boat, fall {fall}");

            let mut trident = ThrownTrident::remote(3, at, 0.0, 0.0);
            trident.velocity = Vec3::new(0.0, -1.0, 0.0);
            trident.fall_distance = fall;
            game.tridents.retain(|_| false);
            game.tridents.push(trident);
            game.tick_tridents();
            assert_eq!(game.tridents[0].in_ground, lands, "trident, fall {fall}");

            let mut arrow = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(12.5, TOP + 0.25, 8.5),
                None,
            );
            arrow.velocity = Vec3::new(0.0, -1.0, 0.0);
            arrow.arrow.as_mut().unwrap().fall_distance = fall;
            game.creatures.projectiles.retain(|_| false);
            game.add_projectile(arrow);
            game.tick_projectiles().unwrap();
            let arrow = &game.creatures.projectiles[0];
            assert_eq!(
                arrow.position.y > surface,
                lands,
                "arrow, fall {fall}: {:?}",
                arrow.position
            );
        }
    });
}

/// `WebBlock.entityInside` forgets the fall before the same move reaches the snow: a burning shot is
/// inside it, melts it, and `Projectile.hitTargetOrDeflectSelf` finds no block to hit.
#[test]
#[ignore = "daily"]
fn a_burning_shot_melts_the_snow_below_a_cobweb_and_flies_on() {
    with_snow(|game| {
        let web = game
            .pack
            .assets
            .registry
            .default_state("minecraft:cobweb")
            .unwrap();
        let snow = game.world.block(12, 64, 8);
        let surface = TOP - 1.0 + f64::from(0.9_f32);
        for burning in [true, false] {
            let fire = if burning { 200 } else { 0 };
            let mut arrow = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(12.5, TOP + 1.5, 8.5),
                None,
            );
            let state = arrow.arrow.as_mut().unwrap();
            (state.fall_distance, state.fire_ticks) = (3.0, fire);
            let mut snowball = Projectile::new(ProjectileKind::Snowball, arrow.position, None);
            (snowball.fall_distance, snowball.fire_ticks) = (3.0, fire);
            for (name, mut shot) in [("arrow", arrow), ("snowball", snowball)] {
                game.world.set(12, 64, 8, snow).unwrap();
                game.world.set(12, 65, 8, web).unwrap();
                shot.velocity = Vec3::new(0.0, -3.0, 0.0);
                game.creatures.projectiles.retain(|_| false);
                game.add_projectile(shot);
                game.tick_projectiles().unwrap();
                let melted = game.world.block(12, 64, 8) != snow;
                assert_eq!(melted, burning, "{name}");
                let flying = game
                    .creatures
                    .projectiles
                    .iter()
                    .any(|p| p.position.y == surface && p.velocity.y < 0.0);
                assert_eq!(flying, burning, "{name}");
            }

            game.world.set(8, 65, 8, web).unwrap();
            let mut trident = ThrownTrident::remote(3, Vec3::new(8.5, TOP + 1.5, 8.5), 0.0, 0.0);
            trident.velocity = Vec3::new(0.0, -3.0, 0.0);
            (trident.fall_distance, trident.fire_ticks) = (3.0, fire);
            game.world.set(8, 64, 8, snow).unwrap();
            game.tridents.retain(|_| false);
            game.tridents.push(trident);
            game.tick_tridents();
            assert_eq!(game.world.block(8, 64, 8) != snow, burning, "trident");
            assert_eq!(game.tridents[0].in_ground, !burning, "trident");
        }
    });
}
