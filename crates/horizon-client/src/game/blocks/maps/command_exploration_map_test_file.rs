#[cfg(test)]
mod command_exploration_map_tests {
    use horizon_core::nbt::Tag;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn actual_item_modify_materializes_selected_exploration_map() {
        let mut game_resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut game_resources);
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(4.5, 200.0, 4.5),
            )
            .unwrap(),
        );
        assert_eq!(
            game.player_source().entity,
            Some(crate::game::commands::Target::Player)
        );
        game.build_registries();
        game.set_allow_commands(true);
        // A world of its own under the temporary folder, removed at the end.
        game.world_root = std::env::temp_dir().join(format!(
            "horizon-command-exploration-map-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&game.world_root);
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let terrain = horizon_client::vanillagen::VanillaTerrain::new(
            horizon_client::vanillagen::TerrainResources {
                dir: &root.join("worldgen"),
                data: Some(&game.pack.data_changes),
                registry: &game.pack.assets.registry,
                biomes: &game.res.core.biomes,
                item_data: &game.res.core.item_data,
            },
            42,
        )
        .unwrap();
        game.end.set_locator(Some(Arc::new(terrain)));
        game.load_server_loot();
        assert!(game.run_command("difficulty normal"));
        assert!(game.run_command("forceload add 0 0"));
        // Independent normal-world destination control, not the command result.
        let names = game.structure_tag("minecraft:on_ocean_monument_maps");
        assert!(!names.is_empty());
        let target = game
            .end
            .locator()
            .unwrap()
            .locate_for_map(&names, [0, 64, 0], 50, false)
            .unwrap();
        assert_eq!([target.1[0], target.1[2]], [784, -176]);
        assert_eq!(game.world.game_time, 0);
        assert!(game.run_command(
            "item replace entity @s hotbar.0 with map[custom_data={map_command_sentinel:2109}]"
        ));
        assert!(game.run_command("item replace entity @s hotbar.1 with map 2"));
        let original = game.inventory[0].clone().unwrap();
        assert_eq!(&*original.item, "minecraft:map");
        assert_eq!(original.count, 1);
        assert_eq!(game.selected, 0);
        assert!(
            game.run_command(
                "item modify entity @s hotbar.1 {type:\"minecraft:set_count\",count:2}"
            )
        );
        assert_eq!(game.inventory[0].as_ref(), Some(&original));
        assert_eq!(game.inventory[1].as_ref().unwrap().count, 2);
        assert!(game.maps.data.is_empty());
        assert!(game.maps.last_id.is_none());
        // `ItemCommands.modifyItems` fails only with no slot selected; an empty one is one.
        assert!(
            game.run_command(
                "item modify entity @s hotbar.2 {type:\"minecraft:set_count\",count:2}"
            )
        );
        assert!(game.inventory[2].is_none());
        assert!(game.maps.data.is_empty());
        assert!(game.run_command("execute positioned 0.0 64.0 0.0 run item modify entity @s hotbar.0 {type:\"minecraft:exploration_map\",destination:\"#minecraft:on_ocean_monument_maps\",decoration:\"minecraft:monument\",zoom:2,skip_existing_chunks:false}"));
        let actual = game.inventory[0].as_ref().unwrap();
        assert_eq!(&*actual.item, "minecraft:map");
        assert_eq!(actual.count, 1);
        assert_eq!(
            actual.data().unwrap().other("minecraft:custom_data"),
            original.data().unwrap().other("minecraft:custom_data")
        );
        let item_id = actual.data().and_then(|d| d.map_id);
        let decoration = actual
            .data()
            .and_then(|d| d.other("minecraft:map_decorations"))
            .cloned();
        game.save_maps();
        let saved =
            horizon_client::save::read_dat(&game.world_root.join("data/minecraft/maps/0.dat"));
        let counter = horizon_client::save::read_dat(
            &game.world_root.join("data/minecraft/maps/last_id.dat"),
        );
        let headers = saved.as_ref().and_then(|t| t.get("data")).map(|d| {
            (
                d.get("xCenter").cloned(),
                d.get("zCenter").cloned(),
                d.get("scale").cloned(),
            )
        });
        assert_eq!(game.world.game_time, 0);
        assert_eq!(
            (
                item_id,
                game.maps.data.contains_key(0),
                game.maps.last_id,
                headers,
                counter.and_then(|t| t.get("data").and_then(|d| d.get("map")).cloned()),
                decoration.is_some()
            ),
            (
                Some(0),
                true,
                Some(0),
                Some((
                    Some(Tag::Int(704)),
                    Some(Tag::Int(-320)),
                    Some(Tag::Byte(2))
                )),
                Some(Tag::Int(0)),
                true
            ),
            "actual registered item command must allocate, decorate, model and save its selected stack's map"
        );
        // `LootCommand.dropChestLoot` searches from the source, a drop from where it falls.
        let table = "{type:\"minecraft:chest\",pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:map\",modifier:[{type:\"minecraft:exploration_map\",destination:\"#minecraft:on_ocean_monument_maps\",decoration:\"minecraft:monument\",skip_existing_chunks:false},{type:\"minecraft:set_custom_data\",tag:\"{a:1}\"},{type:\"minecraft:filtered\",item_filter:{predicates:{\"minecraft:map_id\":{}}},on_fail:{type:\"minecraft:discard\"}}]}]}]}";
        assert!(game.run_command(&format!(
            "execute positioned 0.0 64.0 0.0 run loot replace entity @s hotbar.3 loot {table}"
        )));
        let rolled = game.inventory[3].as_ref().unwrap().data().unwrap();
        assert_eq!(rolled.map_id, Some(1));
        assert_eq!(
            rolled.other("minecraft:map_decorations").cloned(),
            decoration
        );
        assert_eq!(
            rolled.other("minecraft:custom_data"),
            Some(&Tag::compound([("a", Tag::Int(1))]))
        );
        // One roll that `LootTable.createStackSplitter` splits is one map.
        let table = "{type:\"minecraft:chest\",pools:[{rolls:1,entries:[{type:\"minecraft:item\",name:\"minecraft:map\",modifier:[{type:\"minecraft:set_components\",components:{\"minecraft:max_stack_size\":1}},{type:\"minecraft:set_count\",count:2},{type:\"minecraft:exploration_map\",destination:\"#minecraft:on_ocean_monument_maps\",skip_existing_chunks:false}]}]}]}";
        assert!(game.run_command(&format!(
            "execute positioned 0.0 64.0 0.0 run loot replace entity @s hotbar.4 2 loot {table}"
        )));
        let ids = [4, 5].map(|slot| {
            game.inventory[slot]
                .as_ref()
                .unwrap()
                .data()
                .unwrap()
                .map_id
        });
        assert_eq!(ids, [Some(2); 2]);
        assert_eq!(game.inventory[4], game.inventory[5]);
        assert_eq!(game.maps.last_id, Some(2));
        // The same for the pieces in a box, and for those a block drops on its own.
        let map = "{type:\"minecraft:item\",name:\"minecraft:map\",modifier:[{type:\"minecraft:set_components\",components:{\"minecraft:max_stack_size\":1}},{type:\"minecraft:set_count\",count:2},{type:\"minecraft:exploration_map\",destination:\"#minecraft:on_ocean_monument_maps\",skip_existing_chunks:false}]}";
        assert!(game.run_command(&format!(
            "execute positioned 0.0 64.0 0.0 run loot replace entity @s hotbar.6 loot {{type:\"minecraft:chest\",pools:[{{rolls:1,entries:[{{type:\"minecraft:item\",name:\"minecraft:shulker_box\",modifier:{{type:\"minecraft:set_contents\",component:\"minecraft:container\",entries:[{map}]}}}}]}}]}}"
        )));
        let held = &game.inventory[6]
            .as_ref()
            .unwrap()
            .data()
            .unwrap()
            .container;
        let ids = held.iter().map(|(_, map)| map.data().unwrap().map_id);
        assert_eq!(ids.collect::<Vec<_>>(), [Some(3); 2]);
        let (map, _) = horizon_core::nbt::parse_snbt(map).unwrap();
        let map = horizon_client::scoreboard::tag_to_json(&map);
        let table = serde_json::json!({"pools": [{"rolls": 1, "entries": [map]}]});
        let tables = [("minecraft:blocks/dirt".to_owned(), table)];
        let mut items = game.items().clone();
        items.set_loot_tables(Arc::new(tables.into_iter().collect()));
        game.server_items = Some(Arc::new(items));
        assert!(game.run_command("setblock 4 201 4 dirt"));
        let before = game.dropped.len();
        assert!(game.run_command("setblock 4 201 4 air destroy"));
        let ids = game.dropped[before..].iter();
        let ids = ids.map(|item| item.stack.data().unwrap().map_id);
        assert_eq!(ids.collect::<Vec<_>>(), [Some(4); 2]);
    }
}

