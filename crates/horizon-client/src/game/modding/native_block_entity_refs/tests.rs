use super::super::native_entity_refs::tests::with_game;
use super::*;
use horizon_client::chunk::Chunk;
use horizon_world::registry::BlockStateId;
use mod_api::BlockUpdateFlags;
use mod_api::HostTransaction;
use mod_api::ServerHost;
use std::sync::Arc;

#[test]
fn saved_data_omits_metadata_but_keeps_contents() {
    let world = World::new(BlockStateId(0), 0);
    let entity = BlockEntity::Chest(vec![None; 27]);
    let data = save_without_metadata(&world, (1, 64, 2), &entity, "minecraft:chest").unwrap();
    for key in ["id", "x", "y", "z"] {
        assert!(!data.contains_key(&key.into()));
    }
    assert!(data.contains_key(&"Items".into()));
}

#[test]
#[ignore = "daily"]
fn retained_handles_reject_replacements_and_rollback_restores_identity() {
    use super::super::native_entity_refs::tests::run_fresh_cases;
    use horizon_client::block_entity_types::{self, BlockEntityTypes};
    if run_fresh_cases(
        "game::native_block_entity_refs::tests::retained_handles_reject_replacements_and_rollback_restores_identity",
        "HORIZON_RETAINED_BE_HANDLE_CHILD",
        &["holder"],
    ) {
        return;
    }
    block_entity_types::install(BlockEntityTypes::new(
        [("minecraft:air".into(), "test:holder".into())].into(),
        vec!["test:holder".into()],
    ))
    .unwrap();
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let pos = (1, 64, 1);
        let holder = || {
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "test:holder".into(),
                Default::default(),
            )))
        };
        game.world.block_entities.insert(pos, holder());
        let original = game.block_entity(level, [1, 64, 1]).unwrap();
        assert_eq!(original.set_data_slots(game, vec![7]), Ok(true));
        let mut tentative = None;
        let _: Result<(), ()> = game.transaction(|game, _| {
            game.journal_block_entity(pos);
            game.world
                .block_entities
                .insert(pos, BlockEntity::Chest(vec![]));
            assert_eq!(original.data_slots(game), None);
            tentative = game.block_entity(level, [1, 64, 1]);
            Err(())
        });
        assert_eq!(original.data_slots(game), Some(vec![7]));
        assert_eq!(tentative.unwrap().data(game), None);
        let (lease, taken) = game.world.block_entities.take(&pos).unwrap();
        assert_eq!(original.data_slots(game), None);
        assert!(game.world.block_entities.put(lease, taken));
        assert_eq!(original.data_slots(game), Some(vec![7]));
        game.world.block_entities.remove(&pos);
        game.world.block_entities.insert(pos, holder());
        let replacement = game.block_entity(level, [1, 64, 1]).unwrap();
        assert_ne!(original, replacement);
        let stale = Err(BlockEntityError::Stale);
        assert_eq!(original.set_lock(game, None), stale);
        assert_eq!(original.set_name(game, Some("stale")), stale);
        assert_eq!(original.merge_data(game, Compound::new()), stale);
        assert_eq!(original.replace_data(game, Compound::new()), stale);
        assert_eq!(original.set_changed(game), stale);
        assert_eq!(original.set_data_slot(game, 0, 99), stale);
        assert_eq!(
            original.set_data_slots(game, vec![99]),
            Err(BlockEntityDataError::Stale)
        );
        assert_eq!(
            original.item_slot(game, 0),
            Err(BlockEntityItemError::Stale)
        );
        assert_eq!(replacement.data_slots(game), Some(vec![]));
        assert_eq!(replacement.set_data_slots(game, vec![8]), Ok(true));
        game.world.block_entities.load_chunk(vec![(pos, holder())]);
        assert_eq!(
            replacement.set_data_slots(game, vec![99]),
            Err(BlockEntityDataError::Stale)
        );
    });
}

