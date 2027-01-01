use super::super::api_values::TryIntoApi;
use super::super::{Audio, BlockEntity, Game, Options, Progress, Settings, load_resources};
use horizon_client::{chunk::Chunk, items::ItemStack};
use mod_api::HostTransaction;
use mod_api::ServerHost;
use mod_api::{
    Authority, BlockSide, BlockUpdateFlags, FLUIDS, FluidStack, ITEMS, ItemResource, Transaction,
};
use std::{sync::Arc, time::Instant};

#[test]
#[ignore = "daily"]
fn cauldron_stat_listener_observes_committed_state_and_can_cancel() {
    use super::super::native_entity_refs::tests::run_fresh_cases;
    use crate::game::api_values::TryIntoApi;
    use mod_api::{
        Flow, Hooks, ItemSpawnEvent, ItemTossEvent, ModEntry, Mods, PlayerStatAwardEvent,
    };
    use std::sync::Mutex;
    if run_fresh_cases(
        "game::transactions::tests::cauldron_stat_listener_observes_committed_state_and_can_cancel",
        "HORIZON_CAULDRON_STAT_CHILD",
        &["run"],
    ) {
        return;
    }
    struct Listener {
        seen: Arc<Mutex<Vec<(Option<mod_api::BlockState>, Option<String>)>>>,
        drops: Arc<Mutex<Vec<(&'static str, Option<mod_api::BlockState>)>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn player_stat_award(
            &self,
            host: &mut dyn ServerHost,
            event: &mut PlayerStatAwardEvent<'_>,
        ) -> Flow {
            if event.stat.as_str() != "minecraft:fill_cauldron" {
                return Flow::Continue;
            }
            let level = host.level("minecraft:overworld").unwrap();
            let hand = mod_api::ItemPlace::PlayerHand {
                player: event.player,
                hand: mod_api::client::first_person::Hand::Main,
            };
            self.seen.lock().unwrap().push((
                level.block_state(host, [2, 64, 2]),
                hand.stack(host).map(|s| {
                    mod_api::__private::item_key_id(s.item())
                        .unwrap()
                        .to_string()
                }),
            ));
            Flow::Cancel
        }
        fn item_toss(&self, host: &mut dyn ServerHost, event: &mut ItemTossEvent) -> Flow {
            let potion = event.item.stack(host).is_some_and(|stack| {
                mod_api::__private::item_key_id(stack.item())
                    .is_some_and(|id| id == "minecraft:potion")
            });
            if potion {
                let level = host.level("minecraft:overworld").unwrap();
                self.drops
                    .lock()
                    .unwrap()
                    .push(("toss", level.block_state(host, [2, 64, 2])));
            }
            Flow::Continue
        }
        fn item_spawn(&self, host: &mut dyn ServerHost, event: &mut ItemSpawnEvent<'_>) {
            if event.item == "minecraft:potion" {
                let level = host.level("minecraft:overworld").unwrap();
                self.drops
                    .lock()
                    .unwrap()
                    .push(("spawn", level.block_state(host, [2, 64, 2])));
            }
        }
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let drops = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "observer",
        Box::new(Listener {
            seen: seen.clone(),
            drops: drops.clone(),
        }),
    )]
    .into();
    mod_platform::__private::install(mods);
    super::super::native_guest_turn_tests::with_guests(|game| {
        let pos = [2, 64, 2];
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let empty = game
            .pack
            .assets
            .registry
            .default_state("minecraft:cauldron")
            .unwrap();
        let full = game
            .pack
            .assets
            .registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:water_cauldron".into(),
                properties: [("level".into(), "3".into())].into_iter().collect(),
            })
            .unwrap();
        game.world.set(pos[0], pos[1], pos[2], empty).unwrap();
        game.as_guest(12, |game| {
            game.selected = 0;
            game.creative = false;
            game.inventory[0] = Some(ItemStack::new("minecraft:water_bucket", 1));
            game.open_storage_transaction();
            assert!(game.use_on_cauldron(pos).unwrap());
            assert!(seen.lock().unwrap().is_empty());
            game.close_storage_transaction(false);
            assert!(seen.lock().unwrap().is_empty());
            assert!(game.use_on_cauldron(pos).unwrap());
            assert_eq!(
                seen.lock().unwrap().as_slice(),
                &[(
                    Some(empty.try_into_api().unwrap()),
                    Some("minecraft:bucket".into())
                )]
            );
            game.world.set(pos[0], pos[1], pos[2], empty).unwrap();
            game.inventory[0] = Some(ItemStack::new("minecraft:water_bucket", 1));
            game.open_storage_transaction();
            assert!(game.use_on_cauldron(pos).unwrap());
            assert_eq!(seen.lock().unwrap().len(), 1);
            game.close_storage_transaction(true);
        })
        .unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                (
                    Some(empty.try_into_api().unwrap()),
                    Some("minecraft:bucket".into())
                ),
                (
                    Some(full.try_into_api().unwrap()),
                    Some("minecraft:bucket".into())
                )
            ]
        );
        let level2 = game
            .pack
            .assets
            .registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:water_cauldron".into(),
                properties: [("level".into(), "2".into())].into_iter().collect(),
            })
            .unwrap();
        game.as_guest(12, |game| {
            let setup = |game: &mut Game<'_>| {
                game.world.set(pos[0], pos[1], pos[2], full).unwrap();
                game.inventory
                    .iter_mut()
                    .for_each(|s| *s = Some(ItemStack::new("minecraft:stone", 64)));
                game.offhand = Some(ItemStack::new("minecraft:stone", 64));
                game.inventory[0] = Some(ItemStack::new("minecraft:glass_bottle", 2));
            };
            setup(game);
            assert!(game.use_on_cauldron(pos).unwrap());
            assert_eq!(
                drops.lock().unwrap().as_slice(),
                &[
                    ("toss", Some(full.try_into_api().unwrap())),
                    ("spawn", Some(full.try_into_api().unwrap()))
                ]
            );
            drops.lock().unwrap().clear();
            setup(game);
            game.open_storage_transaction();
            assert!(game.use_on_cauldron(pos).unwrap());
            assert!(drops.lock().unwrap().is_empty());
            game.close_storage_transaction(false);
            assert!(drops.lock().unwrap().is_empty());
            game.open_storage_transaction();
            assert!(game.use_on_cauldron(pos).unwrap());
            game.close_storage_transaction(true);
            assert_eq!(
                drops.lock().unwrap().as_slice(),
                &[
                    ("toss", Some(level2.try_into_api().unwrap())),
                    ("spawn", Some(level2.try_into_api().unwrap()))
                ]
            );
        })
        .unwrap();
        assert_eq!(
            game.lan.as_ref().unwrap().play[&12]
                .stats
                .get("custom", "minecraft:fill_cauldron"),
            0
        );
    });
}

