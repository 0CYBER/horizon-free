use super::super::boats::Boat;
use super::{CartHit, CartKind, Minecart};
use horizon_client::items::ItemStack;
use horizon_core::geometry::Vec3;
use horizon_core::random::{LegacyRandom, RandomSource};
use std::sync::Arc;

/// Advances `r` past the draws a spill takes from the level random, as
/// vanilla's `Containers.dropContents` takes them: for each slot
/// (`Containers.dropItemStack`) its spot, then for each pile the split
/// size and the triangle motion. Every count here is at most 10, so a
/// slot with items is a single pile.
fn vanilla_spill_draws(r: &mut LegacyRandom, counts: &[u32]) {
    for &count in counts {
        for _ in 0..3 {
            r.next_double();
        }
        if count > 0 {
            let _ = r.next_int_bound(21);
            for _ in 0..3 {
                r.triangle(0.0, 0.114_850_001_711_398_36);
            }
        }
    }
}

/// A chest boat or chest minecart broken with entity_drops on spills its
/// slots in `remove` and then the emptied container again in
/// `chestVehicleDestroyed`; the hull item takes the item entity's own
/// random. The level random must end where vanilla's does.
#[test]
#[ignore = "daily"]
fn a_broken_chest_vehicle_draws_the_level_random_like_vanilla() {
    let mut slots = vec![None; 27];
    slots[0] = Some(ItemStack::new("minecraft:diamond", 5));
    slots[4] = Some(ItemStack::new("minecraft:dirt", 8));
    let mut counts = vec![0; 27];
    counts[0] = 5;
    counts[4] = 8;
    for boat in [true, false] {
        crate::game::native_entity_refs::tests::with_game(|game| {
            assert!(
                game.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS)
            );
            let at = Vec3::new(8.5, 64.0, 8.5);
            if boat {
                let mut b = Boat::new(1, Arc::from("oak"), at, 0.0);
                b.chest = true;
                b.items = slots.clone();
                game.boats.push(b);
            } else {
                let mut c = Minecart::new(1, CartKind::Chest, at);
                c.items = slots.clone();
                game.carts.push(c);
            }
            game.world.random.set_seed(1234);
            if boat {
                assert_eq!(game.hurt_boat_result(0, 100.0, false, None), Some(true));
                assert!(game.boats.is_empty());
            } else {
                assert!(game.hurt_cart_result(0, 100.0, false, false, CartHit::default()));
                assert!(game.carts.is_empty());
            }
            let mut expected = LegacyRandom::new(1234);
            vanilla_spill_draws(&mut expected, &counts);
            vanilla_spill_draws(&mut expected, &[0; 27]);
            assert_eq!(
                game.world.random.next_long(),
                expected.next_long(),
                "boat: {boat}"
            );
            // The two piles and the hull item.
            assert_eq!(game.dropped.len(), 3, "boat: {boat}");
        });
    }
}

fn place_fire(game: &mut super::Game<'_>) {
    game.world
        .chunks
        .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
    let fire = game
        .pack
        .assets
        .registry
        .default_state("minecraft:fire")
        .unwrap();
    game.world.set(8, 64, 8, fire).unwrap();
}

/// `BaseFireBlock.entityInside`: a cart in a fire block takes `inFire`
/// damage every tick (1 damage is 10 on the cart's counter, which decays
/// by 1 a tick) and breaks past 40.
#[test]
#[ignore = "daily"]
fn a_cart_in_fire_takes_fire_damage_and_breaks() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        place_fire(game);
        game.carts.push(Minecart::new(
            1,
            CartKind::Rideable,
            Vec3::new(8.5, 64.0, 8.5),
        ));
        game.cart_fire_tick(1, 0);
        assert_eq!(game.carts[0].damage, 10.0);
        for _ in 0..3 {
            game.cart_fire_tick(1, 0);
        }
        assert_eq!(game.carts[0].damage, 40.0);
        game.cart_fire_tick(1, 0);
        assert!(game.carts.is_empty());
    });
}

/// `BaseFireBlock.fireIgnite` lights a cart for 8 seconds (160 ticks) and
/// `Entity.isInvulnerable` only stops the `inFire` hurt, not the ignition.
#[test]
#[ignore = "daily"]
fn an_invulnerable_cart_in_fire_is_lit_but_not_hurt() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        place_fire(game);
        game.carts.push(Minecart::new(
            1,
            CartKind::Rideable,
            Vec3::new(8.5, 64.0, 8.5),
        ));
        let mut tag = horizon_core::nbt::Compound::new();
        tag.insert("Invulnerable".into(), horizon_core::nbt::Tag::Byte(1));
        game.persist
            .raw
            .insert(1, horizon_core::nbt::Tag::Compound(tag));
        game.cart_fire_tick(1, 0);
        assert_eq!(game.carts[0].damage, 0.0);
        let fire_ticks = game.persist.raw[&1]
            .get("Fire")
            .and_then(horizon_client::nbt_path::int_value);
        assert_eq!(fire_ticks, Some(160));
    });
}

/// Powder snow counts a cart's freeze up (`InsideBlockEffectType.FREEZE`);
/// fire then lights it, and `Entity.igniteForTicks`' `clearFreeze`
/// resets the count.
#[test]
#[ignore = "daily"]
fn fire_ignition_clears_a_carts_powder_snow_freeze() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let snow = game
            .pack
            .assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        game.world.set(8, 64, 8, snow).unwrap();
        let mut cart = Minecart::new(1, CartKind::Rideable, Vec3::new(8.5, 64.0, 8.5));
        game.cart_block_effects(&mut cart, None);
        assert_eq!(cart.ticks_frozen, 1, "powder snow froze the cart once");
        cart.ticks_frozen = 37;
        game.carts.push(cart);
        let fire = game
            .pack
            .assets
            .registry
            .default_state("minecraft:fire")
            .unwrap();
        game.world.set(8, 64, 8, fire).unwrap();
        game.cart_fire_tick(1, 0);
        assert_eq!(game.carts[0].ticks_frozen, 0, "ignition clears the freeze");
        let fire_ticks = game.persist.raw[&1]
            .get("Fire")
            .and_then(horizon_client::nbt_path::int_value);
        assert_eq!(fire_ticks, Some(160));
    });
}

/// `AbstractMinecart.move` and `OldMinecartBehavior.tick` apply block
/// effects at the position the cart has then: a cart that started in fire
/// and ended clear of it is hurt only by the application right after its
/// move (once), and one that never touched fire is not hurt at all.
#[test]
#[ignore = "daily"]
fn a_cart_is_hurt_by_fire_at_the_positions_the_effects_apply_at() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        place_fire(game);
        // Started overlapping the fire, ended a block away: no hurt.
        let mut cart = Minecart::new(1, CartKind::Rideable, Vec3::new(10.5, 64.0, 8.5));
        cart.previous = Vec3::new(8.9, 64.0, 8.5);
        game.carts.push(cart);
        game.cart_fire_tick(1, 0);
        assert_eq!(game.carts[0].damage, 0.0);
        // In the fire only right after the move: one application hurts.
        game.carts
            .update(0, |c| c.fire_move_at = Some(Vec3::new(8.5, 64.0, 8.5)));
        game.cart_fire_tick(1, 0);
        assert_eq!(game.carts[0].damage, 10.0);
        assert!(game.carts[0].fire_move_at.is_none());
    });
}