/// `LevelRef::block_entities`: the box's block entities in loaded chunks, by position, with
/// the type their block gives them; a mod block entity out for its tick is left out.
#[test]
#[ignore = "daily"]
fn block_entities_in_a_box_are_listed_by_position() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        for chunk in [(0, 0), (1, 0)] {
            game.world
                .chunks
                .insert(chunk, Arc::new(Chunk::empty(chunk.0, chunk.1)));
        }
        let level = game.level("minecraft:overworld").unwrap();
        let state = |id: &str| game.pack.assets.registry.default_state(id).unwrap();
        let placed = [
            (
                (20, 70, 3),
                state("minecraft:daylight_detector"),
                BlockEntity::DaylightDetector,
            ),
            (
                (1, 64, 1),
                state("minecraft:chest"),
                BlockEntity::Chest(vec![None; 27]),
            ),
            (
                (1, 64, 0),
                state("minecraft:barrel"),
                BlockEntity::Chest(vec![None; 27]),
            ),
        ];
        for ((x, y, z), block, entity) in placed {
            game.world.set(x, y, z, block).unwrap();
            game.world.block_entities.insert((x, y, z), entity);
        }
        // Out for its tick, and in a chunk that isn't loaded.
        game.world
            .block_entities
            .insert((2, 64, 2), BlockEntity::Mod(Box::default()));
        game.world
            .block_entities
            .insert((40, 64, 1), BlockEntity::Chest(vec![None; 27]));
        let listed = |game: &Game<'_>, min, max| {
            game.level_block_entities(level, min, max).map(|found| {
                found
                    .into_iter()
                    .map(|at| (at.pos, at.id))
                    .collect::<Vec<_>>()
            })
        };
        let kind = str::to_owned;
        assert_eq!(
            listed(game, [0, -64, 0], [48, 320, 16]),
            Some(vec![
                ([1, 64, 0], kind("minecraft:barrel")),
                ([1, 64, 1], kind("minecraft:chest")),
                ([20, 70, 3], kind("minecraft:daylight_detector")),
            ])
        );
        assert_eq!(
            listed(game, [0, 64, 1], [16, 65, 2]),
            Some(vec![([1, 64, 1], kind("minecraft:chest"))]),
            "maxima are exclusive"
        );
        assert_eq!(listed(game, [-128, 0, -128], [0, 1, 0]), Some(vec![]));
        assert_eq!(listed(game, [0, 64, 0], [16, 64, 16]), None, "empty");
        assert_eq!(listed(game, [0, 320, 0], [16, 400, 16]), None, "above");
        assert_eq!(listed(game, [0, -100, 0], [16, -64, 16]), None, "below");
        assert!(listed(game, [0, 0, 0], [128, 1, 128]).is_some(), "8 by 8");
        assert_eq!(listed(game, [0, 0, 0], [129, 1, 128]), None, "9 by 8");
    });
}

/// `LevelHost::block_entity_data_at` reads the current loaded block entity at a position
/// through the game and level views, and reads None where there is none.
#[test]
#[ignore = "daily"]
fn reads_a_loaded_block_entity_by_position_from_level_views() {
    use mod_api::LevelHost;
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        game.world.set(1, 64, 1, chest).unwrap();
        let mut items = vec![None; 27];
        items[0] = Some(horizon_items::items::ItemStack::new("minecraft:diamond", 3));
        game.world
            .block_entities
            .insert((1, 64, 1), BlockEntity::Chest(items));
        game.world
            .block_entities
            .insert((40, 64, 1), BlockEntity::DaylightDetector);
        let level = game.level("minecraft:overworld").unwrap();
        let chest_ref = game.block_entity(level, [1, 64, 1]).unwrap();
        let data = game.block_entity_data(chest_ref).unwrap();

        assert_eq!(game.block_entity_data_at([1, 64, 1]), Some(data.clone()));
        assert_eq!(
            game.block_entity_data_at([0, 64, 0]),
            None,
            "no block entity"
        );
        assert_eq!(
            game.block_entity_data_at([40, 64, 1]),
            None,
            "unloaded chunk"
        );
        assert_eq!(
            game.with_level(|_, level, _| LevelHost::block_entity_data_at(level, [1, 64, 1])),
            Some(data)
        );
    });
}