#[test]
#[ignore = "daily"]
fn cauldron_effects_wait_for_root_and_abort_with_inventory() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let pos = [2, 64, 2];
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let empty = game
            .pack
            .assets
            .registry
            .default_state("minecraft:cauldron")
            .unwrap();
        game.world.set(pos[0], pos[1], pos[2], empty).unwrap();
        game.player = Some(
            super::super::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(0.5, 65.0, 3.5),
            )
            .unwrap(),
        );
        game.selected = 0;
        game.creative = false;
        game.inventory[0] = Some(ItemStack::new("minecraft:water_bucket", 1));
        let before = game.stats.get("custom", "minecraft:fill_cauldron");
        game.audio.capture = Some(Vec::new());
        game.open_storage_transaction();
        assert!(game.use_on_cauldron(pos).unwrap());
        assert_eq!(game.stats.get("custom", "minecraft:fill_cauldron"), before);
        assert!(game.audio.capture.as_ref().unwrap().is_empty());
        game.close_storage_transaction(false);
        assert_eq!(game.world.block(pos[0], pos[1], pos[2]), empty);
        assert_eq!(
            &*game.inventory[0].as_ref().unwrap().item,
            "minecraft:water_bucket"
        );
        assert_eq!(game.stats.get("custom", "minecraft:fill_cauldron"), before);
        assert!(game.audio.capture.as_ref().unwrap().is_empty());
        game.open_storage_transaction();
        game.open_storage_transaction();
        assert!(game.use_on_cauldron(pos).unwrap());
        game.close_storage_transaction(false);
        assert_eq!(game.world.block(pos[0], pos[1], pos[2]), empty);
        assert_eq!(
            &*game.inventory[0].as_ref().unwrap().item,
            "minecraft:water_bucket"
        );
        game.close_storage_transaction(true);
        assert_eq!(game.stats.get("custom", "minecraft:fill_cauldron"), before);
        assert!(game.audio.capture.as_ref().unwrap().is_empty());
        assert!(game.use_on_cauldron(pos).unwrap());
        assert_ne!(game.world.block(pos[0], pos[1], pos[2]), empty);
        assert_eq!(
            &*game.inventory[0].as_ref().unwrap().item,
            "minecraft:bucket"
        );
        assert_eq!(
            game.stats.get("custom", "minecraft:fill_cauldron"),
            before + 1
        );
        assert_eq!(
            game.audio
                .capture
                .as_ref()
                .unwrap()
                .iter()
                .map(|s| s.event.as_str())
                .collect::<Vec<_>>(),
            ["minecraft:item.bucket.empty"]
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_menu_write_outside_a_transaction_keeps_no_journal() {
    super::super::native_guest_turn_tests::with_guests(|game| {
        let player = game.player(12).unwrap();
        let menu = game.player_container_menu(player).unwrap();
        let stone = ItemStack::new("minecraft:stone", 4);
        game.journal_menus(player);
        *game.native_menu_storage(menu, 1).unwrap() = Some(stone.clone());
        assert!(game.transactions.is_empty());
        assert_eq!(
            menu.slot(game, 1),
            Some(Some(stone.try_into_api().unwrap()))
        );
    });
}

#[test]
#[ignore = "daily"]
fn menu_journals_keep_only_the_first_write_inside_a_transaction() {
    super::super::native_guest_turn_tests::with_guests(|game| {
        let player = game.player(12).unwrap();
        let menu = game.player_container_menu(player).unwrap();
        let stone = ItemStack::new("minecraft:stone", 4);
        *game.native_menu_storage(menu, 1).unwrap() = Some(stone.clone());
        let place = mod_api::ItemPlace::MenuSlot { menu, slot: 1 };
        let resource = ItemResource::of(&stone.try_into_api().unwrap());
        let aborted: Result<(), ()> = game.transaction(|game, tx| {
            assert_eq!(place.insert(game, tx, &resource, 2), 2);
            assert_eq!(place.insert(game, tx, &resource, 3), 3);
            let journal = &game.transactions.last().unwrap().menus;
            assert_eq!(journal.len(), 1);
            assert_eq!(journal[&12].craft_grid[0], Some(stone.clone()));
            assert_eq!(menu.slot(game, 1).unwrap().unwrap().count(), 9);
            Err(())
        });
        assert_eq!(aborted, Err(()));
        assert!(game.transactions.is_empty());
        assert_eq!(
            menu.slot(game, 1),
            Some(Some(stone.try_into_api().unwrap()))
        );
    });
}

fn insert(
    host: &mut dyn ServerHost,
    at: BlockSide,
    slot: usize,
    stack: ItemStack,
    tx: &Transaction,
) -> Option<ItemStack> {
    let handler = at
        .level
        .capability(host, &ITEMS, at.pos, at.side)
        .expect("item capability");
    let inserted = handler.insert(
        host,
        tx,
        slot,
        &ItemResource::of(&stack.try_into_api().unwrap()),
        stack.count,
    );
    (inserted < stack.count).then(|| ItemStack {
        count: stack.count - inserted,
        ..stack
    })
}

fn extract(
    host: &mut dyn ServerHost,
    at: BlockSide,
    slot: usize,
    amount: u32,
    tx: &Transaction,
) -> Option<mod_api::ItemStack> {
    let handler = at
        .level
        .capability(host, &ITEMS, at.pos, at.side)
        .expect("item capability");
    let resource = handler.resource(host, slot)?;
    let taken = handler.extract(host, tx, slot, &resource, amount);
    resource.to_stack(taken)
}

fn extract_fluid(
    host: &mut dyn ServerHost,
    at: BlockSide,
    tank: usize,
    amount: u32,
    tx: &Transaction,
) -> Option<FluidStack> {
    let handler = at
        .level
        .capability(host, &FLUIDS, at.pos, at.side)
        .expect("fluid capability");
    let resource = handler.resource(host, tank)?;
    let taken = handler.extract(host, tx, tank, &resource, amount);
    (taken > 0).then(|| resource.to_stack(taken))
}

fn chest_items(game: &Game<'_>) -> Vec<(usize, u32)> {
    let Some(BlockEntity::Chest(items)) = game.world.block_entities.get(&(0, 64, 0)) else {
        panic!("chest block entity missing")
    };
    let held = items.iter().enumerate();
    held.filter_map(|(i, s)| Some((i, s.as_ref()?.count)))
        .collect()
}

#[test]
#[ignore = "daily"]
fn container_limits_preserve_capacity_and_transaction_rollback() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        for (pos, id) in [
            ([0, 64, 0], "minecraft:chest"),
            ([4, 64, 0], "minecraft:jukebox"),
        ] {
            let state = game.pack.assets.registry.default_state(id).unwrap();
            game.level_set_block(level, pos, state, BlockUpdateFlags::NEIGHBORS)
                .unwrap();
        }
        let mut large = ItemStack::new("minecraft:stick", 1);
        large.data_mut().set_other(
            "minecraft:max_stack_size",
            Some(horizon_core::nbt::Tag::Int(99)),
        );
        let large = ItemResource::of(&large.try_into_api().unwrap());
        let handler = level.capability(game, &ITEMS, [0, 64, 0], None).unwrap();
        assert_eq!(handler.capacity(game, 0, &large), 99);
        assert_eq!(game.world.container_stack_limit((0, 64, 0)), None);
        let stick = ItemResource::of(&ItemStack::new("minecraft:stick", 1).try_into_api().unwrap());
        let host: &mut dyn ServerHost = game;
        let handler = level
            .capability(host, &mod_api::ITEMS, [0, 64, 0], None)
            .unwrap();
        let aborted = host.transaction(|host, tx| {
            assert!(handler.set_max_stack_size(host, tx, 10));
            assert_eq!(handler.insert(host, tx, 0, &stick, 64), 10);
            host.transaction(|host, tx| {
                assert!(handler.set_max_stack_size(host, tx, 4));
                Ok::<_, ()>(())
            })?;
            assert_eq!(handler.capacity(host, 0, &stick), 4);
            Err::<(), ()>(())
        });
        assert_eq!(aborted, Err(()));
        assert_eq!(handler.capacity(host, 0, &stick), 64);
        assert_eq!(handler.capacity(host, 0, &large), 99);
        assert_eq!(handler.amount(host, 0), 0);
        host.transaction(|host, tx| {
            assert!(handler.set_max_stack_size(host, tx, 10));
            let _ = host.transaction(|host, tx| {
                assert!(handler.set_max_stack_size(host, tx, 4));
                Err::<(), ()>(())
            });
            assert_eq!(handler.capacity(host, 0, &stick), 10);
            for invalid in [0, 100, u32::MAX] {
                assert!(!handler.set_max_stack_size(host, tx, invalid));
                assert_eq!(handler.capacity(host, 0, &stick), 10);
            }
            assert!(handler.set_max_stack_size(host, tx, 64));
            assert_eq!(handler.insert(host, tx, 0, &stick, 20), 20);
            assert!(handler.set_max_stack_size(host, tx, 10));
            assert_eq!(handler.amount(host, 0), 20);
            assert_eq!(handler.insert(host, tx, 0, &stick, 1), 0);
            assert_eq!(handler.extract(host, tx, 0, &stick, 15), 15);
            assert_eq!(handler.amount(host, 0), 5);
            assert_eq!(handler.insert(host, tx, 0, &stick, 64), 5);
            Err::<(), ()>(())
        })
        .unwrap_err();

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<(), ()> = host.transaction(|host, tx| {
                assert!(handler.set_max_stack_size(host, tx, 10));
                assert_eq!(handler.insert(host, tx, 0, &stick, 64), 10);
                panic!("abort container writes");
            });
        }));
        assert!(panic.is_err());
        assert_eq!(handler.capacity(host, 0, &stick), 64);
        assert_eq!(handler.capacity(host, 0, &large), 99);
        assert_eq!(handler.amount(host, 0), 0);
        host.transaction(|host, tx| {
            let pearl = ItemResource::of(
                &ItemStack::new("minecraft:ender_pearl", 1)
                    .try_into_api()
                    .unwrap(),
            );
            assert!(handler.set_max_stack_size(host, tx, 32));
            assert_eq!(handler.insert(host, tx, 0, &pearl, 64), 16);
            let disc = level.capability(host, &ITEMS, [4, 64, 0], None).unwrap();
            assert!(disc.set_max_stack_size(host, tx, 10));
            let record = ItemResource::of(
                &ItemStack::new("minecraft:music_disc_13", 1)
                    .try_into_api()
                    .unwrap(),
            );
            assert_eq!(disc.insert(host, tx, 0, &record, 64), 1);
            Err::<(), ()>(())
        })
        .unwrap_err();
        // Player clicks and shift-clicks use the menu's separate slot rules.
        let env = game.menu_env();
        let mut menu = horizon_client::menu::Menu::new(horizon_client::menu::Kind::Chest(1));
        menu.set_container_limits(vec![Some(10); 9]);
        menu.carried = Some(ItemStack::new("minecraft:stick", 20));
        menu.click(&env, 0, 0, horizon_client::menu::Input::Pickup)
            .unwrap();
        assert_eq!(menu.slot(0).unwrap().count, 10);
        assert_eq!(menu.carried.as_ref().unwrap().count, 10);
        menu.carried = None;
        menu.set_slot(&env, 9, Some(ItemStack::new("minecraft:stick", 20)));
        menu.click(&env, 9, 0, horizon_client::menu::Input::QuickMove)
            .unwrap();
        assert_eq!(menu.slot(1).unwrap().count, 10);
        assert_eq!(menu.slot(2).unwrap().count, 10);
        let hopper = horizon_world::chunk::BlockState {
            name: "minecraft:hopper".into(),
            properties: [("facing".into(), "east".into())].into_iter().collect(),
        };
        let hopper = game.pack.assets.registry.resolve(&hopper).unwrap();
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let flags = BlockUpdateFlags::NEIGHBORS;
        game.level_set_block(level, [0, 64, 4], hopper, flags)
            .unwrap();
        if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(0, 64, 4)) {
            items[0] = Some(ItemStack::new("minecraft:stick", 2));
        }
        let sticks = |count| ItemStack::new("minecraft:stick", count);
        let slots = |game: &Game<'_>, pos| match game.world.block_entities.get(&pos) {
            Some(BlockEntity::Chest(items)) => items.iter().flatten().map(|s| s.count).sum::<u32>(),
            _ => panic!("missing chest"),
        };
        assert_eq!(
            game.level_set_block(level, [1, 64, 4], chest, flags),
            Ok(true)
        );
        if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(1, 64, 4)) {
            items.fill(Some(sticks(10)));
            items[0] = Some(sticks(9));
        }
        let target = level.capability(game, &ITEMS, [1, 64, 4], None).unwrap();
        game.transaction(|host, tx| {
            assert!(target.set_max_stack_size(host, tx, 10));
            Ok::<_, ()>(())
        })
        .unwrap();
        game.block_activity
            .hoppers
            .remove(&game.world.block_entities.stored((0, 64, 4)));
        game.hopper_try_move_items((0, 64, 4));
        assert_eq!(slots(game, (1, 64, 4)), 270);
        let _ = game.transaction(|host, tx| {
            assert!(target.set_max_stack_size(host, tx, 64));
            Err::<(), ()>(())
        });
        game.block_activity
            .hoppers
            .remove(&game.world.block_entities.stored((0, 64, 4)));
        game.hopper_try_move_items((0, 64, 4));
        assert_eq!(slots(game, (1, 64, 4)), 270);
        assert_eq!(slots(game, (0, 64, 4)), 1);
        // Dropper uses add_item, dispenser ejects into the world instead.
        let dropper = horizon_world::chunk::BlockState {
            name: "minecraft:dropper".into(),
            properties: [("facing".into(), "east".into())].into_iter().collect(),
        };
        let dropper = game.pack.assets.registry.resolve(&dropper).unwrap();
        game.level_set_block(level, [0, 64, 4], dropper, flags)
            .unwrap();
        if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(0, 64, 4)) {
            items[0] = Some(sticks(2));
        }
        game.dispense_from(horizon_core::position::BlockPos::new(0, 64, 4), dropper)
            .unwrap();
        assert_eq!(slots(game, (1, 64, 4)), 270);
        assert_eq!(slots(game, (0, 64, 4)), 2);
    });
}

