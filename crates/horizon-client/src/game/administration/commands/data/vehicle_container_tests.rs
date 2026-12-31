use super::*;

#[test]
#[ignore = "daily"]
fn loaded_vehicle_saves_own_only_their_container_fields() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        let cases = [
            (
                "boat_plain",
                "minecraft:oak_boat",
                "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTable:\"minecraft:empty\",LootTableSeed:73L",
                None,
                false,
                "",
            ),
            (
                "cart_plain",
                "minecraft:minecart",
                "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTable:\"minecraft:empty\",LootTableSeed:73L",
                None,
                false,
                "",
            ),
            // Only container carts read a loot table: one on any other cart is dropped.
            (
                "tnt_cart_plain",
                "minecraft:tnt_minecart",
                "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTable:\"minecraft:empty\",LootTableSeed:73L",
                None,
                false,
                "",
            ),
            (
                "boat_items",
                "minecraft:oak_chest_boat",
                "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTableSeed:73L",
                Some(1usize),
                false,
                "",
            ),
            (
                "cart_items",
                "minecraft:chest_minecart",
                "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h052:9}}}],LootTableSeed:73L",
                Some(1usize),
                false,
                "",
            ),
            (
                "boat_table",
                "minecraft:oak_chest_boat",
                "LootTable:\"minecraft:empty\",LootTableSeed:73L",
                None,
                true,
                "minecraft:empty",
            ),
            (
                "cart_table",
                "minecraft:chest_minecart",
                "LootTable:\"minecraft:empty\",LootTableSeed:73L",
                None,
                true,
                "minecraft:empty",
            ),
            (
                "boat_empty_table",
                "minecraft:oak_chest_boat",
                "LootTable:\"\",LootTableSeed:73L",
                None,
                true,
                "minecraft:",
            ),
            (
                "cart_empty_table",
                "minecraft:chest_minecart",
                "LootTable:\"\",LootTableSeed:73L",
                None,
                true,
                "minecraft:",
            ),
            (
                "boat_empty",
                "minecraft:oak_chest_boat",
                "",
                Some(0usize),
                false,
                "",
            ),
            (
                "cart_empty",
                "minecraft:chest_minecart",
                "",
                Some(0usize),
                false,
                "",
            ),
        ];
        let clock = game.world.game_time;
        let mut differences = Vec::new();
        for (i, (name, kind, fields, expected_items, pending, table_text)) in
            cases.iter().enumerate()
        {
            let uuid = [52, 0, 0, i as i32 + 1];
            let source = [
                r#"{Pos:[4.5d,200d,4.5d],NoGravity:1b,Tags:["h052"]"#,
                if fields.is_empty() { "" } else { "," },
                fields,
                "}",
            ]
            .concat();
            let (tag, _) = parse_snbt(&source).unwrap();
            let target = if kind.contains("boat") {
                game.load_boat(tag, Some(uuid), kind);
                let b = game.boats.last().unwrap();
                assert_eq!(
                    b.items
                        .first()
                        .and_then(Option::as_ref)
                        .map_or(0, |s| s.count),
                    if *expected_items == Some(1) { 3 } else { 0 },
                    "{name}: actual boat inventory"
                );
                Target::Boat(b.id)
            } else {
                game.load_cart(tag, Some(uuid), kind);
                let c = game.carts.last().unwrap();
                assert_eq!(
                    c.items
                        .first()
                        .and_then(Option::as_ref)
                        .map_or(0, |s| s.count),
                    if *expected_items == Some(1) { 3 } else { 0 },
                    "{name}: actual cart inventory"
                );
                Target::Cart(c.id)
            };
            let id = match target {
                Target::Boat(id) | Target::Cart(id) => id,
                _ => unreachable!(),
            };
            let saved = game.command_target_nbt(target).unwrap();
            assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
            assert_eq!(
                saved.get("Tags"),
                Some(&Tag::List(vec![Tag::String("h052".into())]))
            );
            let actual_items = match saved.get("Items") {
                Some(Tag::List(items)) => Some(items.len()),
                None => None,
                other => panic!("{name}: {other:?}"),
            };
            if actual_items != *expected_items {
                differences.push(format!(
                    "{name}: Items {actual_items:?} != {expected_items:?}"
                ));
            }
            let table = pending.then(|| Tag::String((*table_text).into()));
            let seed = pending.then_some(Tag::Long(73));
            for (key, expected) in [
                ("LootTable", table.as_ref()),
                ("LootTableSeed", seed.as_ref()),
            ] {
                if saved.get(key) != expected {
                    differences.push(format!(
                        "{name}: {key} {:?} != {expected:?}",
                        saved.get(key)
                    ));
                }
            }
            if *expected_items == Some(1) {
                // The model, not a stale loaded Items list, owns the inventory.
                match target {
                    Target::Boat(_) => {
                        game.boats.update(game.boats.len() - 1, |boat| {
                            boat.items[0].as_mut().unwrap().count = 4
                        });
                    }
                    Target::Cart(_) => {
                        game.carts.update(game.carts.len() - 1, |cart| {
                            cart.items[0].as_mut().unwrap().count = 4
                        });
                    }
                    _ => unreachable!(),
                }
            }
            // A normal model can save without any raw input. Boat pending tables
            // already live in the retained source; no replacement pending state is invented.
            if !pending {
                game.persist.raw.remove(&id);
                let saved = game.command_target_nbt(target).unwrap();
                let expected = if *expected_items == Some(1) { 4 } else { 0 };
                let count = match saved.get("Items") {
                    Some(Tag::List(items)) => items.first().and_then(|t| t.get("count")).cloned(),
                    _ => None,
                };
                assert_eq!(
                    count,
                    (expected != 0).then_some(Tag::Int(expected)),
                    "{name}: no-raw model count"
                );
                assert!(saved.get("LootTable").is_none() && saved.get("LootTableSeed").is_none());
                assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
            }
        }
        // Retained loader diagnostic, not a writer parity assertion: an input
        // containing both a table and Items currently keeps modeled contents.
        for kind in ["minecraft:oak_chest_boat", "minecraft:chest_minecart"] {
            let source = r#"{Pos:[4.5d,200d,4.5d],LootTable:"minecraft:empty",LootTableSeed:73L,Items:[{Slot:0b,id:"minecraft:diamond",count:3}]}"#;
            let (tag, _) = parse_snbt(source).unwrap();
            let count = if kind.contains("boat") {
                game.load_boat(tag, Some([52, 1, 0, 1]), kind);
                game.boats.last().unwrap().items[0]
                    .as_ref()
                    .map_or(0, |s| s.count)
            } else {
                game.load_cart(tag, Some([52, 1, 0, 2]), kind);
                game.carts.last().unwrap().items[0]
                    .as_ref()
                    .map_or(0, |s| s.count)
            };
            eprintln!(
                "separate loader diagnostic {kind}: supplied table+Items retains modeled count {count}"
            );
        }
        assert_eq!(game.world.game_time, clock);
        assert!(
            differences.is_empty(),
            "class-owned save differences:\n{}",
            differences.join("\n")
        );
    });
}