/// `LevelRef::remove_block_entity`: the chest's block entity goes and its block stays; an
/// aborted transaction puts it back with its items and identity, also under a state the
/// transaction turned it to, unless a block set in the transaction took its place, and an
/// end gateway's with its beam.
#[test]
#[ignore = "daily"]
fn removing_a_block_entity_keeps_its_block() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let chest = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let pos = [1, 64, 1];
        game.world.set(1, 64, 1, chest).unwrap();
        let mut items = vec![None; 27];
        items[0] = Some(horizon_items::items::ItemStack::new("minecraft:diamond", 3));
        game.world
            .block_entities
            .insert((1, 64, 1), BlockEntity::Chest(items));
        game.world
            .block_names
            .insert((1, 64, 1), Tag::String("Loot".into()));

        let _: Result<(), ()> = game.transaction(|game, _| {
            assert!(game.level_remove_block_entity(level, pos));
            assert!(game.block_entity(level, pos).is_none());
            Err(())
        });
        assert!(
            game.block_entity(level, pos).is_some(),
            "the abort puts it back"
        );
        assert!(matches!(
            game.world.block_entities.get(&(1, 64, 1)),
            Some(BlockEntity::Chest(items)) if items[0].as_ref().is_some_and(|s| s.count == 3)
        ));

        // Removed and put back time and again, it keeps its identity.
        let generation = game.world.block_entities.generation(&(1, 64, 1));
        for _ in 0..3 {
            let _: Result<(), ()> = game.transaction(|game, _| {
                assert!(game.level_remove_block_entity(level, pos));
                Err(())
            });
        }
        assert_eq!(
            game.world.block_entities.generation(&(1, 64, 1)),
            generation
        );

        // A block a mod set over it in the transaction stays, without the chest under it.
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let _: Result<(), ()> = game.transaction(|game, _| {
            assert!(game.level_remove_block_entity(level, pos));
            assert_eq!(
                game.level_set_block(level, pos, stone, mod_api::BlockUpdateFlags::NONE),
                Ok(true)
            );
            Err(())
        });
        assert_eq!(game.world.block(1, 64, 1), stone);
        assert!(game.world.block_entities.get(&(1, 64, 1)).is_none());
        assert!(!game.world.block_names.contains_key(&(1, 64, 1)));
        game.world.set(1, 64, 1, chest).unwrap();
        let mut items = vec![None; 27];
        items[0] = Some(horizon_items::items::ItemStack::new("minecraft:diamond", 3));
        game.world
            .block_entities
            .insert((1, 64, 1), BlockEntity::Chest(items));
        game.world
            .block_names
            .insert((1, 64, 1), Tag::String("Loot".into()));

        // Stone and then a chest again: the new chest stays as it was placed, empty and
        // unnamed, under its own identity.
        let generation = game.world.block_entities.generation(&(1, 64, 1));
        let _: Result<(), ()> = game.transaction(|game, _| {
            assert!(game.level_remove_block_entity(level, pos));
            for state in [stone, chest] {
                assert_eq!(
                    game.level_set_block(level, pos, state, mod_api::BlockUpdateFlags::NONE),
                    Ok(true)
                );
            }
            Err(())
        });
        assert_eq!(game.world.block(1, 64, 1), chest);
        assert_ne!(
            game.world.block_entities.generation(&(1, 64, 1)),
            generation
        );
        assert!(matches!(
            game.world.block_entities.get(&(1, 64, 1)),
            Some(BlockEntity::Chest(items)) if items.iter().all(Option::is_none)
        ));
        assert!(!game.world.block_names.contains_key(&(1, 64, 1)));

        // A write that only turns the chest keeps its block: the abort puts the removed
        // chest back with its items and identity, under the turned state.
        let turned = game
            .pack
            .assets
            .registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:chest".into(),
                properties: [("facing".into(), "east".into())].into_iter().collect(),
            })
            .unwrap();
        assert_ne!(turned, chest);
        if let Some(BlockEntity::Chest(items)) = game.world.block_entities.get_mut(&(1, 64, 1)) {
            items[0] = Some(horizon_items::items::ItemStack::new("minecraft:diamond", 3));
        }
        let generation = game.world.block_entities.generation(&(1, 64, 1));
        let _: Result<(), ()> = game.transaction(|game, _| {
            assert!(game.level_remove_block_entity(level, pos));
            assert_eq!(
                game.level_set_block(level, pos, turned, mod_api::BlockUpdateFlags::NONE),
                Ok(true)
            );
            Err(())
        });
        assert_eq!(game.world.block(1, 64, 1), turned);
        assert_eq!(
            game.world.block_entities.generation(&(1, 64, 1)),
            generation
        );
        assert!(matches!(
            game.world.block_entities.get(&(1, 64, 1)),
            Some(BlockEntity::Chest(items)) if items[0].as_ref().is_some_and(|s| s.count == 3)
        ));
        game.world.set(1, 64, 1, chest).unwrap();
        game.world
            .block_names
            .insert((1, 64, 1), Tag::String("Loot".into()));

        assert!(game.level_remove_block_entity(level, pos));
        assert!(game.block_entity(level, pos).is_none());
        assert!(!game.world.block_names.contains_key(&(1, 64, 1)));
        assert_eq!(game.world.block(1, 64, 1), chest, "the block stays");
        assert!(
            !game.level_remove_block_entity(level, pos),
            "nothing left there"
        );
        assert!(
            !game.level_remove_block_entity(level, [40, 64, 1]),
            "not loaded"
        );

        // An end gateway's beam goes with it, and an abort puts it back as it was.
        let gateway = [3, 64, 3];
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:end_gateway")
            .unwrap();
        game.world.set(3, 64, 3, state).unwrap();
        game.world
            .block_entities
            .insert((3, 64, 3), BlockEntity::EndGateway(Default::default()));
        let beam = horizon_client::block_entity_anim::EndGateway {
            age: 150,
            teleport_cooldown: 7,
        };
        game.be_anims.gateway_servers.insert(gateway, beam);
        let _: Result<(), ()> = game.transaction(|game, _| {
            assert!(game.level_remove_block_entity(level, gateway));
            assert!(!game.be_anims.gateway_servers.contains_key(&gateway));
            Err(())
        });
        assert_eq!(game.be_anims.gateway_servers.get(&gateway), Some(&beam));
        assert!(game.level_remove_block_entity(level, gateway));
        assert!(!game.be_anims.gateway_servers.contains_key(&gateway));
    });
}

#[test]
fn lookup_requires_loaded_chunk_and_tracks_removal_and_replacement() {
    let mut world = World::new(BlockStateId(0), 0);
    let pos = [-1, 64, 0];
    let key = (-1, 64, 0);
    world.block_entities.insert(key, BlockEntity::Chest(vec![]));
    assert!(loaded_block_entity(&world, pos).is_none());
    world.chunks.insert((-1, 0), Arc::new(Chunk::empty(-1, 0)));
    assert!(matches!(
        loaded_block_entity(&world, pos),
        Some(BlockEntity::Chest(_))
    ));
    world.block_entities.remove(&key);
    assert!(loaded_block_entity(&world, pos).is_none());
    world
        .block_entities
        .insert(key, BlockEntity::DaylightDetector);
    assert!(matches!(
        loaded_block_entity(&world, pos),
        Some(BlockEntity::DaylightDetector)
    ));
    world
        .block_entities
        .insert(key, BlockEntity::Mod(Box::default()));
    assert!(loaded_block_entity(&world, pos).is_none());
}

fn compound(snbt: &str) -> Compound {
    match horizon_core::nbt::parse_snbt(snbt).unwrap().0 {
        Tag::Compound(c) => c,
        _ => panic!("not a compound"),
    }
}

