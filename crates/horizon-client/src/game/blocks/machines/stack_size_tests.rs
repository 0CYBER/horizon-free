use super::*;
use crate::game::native_machines::tests::server_game;

/// Stone with its own `max_stack_size`, or with the component removed
/// (`!minecraft:max_stack_size`, vanilla's `getOrDefault` default of one).
fn stone(size: Option<i32>, count: u32) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:stone", count);
    let data = stack.data_mut();
    match size {
        Some(n) => data.set_other("minecraft:max_stack_size", Some(Tag::Int(n))),
        None => data.set_other(
            "!minecraft:max_stack_size",
            Some(Tag::Compound(Default::default())),
        ),
    };
    stack.tidy();
    stack
}

/// `HopperBlockEntity.tryMoveInItem` fills a slot up to the incoming
/// stack's `ItemStack.getMaxStackSize` (`itemStack.getMaxStackSize() -
/// current.getCount()`), its own `max_stack_size`, not the item's default.
#[test]
fn a_hopper_stops_at_the_stacks_own_max_stack_size() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let mut resources = None;
    let mut game = server_game(&mut resources);
    let chest = (2, 4, 3);
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:chest")
        .unwrap();
    game.world.set(chest.0, chest.1, chest.2, state).unwrap();
    // One slot, so what does not fit comes back as the remainder.
    let transfer = |game: &mut Game<'_>, slots: Vec<Option<ItemStack>>, stack: ItemStack| {
        game.world
            .block_entities
            .insert(chest, BlockEntity::Chest(slots));
        let view = game
            .containers()
            .view(chest, false)
            .expect("the chest's view");
        let rest = game.add_item(None, &view, stack, Some(Direction::Down));
        let count = game.containers().get(&view, 0).map(|s| s.count);
        (rest.map(|s| s.count), count)
    };
    // The slot takes four and holds two: two of the five go in.
    assert_eq!(
        transfer(&mut game, vec![Some(stone(Some(4), 2))], stone(Some(4), 5)),
        (Some(3), Some(4))
    );
    // A removed component holds one, so nothing merges into it.
    assert_eq!(
        transfer(&mut game, vec![Some(stone(None, 1))], stone(None, 2)),
        (Some(2), Some(1))
    );
}

