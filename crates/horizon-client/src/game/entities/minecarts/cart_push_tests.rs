use super::{CartKind, Minecart};
use horizon_client::{items::ItemStack, save::PendingContainerLoot};
use horizon_core::geometry::Vec3;

/// Two chest carts pushed apart (`OldMinecartBehavior.pushAndPickupEntities`):
/// the push runs on copies of the ticked cart, and the one still holding
/// its mineshaft roll keeps the roll, so it is saved as its loot table.
#[test]
#[ignore = "daily"]
fn a_pushed_chest_cart_keeps_its_pending_loot() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 4..13 {
            for z in 4..13 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        let items = vec![Some(ItemStack::new("minecraft:rail", 12)); 27];
        let loot = PendingContainerLoot {
            table: horizon_core::nbt::Tag::String("minecraft:chests/abandoned_mineshaft".into()),
            seed: Some(horizon_core::nbt::Tag::Long(42)),
        };
        let mut rolled = Minecart::new(1, CartKind::Chest, Vec3::new(8.3, 64.0, 8.5));
        rolled.items = items;
        rolled.loot = Some(loot.clone());
        game.carts.push(rolled);
        // Facing along X (yaw 0) and 0.4 apart on X: the old behaviour pushes.
        game.carts
            .push(Minecart::new(2, CartKind::Chest, Vec3::new(8.7, 64.0, 8.5)));
        for _ in 0..5 {
            game.tick_carts();
        }
        let cart = |id| game.carts.iter().find(|c| c.id == id).unwrap();
        assert!(
            cart(2).position.x - cart(1).position.x > 0.4,
            "the carts were pushed apart: {} {}",
            cart(1).position.x,
            cart(2).position.x
        );
        assert_eq!(cart(1).loot.as_ref(), Some(&loot));
        assert_eq!(cart(2).loot, None);
    });
}

/// `OldMinecartBehavior.pushAndPickupEntities` for carts: a moving rideable
/// cart only pushes what `EntitySelector.pushableBy(cart)` allows, by its
/// own team's collision rule and the target's; a still cart keeps vanilla's
/// unfiltered minecart push.
#[test]
#[ignore = "daily"]
fn a_moving_carts_team_rules_which_carts_it_pushes() {
    use crate::game::{Game, commands::Target};
    use horizon_client::scoreboard::CollisionRule;

    /// Puts a cart on a team of its own, as `/team join` would.
    fn on_a_team(game: &mut Game<'_>, id: u32, rule: CollisionRule) {
        let name = game.holder_name(Target::Cart(id)).expect("a cart's UUID");
        let team = format!("cart-{id}");
        game.score.board.add_team(&team).collision_rule = rule;
        game.score.board.add_to_team(&name, &team);
    }
    /// Pushes with cart `pusher` moving at `velocity`, and returns the
    /// target's velocity afterwards.
    fn push_apart(game: &mut Game<'_>, pusher: usize, target: usize, velocity: Vec3) -> Vec3 {
        game.carts.update(target, |cart| cart.velocity = Vec3::ZERO);
        game.carts.update(pusher, |cart| cart.velocity = velocity);
        let mut index = super::CartIndex::default();
        game.push_from_cart(pusher, &mut index);
        game.carts[target].velocity
    }

    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    // Cart 2 moves east, into cart 1's box; yaw 0 faces east, along the push.
    game.carts.push(Minecart::new(
        1,
        CartKind::Rideable,
        Vec3::new(8.5, 64.0, 8.5),
    ));
    game.carts.push(Minecart::new(
        2,
        CartKind::Rideable,
        Vec3::new(8.1, 64.0, 8.5),
    ));
    let east = Vec3::new(0.2, 0.0, 0.0);
    // No teams: the moving cart pushes the still one.
    assert_ne!(
        push_apart(&mut game, 1, 0, east),
        Vec3::ZERO,
        "the moving cart pushes the still one"
    );
    // The target's `never` rule holds the push back.
    on_a_team(&mut game, 1, CollisionRule::Never);
    assert_eq!(
        push_apart(&mut game, 1, 0, east),
        Vec3::ZERO,
        "the target's collisionRule never keeps it off"
    );
    // The moving cart's own rule does too.
    game.score.board.remove_team("cart-1");
    on_a_team(&mut game, 2, CollisionRule::Never);
    assert_eq!(
        push_apart(&mut game, 1, 0, east),
        Vec3::ZERO,
        "the moving cart's collisionRule never keeps it off"
    );
    // Allies with `pushOwnTeam` do not push each other.
    game.score.board.remove_team("cart-2");
    on_a_team(&mut game, 1, CollisionRule::PushOwnTeam);
    let name = game.holder_name(Target::Cart(2)).expect("a cart's UUID");
    game.score.board.add_to_team(&name, "cart-1");
    assert_eq!(
        push_apart(&mut game, 1, 0, east),
        Vec3::ZERO,
        "pushOwnTeam keeps allies apart"
    );
    // A still cart is vanilla's else branch: no team filter at all.
    assert_ne!(
        push_apart(&mut game, 1, 0, Vec3::ZERO),
        Vec3::ZERO,
        "a still cart pushes the minecart in its box whatever the teams"
    );
}

/// `EntitySelector.pushableBy(cart)` for mobs: a moving rideable cart on a
/// `never` team neither boards nor pushes the cow in its path.
#[test]
#[ignore = "daily"]
fn a_moving_carts_team_keeps_it_from_boarding_a_cow() {
    use crate::game::commands::Target;
    use horizon_client::{mobs::Mob, scoreboard::CollisionRule};

    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let kind = game.res.mob_types().get("minecraft:cow").cloned().unwrap();
    let mut cart = Minecart::new(2, CartKind::Rideable, Vec3::new(8.5, 64.0, 8.5));
    cart.velocity = Vec3::new(0.2, 0.0, 0.0);
    game.carts.push(cart);
    let at = Vec3::new(8.5, 64.0, 8.5);
    game.mobs.push(Mob::new(7, kind, at, 0.0));
    let mut index = super::CartIndex::default();
    game.push_from_cart(0, &mut index);
    assert_eq!(
        game.mobs[0].extra.mount,
        Some(2),
        "the cow boards the empty moving cart"
    );
    game.mobs[0].extra.mount = None;
    game.mobs[0].velocity = Vec3::ZERO;
    // The cart's own `never` rule: no boarding and no push.
    let name = game.holder_name(Target::Cart(2)).expect("a cart's UUID");
    game.score.board.add_team("cart-2").collision_rule = CollisionRule::Never;
    game.score.board.add_to_team(&name, "cart-2");
    game.carts
        .update(0, |cart| cart.velocity = Vec3::new(0.2, 0.0, 0.0));
    let mut index = super::CartIndex::default();
    game.push_from_cart(0, &mut index);
    assert_eq!(
        game.mobs[0].extra.mount, None,
        "the cart's collisionRule never keeps the cow off"
    );
    assert_eq!(
        game.mobs[0].velocity,
        Vec3::ZERO,
        "and the cow is not pushed either"
    );
}