#[test]
#[ignore = "daily"]
fn player_opens_provider_and_refuses_non_provider() {
    use mod_api::*;
    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_block_entity_refs::tests::player_opens_provider_and_refuses_non_provider",
        "HORIZON_BE_MENU_CASE",
        &[
            "provider",
            "replacement",
            "existing",
            "close",
            "close_reentry",
        ],
    ) {
        return;
    }
    struct ReplaceDuringOpen;
    impl ReplaceDuringOpen {
        fn replace(host: &mut dyn ServerHost) {
            let level = host.level("minecraft:overworld").unwrap();
            for block in ["minecraft:stone", "minecraft:chest"] {
                let state = host.block_state_id(block).unwrap();
                assert_eq!(
                    level.set_block(host, [0, 64, 0], state, BlockUpdateFlags::NEIGHBORS),
                    Ok(true)
                );
            }
        }
    }
    #[mod_api::__subscriptions]
    impl Hooks for ReplaceDuringOpen {
        fn inventory_block_start(
            &self,
            host: &mut dyn ServerHost,
            event: &mut InventoryBlockStartEvent<'_>,
        ) -> Flow {
            if event.pos == [0, 64, 0]
                && !std::env::var("HORIZON_BE_MENU_CASE")
                    .unwrap()
                    .starts_with("close")
            {
                Self::replace(host);
            }
            Flow::Continue
        }
        fn player_container_close(
            &self,
            host: &mut dyn ServerHost,
            _event: &mut PlayerContainerCloseEvent<'_>,
        ) {
            let case = std::env::var("HORIZON_BE_MENU_CASE").unwrap();
            if case.starts_with("close") {
                Self::replace(host);
                if case == "close_reentry" {
                    let level = host.level("minecraft:overworld").unwrap();
                    let other = host.block_entity(level, [5, 64, 0]).unwrap();
                    let player = host.player(12).unwrap();
                    assert!(player.open_menu(host, other).unwrap());
                }
            }
        }
    }
    let case = std::env::var("HORIZON_BE_MENU_CASE").unwrap();
    let replacing = case != "provider";
    if replacing {
        let mods: Mods = vec![ModEntry::new("replace", Box::new(ReplaceDuringOpen))].into();
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
    }
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        for (x, name) in [
            (0, "minecraft:chest"),
            (2, "minecraft:furnace"),
            (4, "minecraft:oak_sign"),
        ] {
            let state = game.pack.assets.registry.default_state(name).unwrap();
            assert_eq!(
                game.level_set_block(level, [x, 64, 0], state, BlockUpdateFlags::NEIGHBORS),
                Ok(true)
            );
        }
        let player = game.player(12).unwrap();
        let chest = game.block_entity(level, [0, 64, 0]).unwrap();
        if replacing {
            use horizon_client::lan::{Out, PlayerSender};
            use horizon_protocol::{buf::Reader, ids::play::clientbound};
            let (tx, rx) = std::sync::mpsc::channel();
            game.lan.as_mut().unwrap().hub.update_guest(12, |guest| {
                guest.sender = PlayerSender::new(tx, Arc::default());
            });
            let previous = if case != "replacement" {
                let state = game.world.block(0, 64, 0);
                assert_eq!(
                    game.level_set_block(level, [5, 64, 0], state, BlockUpdateFlags::NEIGHBORS),
                    Ok(true)
                );
                let other = game.block_entity(level, [5, 64, 0]).unwrap();
                assert!(player.open_menu(game, other).unwrap());
                let host = game.lan.as_ref().unwrap();
                Some(host.hub.guest(12).unwrap().menu.as_ref().unwrap().window)
            } else {
                None
            };
            while rx.try_recv().is_ok() {}
            assert_eq!(player.open_menu(game, chest), Err(BlockEntityError::Stale));
            let replacement = game.block_entity(level, [0, 64, 0]).unwrap();
            assert_ne!(chest, replacement);
            assert_eq!(chest.position(game), None);
            let menu = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .menu
                .as_ref();
            assert_eq!(menu.is_some(), case == "close_reentry");
            if let Some(menu) = menu {
                assert!(matches!(menu.slots, Slots::Block((5, 64, 0))));
            }
            let mut opens = Vec::new();
            let mut closes = Vec::new();
            for out in rx.try_iter() {
                if let Out::Packet(packet) = out {
                    let mut reader = Reader::new(&packet);
                    match reader.varint().unwrap() {
                        clientbound::OPEN_SCREEN => opens.push(reader.varint().unwrap()),
                        clientbound::CONTAINER_CLOSE => closes.push(reader.varint().unwrap()),
                        _ => {}
                    }
                }
            }
            assert_eq!(
                opens,
                menu.map(|menu| menu.window).into_iter().collect::<Vec<_>>()
            );
            let expected_closes = if case == "close_reentry" {
                Vec::new()
            } else {
                previous.into_iter().collect()
            };
            assert_eq!(closes, expected_closes);
            return;
        }
        let furnace = game.block_entity(level, [2, 64, 0]).unwrap();
        let sign = game.block_entity(level, [4, 64, 0]).unwrap();
        use super::super::lan_actions::MenuOpen;
        assert!(!player.open_menu(game, sign).unwrap());
        assert_eq!(game.open_block_menu(999, (0, 64, 0)), MenuOpen::Refused);
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Chest(vec![None; 2]));
        assert!(!player.open_menu(game, chest).unwrap());
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Chest(vec![None; 27]));
        let dimension = game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            std::mem::replace(&mut guest.dimension, "minecraft:the_nether".into())
        });
        assert!(!player.open_menu(game, chest).unwrap());
        {
            let value = dimension;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| guest.dimension = value);
        }
        let host = game.lan.take();
        assert!(!player.open_menu(game, chest).unwrap());
        assert_eq!(game.open_block_menu(12, (0, 64, 0)), MenuOpen::Refused);
        game.lan = host;
        let mut guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
        guest.kind = horizon_client::lan::guest::GuestKind::Fake;
        game.lan.as_mut().unwrap().hub.guests.insert(0, guest);
        assert_eq!(game.open_block_menu(12, (0, 64, 0)), MenuOpen::Cancelled);
        assert!(!player.open_menu(game, chest).unwrap());
        let mut guest = game.lan.as_mut().unwrap().hub.guests.remove(0);
        guest.kind = horizon_client::lan::guest::GuestKind::Network;
        game.lan.as_mut().unwrap().hub.guests.insert(0, guest);
        assert!(player.open_menu(game, chest).unwrap());
        let stick_lock = compound("{items:\"minecraft:stick\"}");
        assert!(chest.set_lock(game, Some(stick_lock.clone())).unwrap());
        assert_eq!(chest.lock(game), Some(stick_lock));
        assert!(!player.open_menu(game, chest).unwrap());
        {
            let value = Some(horizon_client::items::ItemStack::new("minecraft:stick", 1));
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.inventory[0] = value);
        }
        assert!(player.open_menu(game, chest).unwrap());
        {
            let value = None;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.inventory[0] = value);
        }
        assert!(chest.set_lock(game, None).unwrap());
        assert!(player.open_menu(game, chest).unwrap());
        assert!(player.open_menu(game, furnace).unwrap());

        // Both halves of a double chest participate, whichever half is opened.
        use horizon_world::chunk::BlockState;
        for (x, kind) in [(6, "left"), (7, "right")] {
            let state = game
                .pack
                .assets
                .registry
                .resolve(&BlockState {
                    name: "minecraft:chest".into(),
                    properties: [
                        ("facing".into(), "north".into()),
                        ("type".into(), kind.into()),
                        ("waterlogged".into(), "false".into()),
                    ]
                    .into_iter()
                    .collect(),
                })
                .unwrap();
            assert_eq!(
                game.level_set_block(level, [x, 64, 0], state, BlockUpdateFlags::NEIGHBORS),
                Ok(true)
            );
        }
        let left = game.block_entity(level, [6, 64, 0]).unwrap();
        let right = game.block_entity(level, [7, 64, 0]).unwrap();
        assert!(game.chest_partner((6, 64, 0)).is_some());
        for half in [left, right] {
            assert!(
                half.set_lock(game, Some(compound("{items:\"minecraft:stick\"}")))
                    .unwrap()
            );
            assert!(!player.open_menu(game, left).unwrap());
            assert!(!player.open_menu(game, right).unwrap());
            assert!(half.set_lock(game, None).unwrap());
            assert!(player.open_menu(game, left).unwrap());
        }
        game.world.block_entities.remove(&(2, 64, 0));
        assert_eq!(
            player.open_menu(game, furnace),
            Err(BlockEntityError::Stale)
        );
    });
}

