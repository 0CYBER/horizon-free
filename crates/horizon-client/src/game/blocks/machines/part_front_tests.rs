use super::super::native_entity_refs::tests::{declared_part_root, with_game_at};
use horizon_client::chunk::Chunk;
use horizon_client::containers::BlockEntity;
use horizon_client::items::ItemStack;
use horizon_core::position::BlockPos;
use mod_api::BlockUpdateFlags;
use std::sync::Arc;

/// A crafter facing west into a pipe that hands on east, back into the crafter: the four
/// sticks land in its grid, and using up the planks takes none of them.
#[test]
#[ignore = "daily"]
fn a_part_handing_a_crafters_output_back_into_its_grid_loses_none() {
    let Some(root) = declared_part_root(
        "game::machines::part_front_tests::a_part_handing_a_crafters_output_back_into_its_grid_loses_none",
    ) else {
        return;
    };
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let state = horizon_world::chunk::BlockState {
            name: "minecraft:crafter".into(),
            properties: [("orientation".into(), "west_up".into())]
                .into_iter()
                .collect(),
        };
        let crafter = game.pack.assets.registry.resolve(&state).unwrap();
        assert_eq!(
            game.level_set_block(level, [2, 64, 8], crafter, BlockUpdateFlags::NEIGHBORS),
            Ok(true)
        );
        let pipe = game
            .pack
            .assets
            .registry
            .default_state("test:pipe")
            .unwrap();
        assert_eq!(
            game.level_set_block(level, [1, 64, 8], pipe, BlockUpdateFlags::NONE),
            Ok(true)
        );
        if let Some(BlockEntity::Crafter(c)) = game.world.block_entities.get_mut(&(2, 64, 8)) {
            c.items[3] = Some(ItemStack::new("minecraft:oak_planks", 1));
            c.items[6] = Some(ItemStack::new("minecraft:oak_planks", 1));
        }
        let dropped = game.dropped.len();
        game.dispense_from(BlockPos::new(2, 64, 8), crafter)
            .unwrap();
        let held = match game.world.block_entities.get(&(2, 64, 8)) {
            Some(BlockEntity::Crafter(c)) => c
                .items
                .iter()
                .flatten()
                .map(|s| (s.item.clone(), s.count))
                .collect::<Vec<_>>(),
            _ => panic!("no crafter"),
        };
        assert_eq!(
            (held, game.dropped.len() - dropped),
            (vec![("minecraft:stick".into(), 4)], 0),
            "a pipe routing output back into the grid must conserve four crafted sticks"
        );
    });
}

/// A dropper facing west into a pipe that hands on east, back into the dropper: the item
/// goes round, and taking it from its slot as it is then keeps both.
#[test]
#[ignore = "daily"]
fn a_part_handing_a_droppers_item_back_into_it_loses_none() {
    let Some(root) = declared_part_root(
        "game::machines::part_front_tests::a_part_handing_a_droppers_item_back_into_it_loses_none",
    ) else {
        return;
    };
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let state = horizon_world::chunk::BlockState {
            name: "minecraft:dropper".into(),
            properties: [("facing".into(), "west".into())].into_iter().collect(),
        };
        let dropper = game.pack.assets.registry.resolve(&state).unwrap();
        assert_eq!(
            game.level_set_block(level, [2, 64, 8], dropper, BlockUpdateFlags::NEIGHBORS),
            Ok(true)
        );
        let pipe = game
            .pack
            .assets
            .registry
            .default_state("test:pipe")
            .unwrap();
        assert_eq!(
            game.level_set_block(level, [1, 64, 8], pipe, BlockUpdateFlags::NONE),
            Ok(true)
        );
        if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(2, 64, 8)) {
            items[0] = Some(ItemStack::new("minecraft:stick", 2));
        }
        let dropped = game.dropped.len();
        game.dispense_from(BlockPos::new(2, 64, 8), dropper)
            .unwrap();
        let held = match game.world.block_entities.get(&(2, 64, 8)) {
            Some(BlockEntity::Chest(items)) => items.iter().flatten().map(|s| s.count).sum::<u32>(),
            _ => panic!("no dropper"),
        };
        assert_eq!(
            (held, game.dropped.len() - dropped),
            (2, 0),
            "a pipe routing back into the source must conserve its items"
        );
    });
}