/// `BlockEntityPart::can_place_item` gates shared container insertion paths
/// (`/loot insert` via `block_can_place`, hopper/dropper via `add_item`, and the
/// `ITEMS` capability via `container_capacity`).
#[test]
fn can_place_item_gates_hopper_loot_and_capability_insertion() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    use crate::game::api_values::install_parts;
    use horizon_client::containers::ModBlockEntity;
    use mod_api::{
        BlockEntityPart, BlockPart, CanPlaceItemEvent, Hooks, ItemKey, ModEntry, Mods, Registrar,
        RegistrationContext,
    };

    struct SmelterFilter(ItemKey);
    #[mod_api::horizon_part]
    impl BlockPart for SmelterFilter {}
    #[mod_api::horizon_part]
    impl BlockEntityPart for SmelterFilter {
        fn can_place_item(&self, event: &mut CanPlaceItemEvent<'_>) -> Option<bool> {
            match event.slot {
                0 => Some(event.stack.item() == self.0),
                1 => None,
                _ => Some(false),
            }
        }
    }

    struct TestMod;
    #[mod_api::__subscriptions]
    impl Hooks for TestMod {
        fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
            let iron_ore = r.item_key("minecraft:iron_ore");
            let kind = r.block_entity_type("smelter").blocks(&[]).build();
            r.block_entity_part(&kind, SmelterFilter(iron_ore)).unwrap();
        }
    }

    let mods: Mods = vec![ModEntry::new("testmod", Box::new(TestMod))].into();
    mod_api::testing::with_parts_scope(|| {
        mod_platform::testing::with_mods(mods.clone(), || {
            // Parts first: the game resolves its own parts table when it is made, and
            // dispatch reads that table, not one installed after it.
            install_parts(&mods).unwrap();
            let mut resources = None;
            let mut game = server_game(&mut resources);
            let pos = (2, 4, 3);
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(pos.0, pos.1, pos.2, state).unwrap();
            let mut faces: [Vec<usize>; 6] = Default::default();
            faces[Direction::Up as usize] = vec![0];
            faces[Direction::North as usize] = vec![1];
            let container = Arc::new(ModContainer {
                slots: 3,
                inputs: vec![0, 1],
                outputs: vec![2],
                faces,
                ..Default::default()
            });
            game.world
                .block_entities
                .set_mod_containers([(state.0, container)].into_iter().collect());
            game.world.block_entities.insert(
                pos,
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    "testmod:smelter".into(),
                    Default::default(),
                ))),
            );

            let ore = ItemStack::new("minecraft:iron_ore", 2);
            let dirt = ItemStack::new("minecraft:dirt", 2);

            // `/loot insert` (`block_can_place`)
            assert!(game.block_can_place([pos.0, pos.1, pos.2], 0, &ore));
            assert!(!game.block_can_place([pos.0, pos.1, pos.2], 0, &dirt));
            assert!(game.block_can_place([pos.0, pos.1, pos.2], 1, &dirt));
            assert!(!game.block_can_place([pos.0, pos.1, pos.2], 2, &ore));

            // `ITEMS` capability (`container_capacity`)
            let level = <dyn mod_api::Host>::level(&game, "minecraft:overworld").unwrap();
            let top = BlockSide {
                level,
                pos: [pos.0, pos.1, pos.2],
                side: Some(Direction::Up),
            };
            assert_eq!(game.container_capacity(top, 0, &dirt), 0);
            assert_eq!(game.container_capacity(top, 0, &ore), 64);

            // Hopper / dropper insertion through top face (slot 0 only)
            let view = game.containers().view(pos, false).expect("mod view");
            let rejected = game.add_item(None, &view, dirt.clone(), Some(Direction::Up));
            assert_eq!(rejected.as_ref().map(|s| s.count), Some(2));
            assert!(game.containers().get(&view, 0).is_none());

            let accepted = game.add_item(None, &view, ore, Some(Direction::Up));
            assert!(accepted.is_none());
            assert_eq!(
                game.containers().get(&view, 0).map(|s| (&*s.item, s.count)),
                Some(("minecraft:iron_ore", 2))
            );
        });
    });
}

