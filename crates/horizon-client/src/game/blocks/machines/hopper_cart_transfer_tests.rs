use super::super::{
    boats::Boat,
    minecarts::{CartKind, Minecart},
    native_entity_refs::tests::with_game,
};
use super::Game;
use horizon_client::{containers::BlockEntity, items::ItemStack};
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;

#[test]
#[ignore = "daily"]
fn moving_hopper_cart_only_pulls_while_under_a_chest_boat() {
    let mut resources = None;
    let mut game = super::super::game_tests::tests::server_game(&mut resources);
    let mut cart = Minecart::new(1, CartKind::Hopper, Vec3::new(8.5, 64.0, 8.5));
    game.hopper_cart_suck(&mut cart);
    assert!(cart.items.iter().all(Option::is_none));

    let mut boat = Boat::new(2, "oak".into(), Vec3::new(10.5, 65.0, 8.5), 0.0).with_chest();
    boat.items[0] = Some(ItemStack::new("minecraft:stone", 2));
    game.boats.push(boat);
    cart.position.x = 10.5;
    game.hopper_cart_suck(&mut cart);
    assert_eq!(cart.items[0].as_ref().unwrap().count, 1);

    cart.position.x = 12.5;
    game.hopper_cart_suck(&mut cart);
    assert_eq!(game.boats[0].items[0].as_ref().unwrap().count, 1);
}

#[test]
#[ignore = "daily"]
fn chest_boat_automation_does_not_award_player_loot() {
    use horizon_client::advancements::Tree;
    use horizon_world::loot::PackOverlay;
    use std::sync::Arc;

    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.options.dedicated = None;
        let files = vec![(
        "advancement/parity:boat_loot".into(),
        vec![br#"{"criteria":{"loot":{"trigger":"minecraft:player_generates_container_loot","conditions":{"loot_tables":"minecraft:chests/spawn_bonus_chest"}}}}"#.to_vec()],
    )];
        game.adv.tree = Arc::new(Tree::load_with(
            &game.options.resources.join("data"),
            &PackOverlay {
                files: &files,
                ..PackOverlay::NONE
            },
        ));
        game.adv.loaded = true;
        game.load_server_loot();
        let ai = game.adv.tree.by_id["parity:boat_loot"];
        for player in [false, true] {
            game.next_entity += 1;
            let id = game.next_entity;
            game.boats
                .push(Boat::new(id, "oak".into(), Vec3::new(8.5, 65.0, 8.5), 0.0).with_chest());
            game.persist.raw.insert(
                id,
                Tag::compound([
                    (
                        "LootTable",
                        Tag::String("minecraft:chests/spawn_bonus_chest".into()),
                    ),
                    ("LootTableSeed", Tag::Long(73)),
                ]),
            );
            let i = game.boats.len() - 1;
            game.as_guest(12, |game| {
                game.unpack_boat_loot(i, player);
                assert_eq!(game.adv.progress.done(&game.adv.tree.list[ai]), player);
                // Opening a container automation already unpacked awards nothing.
                game.unpack_boat_loot(i, true);
                assert_eq!(game.adv.progress.done(&game.adv.tree.list[ai]), player);
            })
            .unwrap();
        }
    });
}

#[test]
#[ignore = "daily"]
fn chest_boat_with_items_drops_pending_table_without_rolling() {
    with_game(|game| {
        game.load_server_loot();
        let sentinel = Some(ItemStack::new("minecraft:diamond", 17));
        for open in [false, true] {
            for occupied in [1, 24, 27] {
                game.next_entity += 1;
                let id = game.next_entity;
                let mut boat =
                    Boat::new(id, "oak".into(), Vec3::new(8.5, 65.0, 8.5), 0.0).with_chest();
                if occupied > 1 {
                    boat.items.fill(sentinel.clone());
                    if occupied == 24 {
                        for slot in [0, 13, 26] {
                            boat.items[slot] = None;
                        }
                    }
                } else {
                    boat.items[12] = sentinel.clone();
                }
                let key = (
                    i32::MAX - 15,
                    super::super::minecarts::CART_KEY_Y,
                    id as i32,
                );
                if open {
                    game.world
                        .block_entities
                        .insert(key, BlockEntity::Chest(boat.items.clone()));
                    // The menu copy is authoritative, even if the entity is stale.
                    boat.items.fill(None);
                }
                game.boats.push(boat);
                game.persist.raw.insert(
                    id,
                    Tag::compound([
                        (
                            "LootTable",
                            Tag::String("minecraft:chests/spawn_bonus_chest".into()),
                        ),
                        ("LootTableSeed", Tag::Long(73)),
                    ]),
                );
                let items = game
                    .with_entity_container(id, |g, _| {
                        g.world.block_entities.get(&key).unwrap().slots().to_vec()
                    })
                    .unwrap();
                assert_eq!(items[12], sentinel);
                // `LootTable.fill`: what is there stays, and the roll takes free slots.
                assert_eq!(items.iter().filter(|s| **s == sentinel).count(), occupied);
                assert_eq!(items.iter().flatten().count() > occupied, occupied < 27);
                assert!(game.persist.raw[&id].get("LootTable").is_none());
                assert!(game.persist.raw[&id].get("LootTableSeed").is_none());
                assert_eq!(game.boats.last().unwrap().items, items);
                game.with_entity_container(id, |g, _| {
                    if let Some(BlockEntity::Chest(items)) = g.world.block_entities.get_mut(&key) {
                        items.fill(None);
                    }
                })
                .unwrap();
                game.with_entity_container(id, |g, _| {
                    assert!(
                        g.world
                            .block_entities
                            .get(&key)
                            .unwrap()
                            .slots()
                            .iter()
                            .all(Option::is_none)
                    );
                })
                .unwrap();
                game.release_vehicle_container(id);
            }
        }
    });
}