/// A dropper and a crafter facing a mod's item part (NeoForge's `dropperInsertHook` and
/// `insertCrafterOutput`): a truthful part, a pipe into the chest east of it, takes what
/// they put out in a container's place; a part answering more than it was offered has its
/// move undone, so the dropper keeps its item and the crafter's result is dispensed.
#[test]
#[ignore = "daily"]
fn a_dropper_and_a_crafter_put_into_a_mod_part_in_front_of_them() {
    let Some(root) = declared_part_root(
        "game::machines::part_front_tests::a_dropper_and_a_crafter_put_into_a_mod_part_in_front_of_them",
    ) else {
        return;
    };
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let state = |game: &super::Game<'_>, name: &str, prop: (&str, &str)| {
            let state = horizon_world::chunk::BlockState {
                name: name.to_owned(),
                properties: [(prop.0.to_owned(), prop.1.to_owned())]
                    .into_iter()
                    .collect(),
            };
            game.pack.assets.registry.resolve(&state).unwrap()
        };
        let dropper = state(game, "minecraft:dropper", ("facing", "east"));
        let crafter = state(game, "minecraft:crafter", ("orientation", "east_up"));
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let flags = BlockUpdateFlags::NEIGHBORS;
        let chest_items =
            |game: &super::Game<'_>, z| match game.world.block_entities.get(&(2, 64, z)) {
                Some(BlockEntity::Chest(items)) => {
                    items.iter().flatten().map(|s| s.count).sum::<u32>()
                }
                _ => panic!("no chest"),
            };
        for (z, part, taken) in [(0, "test:pipe", true), (4, "test:greedy", false)] {
            for (x, block) in [(0, dropper), (2, chest)] {
                assert_eq!(
                    game.level_set_block(level, [x, 64, z], block, flags),
                    Ok(true)
                );
            }
            let state = game.pack.assets.registry.default_state(part).unwrap();
            assert_eq!(
                game.level_set_block(level, [1, 64, z], state, BlockUpdateFlags::NONE),
                Ok(true)
            );
            if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(0, 64, z))
            {
                items[4] = Some(ItemStack::new("minecraft:stick", 2));
            }
            game.dispense_from(BlockPos::new(0, 64, z), dropper)
                .unwrap();
            let left = match game.world.block_entities.get(&(0, 64, z)) {
                Some(BlockEntity::Chest(items)) => items[4].as_ref().map_or(0, |s| s.count),
                _ => panic!("no dropper"),
            };
            assert_eq!(
                (left, chest_items(game, z)),
                if taken { (1, 1) } else { (2, 0) },
                "{part}"
            );

            // Two planks make four sticks.
            let z = z + 2;
            for (x, block) in [(0, crafter), (2, chest)] {
                assert_eq!(
                    game.level_set_block(level, [x, 64, z], block, flags),
                    Ok(true)
                );
            }
            let state = game.pack.assets.registry.default_state(part).unwrap();
            assert_eq!(
                game.level_set_block(level, [1, 64, z], state, BlockUpdateFlags::NONE),
                Ok(true)
            );
            if let Some(BlockEntity::Crafter(c)) = game.world.block_entities.get_mut(&(0, 64, z)) {
                c.items[0] = Some(ItemStack::new("minecraft:oak_planks", 1));
                c.items[3] = Some(ItemStack::new("minecraft:oak_planks", 1));
            }
            let items = game.dropped.len();
            game.dispense_from(BlockPos::new(0, 64, z), crafter)
                .unwrap();
            let spawned = game.dropped.len() - items;
            assert_eq!(
                (chest_items(game, z), spawned),
                if taken { (4, 0) } else { (0, 1) },
                "{part}"
            );
        }
    });
}