#[test]
#[ignore = "daily"]
fn viewers_follow_open_menus_per_level_and_leave_out_fake_players() {
    use super::super::Dim;
    use horizon_world::chunk::BlockState;
    use mod_api::{EntityRef, Host};
    super::super::native_guest_turn_tests::with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let chest = |game: &mut Game<'_>, level, x: i32, kind: &str| {
            let state = game
                .pack
                .assets
                .registry
                .resolve(&BlockState {
                    name: "minecraft:chest".into(),
                    properties: [
                        ("facing".into(), "north".into()),
                        ("type".into(), kind.into()),
                        ("waterlogged".into(), "false".into()),
                    ]
                    .into_iter()
                    .collect(),
                })
                .unwrap();
            assert_eq!(
                game.level_set_block(level, [x, 64, 0], state, BlockUpdateFlags::NEIGHBORS),
                Ok(true)
            );
            game.block_entity(level, [x, 64, 0]).unwrap()
        };
        let single = chest(game, level, 0, "single");
        let left = chest(game, level, 6, "left");
        let right = chest(game, level, 7, "right");
        let epoch = game.native_lifecycle.epoch().unwrap();
        // with_guests: uuids and entity ids 12 and 13.
        let guest12 = player_ref(EntityRef::new(epoch, 12), 12);
        let guest13 = player_ref(EntityRef::new(epoch, 13), 13);
        let host: &dyn Host = game;
        assert_eq!(single.viewers(host), Some(vec![]));

        // Two players open the chest, then close it one by one.
        assert!(guest12.open_menu(game, single).unwrap());
        assert!(guest13.open_menu(game, single).unwrap());
        assert_eq!(single.viewers(game), Some(vec![guest12, guest13]));
        game.guest_close_all(12);
        assert_eq!(single.viewers(game), Some(vec![guest13]));
        game.guest_close_all(13);
        assert_eq!(single.viewers(game), Some(vec![]));

        // A menu the acting player's action opened counts before the hub records it,
        // and only once when the hub already has it.
        game.as_guest(13, |game| {
            game.container = Some((0, 64, 0));
            assert_eq!(single.viewers(game), Some(vec![guest13]));
            game.container = None;
        })
        .unwrap();
        assert!(guest12.open_menu(game, single).unwrap());
        game.as_guest(12, |game| {
            game.container = Some((0, 64, 0));
            assert_eq!(single.viewers(game), Some(vec![guest12]));
            game.container = None;
        })
        .unwrap();
        game.guest_close_all(12);

        // A guest that turns spectator during its own turn stops being a viewer then,
        // though the hub still has the old mode until the turn ends.
        assert!(guest12.open_menu(game, single).unwrap());
        game.as_guest(12, |game| {
            assert!(game.set_game_mode(horizon_client::command::args::GameMode::Spectator));
            assert_eq!(single.viewers(game), Some(vec![]));
        })
        .unwrap();
        game.guest_close_all(12);
        game.as_guest(12, |game| {
            assert!(game.set_game_mode(horizon_client::command::args::GameMode::Survival));
        })
        .unwrap();

        // A double chest's menu holds both halves, whichever was opened.
        assert!(guest12.open_menu(game, right).unwrap());
        assert_eq!(left.viewers(game), Some(vec![guest12]));
        assert_eq!(right.viewers(game), Some(vec![guest12]));
        assert_eq!(single.viewers(game), Some(vec![]));

        // A fake player holding the same menu is not a viewer.
        assert!(guest13.open_menu(game, left).unwrap());
        let mut fake = game.lan.as_mut().unwrap().hub.guests.remove(1);
        fake.kind = horizon_client::lan::guest::GuestKind::Fake;
        game.lan.as_mut().unwrap().hub.guests.insert(1, fake);
        assert_eq!(left.viewers(game), Some(vec![guest12]));

        // The same position in another level has none of these viewers.
        let nether = LevelRef::new(epoch, mod_api::DimensionKey::NETHER);
        game.enter_level(Dim::Nether).unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let nether_right = chest(game, nether, 7, "single");
        assert_eq!(nether_right.viewers(game), Some(vec![]));
        assert_eq!(right.viewers(game), Some(vec![guest12]), "parked level");
        game.enter_level(Dim::Overworld).unwrap();

        // A stale handle reads None.
        game.world.block_entities.remove(&(7, 64, 0));
        assert_eq!(right.viewers(game), None);
    });
}