#[test]
#[ignore = "daily"]
fn an_aborted_transaction_puts_back_what_it_and_its_committed_children_changed() {
    let Some(root) = super::super::native_entity_refs::tests::declared_part_root(
        "game::transactions::tests::an_aborted_transaction_puts_back_what_it_and_its_committed_children_changed",
    ) else {
        return;
    };
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        Instant::now(),
        false,
        super::super::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = super::super::execution_role::ExecutionRole::IntegratedServer;
    options.dedicated = Some(Vec::new());
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.native_lifecycle
        .begin_open(Authority::IntegratedServer);
    super::super::native_entity_refs::tests::resolve_parts(&game).unwrap();
    // Pins the opaque backend: a real game always hands one out, so a None
    // from Host::backend is a bug, never a fallback.
    assert!(mod_api::Host::backend(&game).is_some());
    assert!(ServerHost::backend_mut(&mut game).is_some());
    let level = game.level("minecraft:overworld").unwrap();
    let registry = &game.pack.assets.registry;
    let chest = registry.default_state("minecraft:chest").unwrap();
    let full = horizon_world::chunk::BlockState {
        name: "minecraft:water_cauldron".to_owned(),
        properties: [("level".to_owned(), "3".to_owned())].into_iter().collect(),
    };
    let full = registry.resolve(&full).unwrap();
    let empty = registry.default_state("minecraft:cauldron").unwrap();
    let jukebox = registry.default_state("minecraft:jukebox").unwrap();
    let flags = BlockUpdateFlags::NEIGHBORS;
    assert_eq!(
        game.level_set_block(level, [0, 64, 0], chest, flags),
        Ok(true)
    );
    assert_eq!(
        game.level_set_block(level, [2, 64, 0], full, flags),
        Ok(true)
    );
    assert_eq!(
        game.level_set_block(level, [4, 64, 0], jukebox, flags),
        Ok(true)
    );
    let sticks = |count| ItemStack::new("minecraft:stick", count);
    let stick = ItemResource::of(&sticks(1).try_into_api().unwrap());
    let rod = ItemResource::of(
        &ItemStack::new("minecraft:blaze_rod", 1)
            .try_into_api()
            .unwrap(),
    );
    let on = |pos, side| BlockSide { level, pos, side };
    let host: &mut dyn ServerHost = &mut game;

    // Five in, then a committed child takes two and an aborted one adds three: the
    // outer abort puts all of it back, the cauldron's water too.
    let refused: Result<(), ()> = host.transaction(|host, tx| {
        assert!(insert(host, on([0, 64, 0], None), 0, sticks(5), tx).is_none());
        let taken =
            host.transaction(|host, tx| Ok::<_, ()>(extract(host, on([0, 64, 0], None), 0, 2, tx)));
        assert_eq!(taken, Ok(Some(sticks(2).try_into_api().unwrap())));
        let _ = host.transaction(|host, tx| {
            insert(host, on([0, 64, 0], None), 1, sticks(3), tx);
            Err::<(), ()>(())
        });
        let water = extract_fluid(host, on([2, 64, 0], None), 0, 1000, tx);
        assert_eq!(water.map(|w| w.amount), Some(1000));
        Err(())
    });
    assert_eq!(refused, Err(()));
    assert_eq!(chest_items(&game), []);
    assert_eq!(game.world.block(2, 64, 0), full);
    assert!(game.transactions.is_empty());

    // The same, committed: what the children left stands, the cauldron is set for good.
    let host: &mut dyn ServerHost = &mut game;
    let done: Result<(), ()> = host.transaction(|host, tx| {
        insert(host, on([0, 64, 0], None), 0, sticks(5), tx);
        let _ = host.transaction(|host, tx| {
            extract(host, on([0, 64, 0], None), 0, 2, tx);
            Ok::<_, ()>(())
        });
        let _ = host.transaction(|host, tx| {
            insert(host, on([0, 64, 0], None), 1, sticks(3), tx);
            Err::<(), ()>(())
        });
        extract_fluid(host, on([2, 64, 0], None), 0, 1000, tx);
        Ok(())
    });
    assert_eq!(done, Ok(()));
    assert_eq!(chest_items(&game), [(0, 3)]);
    assert_eq!(game.world.block(2, 64, 0), empty);

    // A transaction a mod opened through the helpers and never closed is aborted before
    // the next tick.
    game.open_storage_transaction();
    let host: &mut dyn ServerHost = &mut game;
    let _ = host
        .transaction(|host, tx| Ok::<_, ()>(insert(host, on([0, 64, 0], None), 0, sticks(1), tx)));
    game.abort_open_transactions();
    assert_eq!(chest_items(&game), [(0, 3)]);

    // A panic caught outside the root: what it changed is gone before the catch returns,
    // and the transaction is closed.
    let host: &mut dyn ServerHost = &mut game;
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        host.transaction(|host, tx| -> Result<(), ()> {
            insert(host, on([0, 64, 0], None), 0, sticks(1), tx);
            panic!("a broken handler")
        })
    }));
    assert!(caught.is_err());
    assert_eq!(chest_items(&game), [(0, 3)]);
    assert!(game.transactions.is_empty());

    // A transaction decoded from bytes, which the game never handed out, names no open
    // transaction (arismoko/horizon#2424): a write given it changes nothing, and a close given it ends
    // nothing, so the game's own transaction still puts back everything at its abort.
    let forged: mod_api::Transaction = mod_api::wire::Reader::decode(&0u64.to_le_bytes()).unwrap();
    let host: &mut dyn ServerHost = &mut game;
    assert!(insert(host, on([0, 64, 0], None), 0, sticks(1), &forged).is_some());
    assert_eq!(chest_items(&game), [(0, 3)]);
    assert_eq!(chest_items(&game), [(0, 3)]);

    // A capability handler is lent the game's own transaction (a hopper's move,
    // `put_into_part`): it writes in it and tries every seal it can build from what it
    // knows, the write token and guesses, then the move fails after it. Its writes all go
    // back with the game's abort, which no close of the handler's got ahead of.
    let handler = |host: &mut dyn ServerHost, tx: &Transaction| {
        assert!(insert(host, on([0, 64, 0], None), 0, sticks(1), tx).is_none());
        let token = mod_api::__private::transaction_token(tx);
        for close in [0, 1, token, !token, u64::MAX] {
            let mut bytes = token.to_le_bytes().to_vec();
            bytes.extend(close.to_le_bytes());
            let seal: mod_api::TransactionSeal = mod_api::wire::Reader::decode(&bytes).unwrap();
            host.transaction_close(&seal, true);
        }
        assert!(insert(host, on([0, 64, 0], None), 0, sticks(1), tx).is_none());
    };
    let host: &mut dyn ServerHost = &mut game;
    let failed: Result<(), ()> = mod_api::run_transaction(host, |host, tx| {
        handler(host, tx);
        Err(())
    });
    assert_eq!(failed, Err(()));
    assert_eq!(chest_items(&game), [(0, 3)]);
    assert!(game.transactions.is_empty());

    // A handler that opens a transaction of its own, writes in it and leaves it open does
    // not strand the game's: the failed move aborts both at once, not at the next tick.
    let host: &mut dyn ServerHost = &mut game;
    let failed: Result<(), ()> = mod_api::run_transaction(host, |host, _| {
        let left_open = host.transaction_open();
        let inner = left_open.transaction();
        assert!(insert(host, on([0, 64, 0], None), 0, sticks(1), inner).is_none());
        Err(())
    });
    assert_eq!(failed, Err(()));
    assert_eq!(chest_items(&game), [(0, 3)]);
    assert!(
        game.transactions.is_empty(),
        "both closed before the next tick"
    );

    // An attachment map a write made inside an aborted transaction is gone with it.
    let chest_holder = mod_api::Holder::BlockEntity([0, 64, 0]);
    // So is the unsaved mark it put on a clean chunk, through a committed child too.
    assert!(game.world.block_entities.attachments((0, 64, 0)).is_none());
    game.world.modified.clear();
    game.open_storage_transaction();
    game.open_storage_transaction();
    assert!(
        game.attachment_map_quiet(chest_holder, mod_api::AttachmentAccess::Existing)
            .is_ok()
    );
    assert!(game.world.modified.contains(&(0, 0)));
    game.close_storage_transaction(true);
    assert!(game.world.block_entities.attachments((0, 64, 0)).is_some());
    game.close_storage_transaction(false);
    assert!(game.world.block_entities.attachments((0, 64, 0)).is_none());
    assert!(!game.world.modified.contains(&(0, 0)), "clean again");
    // A committed one keeps it.
    game.open_storage_transaction();
    assert!(
        game.attachment_map_quiet(chest_holder, mod_api::AttachmentAccess::Existing)
            .is_ok()
    );
    game.close_storage_transaction(true);
    assert!(game.world.modified.contains(&(0, 0)));
    game.world.block_entities.set_attachments((0, 64, 0), None);

    // An aborted cauldron change leaves no write behind in the world's queues.
    assert_eq!(
        game.level_set_block(level, [2, 64, 0], full, flags),
        Ok(true)
    );
    game.world.block_log = Some(Vec::new());
    game.world.path_writes = Some(Vec::new());
    let queues = |game: &Game<'_>| {
        let world = &game.world;
        (
            world.block_log.as_ref().map(Vec::len),
            world.path_writes.as_ref().map(Vec::len),
            world.light_edits.len(),
            world.dirty_light.len(),
            world.watched_writes.len(),
        )
    };
    let before = queues(&game);
    let host: &mut dyn ServerHost = &mut game;
    let _ = host.transaction(|host, tx| {
        extract_fluid(host, on([2, 64, 0], None), 0, 1000, tx);
        Err::<(), ()>(())
    });
    assert_eq!(game.world.block(2, 64, 0), full);
    assert_eq!(queues(&game), before);

    // A disc swapped for another in one transaction changes the song: the old one's
    // stops and the new one's starts.
    let disc = |item: &str| ItemStack::new(item, 1);
    let host: &mut dyn ServerHost = &mut game;
    let _ = host.transaction(|host, tx| {
        let cat = disc("minecraft:music_disc_cat");
        Ok::<_, ()>(insert(host, on([4, 64, 0], None), 0, cat, tx))
    });
    let Some(BlockEntity::Jukebox(j)) = game.world.block_entities.get_mut(&(4, 64, 0)) else {
        panic!("jukebox block entity missing")
    };
    assert!(j.playing, "a disc put in through a transfer plays");
    j.ticks = 500;
    let host: &mut dyn ServerHost = &mut game;
    let swapped = host.transaction(|host, tx| {
        extract(host, on([4, 64, 0], None), 0, 1, tx);
        Ok::<_, ()>(insert(
            host,
            on([4, 64, 0], None),
            0,
            disc("minecraft:music_disc_13"),
            tx,
        ))
    });
    assert_eq!(swapped, Ok(None));
    let Some(BlockEntity::Jukebox(j)) = game.world.block_entities.get(&(4, 64, 0)) else {
        panic!("jukebox block entity missing")
    };
    assert_eq!(
        j.record().map(|r| &*r.item),
        Some("minecraft:music_disc_13")
    );
    assert!(j.playing);
    assert_eq!(j.ticks, 0, "the new disc's song starts from its beginning");

    // A player's place: one of three buckets in the hand is exchanged for a filled one; the
    // hand keeps two and the filled one goes to the inventory, and what doesn't fit would be
    // thrown. Aborted, the hand and the inventory are as they were, and nothing was thrown.
    game.player = Some(
        super::super::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(0.5, 65.0, 3.5),
        )
        .unwrap(),
    );
    let bucket = |item: &str, count| ItemStack::new(item, count);
    game.inventory
        .iter_mut()
        .for_each(|slot| *slot = Some(bucket("minecraft:stone", 64)));
    game.selected = 0;
    game.inventory[0] = Some(bucket("minecraft:bucket", 3));
    game.carried = None;
    let before = (
        game.inventory.clone(),
        game.offhand.clone(),
        game.carried.clone(),
    );
    let dropped = game.dropped.len();
    let me = game.native_acting_id();
    let hand = mod_api::ItemPlace::PlayerHand {
        player: me,
        hand: mod_api::client::first_person::Hand::Main,
    };
    let water = ItemResource::of(&bucket("minecraft:water_bucket", 1).try_into_api().unwrap());
    let host: &mut dyn ServerHost = &mut game;
    let _ = host.transaction(|host, tx| {
        assert_eq!(hand.exchange(host, tx, &water, 1), 1);
        Err::<(), ()>(())
    });
    assert_eq!(
        (
            game.inventory.clone(),
            game.offhand.clone(),
            game.carried.clone()
        ),
        before
    );
    assert_eq!(
        game.dropped.len(),
        dropped,
        "a thrown bucket waits for the root commit"
    );

    // Committed, the split stands and the full inventory throws the filled bucket.
    let host: &mut dyn ServerHost = &mut game;
    let _ = host.transaction(|host, tx| Ok::<_, ()>(hand.exchange(host, tx, &water, 1)));
    assert_eq!(game.inventory[0], Some(bucket("minecraft:bucket", 2)));
    assert_eq!(game.dropped.len(), dropped + 1);
    let thrown = &game.dropped[game.dropped.len() - 1].stack;
    assert_eq!(&*thrown.item, "minecraft:water_bucket");

    // A chest minecart's, a chest boat's and a chested donkey's slots: an abort puts back
    // what an insert changed; a commit keeps an exchange, whose new item goes into the next
    // free slot.
    let mut chested = horizon_core::nbt::Compound::new();
    chested.insert("ChestedHorse".into(), horizon_core::nbt::Tag::Byte(1));
    let vehicles = [
        (
            "minecraft:chest_minecart",
            horizon_core::nbt::Compound::new(),
        ),
        (
            "minecraft:oak_chest_boat",
            horizon_core::nbt::Compound::new(),
        ),
        ("minecraft:donkey", chested),
    ];
    // An aborted write leaves a chested donkey's item list as long as it was.
    let id = game
        .summon(
            "minecraft:overworld",
            "minecraft:donkey",
            [8.5, 70.0, 8.5],
            {
                let mut chested = horizon_core::nbt::Compound::new();
                chested.insert("ChestedHorse".into(), horizon_core::nbt::Tag::Byte(1));
                chested
            },
        )
        .unwrap();
    let len = |game: &Game<'_>| {
        game.mobs
            .iter()
            .find(|m| m.id == id)
            .unwrap()
            .extra
            .items
            .len()
    };
    // Its list is short (none kept yet): reading it as slots grows it, and the abort puts
    // that back too.
    let mob = game.mobs.iter_mut().find(|m| m.id == id).unwrap();
    mob.extra.items.clear();
    let host: &mut dyn ServerHost = &mut game;
    let _ = host.transaction(|host, tx| {
        let place = mod_api::ItemPlace::EntitySlot {
            entity: id,
            slot: 0,
        };
        assert!(place.stack(host).is_none());
        assert_eq!(place.insert(host, tx, &stick, 1), 1);
        Err::<(), ()>(())
    });
    assert_eq!(len(&game), 0);
    // Grown three transactions deep, the middle one committing: the root's abort still
    // truncates it.
    let place = mod_api::ItemPlace::EntitySlot {
        entity: id,
        slot: 0,
    };
    let host: &mut dyn ServerHost = &mut game;
    let result = host.transaction(|host, _| {
        host.transaction(|host, _| {
            host.transaction(|host, tx| {
                assert!(place.stack(host).is_none());
                assert_eq!(place.insert(host, tx, &stick, 1), 1);
                Ok::<_, ()>(())
            })?;
            Ok::<_, ()>(())
        })?;
        Err::<(), ()>(())
    });
    assert!(result.is_err());
    assert_eq!(len(&game), 0);

    for (kind, nbt) in vehicles {
        let id = game
            .summon("minecraft:overworld", kind, [8.5, 70.0, 8.5], nbt)
            .unwrap_or_else(|| panic!("{kind} not summoned"));
        let place = |slot| mod_api::ItemPlace::EntitySlot { entity: id, slot };
        let host: &mut dyn ServerHost = &mut game;
        let went = host.transaction(|host, tx| Ok::<_, ()>(place(0).insert(host, tx, &stick, 5)));
        assert_eq!(went, Ok(5), "{kind}");
        let _ = host.transaction(|host, tx| {
            assert_eq!(place(0).insert(host, tx, &stick, 4), 4, "{kind}");
            assert_eq!(place(1).insert(host, tx, &stick, 2), 2, "{kind}");
            Err::<(), ()>(())
        });
        let host: &mut dyn ServerHost = &mut game;
        assert_eq!(
            place(0).stack(host),
            Some(sticks(5).try_into_api().unwrap()),
            "{kind}"
        );
        assert_eq!(place(1).stack(host), None, "{kind}");
        let _ = host.transaction(|host, tx| Ok::<_, ()>(place(0).exchange(host, tx, &rod, 1)));
        let host: &mut dyn ServerHost = &mut game;
        assert_eq!(
            place(0).stack(host),
            Some(sticks(4).try_into_api().unwrap()),
            "{kind}"
        );
        let rod = place(1)
            .stack(host)
            .map(|s| mod_api::__private::item_key_id(s.item()).unwrap());
        assert_eq!(rod, Some("minecraft:blaze_rod"), "{kind}");
    }

    // An item entity: emptied in an aborted transaction, it's back whole; one of four
    // exchanged in a committed one is dropped beside it at the commit; emptied in a
    // committed one, it's gone.
    let id = game
        .spawn_item(sticks(4), [0.5, 70.0, 6.5], [0.0; 3], 10)
        .expect("spawned sticks");

    let entity = mod_api::ItemPlace::ItemEntity { id };
    let count = |game: &Game<'_>| game.dropped.len();
    let items = count(&game);
    let host: &mut dyn ServerHost = &mut game;
    let _ = host.transaction(|host, tx| {
        assert_eq!(entity.extract(host, tx, &stick, 4), 4);
        assert!(entity.stack(host).is_none());
        Err::<(), ()>(())
    });
    let host: &mut dyn ServerHost = &mut game;
    assert_eq!(entity.stack(host), Some(sticks(4).try_into_api().unwrap()));
    let _ = host.transaction(|host, tx| Ok::<_, ()>(entity.exchange(host, tx, &rod, 1)));
    let host: &mut dyn ServerHost = &mut game;
    assert_eq!(entity.stack(host), Some(sticks(3).try_into_api().unwrap()));
    assert_eq!(count(&game), items + 1);
    let host: &mut dyn ServerHost = &mut game;
    let _ = host.transaction(|host, tx| Ok::<_, ()>(entity.extract(host, tx, &stick, 3)));
    assert!(game.dropped.iter().all(|e| e.id != id));
    assert_eq!(count(&game), items);

    // A hopper moving into a mod's part: a truthful part (a pipe into the chest east of
    // it) takes the item; a part answering more than it was offered has its move undone,
    // so the item stays in the hopper and the chest it wrote is as it was.
    let hopper = horizon_world::chunk::BlockState {
        name: "minecraft:hopper".to_owned(),
        properties: [("facing".to_owned(), "east".to_owned())]
            .into_iter()
            .collect(),
    };
    let hopper = game.pack.assets.registry.resolve(&hopper).unwrap();
    let chest = game
        .pack
        .assets
        .registry
        .default_state("minecraft:chest")
        .unwrap();
    assert_eq!(
        game.level_set_block(level, [0, 64, 4], hopper, flags),
        Ok(true)
    );
    assert_eq!(
        game.level_set_block(level, [2, 64, 4], chest, flags),
        Ok(true)
    );
    let slots = |game: &Game<'_>, pos| match game.world.block_entities.get(&pos) {
        Some(BlockEntity::Chest(items)) => items.iter().flatten().map(|s| s.count).sum::<u32>(),
        _ => panic!("no container at {pos:?}"),
    };
    for (id, moved) in [("test:pipe", 1), ("test:greedy", 0)] {
        let state = game.pack.assets.registry.default_state(id).unwrap();
        assert_eq!(
            game.level_set_block(level, [1, 64, 4], state, mod_api::BlockUpdateFlags::NONE),
            Ok(true)
        );
        if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(0, 64, 4)) {
            items[0] = Some(sticks(2));
        }
        if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(2, 64, 4)) {
            items.fill(None);
        }
        game.block_activity
            .hoppers
            .remove(&game.world.block_entities.stored((0, 64, 4)));
        game.hopper_try_move_items((0, 64, 4));
        assert_eq!(slots(&game, (0, 64, 4)), 2 - moved, "{id}");
        assert_eq!(slots(&game, (2, 64, 4)), moved, "{id}");
        assert!(game.transactions.is_empty());
    }
}

