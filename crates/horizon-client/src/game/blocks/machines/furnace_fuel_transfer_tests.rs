use super::*;
use crate::game::native_entity_refs::tests::with_game;

#[test]
#[ignore = "daily"]
fn hopper_furnace_fuel_transfer_respects_stack_components() {
    with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let hopper_pos = (8, 64, 8);
        let furnace_pos = (9, 64, 8);
        for (pos, block) in [
            (hopper_pos, "minecraft:hopper"),
            (furnace_pos, "minecraft:furnace"),
        ] {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            game.world.set(pos.0, pos.1, pos.2, state).unwrap();
        }
        let fresh_furnace = || {
            BlockEntity::Furnace(crate::containers::Furnace {
                kind: crate::containers::FurnaceKind::Furnace,
                items: [None, None, None],
                lit_remaining: 0,
                lit_total: 0,
                cooking_timer: 0,
                cooking_total: 200,
                speed: 1.0,
                recipes_used: Default::default(),
            })
        };
        let default = ItemStack::new("minecraft:coal", 2);
        let mut custom = ItemStack::new("minecraft:stone", 2);
        custom.data_mut().set_loot_component(
            "minecraft:cooking_fuel",
            &Some(
                horizon_core::json_nbt::json_to_tag(
                    &serde_json::json!({"burn_time": 20, "speed_multiplier": 1.0}),
                )
                .unwrap(),
            ),
        );
        let mut removed = default.clone();
        removed.data_mut().set_other(
            "!minecraft:cooking_fuel",
            Some(horizon_core::nbt::Tag::Compound(Default::default())),
        );
        for (stack, accepted) in [
            (default, true),
            (custom, true),
            (removed, false),
            (ItemStack::new("minecraft:stone", 2), false),
        ] {
            game.world
                .block_entities
                .insert(hopper_pos, BlockEntity::Chest(vec![Some(stack); 5]));
            game.world
                .block_entities
                .insert(furnace_pos, fresh_furnace());
            let containers = game.containers();
            let hopper = containers.view(hopper_pos, false).unwrap();
            let furnace = containers.view(furnace_pos, false).unwrap();
            let fuel = containers.get(&hopper, 0).unwrap();
            assert_eq!(containers.can_place(&furnace, 1, fuel), accepted);
            assert_eq!(
                game.eject_into(hopper_pos, &hopper, &furnace, Direction::West),
                accepted
            );
            let containers = game.containers();
            assert_eq!(
                containers.get(&hopper, 0).unwrap().count,
                if accepted { 1 } else { 2 }
            );
            assert_eq!(
                containers.get(&furnace, 1).map(|s| s.count),
                accepted.then_some(1)
            );
        }
        // A bucket carrying cooking_fuel is fuel first (vanilla's
        // `has(COOKING_FUEL)` comes before the bucket clause): it may go
        // onto a bucket already in the fuel slot; a plain bucket may not.
        let mut fuel_bucket = ItemStack::new("minecraft:bucket", 1);
        fuel_bucket.data_mut().set_loot_component(
            "minecraft:cooking_fuel",
            &Some(
                horizon_core::json_nbt::json_to_tag(
                    &serde_json::json!({"burn_time": 20, "speed_multiplier": 1.0}),
                )
                .unwrap(),
            ),
        );
        for (stack, accepted) in [
            (fuel_bucket, true),
            (ItemStack::new("minecraft:bucket", 1), false),
        ] {
            game.world
                .block_entities
                .insert(hopper_pos, BlockEntity::Chest(vec![Some(stack.clone()); 5]));
            game.world.block_entities.insert(
                furnace_pos,
                BlockEntity::Furnace(crate::containers::Furnace {
                    kind: crate::containers::FurnaceKind::Furnace,
                    items: [None, Some(ItemStack::new("minecraft:bucket", 1)), None],
                    lit_remaining: 0,
                    lit_total: 0,
                    cooking_timer: 0,
                    cooking_total: 200,
                    speed: 1.0,
                    recipes_used: Default::default(),
                }),
            );
            let containers = game.containers();
            let hopper = containers.view(hopper_pos, false).unwrap();
            let furnace = containers.view(furnace_pos, false).unwrap();
            let offered = containers.get(&hopper, 0).unwrap();
            assert_eq!(
                containers.can_place(&furnace, 1, offered),
                accepted,
                "{stack:?}"
            );
        }
    });
}
