use crate::game::lan_actions::MenuOpen;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::chunk::Chunk;
use horizon_client::containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields};
use horizon_client::items::ItemStack;
use horizon_core::nbt::{Compound, Tag};
use horizon_world::loot::{LootData, PackOverlay};
use mod_api::{BlockEntityError, BlockUpdateFlags, HostTransaction, ModContainer, ServerHost};
use std::sync::Arc;

fn compound(snbt: &str) -> Compound {
    let Tag::Compound(data) = horizon_core::nbt::parse_snbt(snbt).unwrap().0 else {
        panic!("expected compound: {snbt}");
    };
    data
}

pub(super) fn quiet_writes_mark_chunk_without_queueing_client_sync() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let chest_state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        let shelf_state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:oak_shelf")
            .unwrap();
        let flags = BlockUpdateFlags::NEIGHBORS;
        assert_eq!(
            game.level_set_block(level, [0, 64, 0], chest_state, flags),
            Ok(true)
        );
        assert_eq!(
            game.level_set_block(level, [2, 64, 0], shelf_state, flags),
            Ok(true)
        );
        let chest = game.block_entity(level, [0, 64, 0]).unwrap();
        let shelf = game.block_entity(level, [2, 64, 0]).unwrap();
        let stick = r#"{Items:[{Slot:0b,id:"minecraft:stick",count:1}]}"#;

        // Quiet merge: marks chunk dirty, queues no client update.
        game.world.modified.clear();
        game.world.block_log = Some(Vec::new());
        assert_eq!(chest.merge_data_quiet(game, compound(stick)), Ok(true));
        assert!(game.world.modified.contains(&(0, 0)));
        assert!(
            game.world.block_log.as_ref().unwrap().is_empty(),
            "quiet merge must not queue a client block update"
        );
        assert_eq!(chest.merge_data_quiet(game, compound(stick)), Ok(false));

        // Explicit sync queues the client update.
        game.block_entity_sync([0, 64, 0]);
        assert_eq!(game.world.block_log.as_deref(), Some(&[(0, 64, 0)][..]));

        // Quiet replace: clears data, marks chunk dirty, queues no client update.
        game.world.modified.clear();
        game.world.block_log = Some(Vec::new());
        assert_eq!(chest.replace_data_quiet(game, compound("{}")), Ok(true));
        assert!(game.world.modified.contains(&(0, 0)));
        assert!(game.world.block_log.as_ref().unwrap().is_empty());
        assert!(
            game.world
                .block_entities
                .get(&(0, 64, 0))
                .unwrap()
                .slots()
                .iter()
                .all(Option::is_none)
        );

        // Transaction abort rolls back a quiet write.
        let host: &mut dyn ServerHost = game;
        let aborted: Result<(), ()> = host.transaction(|host, _| {
            assert_eq!(chest.merge_data_quiet(host, compound(stick)), Ok(true));
            Err(())
        });
        assert_eq!(aborted, Err(()));
        assert!(
            game.world
                .block_entities
                .get(&(0, 64, 0))
                .unwrap()
                .slots()
                .iter()
                .all(Option::is_none)
        );

        // ShelfBlockEntity.setChanged sends on its own even for a quiet write.
        game.world.block_log = Some(Vec::new());
        assert_eq!(shelf.merge_data_quiet(game, compound(stick)), Ok(true));
        assert!(game.world.block_log.as_ref().unwrap().contains(&(2, 64, 0)));

        // Stale handle returns Stale.
        game.world.block_entities.remove(&(0, 64, 0));
        assert_eq!(
            chest.merge_data_quiet(game, compound(stick)),
            Err(BlockEntityError::Stale)
        );
        assert_eq!(
            chest.replace_data_quiet(game, compound("{}")),
            Err(BlockEntityError::Stale)
        );
    });
}