#[test]
#[ignore = "daily"]
fn nested_nether_block_entity_removal_keeps_overworld_block_entity_untouched() {
    use super::super::Dim;
    use super::After;
    super::super::native_entity_refs::tests::with_game(|game| {
        let scratch = tempfile::tempdir().unwrap();
        game.world_root = scratch.path().to_owned();
        let pos = (0, 64, 0);
        let chest_state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .expect("chest state");
        let chest_with = |item, count| {
            let mut slots = vec![None; 27];
            slots[0] = Some(ItemStack::new(item, count));
            BlockEntity::Chest(slots)
        };
        let first_slot = |game: &Game<'_>| match game.world.block_entities.get(&pos) {
            Some(BlockEntity::Chest(slots)) => slots[0]
                .as_ref()
                .map(|stack| (stack.item.to_string(), stack.count)),
            _ => None,
        };

        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.world.set_stored(pos.0, pos.1, pos.2, chest_state);
        game.world
            .block_entities
            .insert(pos, chest_with("minecraft:diamond", 3));

        game.enter_level(Dim::Nether).unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.world.set_stored(pos.0, pos.1, pos.2, chest_state);
        game.world
            .block_entities
            .insert(pos, chest_with("minecraft:gold_ingot", 5));
        game.enter_level(Dim::Overworld).unwrap();

        // A Nether transaction nested inside an Overworld one removes the Nether chest;
        // committing both removes the Nether chest while leaving the Overworld chest intact.
        let outer = game.transaction_open();
        game.enter_level(Dim::Nether).unwrap();
        let inner = game.transaction_open();
        game.journal_remove_block_entity(pos);
        assert!(game.world.block_entities.get(&pos).is_none());
        game.transaction_close(&inner, true);
        assert!(game.world.block_entities.get(&pos).is_none());
        assert!(
            !game.world.block_entities.defers_retirement(),
            "nether retirement should publish when no enclosing nether transaction remains"
        );
        assert!(
            game.transactions
                .last()
                .unwrap()
                .removed_block_entities
                .is_empty(),
            "nether removal must not merge into the foreign overworld transaction"
        );
        assert!(
            game.transactions.last().unwrap().block_entities.is_empty(),
            "nether block entity snapshot must not merge into the foreign overworld transaction"
        );

        game.enter_level(Dim::Overworld).unwrap();
        game.transaction_close(&outer, true);
        assert_eq!(first_slot(game), Some(("minecraft:diamond".into(), 3)));
        game.enter_level(Dim::Nether).unwrap();
        assert!(game.world.block_entities.get(&pos).is_none());

        // With an enclosing Nether transaction separated by an Overworld one, the nested
        // Nether removal routes to the enclosing Nether transaction and rolls back with it.
        game.world
            .block_entities
            .insert(pos, chest_with("minecraft:emerald", 7));
        let nether_outer = game.transaction_open();
        game.enter_level(Dim::Overworld).unwrap();
        let overworld_mid = game.transaction_open();
        game.enter_level(Dim::Nether).unwrap();
        let nether_inner = game.transaction_open();
        game.journal_remove_block_entity(pos);
        game.transaction_close(&nether_inner, true);
        assert!(game.world.block_entities.get(&pos).is_none());
        assert!(
            game.world.block_entities.defers_retirement(),
            "nether retirement stays deferred while an enclosing nether transaction is open"
        );

        game.enter_level(Dim::Overworld).unwrap();
        game.transaction_close(&overworld_mid, true);
        assert_eq!(first_slot(game), Some(("minecraft:diamond".into(), 3)));

        game.enter_level(Dim::Nether).unwrap();
        game.transaction_close(&nether_outer, false);
        assert_eq!(first_slot(game), Some(("minecraft:emerald".into(), 7)));
        assert!(!game.world.block_entities.defers_retirement());
        assert!(game.transactions.is_empty());

        // A Nether child replacing its water cauldron with stone commits in the
        // Nether: its block snapshot, notice and chunk mark must not enter the
        // Overworld parent, whose abort would otherwise write the cauldron state
        // over the Overworld chest and clear its dirty chunk.
        let water = game
            .pack
            .assets
            .registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:water_cauldron".into(),
                properties: [("level".into(), "3".into())].into_iter().collect(),
            })
            .unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.enter_level(Dim::Overworld).unwrap();
        game.world.modified.insert((0, 0));
        let outer = game.transaction_open();
        game.enter_level(Dim::Nether).unwrap();
        game.world.modified.clear();
        game.world.set_stored(pos.0, pos.1, pos.2, water);
        game.world
            .block_entities
            .insert(pos, chest_with("minecraft:iron_ingot", 2));
        let inner = game.transaction_open();
        assert!(
            game.attachment_map_quiet(
                mod_api::Holder::BlockEntity([pos.0, pos.1, pos.2]),
                mod_api::AttachmentAccess::Existing,
            )
            .is_ok()
        );
        assert!(game.world.modified.contains(&(0, 0)));
        assert!(game.journal_set_block([pos.0, pos.1, pos.2], stone));
        // The cauldron branch of that write journals the removal where the type
        // table is installed; journal it here so the removal is kept either way.
        game.journal_remove_block_entity(pos);
        assert!(game.world.block_entities.get(&pos).is_none());
        game.transaction_close(&inner, true);
        assert_eq!(game.world.block(pos.0, pos.1, pos.2), stone);
        let be = match game.world.block_entities.get(&pos) {
            Some(BlockEntity::Chest(slots)) => format!(
                "chest {:?}",
                slots[0].as_ref().map(|s| (s.item.to_string(), s.count))
            ),
            Some(_) => "other BE".into(),
            None => "none".into(),
        };
        assert_eq!(be, "none", "block entity after the cauldron replacement");
        assert!(game.world.modified.contains(&(0, 0)));
        let parent = game.transactions.last().unwrap();
        assert!(
            parent.blocks.is_empty() && parent.chunk_marks.is_empty(),
            "nether block snapshot and chunk mark must not merge into the overworld parent"
        );
        assert!(
            parent.after.iter().all(|after| !matches!(
                after,
                After::Block(p, _) | After::Changed(p) if *p == pos
            )),
            "nether block notice must not merge into the overworld parent"
        );
        game.enter_level(Dim::Overworld).unwrap();
        game.transaction_close(&outer, false);
        assert_eq!(game.world.block(pos.0, pos.1, pos.2), chest_state);
        assert_eq!(first_slot(game), Some(("minecraft:diamond".into(), 3)));
        assert!(
            game.world.modified.contains(&(0, 0)),
            "the overworld chunk stays dirty when its parent aborts"
        );

        // An item write under a foreign transaction's token, with no transaction
        // open in the level in place, is refused before storage changes; with a
        // Nether transaction open it is captured there and stands when the
        // Overworld parent aborts.
        game.enter_level(Dim::Nether).unwrap();
        game.world.set_stored(pos.0, pos.1, pos.2, chest_state);
        game.world
            .block_entities
            .insert(pos, chest_with("minecraft:gold_ingot", 5));
        game.enter_level(Dim::Overworld).unwrap();
        let outer = game.transaction_open();
        let outer_tx = outer.transaction();
        game.enter_level(Dim::Nether).unwrap();
        let nether_chest = mod_api::BlockSide {
            level: game.level("minecraft:the_nether").unwrap(),
            pos: [pos.0, pos.1, pos.2],
            side: None,
        };
        let sticks = ItemStack::new("minecraft:stick", 1);
        let refused = game.container_insert(nether_chest, 1, &sticks, 4, outer_tx);
        assert_eq!(refused.map(|stack| stack.count), Some(4));
        assert_eq!(first_slot(game), Some(("minecraft:gold_ingot".into(), 5)));
        let inner = game.transaction_open();
        assert_eq!(
            game.container_insert(nether_chest, 1, &sticks, 4, outer_tx),
            None
        );
        game.transaction_close(&inner, true);
        assert!(
            game.transactions
                .last()
                .unwrap()
                .after
                .iter()
                .all(|after| { !matches!(after, After::Changed(p) if *p == pos) })
        );
        game.enter_level(Dim::Overworld).unwrap();
        game.transaction_close(&outer, false);
        assert_eq!(first_slot(game), Some(("minecraft:diamond".into(), 3)));
        game.enter_level(Dim::Nether).unwrap();
        match game.world.block_entities.get(&pos) {
            Some(BlockEntity::Chest(slots)) => assert_eq!(
                slots[1]
                    .as_ref()
                    .map(|stack| (stack.item.to_string(), stack.count)),
                Some(("minecraft:stick".into(), 4))
            ),
            other => panic!("nether chest missing: {other:?}"),
        }
        assert!(game.transactions.is_empty());

        // A Nether close publishes the Nether retirement even while an Overworld
        // close is in progress: each level's closing phase gates only its own.
        game.world
            .block_entities
            .insert(pos, chest_with("minecraft:iron_ingot", 1));
        game.enter_level(Dim::Overworld).unwrap();
        let outer = game.transaction_open();
        game.transactions.closing.push((
            Some(Dim::Overworld),
            mod_api::TransactionLifecycle::RootClosing,
        ));
        game.enter_level(Dim::Nether).unwrap();
        let inner = game.transaction_open();
        game.journal_remove_block_entity(pos);
        game.transaction_close(&inner, true);
        assert!(
            !game.world.block_entities.defers_retirement(),
            "nether retirement publishes under an overworld close"
        );
        game.enter_level(Dim::Overworld).unwrap();
        assert!(
            game.world.block_entities.defers_retirement(),
            "overworld retirement still waits for its own close"
        );
        game.transactions.closing.pop();
        game.transaction_close(&outer, false);
        assert!(!game.world.block_entities.defers_retirement());
        assert!(game.transactions.is_empty());

        // With only an Overworld transaction open, Nether block/biome writes and
        // level-bound notices must never fall back into the Overworld frame: they
        // apply immediately in the Nether, and an Overworld abort leaves the Overworld
        // block and chest at the same coordinates untouched.
        game.enter_level(Dim::Nether).unwrap();
        game.world.set_stored(pos.0, pos.1, pos.2, water);
        let nether_cap_before = game.world.capability_generations.get(pos);
        game.enter_level(Dim::Overworld).unwrap();
        let outer = game.transaction_open();
        game.enter_level(Dim::Nether).unwrap();
        assert!(game.journal_set_block([pos.0, pos.1, pos.2], stone));
        game.journal_biome([pos.0, pos.1, pos.2]);
        game.after_commit_here(After::Capabilities(pos));
        assert_eq!(game.world.block(pos.0, pos.1, pos.2), stone);
        assert!(
            game.world.capability_generations.get(pos) > nether_cap_before,
            "level-bound notice with no same-dimension transaction runs immediately"
        );
        let ow_frame = game.transactions.last().unwrap();
        assert!(
            ow_frame.blocks.is_empty() && ow_frame.biomes.is_empty() && ow_frame.after.is_empty(),
            "nether writes and notices must not fall back into a foreign Overworld frame"
        );
        game.enter_level(Dim::Overworld).unwrap();
        game.transaction_close(&outer, false);
        assert_eq!(game.world.block(pos.0, pos.1, pos.2), chest_state);
        assert_eq!(first_slot(game), Some(("minecraft:diamond".into(), 3)));
        assert!(game.transactions.is_empty());

        // With stack [Nether, Overworld], a level-bound notice queued while in the
        // Nether targets the Nether frame, not the foreign Overworld frame on top,
        // so aborting Overworld does not drop it and committing Nether publishes it.
        game.enter_level(Dim::Nether).unwrap();
        let nether_cap_before = game.world.capability_generations.get(pos);
        let nether_tx = game.transaction_open();
        game.enter_level(Dim::Overworld).unwrap();
        let ow_tx = game.transaction_open();
        game.enter_level(Dim::Nether).unwrap();
        game.after_commit_here(After::Biome((0, 0)));
        game.after_commit_here(After::Capabilities(pos));
        assert!(
            game.transactions[1].after.is_empty(),
            "foreign Overworld frame on top must not capture Nether notices"
        );
        assert!(
            game.transactions[0]
                .after
                .iter()
                .any(|a| matches!(a, After::Biome((0, 0))))
                && game.transactions[0]
                    .after
                    .iter()
                    .any(|a| matches!(a, After::Capabilities(p) if *p == pos)),
            "Nether frame must capture Nether notices beneath a foreign Overworld frame"
        );
        game.enter_level(Dim::Overworld).unwrap();
        game.transaction_close(&ow_tx, false);
        game.enter_level(Dim::Nether).unwrap();
        assert_eq!(
            game.world.capability_generations.get(pos),
            nether_cap_before,
            "Nether notice waits for the Nether commit"
        );
        game.transaction_close(&nether_tx, true);
        assert!(
            game.world.capability_generations.get(pos) > nether_cap_before,
            "Nether commit publishes the notice kept across the Overworld abort"
        );
        assert!(game.transactions.is_empty());
    });
}