#[test]
#[ignore = "daily"]
fn writes_merge_data_name_and_roll_back_with_a_transaction() {
    use super::super::native_entity_refs::tests::{run_fresh_cases, with_game_at};
    if run_fresh_cases(
        "game::native_block_entity_refs::tests::writes_merge_data_name_and_roll_back_with_a_transaction",
        "HORIZON_VANILLA_BE_REGISTRY_CHILD",
        &["vanilla"],
    ) {
        return;
    }
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = super::super::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let flags = BlockUpdateFlags::NEIGHBORS;
        let states = ["minecraft:chest", "minecraft:daylight_detector"];
        for (i, name) in states.into_iter().enumerate() {
            let state = game.pack.assets.registry.default_state(name).unwrap();
            assert_eq!(
                game.level_set_block(level, [i as i32 * 2, 64, 0], state, flags),
                Ok(true)
            );
        }
        let chest = game.block_entity(level, [0, 64, 0]).unwrap();
        let sensor = game.block_entity(level, [2, 64, 0]).unwrap();
        let stick = "{Items:[{Slot:3b,id:\"minecraft:stick\",count:3}]}";
        let slot3 = |game: &Game<'_>| match game.world.block_entities.get(&(0, 64, 0)) {
            Some(BlockEntity::Chest(items)) => items[3].as_ref().map(|s| s.count),
            _ => panic!("chest block entity missing"),
        };

        // A merge loads the data, ignores the identity keys and keeps the rest.
        assert!(
            chest
                .merge_data(
                    game,
                    compound(&format!("{{id:\"minecraft:furnace\",x:9,{}", &stick[1..]))
                )
                .unwrap()
        );
        assert_eq!(slot3(game), Some(3));
        assert_eq!(
            chest.kind(game).map(|kind| kind.id(game)),
            Some("minecraft:chest".to_owned())
        );
        assert_eq!(chest.position(game), Some([0, 64, 0]));
        assert!(
            !chest.merge_data(game, compound(stick)).unwrap(),
            "no change"
        );
        assert!(chest.merge_data(game, compound("{Items:[]}")).unwrap());
        assert_eq!(slot3(game), None);

        // Names: a chest has one, a daylight detector does not.
        assert_eq!(chest.name(game), None);
        assert!(chest.set_name(game, Some("Loot")).unwrap());
        assert_eq!(chest.name(game), Some("Loot".to_owned()));
        let data = chest.data(game).unwrap();
        assert_eq!(
            data.get(&"CustomName".into()),
            Some(&Tag::String("Loot".into()))
        );
        assert!(!sensor.set_name(game, Some("Nope")).unwrap());
        assert_eq!(sensor.name(game), None);
        assert!(chest.set_name(game, None).unwrap());
        assert_eq!(chest.name(game), None);

        // An unrelated API merge must preserve the loaded rich name, not
        // remove it through the plain-text name accessor's projection.
        let styled = "{text:\"Styled\",color:\"aqua\",extra:[{text:\" chest\",bold:1b}]}";
        let name = Tag::Compound(compound(styled));
        assert!(game.load_block_entity_nbt([0, 64, 0], &format!("{{CustomName:{styled}}}")));
        assert_eq!(game.world.block_name((0, 64, 0)), Some(&name));
        assert!(chest.merge_data(game, compound(stick)).unwrap());
        assert_eq!(slot3(game), Some(3));
        assert_eq!(game.world.block_name((0, 64, 0)), Some(&name));
        assert_eq!(
            chest.data(game).unwrap().get(&"CustomName".into()),
            Some(&name)
        );
        assert!(chest.replace_data(game, compound("{}")).unwrap());
        assert_eq!((slot3(game), chest.name(game)), (None, None));

        // An abort puts back data and name; a commit keeps them.
        let host: &mut dyn ServerHost = game;
        let aborted: Result<(), ()> = host.transaction(|host, _| {
            assert!(chest.merge_data(host, compound(stick)).unwrap());
            assert!(chest.set_name(host, Some("Gone")).unwrap());
            assert!(chest.set_changed(host).unwrap());
            Err(())
        });
        assert_eq!(aborted, Err(()));
        assert_eq!((slot3(game), chest.name(game)), (None, None));
        assert!(game.transactions.is_empty());
        let host: &mut dyn ServerHost = game;
        let committed: Result<(), ()> = host.transaction(|host, _| {
            assert!(chest.merge_data(host, compound(stick)).unwrap());
            assert!(chest.set_name(host, Some("Kept")).unwrap());
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert_eq!(
            (slot3(game), chest.name(game)),
            (Some(3), Some("Kept".to_owned()))
        );

        // Replacement uses the same journal and restores the original payload on abort.
        let aborted: Result<(), ()> = (game as &mut dyn ServerHost).transaction(|host, _| {
            assert!(chest.replace_data(host, compound("{}")).unwrap());
            Err(())
        });
        assert_eq!(aborted, Err(()));
        assert_eq!(
            (slot3(game), chest.name(game)),
            (Some(3), Some("Kept".to_owned()))
        );

        // Merge preserves omitted data; replacement clears the name and items.
        assert!(
            chest
                .merge_data(game, compound("{CustomName:\"Changed\"}"))
                .unwrap()
        );
        assert_eq!(slot3(game), Some(3));
        assert_eq!(chest.name(game), Some("Changed".to_owned()));
        game.world.block_log = Some(Vec::new());
        assert!(chest.replace_data(game, compound("{}")).unwrap());
        assert_eq!((slot3(game), chest.name(game)), (None, None));
        assert_eq!(game.world.block_log, Some(vec![(0, 64, 0)]));

        // Clients are told: the block log names the position, and the chunk is dirty.
        game.world.block_log = Some(Vec::new());
        game.world.modified.clear();
        assert!(chest.set_name(game, Some("Told")).unwrap());
        assert_eq!(game.world.block_log, Some(vec![(0, 64, 0)]));
        assert!(game.world.modified.contains(&(0, 0)));
        game.world.modified.clear();
        assert!(chest.set_changed(game).unwrap());
        assert!(game.world.modified.contains(&(0, 0)));

        // A removed block entity is a stale handle.
        game.world.block_entities.remove(&(0, 64, 0));
        let stale = Err(BlockEntityError::Stale);
        assert_eq!(chest.replace_data(game, compound("{}")), stale);
        assert_eq!(chest.set_changed(game), stale);
        assert_eq!(chest.merge_data(game, compound(stick)), stale);
        assert_eq!(chest.set_name(game, Some("x")), stale);
        assert_eq!(chest.name(game), None);
    });
}

