use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_core::position::BlockPos;

/// BaseContainerBlockEntity's removed external name must not be restored
/// from the original saved source by the chunk writer.
#[test]
#[ignore = "daily"]
fn removed_actual_plain_name_stays_absent_in_saved_and_reloaded_model() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        // This fixture has no streaming workers; provide the resident chunk
        // as well as the block-tick chunk before forceload asks for it.
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        let clock = game.world.game_time;
        let mut failures = Vec::new();
        for (x, kind, lock) in [(2, "chest", ""), (5, "barrel", ",lock:{items:diamond}")] {
            assert!(game.run_command(&format!("setblock {x} 200 4 {kind}{{CustomName:Original,Items:[{{Slot:0b,id:diamond,count:3}}]{lock}}}")));
            let pos = (x, 200, 4);
            assert!(game.world.loaded(x, 4));
            assert!(game.world.block_names.contains_key(&pos));
            assert_eq!(
                game.block_entity_nbt([x, 200, 4])
                    .unwrap()
                    .get("CustomName"),
                Some(&Tag::String("Original".into()))
            );
            let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get(&pos) else {
                panic!("actual container")
            };
            assert_eq!(&*slots[0].as_ref().unwrap().item, "minecraft:diamond");
            assert_eq!(slots[0].as_ref().unwrap().count, 3);
            if x == 5 {
                assert!(game.world.block_lock(pos).is_some());
                let chunk = game.world.chunks.get(&(0, 0)).unwrap();
                let source = &chunk
                    .saved
                    .as_ref()
                    .unwrap()
                    .block_entity_sources
                    .iter()
                    .find(|(p, _)| *p == pos)
                    .unwrap()
                    .1;
                assert_eq!(
                    source.get("CustomName"),
                    Some(&Tag::String("Original".into()))
                );
            }
            assert!(game.run_command(&format!("data remove block {x} 200 4 CustomName")));
            assert!(!game.world.block_names.contains_key(&pos));
            assert!(
                game.block_entity_nbt([x, 200, 4])
                    .unwrap()
                    .get("CustomName")
                    .is_none()
            );
            let names = game.world.block_names.clone();
            let resident = game.world.chunks.get(&(0, 0)).unwrap();
            if x == 5 {
                let source = &resident
                    .saved
                    .as_ref()
                    .unwrap()
                    .block_entity_sources
                    .iter()
                    .find(|(p, _)| *p == pos)
                    .unwrap()
                    .1;
                assert_eq!(
                    source.get("CustomName"),
                    Some(&Tag::String("Original".into())),
                    "real retained source witness"
                );
                assert!(source.get("lock").is_some());
            }
            let snapshot = game.with_entities([resident]).remove(0);
            let encoded = save::encode(&snapshot, &game.pack.assets.registry, game.res.biomes());
            let Tag::List(entries) = encoded.tag.get("block_entities").unwrap() else {
                panic!("actual saved entries")
            };
            let saved = entries
                .iter()
                .find(|e| save::number(e.get("x")) == Some(i64::from(x)))
                .unwrap();
            let Tag::List(items) = saved.get("Items").unwrap() else {
                panic!("actual saved contents")
            };
            assert_eq!(save::number(items[0].get("count")), Some(3));
            if x == 5 {
                assert!(saved.get("lock").is_some());
            }
            let reloaded =
                save::decode(&encoded, &game.pack.assets.registry, game.res.biomes()).unwrap();
            if saved.get("CustomName").is_some()
                || reloaded.block_names.iter().any(|(p, _)| *p == pos)
            {
                failures.push((pos, saved.clone()));
            }
            assert_eq!(
                game.world.block_names, names,
                "save is read-only for the name model"
            );
        }
        assert_eq!(game.world.game_time, clock);
        assert!(
            failures.is_empty(),
            "removed actual plain name reappeared from source: {failures:?}"
        );
    });
}