#[test]
fn loot_fill_only_sees_declared_slots() {
    let mut m = ModBlockEntity::new("test:crate".into(), ModBlockEntityFields::default());
    m.items = vec![None, None, Some(ItemStack::new("minecraft:stick", 2))];
    let mut entity = BlockEntity::Mod(Box::new(m));
    let mut slots = super::loot_slots(&entity, Some(1));
    assert_eq!(slots.len(), 1);
    slots[0] = Some(ItemStack::new("minecraft:diamond", 1));
    super::store_loot_slots(&mut entity, slots);
    let saved = entity.slots();
    assert_eq!(&*saved[0].as_ref().unwrap().item, "minecraft:diamond");
    assert!(saved[1].is_none());
    assert_eq!(saved[2].as_ref().unwrap().count, 2);
}

pub(super) fn mod_container_set_loot_table_and_unpack() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let registry = game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let granite = registry.default_state("minecraft:granite").unwrap();
        let chest_state = registry.default_state("minecraft:chest").unwrap();
        let flags = BlockUpdateFlags::NEIGHBORS;
        assert_eq!(
            game.level_set_block(level, [0, 64, 0], stone, flags),
            Ok(true)
        );
        assert_eq!(
            game.level_set_block(level, [1, 64, 0], granite, flags),
            Ok(true)
        );
        assert_eq!(
            game.level_set_block(level, [2, 64, 0], chest_state, flags),
            Ok(true)
        );
        let pos = (0, 64, 0);
        let slotless_pos = (1, 64, 0);
        game.world.block_entities.insert(
            pos,
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "test:crate".to_owned(),
                ModBlockEntityFields::default(),
            ))),
        );
        game.world.block_entities.insert(
            slotless_pos,
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "test:slotless".to_owned(),
                ModBlockEntityFields::default(),
            ))),
        );
        game.world.block_entities.set_mod_containers(
            [(
                stone.0,
                Arc::new(ModContainer {
                    slots: 27,
                    ..Default::default()
                }),
            )]
            .into_iter()
            .collect(),
        );

        let table_json = serde_json::json!({
            "pools": [{
                "rolls": 3,
                "entries": [{
                    "type": "minecraft:item",
                    "name": "minecraft:diamond"
                }]
            }]
        });
        let files = [(
            "loot_table/test:mod_loot".to_owned(),
            vec![serde_json::to_vec(&table_json).unwrap()],
        )];
        let loot = LootData::load(
            &game.options.resources,
            &PackOverlay {
                files: &files,
                ..PackOverlay::NONE
            },
            game.res.item_defaults(),
        )
        .unwrap();
        game.server_loot.set(Some(Arc::new(loot)));

        let crate_ref = game.block_entity(level, [0, 64, 0]).unwrap();
        let slotless_ref = game.block_entity(level, [1, 64, 0]).unwrap();
        let chest_ref = game.block_entity(level, [2, 64, 0]).unwrap();

        // Non-mod-container and invalid table IDs return Ok(false).
        assert_eq!(
            slotless_ref.set_loot_table(game, "test:mod_loot", 42),
            Ok(false)
        );
        assert_eq!(
            chest_ref.set_loot_table(game, "test:mod_loot", 42),
            Ok(false)
        );
        assert_eq!(crate_ref.set_loot_table(game, "Bad Name!", 42), Ok(false));
        assert_eq!(crate_ref.set_loot_table(game, "", 0), Ok(false));
        assert_eq!(crate_ref.set_loot_table(game, ":", 0), Ok(false));
        assert_eq!(crate_ref.set_loot_table(game, "test:", 0), Ok(false));
        assert!(game.world.block_entity_extras(pos).pending_loot.is_none());

        // Normalized identifier + seed 0 equivalence.
        assert_eq!(
            crate_ref.set_loot_table(game, "chests/simple_dungeon", 0),
            Ok(true)
        );
        assert_eq!(
            crate_ref.set_loot_table(game, "minecraft:chests/simple_dungeon", 0),
            Ok(false)
        );

        // Transaction abort restores the previous pending table.
        let host: &mut dyn ServerHost = game;
        let aborted: Result<(), ()> = host.transaction(|host, _| {
            assert_eq!(
                crate_ref.set_loot_table(host, "test:mod_loot", 99),
                Ok(true)
            );
            Err(())
        });
        assert_eq!(aborted, Err(()));
        let data = crate_ref.data(game).unwrap();
        assert_eq!(
            data.get(&"LootTable".into()),
            Some(&Tag::String("minecraft:chests/simple_dungeon".into()))
        );
        assert!(!data.contains_key(&"LootTableSeed".into()));

        // Set our test table with an explicit seed, and verify data exposes it without unpacking.
        assert_eq!(
            crate_ref.set_loot_table(game, "test:mod_loot", 42),
            Ok(true)
        );
        let data = crate_ref.data(game).unwrap();
        assert_eq!(
            data.get(&"LootTable".into()),
            Some(&Tag::String("test:mod_loot".into()))
        );
        assert_eq!(data.get(&"LootTableSeed".into()), Some(&Tag::Long(42)));

        // Place existing stacks in slots 0 and 13; unpack must keep them and fill empty slots.
        if let Some(BlockEntity::Mod(m)) = game.world.block_entities.get_mut(&pos) {
            m.items.resize(29, None);
            m.items[28] = Some(ItemStack::new("minecraft:stick", 2));
            m.items[0] = Some(ItemStack::new("minecraft:stone", 5));
            m.items[13] = Some(ItemStack::new("minecraft:stone", 7));
        }
        let loot = game.server_loot.get();
        game.server_loot.set(None);
        assert_eq!(crate_ref.unpack_loot_table(game), Ok(false));
        assert!(game.world.block_entity_extras(pos).pending_loot.is_some());
        // A table that is not loaded cannot start a roll either: the pending
        // entry survives until the table can be rolled.
        assert_eq!(crate_ref.set_loot_table(game, "test:missing", 5), Ok(true));
        assert_eq!(crate_ref.unpack_loot_table(game), Ok(false));
        assert!(game.world.block_entity_extras(pos).pending_loot.is_some());
        game.server_loot.set(loot);
        assert_eq!(crate_ref.unpack_loot_table(game), Ok(false));
        assert!(game.world.block_entity_extras(pos).pending_loot.is_some());
        assert_eq!(
            crate_ref.set_loot_table(game, "test:mod_loot", 42),
            Ok(true)
        );
        assert_eq!(crate_ref.unpack_loot_table(game), Ok(true));
        assert_eq!(crate_ref.unpack_loot_table(game), Ok(false));

        let Some(BlockEntity::Mod(m)) = game.world.block_entities.get(&pos) else {
            panic!("mod container missing");
        };
        assert!(m.items[27].is_none());
        assert_eq!(m.items[28].as_ref().unwrap().count, 2);
        assert_eq!(
            m.items[0].as_ref().map(|s| (&*s.item, s.count)),
            Some(("minecraft:stone", 5))
        );
        assert_eq!(
            m.items[13].as_ref().map(|s| (&*s.item, s.count)),
            Some(("minecraft:stone", 7))
        );
        let diamonds: u32 = m
            .items
            .iter()
            .flatten()
            .filter(|s| &*s.item == "minecraft:diamond")
            .map(|s| s.count)
            .sum();
        assert_eq!(diamonds, 3);
        let after = crate_ref.data(game).unwrap();
        assert!(!after.contains_key(&"LootTable".into()));
        assert!(!after.contains_key(&"LootTableSeed".into()));

        // Stale handle returns Stale.
        game.world.block_entities.remove(&pos);
        assert_eq!(
            crate_ref.set_loot_table(game, "test:mod_loot", 1),
            Err(BlockEntityError::Stale)
        );
        assert_eq!(
            crate_ref.unpack_loot_table(game),
            Err(BlockEntityError::Stale)
        );
    });
}