#[test]
#[ignore = "daily"]
fn an_abort_puts_back_the_lock_and_the_loot_table_roll() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let chest = game.pack.assets.registry.default_state("minecraft:chest");
        let flags = BlockUpdateFlags::NEIGHBORS;
        assert_eq!(
            game.level_set_block(level, [0, 64, 0], chest.unwrap(), flags),
            Ok(true)
        );
        let chest = game.block_entity(level, [0, 64, 0]).unwrap();
        let key = (0, 64, 0);
        let lock = compound("{lock:{items:\"minecraft:stick\"}}");
        let table = compound("{LootTable:\"minecraft:chests/simple_dungeon\"}");
        let before = game.world.block_entity_extras(key);

        let host: &mut dyn ServerHost = game;
        let aborted: Result<(), ()> = host.transaction(|host, _| {
            assert!(
                chest
                    .set_lock(host, Some(compound("{items:\"minecraft:stick\"}")))
                    .unwrap()
            );
            assert!(chest.merge_data(host, table.clone()).unwrap());
            Err(())
        });
        assert_eq!(aborted, Err(()));
        assert_eq!(game.world.block_entity_extras(key), before);
        assert!(game.world.block_lock(key).is_none());

        let host: &mut dyn ServerHost = game;
        let committed: Result<(), ()> = host.transaction(|host, _| {
            assert!(chest.merge_data(host, lock.clone()).unwrap());
            assert!(chest.merge_data(host, table.clone()).unwrap());
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert!(game.world.block_lock(key).is_some());
        assert_ne!(game.world.block_entity_extras(key), before);
    });
}