/// Issue #8668: a hopper minecart takes one item a tick from the container
/// above. `MinecartHopper.tick` has no transfer cooldown in 26.3: it calls
/// `tryConsumeItems` every tick, and `consumedItemThisFrame` caps a tick at
/// one item even though `makeStepAlongTrack` may try too. A whole stack a
/// tick (the old behaviour) or a block hopper's eight-tick cooldown both
/// fail this.
#[test]
#[ignore = "daily"]
fn hopper_cart_takes_one_item_a_tick() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.streaming.forced.insert((0, 0));
        let rail = game
            .pack
            .assets
            .registry
            .default_state("minecraft:rail")
            .unwrap();
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        // A rail holds the cart still; the chest sits in the block the cart
        // pulls from (`getLevelY` is y + 0.5, so the block above is y + 1.5).
        game.world.set(8, 64, 8, rail).unwrap();
        game.world.set(8, 65, 8, chest).unwrap();
        game.world.block_entities.insert(
            (8, 65, 8),
            BlockEntity::Chest(vec![Some(ItemStack::new("minecraft:stone", 64)); 27]),
        );
        game.next_entity += 1;
        let id = game.next_entity;
        let mut cart = Minecart::new(id, CartKind::Hopper, Vec3::new(8.5, 64.0625, 8.5));
        cart.enabled = true;
        game.carts.push(cart);
        let count = |game: &Game<'_>| {
            let in_chest: u32 = match game.world.block_entities.get(&(8, 65, 8)) {
                Some(BlockEntity::Chest(s)) => s.iter().flatten().map(|s| s.count).sum(),
                _ => 0,
            };
            let in_cart: u32 = game
                .carts
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .items
                .iter()
                .flatten()
                .map(|s| s.count)
                .sum();
            (in_chest, in_cart)
        };
        let (before_chest, before_cart) = count(game);
        for _ in 0..20 {
            game.tick_carts();
        }
        let (after_chest, after_cart) = count(game);
        assert_eq!(before_chest, 27 * 64);
        assert_eq!(before_cart, 0);
        assert_eq!(before_chest - after_chest, after_cart - before_cart);
        assert_eq!(
            after_cart, 20,
            "one item a tick, not a stack nor eight ticks"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_hopper_finds_resized_vehicles_even_after_the_listener_is_disabled() {
    struct Wide;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Wide {
        fn entity_size(&self, _: &dyn mod_api::Host, event: &mut mod_api::EntitySizeEvent<'_>) {
            event.size[0] = 12.0;
        }
    }

    let mods = vec![mod_api::ModEntry::new("wide", Box::new(Wide))].into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        // Both lists are long enough for the grid. The last two vehicles reach
        // the hopper from a cell outside the search for vanilla-sized boxes.
        for id in 1..=40 {
            let at = Vec3::new(if id == 40 { 13.5 } else { 30.0 }, 65.0, 8.5);
            game.boats
                .push(Boat::new(id, "oak".into(), at, 0.0).with_chest());
            game.carts
                .push(Minecart::new(id + 100, CartKind::Chest, at));
        }
        let above = [8.5, 65.5, 8.5];
        assert!(game.container_entities_at(above).is_empty());
        game.native_boat_sizes();
        game.native_cart_sizes();
        assert!(mod_api::__private::set_mod_enabled("wide", false));
        assert_eq!(game.container_entities_at(above), [140, 40]);
    });
}