pub(super) fn mod_container_guest_open_respects_spectator_lock_and_rolls_in_guest_turn() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.build_registries();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level("minecraft:overworld").unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let pos = (4, 64, 4);
        assert_eq!(
            game.level_set_block(level, [4, 64, 4], stone, BlockUpdateFlags::NEIGHBORS),
            Ok(true)
        );
        game.world.block_entities.insert(
            pos,
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "test:crate".to_owned(),
                ModBlockEntityFields::default(),
            ))),
        );
        game.world.block_entities.set_mod_containers(
            [(
                stone.0,
                Arc::new(ModContainer {
                    slots: 27,
                    menu: Some("minecraft:generic_9x3".to_owned()),
                    ..Default::default()
                }),
            )]
            .into_iter()
            .collect(),
        );
        let table_json = serde_json::json!({
            "pools": [{
                "rolls": 1,
                "entries": [{
                    "type": "minecraft:item",
                    "name": "minecraft:emerald",
                    "condition": {
                        "type": "minecraft:entity_properties",
                        "entity": "this",
                        "predicate": { "minecraft:entity_type": "minecraft:player" }
                    }
                }]
            }]
        });
        let files = [(
            "loot_table/test:guest_open".to_owned(),
            vec![serde_json::to_vec(&table_json).unwrap()],
        )];
        let loot = LootData::load(
            &game.options.resources,
            &PackOverlay {
                files: &files,
                ..PackOverlay::NONE
            },
            game.res.item_defaults(),
        )
        .unwrap();
        game.server_loot.set(Some(Arc::new(loot)));

        let crate_ref = game.block_entity(level, [4, 64, 4]).unwrap();
        assert_eq!(
            crate_ref.set_loot_table(game, "test:guest_open", 7),
            Ok(true)
        );

        let conn = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .next()
            .unwrap()
            .conn;

        // Spectator is refused while the table waits, including via a chunk alias.
        #[derive(Debug)]
        struct RepeatX4;
        impl horizon_core::chunk_alias::ChunkAlias for RepeatX4 {
            fn stored(&self, cx: i32, cz: i32) -> [i32; 2] {
                [cx.rem_euclid(4), cz]
            }
        }
        game.world
            .set_alias(horizon_core::chunk_alias::LevelAlias::new(Some(Arc::new(
                RepeatX4,
            ))));
        let alias_pos = (pos.0 + 64, pos.1, pos.2);
        let _ = game.as_guest(conn, |g| {
            g.change_game_mode(horizon_client::command::args::GameMode::Spectator);
        });
        assert_eq!(game.open_block_menu(conn, pos), MenuOpen::Refused);
        assert_eq!(game.open_block_menu(conn, alias_pos), MenuOpen::Refused);
        assert!(
            game.world.block_entity_extras(pos).pending_loot.is_some(),
            "spectator open must leave pending loot waiting"
        );

        // Locked container refuses a non-spectator without the key and keeps pending loot.
        let _ = game.as_guest(conn, |g| {
            g.change_game_mode(horizon_client::command::args::GameMode::Survival);
        });
        assert_eq!(
            crate_ref.set_lock(game, Some(compound("{items:\"minecraft:stick\"}"))),
            Ok(true)
        );
        assert_eq!(game.open_block_menu(conn, pos), MenuOpen::Refused);
        assert!(game.world.block_entity_extras(pos).pending_loot.is_some());

        // Clear lock: admitted guest open rolls in guest turn (THIS_ENTITY = player).
        assert_eq!(crate_ref.set_lock(game, None), Ok(true));
        let uuid = game.lan.as_ref().unwrap().hub.guest(conn).unwrap().uuid;
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let listener = super::FillListener {
            mode: 0,
            seen: seen.clone(),
        };
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("fill", Box::new(listener))].into(),
            || assert_eq!(game.open_block_menu(conn, pos), MenuOpen::Opened),
        );
        assert_eq!(seen.lock().unwrap()[0].1, Some(uuid));
        assert!(game.world.block_entity_extras(pos).pending_loot.is_none());
        let Some(BlockEntity::Mod(m)) = game.world.block_entities.get(&pos) else {
            panic!("mod container missing");
        };
        let emeralds: u32 = m
            .items
            .iter()
            .flatten()
            .filter(|s| &*s.item == "minecraft:emerald")
            .map(|s| s.count)
            .sum();
        assert_eq!(emeralds, 1);
    });
}