/// A shared `BlockEntityPart::can_place_item` receives the receiving `BlockPos` and
/// current `BlockState` without a `Host`, so it can vary admission by block and state.
#[test]
fn can_place_item_receives_block_pos_and_state() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    use crate::game::api_values::{TryIntoEngine, install_parts};
    use horizon_client::containers::ModBlockEntity;
    use mod_api::BlockState as ApiBlockState;
    use mod_api::{
        BlockEntityPart, BlockKey, BlockPart, BlockPos as ApiBlockPos, CanPlaceItemEvent, Hooks,
        ItemKey, ModEntry, Mods, Registrar, RegistrationContext,
    };
    use std::sync::Mutex;

    struct StateAwareFilter {
        stone_block: BlockKey,
        furnace_block: BlockKey,
        ore: ItemKey,
        coal: ItemKey,
        seen: Arc<Mutex<Vec<(ApiBlockPos, ApiBlockState)>>>,
    }
    #[mod_api::horizon_part]
    impl BlockPart for StateAwareFilter {}
    #[mod_api::horizon_part]
    impl BlockEntityPart for StateAwareFilter {
        fn can_place_item(&self, event: &mut CanPlaceItemEvent<'_>) -> Option<bool> {
            self.seen.lock().unwrap().push((event.pos, event.state));
            if event.pos == ApiBlockPos::new(4, 4, 3) {
                return Some(false);
            }
            if event.state.block() == self.stone_block {
                Some(event.stack.item() == self.ore)
            } else if event.state.block() == self.furnace_block {
                Some(event.stack.item() == self.coal)
            } else {
                Some(false)
            }
        }
    }

    struct TestMod {
        seen: Arc<Mutex<Vec<(ApiBlockPos, ApiBlockState)>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for TestMod {
        fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
            let stone_block = r.block_key("minecraft:stone");
            let furnace_block = r.block_key("minecraft:furnace");
            let ore = r.item_key("minecraft:iron_ore");
            let coal = r.item_key("minecraft:coal");
            let kind = r.block_entity_type("shared_machine").blocks(&[]).build();
            r.block_entity_part(
                &kind,
                StateAwareFilter {
                    stone_block,
                    furnace_block,
                    ore,
                    coal,
                    seen: Arc::clone(&self.seen),
                },
            )
            .unwrap();
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "testmod",
        Box::new(TestMod {
            seen: Arc::clone(&seen),
        }),
    )]
    .into();
    mod_api::testing::with_parts_scope(|| {
        mod_platform::testing::with_mods(mods.clone(), || {
            install_parts(&mods).unwrap();
            let mut resources = None;
            let mut game = server_game(&mut resources);
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let unlit_furnace = registry.default_state("minecraft:furnace").unwrap();
            let lit_furnace = {
                let mut info = registry.state(unlit_furnace).unwrap().clone();
                info.properties.insert("lit".into(), "true".into());
                registry.id(&info).unwrap()
            };

            let pos_stone = (2, 4, 3);
            let pos_furnace = (3, 4, 3);
            let pos_blocked = (4, 4, 3);
            game.world
                .set(pos_stone.0, pos_stone.1, pos_stone.2, stone)
                .unwrap();
            game.world
                .set(pos_furnace.0, pos_furnace.1, pos_furnace.2, unlit_furnace)
                .unwrap();
            game.world
                .set(pos_blocked.0, pos_blocked.1, pos_blocked.2, stone)
                .unwrap();

            let container = Arc::new(ModContainer {
                slots: 1,
                inputs: vec![0],
                ..Default::default()
            });
            game.world.block_entities.set_mod_containers(
                [
                    (stone.0, Arc::clone(&container)),
                    (unlit_furnace.0, Arc::clone(&container)),
                    (lit_furnace.0, container),
                ]
                .into_iter()
                .collect(),
            );
            for pos in [pos_stone, pos_furnace, pos_blocked] {
                game.world.block_entities.insert(
                    pos,
                    BlockEntity::Mod(Box::new(ModBlockEntity::new(
                        "testmod:shared_machine".into(),
                        Default::default(),
                    ))),
                );
            }

            let ore = ItemStack::new("minecraft:iron_ore", 1);
            let coal = ItemStack::new("minecraft:coal", 1);

            assert!(game.block_can_place([pos_stone.0, pos_stone.1, pos_stone.2], 0, &ore));
            assert!(!game.block_can_place([pos_stone.0, pos_stone.1, pos_stone.2], 0, &coal));
            assert!(game.block_can_place([pos_furnace.0, pos_furnace.1, pos_furnace.2], 0, &coal));
            assert!(!game.block_can_place([pos_furnace.0, pos_furnace.1, pos_furnace.2], 0, &ore));
            assert!(!game.block_can_place([pos_blocked.0, pos_blocked.1, pos_blocked.2], 0, &ore));

            // The state the hook saw at `pos_furnace` before the change is the unlit
            // furnace, checked through the registry's block metadata rather than by
            // rebuilding the expected value through the same conversion the dispatch uses.
            let lit_of = |state: ApiBlockState| {
                let id: BlockStateId = state.try_into_engine(&()).unwrap();
                registry
                    .state(id)
                    .unwrap()
                    .properties
                    .get("lit")
                    .map(String::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let furnace_pos = ApiBlockPos::new(pos_furnace.0, pos_furnace.1, pos_furnace.2);
            let before = seen
                .lock()
                .unwrap()
                .iter()
                .find(|(pos, _)| *pos == furnace_pos)
                .map(|(_, state)| *state)
                .unwrap();
            assert_eq!(lit_of(before), "false");

            // Changing the block state at `pos_furnace` updates the state passed to the hook.
            seen.lock().unwrap().clear();
            game.world
                .set(pos_furnace.0, pos_furnace.1, pos_furnace.2, lit_furnace)
                .unwrap();
            assert!(game.block_can_place([pos_furnace.0, pos_furnace.1, pos_furnace.2], 0, &coal));
            let seen_after = seen.lock().unwrap().clone();
            assert_eq!(seen_after.len(), 1);
            assert_eq!(seen_after[0].0, furnace_pos);
            assert_eq!(lit_of(seen_after[0].1), "true");
        });
    });
}