/// A mod's block entity placed or loaded with a lock saves the one it is given instead, and none
/// once it is taken off.
#[test]
#[ignore = "daily"]
fn a_lock_taken_off_a_mod_block_entity_is_not_saved() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let key = (0, 64, 0);
        // As a chunk or `/setblock` loads it.
        let kept = compound("{kept:1,lock:{items:\"minecraft:stick\"}}");
        let mut holder = ModBlockEntity::new("test:holder".into(), Default::default());
        holder.nbt = kept.clone();
        game.world
            .block_entities
            .insert(key, BlockEntity::Mod(Box::new(holder)));
        game.world
            .set_block_entity_metadata(key, &Tag::Compound(kept));
        let holder = game.block_entity(level, [0, 64, 0]).unwrap();
        assert!(holder.lock(game).is_some());
        // Another lock takes its place in the entity's own fields too: a chunk save drops what
        // was loaded and is no longer there.
        let other = compound("{items:\"minecraft:clay\"}");
        assert_eq!(holder.set_lock(game, Some(other.clone())), Ok(true));
        let Some(BlockEntity::Mod(entity)) = game.world.block_entities.get(&key) else {
            panic!("no mod block entity");
        };
        assert_eq!(
            entity.nbt.get(&"lock".into()),
            Some(&Tag::Compound(other.clone()))
        );
        assert_eq!(holder.lock(game), Some(other));
        assert_eq!(holder.set_lock(game, None), Ok(true));
        assert!(holder.lock(game).is_none());
        assert_eq!(holder.data(game), Some(compound("{kept:1}")));
    });
}

/// `LevelWriteHost::set_block` in a level hook: the block entity goes with
/// its block and comes with the new one, as the Host's write does.
#[test]
#[ignore = "daily"]
fn a_level_hook_set_block_replaces_whole_states_and_their_block_entities() {
    use super::super::mod_api_host::LevelTicks;
    use horizon_world::chunk::BlockState;
    use mod_api::LevelWriteHost;

    fn write(
        game: &mut Game<'_>,
        pos: [i32; 3],
        state: mod_api::BlockState,
        flags: BlockUpdateFlags,
    ) -> bool {
        game.with_level(|_, level, ticks| {
            LevelWriteHost::set_block(&mut LevelTicks::new(level, ticks), pos, state, flags)
        })
    }
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let state = |name: &str, age: Option<&str>| {
            registry
                .resolve(&BlockState {
                    name: name.into(),
                    properties: age
                        .map(|age| ("age".into(), age.into()))
                        .into_iter()
                        .collect(),
                })
                .unwrap()
        };
        let stone = state("minecraft:stone", None);
        let chest = state("minecraft:chest", None);
        let young = state("minecraft:wheat", Some("0"));
        let grown = state("minecraft:wheat", Some("7"));
        use crate::game::api_values::TryIntoApi;
        let api_stone = stone.try_into_api().unwrap();
        let api_chest = chest.try_into_api().unwrap();
        let api_young = young.try_into_api().unwrap();
        let api_grown = grown.try_into_api().unwrap();
        let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::KNOWN_SHAPE;
        let key = (0, 64, 0);

        assert!(write(game, [0, 64, 0], api_stone, flags));
        assert!(game.world.block_entities.get(&key).is_none());
        assert!(write(game, [0, 64, 0], api_chest, flags));
        assert!(matches!(
            game.world.block_entities.get(&key),
            Some(BlockEntity::Chest(_))
        ));
        assert!(write(game, [0, 64, 0], api_stone, flags));
        assert_eq!(game.world.block(0, 64, 0), stone);
        assert!(game.world.block_entities.get(&key).is_none());

        // A crop's whole-state growth: no block entity, and a repeat changes nothing.
        assert!(write(game, [0, 64, 0], api_young, flags));
        assert!(write(game, [0, 64, 0], api_grown, flags));
        assert_eq!(game.world.block(0, 64, 0), grown);
        assert!(game.world.block_entities.get(&key).is_none());
        assert!(!write(game, [0, 64, 0], api_grown, flags));

        // Unloaded, outside the build height and invalid: refused, nothing loaded.
        let chunks = game.world.chunks.len();
        assert!(!write(game, [16, 64, 0], api_stone, flags));
        assert!(!write(game, [0, 10000, 0], api_stone, flags));
        assert!(!write(
            game,
            [0, 64, 0],
            mod_api::BlockStateRecord::new(api_stone.block(), u16::MAX).into(),
            flags
        ));
        assert_eq!(game.world.chunks.len(), chunks);
        assert_eq!(game.world.block(0, 64, 0), grown);

        // The same Host write still creates the block entity.
        assert!(game.native_set_block("minecraft:overworld", [1, 64, 0], chest, flags.bits()));
        assert!(matches!(
            game.world.block_entities.get(&(1, 64, 0)),
            Some(BlockEntity::Chest(_))
        ));

        // A client's copy of the level is not the server's.
        game.options.dedicated = None;
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        assert!(!write(game, [0, 64, 0], api_stone, flags));
        assert_eq!(game.world.block(0, 64, 0), grown);
    });
}
