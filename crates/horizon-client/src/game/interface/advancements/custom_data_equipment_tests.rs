use super::*;
use horizon_client::{mobs::finalize, save};
use horizon_core::nbt::{Tag, parse_snbt};
use horizon_core::position::BlockPos;

fn item_predicate(pattern: &str) -> Value {
    serde_json::json!({"items":"minecraft:stick","count":1,
        "predicates":{"minecraft:custom_data":pattern}})
}
fn condition(pattern: &str) -> Value {
    serde_json::json!({"type":"minecraft:entity_properties","entity":"this",
        "predicate":{"minecraft:entity_type":"minecraft:pig",
            "minecraft:equipment":{"mainhand":item_predicate(pattern)}}})
}

#[test]
#[ignore = "daily"]
fn actual_mob_equipment_projects_typed_custom_data_into_named_predicate_evaluation() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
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
        let rich = r#"{h289:1b,nested:{k:7,extra:9},entries:[{k:1b,extra:2b},{k:2b}],wide:9007199254740993L,spare:"keep"}"#;
        let mut failures = Vec::new();
        for (i, data) in [(1, Some(rich)), (2, None)] {
            let uuid = [289, 1, 0, i];
            let actor = format!("00000121-0000-0001-0000-{i:012x}");
            let components = data.map_or(String::new(), |d| {
                format!(",components:{{\"minecraft:custom_data\":{d}}}")
            });
            let x = f64::from(i) + 0.5;
            assert!(game.run_command(&format!(
            "summon minecraft:pig {x} 200 4.5 {{UUID:[I;289,1,0,{i}],NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b,Health:10f,equipment:{{mainhand:{{id:\"minecraft:stick\",count:1{components}}}}}}}"
        )));
            assert!(game.world.loaded(i, 4));
            assert_eq!(
                &*game.res.facts().get(game.world.block(i, 199, 4)).name,
                "minecraft:stone"
            );
            assert!(game.run_command(&format!("execute as {actor} if entity @s[type=pig,nbt={{UUID:[I;289,1,0,{i}],NoAI:1b,Health:10f,Pos:[{x}d,200d,4.5d]}}]")));
            let id = *game
                .persist
                .uuids
                .iter()
                .find(|(_, value)| **value == uuid)
                .expect("actual admitted UUID")
                .0;
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert!(mob.no_ai);
            let stack = finalize::item_stack(mob, finalize::MAINHAND)
                .expect("actual loaded equipment stack");
            assert_eq!((&*stack.item, stack.count), ("minecraft:stick", 1));
            let saved = save::item_to_nbt(&stack);
            if let Some(data) = data {
                let (expected, used) = parse_snbt(data).unwrap();
                assert_eq!(used, data.len());
                assert_eq!(
                    saved
                        .get("components")
                        .and_then(|t| t.get("minecraft:custom_data")),
                    Some(&expected)
                );
                assert_eq!(
                    stack.custom_data().unwrap().get(&"h289".into()),
                    Some(&Tag::Byte(1))
                );
                assert_eq!(
                    stack.custom_data().unwrap().get(&"wide".into()),
                    Some(&Tag::Long(9_007_199_254_740_993))
                );
                // Contradictory retained raw equipment must not replace actual stack state.
                let (wrong, _) = parse_snbt(r#"{equipment:{mainhand:{id:"minecraft:stick",count:1,components:{"minecraft:custom_data":{h289:2b}}}}}"#).unwrap();
                let raw = game
                    .persist
                    .raw
                    .entry(id)
                    .or_insert_with(|| Tag::Compound(Default::default()));
                let Tag::Compound(raw) = raw else {
                    panic!("actual raw compound")
                };
                raw.insert("equipment".into(), wrong.get("equipment").unwrap().clone());
                assert!(game.run_command(&format!("execute if data entity {actor} equipment.mainhand.components{{\"minecraft:custom_data\":{{h289:1b}}}}")));
            } else {
                assert!(stack.custom_data().is_none());
                assert!(game.run_command(&format!("execute unless data entity {actor} equipment.mainhand.components.\"minecraft:custom_data\"")));
            }
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            let view = game.mob_entity(mob);
            assert_eq!(
                (
                    &*view.equipment[0].as_ref().unwrap().id,
                    view.equipment[0].as_ref().unwrap().count
                ),
                ("minecraft:stick", 1)
            );
            let probes: Vec<(&str, bool)> = if data.is_some() {
                vec![
                    ("{h289:1b}", true),
                    ("{nested:{k:7}}", true),
                    ("{entries:[{k:2b}]}", true),
                    ("{entries:[{k:2b},{k:1b}]}", true),
                    ("{wide:9007199254740993L}", true),
                    ("{}", true),
                    ("{h289:2b}", false),
                    ("{h289:1}", false),
                    ("{missing:1b}", false),
                    ("{entries:[]}", false),
                    ("{wide:9007199254740992L}", false),
                ]
            } else {
                vec![("{}", true), ("{h289:1b}", false)]
            };
            for (pattern, want) in probes {
                let actual =
                    game.conditions_hold(&condition(pattern), Some(&view), [x, 200.0, 4.5]);
                if actual != want {
                    failures.push((i, pattern, actual, want));
                }
            }
            // A plain stack is matched on its custom data too.
            assert!(!game.loot_item_filter(&item_predicate("{h289:99b}"), &stack));
            assert_eq!(game.world.game_time, clock, "zero observation ticks");
        }
        assert!(
            failures.is_empty(),
            "actual mob-equipment custom_data mismatch: {failures:?}"
        );
    });
}