// Added after the qualified baseline: bounded source-backed preservation controls.
#[cfg(test)]
mod added_preservation_tests {
    use horizon_client::{containers::BlockEntity, items::ItemStack, structure_blocks};
    use horizon_world::loot::{ExplorationMap, LootStack};
    use serde_json::json;

    fn game<'a>(
        label: &str,
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    ) -> crate::game::Game<'a> {
        let mut game = crate::game::game_tests::tests::server_game(resources);
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(4.5, 200.0, 4.5),
            )
            .unwrap(),
        );
        game.world_root =
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join(label);
        let pack = game.world_root.join("datapacks/mapcmd");
        let tag = pack.join("data/mapcmd/tags/worldgen/structure/empty.json");
        std::fs::create_dir_all(tag.parent().unwrap()).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"Map command controls"}}"#,
        )
        .unwrap();
        std::fs::write(tag, r#"{"values":[]}"#).unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        game.reload_datapacks(false, &[]).unwrap();
        assert!(game.structure_tag("mapcmd:empty").is_empty());
        game
    }

    fn pending() -> ItemStack {
        structure_blocks::loot_item_with_components(&LootStack {
            item: "minecraft:map".into(),
            count: 1,
            damage: 0,
            enchantments: Vec::new(),
            potion: None,
            map: true,
            exploration: Some(Box::new(ExplorationMap {
                required: true,
                ..ExplorationMap::from_json(&json!({
                    "destination": "#mapcmd:empty", "skip_existing_chunks": false
                }))
            })),
            ominous_amplifier: None,
            stew_effects: Vec::new(),
            names: Vec::new(),
            components: Vec::new(),
        })
    }

    #[test]
    #[ignore = "daily"]
    fn nonempty_command_keeps_no_destination_but_pending_loot_filters_it() {
        let mut game_resources = None;
        let mut game = game("map-command-no-destination", &mut game_resources);
        assert!(
            game.run_command(
                "item replace entity @s hotbar.0 with map[custom_data={sentinel:5}] 3"
            )
        );
        let original = game.inventory[0].clone().unwrap();
        assert!(game.run_command("execute positioned -0.25 64.0 -0.25 run item modify entity @s hotbar.0 {type:\"minecraft:exploration_map\",destination:\"#mapcmd:empty\",skip_existing_chunks:false}"));
        assert_eq!(game.inventory[0].as_ref(), Some(&original));
        let mut no_request = original.clone();
        assert!(game.search_loot_maps(&mut no_request, Some([0.; 3])));
        assert_eq!(no_request, original);
        let mut request = pending();
        assert!(structure_blocks::has_pending_map(&request));
        assert!(!game.search_loot_maps(&mut request, Some([0.; 3])));
        assert!(!structure_blocks::has_pending_map(&request));
        assert_eq!(request.count, 1);
        assert!(game.search_loot_maps(&mut request, Some([0.; 3])));
        game.world.block_entities.insert(
            (1, 200, 1),
            BlockEntity::Chest(vec![Some(pending()), Some(original.clone())]),
        );
        game.resolve_container_maps((1, 200, 1), [0.; 3]);
        let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get(&(1, 200, 1)) else {
            panic!("actual container missing")
        };
        assert!(
            slots[0].is_none(),
            "existing pending-loot caller filters a failed search"
        );
        assert_eq!(slots[1].as_ref(), Some(&original));
        assert!(game.maps.data.is_empty());
        assert!(game.maps.last_id.is_none());
        assert_eq!(game.world.game_time, 0);
    }

    /// `ExplorationMapFunction.run` with no structure found returns the
    /// stack unchanged: a pending map a held-map tick cannot place stays
    /// in the inventory (its pending marker spent, so it is not searched
    /// again), instead of the slot being cleared.
    #[test]
    #[ignore = "daily"]
    fn a_failed_exploration_search_keeps_the_carried_map() {
        let mut game_resources = None;
        let mut game = game("map-tick-failed-search", &mut game_resources);
        game.inventory[0] = Some(pending());
        assert!(structure_blocks::has_pending_map(
            game.inventory[0].as_ref().unwrap()
        ));
        game.tick_maps();
        let kept = game.inventory[0].as_ref().expect("the map stays carried");
        assert_eq!(&*kept.item, "minecraft:map");
        assert_eq!(kept.count, 1);
        assert!(
            !structure_blocks::has_pending_map(kept),
            "the failed search is not retried every tick"
        );
        assert!(game.maps.data.is_empty());
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_reference_list_sequence_filter_order_preserves_counts_and_empty() {
        let mut game_resources = None;
        let mut game = game("map-command-reference-order", &mut game_resources);
        let path = game
            .world_root
            .join("datapacks/mapcmd/data/mapcmd/item_modifier");
        std::fs::create_dir_all(&path).unwrap();
        let first = json!({"type":"minecraft:set_count","count":2});
        let second = json!({"type":"minecraft:set_count","count":1,"add":true});
        // A registry file holds one typed function (`LootItemFunctions.TYPED_CODEC`), not a list.
        let ordered = json!({"type":"minecraft:sequence","functions":[
            "mapcmd:first",
            {"type":"minecraft:sequence","functions":[
                {"type":"minecraft:exploration_map","destination":"#mapcmd:empty","skip_existing_chunks":false},
                "mapcmd:second",
                {"type":"minecraft:filtered","item_filter":{"items":"minecraft:map","count":3},
                 "on_pass":{"type":"minecraft:set_count","count":5},"on_fail":{"type":"minecraft:discard"}}
            ]}
        ]});
        for (name, body) in [
            ("first", &first),
            ("second", &second),
            ("ordered", &ordered),
        ] {
            std::fs::write(
                path.join(format!("{name}.json")),
                serde_json::to_vec(body).unwrap(),
            )
            .unwrap();
        }
        game.reload_datapacks(false, &[]).unwrap();
        assert_eq!(
            game.fns.store.item_modifiers.get("mapcmd:ordered"),
            Some(&ordered)
        );
        assert!(
            game.run_command("item replace entity @s hotbar.0 with map[custom_data={sentinel:8}]")
        );
        let custom = game.inventory[0]
            .as_ref()
            .unwrap()
            .data()
            .unwrap()
            .other("minecraft:custom_data")
            .cloned();
        assert!(game.run_command("item modify entity @s hotbar.0 mapcmd:ordered"));
        let item = game.inventory[0].as_ref().unwrap();
        assert_eq!(
            item.count, 5,
            "named references, list, sequence and filter execute in place"
        );
        assert_eq!(
            item.data().unwrap().other("minecraft:custom_data"),
            custom.as_ref()
        );
        assert_eq!(
            game.fns.store.item_modifiers.get("mapcmd:ordered"),
            Some(&ordered)
        );
        assert!(game.run_command("item modify entity @s hotbar.2 mapcmd:ordered"));
        assert!(game.inventory[2].is_none());
        assert!(game.run_command("item modify entity @s hotbar.0 [{type:\"minecraft:discard\"},{type:\"minecraft:exploration_map\",destination:\"#mapcmd:empty\"}]"));
        assert!(game.inventory[0].is_none());
        assert!(game.maps.data.is_empty());
        assert!(game.maps.last_id.is_none());
        assert_eq!(game.world.game_time, 0);
        let _ = std::fs::remove_dir_all(&game.world_root);
    }

    /// `ExplorationMapFunction.run` keeps the stack when nothing is found, in a chest slot,
    /// in a container the stack holds and in a drop; only a later `filtered` discards it.
    #[test]
    #[ignore = "daily"]
    fn rolled_maps_are_searched_before_they_are_placed() {
        let mut game_resources = None;
        let mut game = game("map-loot-no-destination", &mut game_resources);
        game.load_server_loot();
        let map = |required| {
            let mut map = ItemStack::new("minecraft:map", 1);
            let search = ExplorationMap::from_json(&json!({
                "destination": "#mapcmd:empty", "skip_existing_chunks": false
            }));
            let search = ExplorationMap { required, ..search };
            horizon_client::items::put_pending_map(&mut map, &search);
            map
        };
        let plain = ItemStack::new("minecraft:map", 1);
        let mut kept = map(false);
        assert!(game.search_loot_maps(&mut kept, Some([0.; 3])));
        assert_eq!(kept, plain);
        assert!(!game.search_loot_maps(&mut map(true), None));
        let mut shulker_box = ItemStack::new("minecraft:shulker_box", 1);
        shulker_box.data_mut().container = vec![(0, map(false)), (1, map(true))];
        assert!(game.search_loot_maps(&mut shulker_box, Some([0.; 3])));
        assert_eq!(shulker_box.data().unwrap().container, [(0, plain.clone())]);
        let dropped = game.dropped.len();
        assert!(game.spawn_item(map(true), [0.5; 3], [0.; 3], 0).is_none());
        assert_eq!(game.dropped.len(), dropped);
        assert!(game.spawn_item(map(false), [0.5; 3], [0.; 3], 0).is_some());
        assert_eq!(game.dropped.last().unwrap().stack, plain);
        let table = |fail: &str| {
            format!(
                "{{type:\"minecraft:chest\",pools:[{{rolls:1,entries:[{{type:\"minecraft:item\",name:\"minecraft:map\",modifier:[{{type:\"minecraft:exploration_map\",destination:\"#mapcmd:empty\"}}{fail}]}}]}}]}}"
            )
        };
        let filter = ",{type:\"minecraft:filtered\",item_filter:{predicates:{\"minecraft:map_id\":{}}},on_fail:{type:\"minecraft:discard\"}}";
        for (fail, want) in [("", Some(&plain)), (filter, None)] {
            assert!(game.run_command("item replace entity @s hotbar.0 with stick"));
            game.run_command(&format!(
                "loot replace entity @s hotbar.0 loot {}",
                table(fail)
            ));
            assert_eq!(game.inventory[0].as_ref(), want);
        }
        assert!(game.maps.data.is_empty());
        let _ = std::fs::remove_dir_all(&game.world_root);
    }
}
