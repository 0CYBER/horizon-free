#[test]
fn entity_target_context_leaves_unaffected_rolls_and_rng_continuation_unchanged() {
    let mut items = Items::for_tests(HashMap::new());
    items.loot = Arc::new([("minecraft:entities/test".into(), json!({"pools":[{
        "rolls":{"type":"minecraft:uniform","min":1,"max":3},
        "condition":{"type":"minecraft:all_of","terms":[
            {"type":"minecraft:killed_by_player"},
            {"type":"minecraft:match_tool","predicate":{"items":"minecraft:stick"}}]},
        "entries":[{"type":"minecraft:item","name":"minecraft:diamond","weight":1},
                   {"type":"minecraft:item","name":"minecraft:iron_ingot","weight":3}],
        "modifier":[{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":4}}]
    }]}))].into_iter().collect());
    let target = horizon_world::loot::LootEntity::new("minecraft:sheep");
    let held = ItemStack::new("minecraft:stick", 1);
    let unused = |_: &Value, _: &horizon_world::loot::LootEntity| -> bool {
        panic!("no entity predicate on this unaffected path")
    };
    for seed in [0, 1, 99, i64::MAX] {
        for by_player in [false, true] {
            let mut old = LegacyRandom::new(seed);
            let mut bound = old.clone();
            let expected =
                items.entity_drops("minecraft:entities/test", by_player, Some(&held), &mut old);
            let actual = items.entity_drops_with_target(
                "minecraft:entities/test",
                by_player,
                Some(&held),
                &target,
                &unused,
                &mut bound,
                false,
            );
            assert_eq!(actual, expected);
            assert_eq!(bound.next_long(), old.next_long());
            assert_eq!(bound.next_int_bound(137), old.next_int_bound(137));
        }
    }
}

#[test]
fn entity_target_context_reuses_the_loaded_matcher_only_for_this() {
    use horizon_world::loot::{LootData, LootEntity};
    let root = std::env::temp_dir().join(format!("h036-items-matcher-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let matcher = |p: &Value, e: &LootEntity| data.entity_matches(p, Some(e));
    let mut items = Items::for_tests(HashMap::new());
    for who in ["this", "attacker"] {
        items.loot = Arc::new(
            [(
                "minecraft:entities/sheep".into(),
                json!({"pools":[{"rolls":1,"entries":[{
                    "type":"minecraft:item","name":"minecraft:white_wool",
                    "condition":{"type":"minecraft:entity_properties","entity":who,"predicate":{
                        "minecraft:components":{"minecraft:sheep/color":"white"},
                        "minecraft:type_specific/sheep":{"sheared":false}}}
                }]}]}),
            )]
            .into_iter()
            .collect(),
        );
        for (color, sheared) in [("white", false), ("white", true), ("red", false)] {
            let mut target = LootEntity::new("minecraft:sheep");
            target.sheep = Some((color.into(), sheared));
            let mut random = LegacyRandom::new(36);
            let actual = items.entity_drops_with_target(
                "minecraft:entities/sheep",
                true,
                None,
                &target,
                &matcher,
                &mut random,
                false,
            );
            assert_eq!(
                !actual.is_empty(),
                who == "this" && color == "white" && !sheared
            );
            assert!(
                items
                    .entity_drops(
                        "minecraft:entities/sheep",
                        true,
                        None,
                        &mut LegacyRandom::new(36)
                    )
                    .is_empty()
            );
        }
    }
}

/// `ENTITY_INTERACT` (`dropFromEntityInteractLootTable`): the roll
/// binds `target_entity` and `interacting_entity` and no `this`, so a
/// condition on `this` fails even when both slots are bound, and a
/// missing interactor (a dispenser) fails its slot alone. With no
/// ORIGIN in the param set, a `location_check` fails too.
#[test]
fn entity_interact_context_binds_target_and_interacting_only() {
    let mut items = Items::for_tests(HashMap::new());
    let gated = |entity: &str, item: &str| {
        json!({"rolls":1,"entries":[{
            "type":"minecraft:item","name":item,
            "condition":{"type":"minecraft:entity_properties","entity":entity,"predicate":{
                "minecraft:entity_type": if entity == "interacting_entity" {
                    "minecraft:player"
                } else {
                    "minecraft:armadillo"
                }}}
        }]})
    };
    items.loot = Arc::new(
        [(
            "minecraft:test/interact".into(),
            json!({"pools":[
                gated("target_entity", "minecraft:emerald"),
                gated("interacting_entity", "minecraft:diamond"),
                gated("this", "minecraft:stick"),
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
                    "condition":{"type":"minecraft:location_check","predicate":{
                        "dimension":"minecraft:overworld"}}}]},
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:armadillo_scute"}]}
            ]}),
        )]
        .into_iter()
        .collect(),
    );
    let target = horizon_world::loot::LootEntity::new("minecraft:armadillo");
    let player = horizon_world::loot::LootEntity::new("minecraft:player");
    let matcher = |predicate: &Value, entity: &horizon_world::loot::LootEntity| {
        predicate["minecraft:entity_type"].as_str() == Some(entity.kind.as_str())
    };
    let roll = |interacting: Option<&horizon_world::loot::LootEntity>| {
        items
            .loot_table_entity_interact(
                "minecraft:test/interact",
                None,
                Some(&target),
                interacting,
                &matcher,
                &mut LegacyRandom::new(36),
            )
            .iter()
            .map(|s| s.item.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        roll(Some(&player)),
        [
            "minecraft:emerald",
            "minecraft:diamond",
            "minecraft:armadillo_scute"
        ],
        "both slots bind; `this` stays unbound"
    );
    assert_eq!(
        roll(None),
        ["minecraft:emerald", "minecraft:armadillo_scute"],
        "a missing interactor fails only its own slot"
    );
}

/// An advancement reward's roll (`AdvancementRewards.grant`):
/// THIS_ENTITY is the player and ORIGIN their position, so an
/// `entity_properties` distance gate on `this` and a `location_check`
/// dimension gate both read the captured place. Without a place the
/// entity gate fails closed (vanilla has no entity to test) while the
/// location gate keeps this engine's no-place answer.
#[test]
fn advancement_target_and_place_gate_entity_and_location_conditions() {
    use horizon_world::loot::{LootData, LootLevel};
    let root =
        std::env::temp_dir().join(format!("items-advancement-target-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &PackOverlay::NONE, &defaults).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let matcher = |p: &Value, e: &horizon_world::loot::LootEntity| data.entity_matches(p, Some(e));
    let mut items = Items::for_tests(HashMap::new());
    items.loot = Arc::new(
        [(
            "minecraft:test/advancement".into(),
            json!({"pools":[
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond",
                    "condition":{"type":"minecraft:entity_properties","entity":"this","predicate":{
                        "minecraft:distance":{"absolute":{"max":1.0}}}}}]},
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
                    "condition":{"type":"minecraft:location_check","predicate":{
                        "dimension":"minecraft:overworld"}}}]}
            ]}),
        )]
        .into_iter()
        .collect(),
    );
    let mut player = horizon_world::loot::LootEntity::new("minecraft:player");
    player.position = Some([0.5, 64.0, 0.5]);
    let place = |origin: [f64; 3]| LootPlace {
        origin: Some(origin),
        level: Some(LootLevel {
            dimension: "minecraft:overworld".to_owned(),
            ..LootLevel::default()
        }),
        ..LootPlace::default()
    };
    let roll = |place: Option<LootPlace>| {
        let mut random = LegacyRandom::new(35);
        match place {
            Some(place) => with_native_loot_place(place, || {
                items.loot_table_with_target(
                    "minecraft:test/advancement",
                    false,
                    None,
                    &player,
                    &matcher,
                    &mut random,
                )
            }),
            None => items.loot_table_with_target(
                "minecraft:test/advancement",
                false,
                None,
                &player,
                &matcher,
                &mut random,
            ),
        }
        .iter()
        .map(|s| s.item.to_string())
        .collect::<Vec<_>>()
    };
    assert_eq!(
        roll(Some(place([0.5, 64.0, 0.5]))),
        ["minecraft:diamond", "minecraft:iron_ingot"]
    );
    assert_eq!(
        roll(Some(place([10.5, 64.0, 0.5]))),
        ["minecraft:iron_ingot"]
    );
    assert_eq!(roll(None), ["minecraft:iron_ingot"]);
}

/// An advancement reward roll now carries the player's place, so its
/// `location_check` biomes and structures `#tag`s must resolve against
/// that place (`LocationPredicate.biomes` / `.structures`): a tag the
/// player is a member of passes, a literal id still passes, and both
/// fail outside the tag. Before the place was captured these passed
/// vacuously through the no-place answer.
#[test]
fn advancement_reward_biome_and_structure_tags_match_the_place() {
    use horizon_world::loot::{LootLevel, LootStructure};
    let mut items = Items::for_tests(HashMap::new());
    items.biome_tag_order = [(
        "minecraft:is_jungle".to_owned(),
        vec!["minecraft:jungle".to_owned()],
    )]
    .into_iter()
    .collect();
    items.structure_tag_order = [(
        "minecraft:villages".to_owned(),
        vec!["minecraft:village_plains".to_owned()],
    )]
    .into_iter()
    .collect();
    let entry = |name: &str, predicate: Value| {
        json!({"type": "minecraft:item", "name": name,
            "condition": {"type": "minecraft:location_check", "predicate": predicate}})
    };
    items.loot = Arc::new(
        [(
            "minecraft:test/advancement-biome".into(),
            json!({"pools":[
                {"rolls":1,"entries":[entry("minecraft:diamond",
                    json!({"biomes": "#minecraft:is_jungle"}))]},
                {"rolls":1,"entries":[entry("minecraft:emerald",
                    json!({"biomes": "minecraft:jungle"}))]},
                {"rolls":1,"entries":[entry("minecraft:iron_ingot",
                    json!({"structures": "#minecraft:villages"}))]}
            ]}),
        )]
        .into_iter()
        .collect(),
    );
    let player = horizon_world::loot::LootEntity::new("minecraft:player");
    let matcher = |_p: &Value, _e: &horizon_world::loot::LootEntity| true;
    let place = |biome: &str, structures: Vec<LootStructure>| LootPlace {
        origin: Some([0.5, 64.0, 0.5]),
        level: Some(LootLevel {
            dimension: "minecraft:overworld".to_owned(),
            ..LootLevel::default()
        }),
        biome: Some(biome.to_owned()),
        structures: Some(structures),
        ..LootPlace::default()
    };
    let roll = |place: LootPlace| {
        let mut random = LegacyRandom::new(35);
        with_native_loot_place(place, || {
            items.loot_table_with_target(
                "minecraft:test/advancement-biome",
                false,
                None,
                &player,
                &matcher,
                &mut random,
            )
        })
        .iter()
        .map(|s| s.item.to_string())
        .collect::<Vec<_>>()
    };
    assert_eq!(
        roll(place(
            "minecraft:jungle",
            vec![LootStructure {
                name: "minecraft:village_plains".to_owned(),
                piece: true,
            }],
        )),
        [
            "minecraft:diamond",
            "minecraft:emerald",
            "minecraft:iron_ingot"
        ]
    );
    assert_eq!(
        roll(place("minecraft:desert", vec![])),
        Vec::<String>::new()
    );
}

/// `IntValueCheck` and `FloatValueCheck` test a number against a range.
#[test]
fn value_checks_test_their_range() {
    let (items, props) = empty_loot_inputs();
    for (condition, holds) in [
        (
            json!({"type":"minecraft:int_value_check","value":3,"test":3}),
            true,
        ),
        (
            json!({"type":"minecraft:int_value_check","value":3,"test":{"min":4}}),
            false,
        ),
        (
            json!({"type":"minecraft:float_value_check","value":0.5,"test":{"max":0.75}}),
            true,
        ),
        (
            json!({"type":"minecraft:float_value_check","value":0.5,"test":{"max":0.25}}),
            false,
        ),
    ] {
        let table = json!({"pools":[{"rolls":1,"condition":condition,
            "entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert_eq!(!drops.is_empty(), holds, "{condition}");
    }
    // With no bounds the value is not drawn: the counts vanilla 26.4.1 draws next.
    let any = json!({"type":"minecraft:uniform","min":1,"max":64});
    let table = json!({"pools":[{"rolls":1,
        "condition":{"type":"minecraft:int_value_check","value":any,"test":{}},
        "entries":[{"type":"minecraft:item","name":"minecraft:stick",
            "modifier":{"type":"minecraft:set_count","count":any}}]}]});
    for (seed, count) in [(1, 47), (17, 47), (1234, 42)] {
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(seed));
        assert_eq!(drops[0].count, count, "seed {seed}");
    }
    // A binomial's `n` is an int provider, whose uniform reaches both ends.
    let trials = json!({"type":"minecraft:binomial","p":1.0,
        "n":{"type":"minecraft:uniform","min":1,"max":2}});
    let mut random = LegacyRandom::new(1);
    let drawn: std::collections::BTreeSet<i32> = (0..50)
        .map(|_| LootContext::int_number(&trials, &mut random))
        .collect();
    assert_eq!(drawn.into_iter().collect::<Vec<_>>(), [1, 2]);
}

#[test]
fn location_context_preserves_unaffected_rolls_and_rng_continuation() {
    let registry = BlockRegistry::from_facts_json(&br#"{"defaults":{"minecraft:stone":0},"states":[["stone",false,false,"","minecraft:stone"]]}"#[..]).unwrap();
    let mut items = Items::for_tests(HashMap::new());
    items.loot = Arc::new([("minecraft:blocks/stone".into(), json!({"pools":[{
        "rolls":{"type":"minecraft:uniform","min":1,"max":3},
        "condition":{"type":"minecraft:match_tool","predicate":{"items":"minecraft:stick"}},
        "entries":[{"type":"minecraft:item","name":"minecraft:diamond","weight":1},
                   {"type":"minecraft:item","name":"minecraft:emerald","weight":3}],
        "modifier":[{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":4}}]
    }]}))].into_iter().collect());
    let unused = |_: &Value| -> Option<bool> {
        panic!("unaffected conditions must not invoke location reader")
    };
    for seed in [0, 1, 79, i64::MAX] {
        for held in [None, Some(ItemStack::new("minecraft:stick", 1))] {
            let mut old = LegacyRandom::new(seed);
            let mut contextual = old.clone();
            assert_eq!(
                items.block_drops(
                    &registry,
                    BlockStateId(0),
                    BlockLootRoll {
                        held: held.as_ref(),
                        ..Default::default()
                    },
                    &mut old,
                    None
                ),
                items.block_drops(
                    &registry,
                    BlockStateId(0),
                    BlockLootRoll {
                        held: held.as_ref(),
                        location: Some(&unused),
                        ..Default::default()
                    },
                    &mut contextual,
                    None,
                )
            );
            assert_eq!(old.next_long(), contextual.next_long());
            assert_eq!(old.next_int_bound(137), contextual.next_int_bound(137));
        }
    }
}

#[test]
fn location_context_keeps_unbound_and_unsupported_legacy_behavior() {
    let (items, properties) = empty_loot_inputs();
    let condition = json!({"type":"minecraft:location_check","predicate":{"block":{"blocks":"minecraft:stone"}}});
    let table = json!({"pools":[{"rolls":1,"condition":condition,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
    let unbound = ctx(&items, None, &properties, "minecraft:stone");
    assert_eq!(
        unbound.evaluate(&table, &mut LegacyRandom::new(79)).len(),
        1
    );
    for value in [Some(false), Some(true), None] {
        let reader = |_: &Value| value;
        let bound = LootContext {
            location: Some(&reader),
            ..ctx(&items, None, &properties, "minecraft:stone")
        };
        assert_eq!(
            bound.evaluate(&table, &mut LegacyRandom::new(79)).len(),
            usize::from(value.unwrap_or(true))
        );
    }
}

/// `BlockPredicate.matchesBlockEntity`: an empty component matcher never
/// requires a block entity, but a nonempty matcher does.
#[test]
fn match_block_empty_components_need_no_block_entity() {
    let (items, props) = empty_loot_inputs();
    assert!(items.matches_block_state(
        &json!({"blocks":"minecraft:stone","components":{}}),
        "minecraft:stone",
        &props,
    ));
    assert!(!items.matches_block_state(
        &json!({"blocks":"minecraft:chest","components":{}}),
        "minecraft:stone",
        &props,
    ));
    assert!(!items.matches_block_state(
        &json!({"blocks":"minecraft:stone","components":{"minecraft:custom_name":"Loot"}}),
        "minecraft:stone",
        &props,
    ));
}

/// A loot filter and a block predicate find a component's data by its JSON, in vanilla's
/// number types and in the plain ints and doubles older items hold.
#[test]
fn exact_components_find_both_number_readings() {
    let (items, props) = empty_loot_inputs();
    let data = json!({"id": "minecraft:pig", "a": 1, "b": 0.5});
    for id in [
        "minecraft:custom_data",
        "minecraft:entity_data",
        "minecraft:block_entity_data",
        "minecraft:bucket_entity_data",
    ] {
        for have in [
            horizon_core::json_nbt::json_to_tag(&data).unwrap(),
            horizon_client_core::scoreboard::json_to_tag(&data),
        ] {
            let mut stack = ItemStack::new("minecraft:stick", 1);
            stack.data_mut().set_loot_component(id, &Some(have.clone()));
            assert!(
                items.item_matches(&json!({"components": {id: data}}), &stack),
                "{id}: {have:?}"
            );
            let place = LootPlace {
                block_entity_components: Some(horizon_core::nbt::Tag::compound([(id, have)])),
                ..LootPlace::default()
            };
            assert!(with_native_loot_place(place, || {
                items.matches_block_state(
                    &json!({"components": {id: data}}),
                    "minecraft:chest",
                    &props,
                )
            }));
        }
    }
}

/// `BlockPredicate.components`: every listed component must equal the
/// block entity's collected value exactly; a different value, or one the
/// entity does not carry, does not match.
#[test]
fn match_block_reads_the_block_entity_components() {
    let (items, props) = empty_loot_inputs();
    let collected = || {
        horizon_core::nbt::parse_snbt(
            r#"{"minecraft:container":[{slot:4,item:{id:"minecraft:stone",count:5}}],"minecraft:custom_name":"Loot"}"#,
        )
        .unwrap()
        .0
    };
    let matched = |predicate: Value| {
        let place = LootPlace {
            block_entity_components: Some(collected()),
            ..LootPlace::default()
        };
        with_native_loot_place(place, || {
            items.matches_block_state(&predicate, "minecraft:chest", &props)
        })
    };
    assert!(
        matched(json!({"blocks":"minecraft:chest","components":{
            "minecraft:container":[{"slot":4,"item":{"id":"minecraft:stone","count":5}}],
            "minecraft:custom_name":"Loot"}})),
        "the collected component values match"
    );
    assert!(
        !matched(json!({"blocks":"minecraft:chest","components":{
            "minecraft:container":[{"slot":4,"item":{"id":"minecraft:stone","count":6}}]}})),
        "a different component value does not"
    );
    assert!(
        !matched(json!({"blocks":"minecraft:chest","components":{
            "minecraft:custom_data":{"k":1}}})),
        "a component the entity does not carry does not"
    );
    assert!(
        !matched(json!({"blocks":"minecraft:chest","components":{
            "minecraft:custom_data":"{} trailing"}})),
        "invalid SNBT does not match a missing component"
    );
}

/// `BlockPredicate.components`: a JSON `custom_data` value and the same
/// value as SNBT decode compatibly, so a whole JSON number matches saved
/// `1b`; the JSON whole number also keeps its old `Int` match. Every
/// other value stays exact.
#[test]
fn match_block_custom_data_json_and_snbt_decode_alike() {
    let (items, props) = empty_loot_inputs();
    let matched = |collected: &str, custom_data: Value| {
        let place = LootPlace {
            block_entity_components: Some(horizon_core::nbt::parse_snbt(collected).unwrap().0),
            ..LootPlace::default()
        };
        with_native_loot_place(place, || {
            items.matches_block_state(
                &json!({"blocks":"minecraft:chest","components":{
                    "minecraft:custom_data":custom_data}}),
                "minecraft:chest",
                &props,
            )
        })
    };
    let byte = r#"{"minecraft:custom_data":{k:1b}}"#;
    let int = r#"{"minecraft:custom_data":{k:5}}"#;
    assert!(
        matched(byte, json!({"k":1})),
        "JSON 1 matches saved Byte(1)"
    );
    assert!(matched(byte, json!("{k:1b}")), "SNBT 1b still matches");
    assert!(
        matched(int, json!({"k":5})),
        "JSON 5 keeps matching saved Int(5)"
    );
    assert!(matched(int, json!("{k:5}")), "SNBT 5 matches saved Int(5)");
    assert!(
        !matched(byte, json!({"k":2})),
        "a different JSON value does not"
    );
    assert!(
        !matched(byte, json!("{k:2b}")),
        "a different SNBT value does not"
    );
}

/// A block's drops read the `LootPlace` the game captured around the roll
/// (`block_loot_at`'s `with_native_loot_place`): a `location_check` the
/// place answers holds, one it cannot answer fails, and a roll with no
/// captured place keeps the engine's historical answer of true.
#[test]
fn block_drops_read_the_captured_place_for_location_check() {
    use horizon_world::loot::LootBlockState;
    let registry = BlockRegistry::from_facts_json(
        &br#"{"defaults":{"minecraft:stone":0,"minecraft:dirt":1},"states":[["stone",false,false,"","minecraft:stone"],["dirt",false,false,"","minecraft:dirt"]]}"#[..],
    )
    .unwrap();
    let mut items = Items::for_tests(HashMap::new());
    items.loot = Arc::new(
        [(
            "minecraft:blocks/stone".into(),
            json!({"pools":[{"rolls":1,
                "condition":{"type":"minecraft:location_check","predicate":{"block":{"blocks":"minecraft:stone"}}},
                "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}),
        )]
        .into_iter()
        .collect(),
    );
    let place = |name: &str| LootPlace {
        origin: Some([0.5, 64.0, 0.5]),
        block: Some(LootBlockState {
            name: name.to_owned(),
            properties: horizon_world::chunk::BlockProperties::new(),
        }),
        ..LootPlace::default()
    };
    let drops = |place: Option<LootPlace>| {
        let mut random = LegacyRandom::new(1);
        match place {
            Some(place) => with_native_loot_place(place, || {
                items.block_drops(
                    &registry,
                    BlockStateId(0),
                    BlockLootRoll::default(),
                    &mut random,
                    None,
                )
            }),
            None => items.block_drops(
                &registry,
                BlockStateId(0),
                BlockLootRoll::default(),
                &mut random,
                None,
            ),
        }
    };
    assert_eq!(drops(Some(place("minecraft:stone"))).len(), 1);
    assert!(
        drops(Some(place("minecraft:dirt"))).is_empty(),
        "a mismatched block fails"
    );
    assert_eq!(
        drops(None).len(),
        1,
        "an unbound roll keeps the legacy answer"
    );
}

/// `BlockLootSubProvider.createDoublePlantWithSeedDrops`: each pool of
/// `tall_grass` is gated by a `location_check` for the other half, one
/// block up or down. The captured place holds the broken half's origin
/// only, so those checks keep the engine's answer of true: the plant
/// still drops when it is broken, with the origin's facts captured.
#[test]
fn a_double_plants_offset_location_checks_still_hold_with_a_captured_place() {
    use horizon_world::loot::LootBlockState;
    let registry = BlockRegistry::from_facts_json(
        &br#"{"defaults":{"minecraft:tall_grass":0},"states":[["tall_grass",false,false,"","minecraft:tall_grass"]]}"#[..],
    )
    .unwrap();
    let other_half = |half: &str, offset_y: i64| {
        json!({"type":"minecraft:location_check","offsetY":offset_y,
            "predicate":{"block":{"blocks":"minecraft:tall_grass","state":{"half":half}}}})
    };
    let mut items = Items::for_tests(HashMap::new());
    items.loot = Arc::new(
        [(
            "minecraft:blocks/tall_grass".into(),
            json!({"pools":[
                {"rolls":1,"conditions":[other_half("upper", 1)],
                 "entries":[{"type":"minecraft:item","name":"minecraft:wheat_seeds"}]},
                {"rolls":1,"conditions":[other_half("lower", -1)],
                 "entries":[{"type":"minecraft:item","name":"minecraft:wheat_seeds"}]},
            ]}),
        )]
        .into_iter()
        .collect(),
    );
    let mut properties = horizon_world::chunk::BlockProperties::new();
    properties.insert("half".to_owned(), "lower".to_owned());
    let place = LootPlace {
        origin: Some([0.5, 64.0, 0.5]),
        block: Some(LootBlockState {
            name: "minecraft:tall_grass".to_owned(),
            properties,
        }),
        ..LootPlace::default()
    };
    let mut random = LegacyRandom::new(1);
    let drops = with_native_loot_place(place, || {
        items.block_drops(
            &registry,
            BlockStateId(0),
            BlockLootRoll::default(),
            &mut random,
            None,
        )
    });
    assert_eq!(drops.len(), 2, "both pools hold, one per half");
}

fn ctx<'a>(
    items: &'a Items,
    held: Option<&'a ItemStack>,
    props: &'a horizon_world::chunk::BlockProperties,
    block: &'a str,
) -> LootContext<'a, LegacyRandom> {
    LootContext {
        query: horizon_world::loot::query::current_query(),
        items,
        block,
        properties: props,
        held,
        killed_by_player: block.is_empty(),
        luck: 0.0,
        explosion_radius: None,
        this_entity: false,
        entity_levels: None,
        block_levels: None,
        target: None,
        target_nbt: None,
        interact_target: None,
        interact_actor: None,
        location: None,
        keep_empty: false,
        dynamic: &[],
        command: None,
    }
}

/// A mod's kind nobody claims fails; a reference by name isn't a kind,
/// and fails too.
#[test]
fn an_unclaimed_condition_of_a_mods_kind_fails() {
    let (items, props) = empty_loot_inputs();
    let table = |condition: Value| {
        json!({"pools":[{"rolls":1,"entries":[
            {"type":"minecraft:item","name":"minecraft:stone","condition":condition}]}]})
    };
    let mut random = LegacyRandom::new(7);
    let mut drops = |condition: Value, block: &str| {
        ctx(&items, None, &props, block)
            .evaluate(&table(condition), &mut random)
            .len()
    };
    assert_eq!(drops(json!({"type":"mymod:always"}), "minecraft:stone"), 0);
    assert_eq!(drops(json!({"type":"mymod:always"}), ""), 0);
    assert_eq!(drops(json!("mymod:always"), "minecraft:stone"), 0);
    assert_eq!(drops(Value::Null, "minecraft:stone"), 1);
}

/// A mod's function kind changes the stack the items engine drops: what
/// the hook leaves in the stack comes back (item, count, a component),
/// through the conversion the block-drop path uses.
#[test]
fn a_mod_function_changes_the_stack_the_items_engine_drops() {
    let (items, props) = empty_loot_inputs();
    let mut random = LegacyRandom::new(7);
    let block = ctx(&items, None, &props, "minecraft:stone");
    let native = block.native_loot_context(&mut random);
    let mut stack = ItemStack::new("minecraft:stone", 1);
    mod_function(
        "mymod:seven",
        &json!({"type": "mymod:seven"}),
        &native,
        &mut stack,
        |_, _, _, loot| {
            loot.item = "minecraft:diamond".to_owned();
            loot.count = 7;
            loot.components.push((
                "minecraft:custom_data".to_owned(),
                Some(horizon_core::json_nbt::json_to_tag(&json!({"machine": "furnace"})).unwrap()),
            ));
        },
    );
    assert_eq!(&*stack.item, "minecraft:diamond");
    assert_eq!(stack.count, 7);
    assert_eq!(
        stack.data().and_then(|d| d.other("minecraft:custom_data")),
        Some(&horizon_client_core::scoreboard::json_to_tag(
            &json!({"machine": "furnace"})
        ))
    );
}

#[test]
fn loot_patches_keep_nbt_types_removals_and_order() {
    let mut stack = ItemStack::new("minecraft:stone", 1);
    stack
        .data_mut()
        .set_other("test:array", Some(Tag::ByteArray(vec![7])));
    stack.data_mut().set_other("test:byte", Some(Tag::Byte(7)));
    let before = loot_of(&stack);
    assert!(
        before
            .components
            .contains(&("test:array".into(), Some(Tag::ByteArray(vec![7]))))
    );
    assert!(
        before
            .components
            .contains(&("test:byte".into(), Some(Tag::Byte(7))))
    );
    let mut after = before.clone();
    after.components.extend([
        ("test:array".into(), Some(Tag::List(vec![Tag::Int(7)]))),
        ("test:array".into(), None),
        ("test:array".into(), Some(Tag::ByteArray(vec![7]))),
        ("test:byte".into(), None),
    ]);
    apply_loot(&before, &after, &mut stack);
    assert_eq!(
        stack.data().unwrap().other("test:array"),
        Some(&Tag::ByteArray(vec![7]))
    );
    assert_eq!(stack.data().unwrap().other("test:byte"), None);
}

#[test]
fn loot_trim_patch_decodes_materializes_captures_and_removes() {
    let mut stack = ItemStack::new("minecraft:iron_chestplate", 1);
    let before = loot_of(&stack);
    let mut after = before.clone();
    let trim = horizon_core::json_nbt::json_to_tag(
        &json!({"material": "minecraft:gold", "pattern": "minecraft:sentry"}),
    )
    .unwrap();
    after.components.push(("minecraft:trim".into(), Some(trim)));
    apply_loot(&before, &after, &mut stack);
    assert_eq!(
        stack.data().unwrap().trim.as_ref().cloned(),
        Some((
            crate::item_data::trim::Holder::Named("minecraft:gold".into()),
            crate::item_data::trim::Holder::Named("minecraft:sentry".into())
        ))
    );
    let captured = loot_of(&stack);
    assert_eq!(
        captured.components,
        vec![(
            "minecraft:trim".into(),
            Some(Tag::Compound(
                [
                    ("material".into(), Tag::String("minecraft:gold".into())),
                    ("pattern".into(), Tag::String("minecraft:sentry".into())),
                ]
                .into()
            ))
        )]
    );
    let mut removed = captured.clone();
    removed.components.push(("minecraft:trim".into(), None));
    apply_loot(&captured, &removed, &mut stack);
    assert!(stack.data().is_none_or(|data| data.trim.is_none()));
}

#[test]
fn an_unrelated_loot_patch_does_not_restore_a_captured_name() {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack
        .data_mut()
        .set_loot_name("minecraft:custom_name", &json!("Old"));
    let before = loot_of(&stack);
    let mut after = before.clone();
    after
        .names
        .push(("minecraft:custom_name".into(), json!("New")));
    after
        .components
        .push(("test:byte".into(), Some(Tag::Byte(7))));
    apply_loot(&before, &after, &mut stack);
    assert_eq!(
        stack.data().unwrap().custom_name,
        Some(horizon_core::nbt::Tag::String("New".into()))
    );
}

/// A function that leaves the stack alone keeps its own form: the round
/// trip through the loot engine's stack changes nothing.
#[test]
fn a_mod_function_that_changes_nothing_keeps_the_stacks_form() {
    let (items, props) = empty_loot_inputs();
    let mut random = LegacyRandom::new(7);
    let block = ctx(&items, None, &props, "minecraft:stone");
    let native = block.native_loot_context(&mut random);
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    stack.enchant("minecraft:sharpness", 3);
    stack
        .data_mut()
        .set_loot_name("minecraft:custom_name", &json!("Excalibur"));
    let before = stack.clone();
    mod_function(
        "mymod:nothing",
        &json!({"type": "mymod:nothing"}),
        &native,
        &mut stack,
        |_, _, _, _| {},
    );
    assert_eq!(stack, before);
}

/// The items engine reaches the function hook: a pool whose function kind
/// is a mod's draws the hook's one `next_long` where a vanilla pool draws
/// none. The hook is unclaimed here, so the drop keeps its count.
#[test]
fn a_mod_function_kind_reaches_the_items_engines_roll() {
    let (items, props) = empty_loot_inputs();
    let vanilla = json!({"pools":[{"rolls":1,"entries":[
        {"type":"minecraft:item","name":"minecraft:stone"}]}]});
    let modded = json!({"pools":[{"rolls":1,"entries":[
        {"type":"minecraft:item","name":"minecraft:stone"}],
        "modifier":[{"type":"mymod:duplicate","factor":2}]}]});
    let mut a = LegacyRandom::new(100);
    let mut b = LegacyRandom::new(100);
    let _ = ctx(&items, None, &props, "minecraft:stone").evaluate(&vanilla, &mut a);
    let expected: Vec<i64> = (0..5).map(|_| b.next_long()).collect();
    let got: Vec<i64> = (0..5).map(|_| a.next_long()).collect();
    assert_eq!(got, expected, "a vanilla table shifted the random");

    let mut c = LegacyRandom::new(100);
    let mut d = LegacyRandom::new(100);
    let drops = ctx(&items, None, &props, "minecraft:stone").evaluate(&modded, &mut c);
    let _ = d.next_long(); // the hook's seed
    let expected: Vec<i64> = (0..5).map(|_| d.next_long()).collect();
    let got: Vec<i64> = (0..5).map(|_| c.next_long()).collect();
    assert_eq!(got, expected, "the mod function did not draw its seed");
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].count, 1);
}

/// A pool's functions run on each stack a `dynamic` entry emits.
#[test]
fn functions_run_on_each_dynamic_drop() {
    let (items, props) = empty_loot_inputs();
    let table = json!({"pools":[{"rolls":1,
        "modifier":{"type":"minecraft:set_count","count":1,"add":true},
        "entries":[{"type":"minecraft:dynamic","name":"minecraft:sherds"}]}]});
    let mut named = ItemStack::new("minecraft:brick", 2);
    named
        .data_mut()
        .set_loot_name("minecraft:custom_name", &json!("Kept"));
    let dynamic = [ItemStack::new("minecraft:angler_pottery_sherd", 1), named];
    let roll = BlockLootRoll {
        dynamic: &dynamic,
        ..Default::default()
    };
    let mut random = LegacyRandom::new(1);
    let drops =
        items.roll_block_table(&table, "minecraft:decorated_pot", &props, roll, &mut random);
    let seen: Vec<_> = drops.iter().map(|d| (&*d.item, d.count)).collect();
    assert_eq!(
        seen,
        [
            ("minecraft:angler_pottery_sherd", 2),
            ("minecraft:brick", 3)
        ]
    );
    let name = drops[1].data().and_then(|d| d.custom_name_plain());
    assert_eq!(name.as_deref(), Some("Kept"));
}

#[test]
fn fortune_silk_touch_and_looting() {
    let (items, props) = empty_loot_inputs();
    let mut pick = ItemStack::new("minecraft:diamond_pickaxe", 1);
    pick.enchant("minecraft:fortune", 3);
    let ore = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:alternatives","children":[
        {"type":"minecraft:item","condition":"minecraft:tool/can_silk_touch","name":"minecraft:diamond_ore"},
        {"type":"minecraft:item","name":"minecraft:diamond","modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:ore_drops"}]}]}]}]});
    let mut random = LegacyRandom::new(7);
    let n = 20000;
    let total: u32 = (0..n)
        .map(|_| {
            ctx(&items, Some(&pick), &props, "minecraft:diamond_ore")
                .evaluate(&ore, &mut random)
                .iter()
                .map(|s| s.count)
                .sum::<u32>()
        })
        .sum();
    // Fortune III ore drops average (1 + 1 + 2 + 3 + 4) / 5 = 2.2 diamonds.
    let mean = f64::from(total) / f64::from(n);
    assert!((mean - 2.2).abs() < 0.05, "{mean}");
    let mut silk = ItemStack::new("minecraft:diamond_pickaxe", 1);
    silk.enchant("minecraft:silk_touch", 1);
    let drops =
        ctx(&items, Some(&silk), &props, "minecraft:diamond_ore").evaluate(&ore, &mut random);
    assert_eq!(&*drops[0].item, "minecraft:diamond_ore");
    let plain = ItemStack::new("minecraft:diamond_pickaxe", 1);
    let drops =
        ctx(&items, Some(&plain), &props, "minecraft:diamond_ore").evaluate(&ore, &mut random);
    assert_eq!((&*drops[0].item, drops[0].count), ("minecraft:diamond", 1));
    // Looting III adds level x uniform(0, 1) on player kills.
    let flesh = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:rotten_flesh","modifier":[
        {"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":0.0,"max":2.0}},
        {"type":"minecraft:enchanted_count_increase","count":{"type":"minecraft:uniform","min":0.0,"max":1.0},"enchantment":"minecraft:looting"}]}]}]});
    let mut sword = ItemStack::new("minecraft:iron_sword", 1);
    sword.enchant("minecraft:looting", 3);
    let looted: u32 = (0..n)
        .map(|_| {
            ctx(&items, Some(&sword), &props, "")
                .evaluate(&flesh, &mut random)
                .iter()
                .map(|s| s.count)
                .sum::<u32>()
        })
        .sum();
    let base: u32 = (0..n)
        .map(|_| {
            ctx(&items, None, &props, "")
                .evaluate(&flesh, &mut random)
                .iter()
                .map(|s| s.count)
                .sum::<u32>()
        })
        .sum();
    assert!(f64::from(looted) / f64::from(n) > f64::from(base) / f64::from(n) + 1.0);
    // Table bonus uses the chance for the tool's level.
    let leaves = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:table_bonus","enchantment":"minecraft:fortune","chances":[0.0,0.0,0.0,1.0]}],"entries":[{"type":"minecraft:item","name":"minecraft:apple"}]}]});
    assert_eq!(
        ctx(&items, Some(&pick), &props, "minecraft:oak_leaves")
            .evaluate(&leaves, &mut random)
            .len(),
        1
    );
    assert!(
        ctx(&items, Some(&plain), &props, "minecraft:oak_leaves")
            .evaluate(&leaves, &mut random)
            .is_empty()
    );
}

#[test]
fn set_potion_gives_the_potion_its_contents() {
    let (items, props) = empty_loot_inputs();
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:splash_potion",
        "modifier":{"type":"minecraft:set_potion","id":"minecraft:fire_resistance"}}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
    assert_eq!(drops.len(), 1);
    assert_eq!(&*drops[0].item, "minecraft:splash_potion");
    assert_eq!(drops[0].potion(), Some("minecraft:fire_resistance"));
}

/// `SetRandomPotionFunction`'s tag options use the same default namespace
/// as the potion registry.
#[test]
fn set_random_potion_reads_tag_options_with_a_default_namespace() {
    let mut items = Items::for_tests(HashMap::new());
    items.potion_tag_order.insert(
        "minecraft:test".to_owned(),
        vec!["minecraft:fire_resistance".to_owned()],
    );
    let props = horizon_world::chunk::BlockProperties::new();
    for options in [json!("#test"), json!("#:test")] {
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
            "modifier":{"type":"minecraft:set_random_potion","options":options}}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert_eq!(drops[0].potion(), Some("minecraft:fire_resistance"));
    }
}

/// What `levels` answers is what `/loot ... kill`'s two readers use, with
/// no player at all; a level left alone rolls as if nobody were asked.
#[test]
fn the_answered_level_drives_a_kills_count_and_chance() {
    let (items, props) = empty_loot_inputs();
    let reads = std::cell::RefCell::new(Vec::new());
    let levels = |_: &mut LegacyRandom, id: &str, level: u32| {
        reads.borrow_mut().push((id.to_owned(), level));
        3
    };
    let answered = LootContext {
        killed_by_player: false,
        entity_levels: Some(&levels),
        ..ctx(&items, None, &props, "")
    };
    let count = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","count":2.0,"enchantment":"minecraft:looting"}]}]}]});
    let got = answered.evaluate(&count, &mut LegacyRandom::new(7));
    assert_eq!(got[0].count, 7);
    let chance = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":1.0}],"entries":[{"type":"minecraft:item","name":"minecraft:bone"}]}]});
    assert_eq!(
        answered.evaluate(&chance, &mut LegacyRandom::new(7)).len(),
        1
    );
    let looting = ("minecraft:looting".to_owned(), 0);
    assert_eq!(*reads.borrow(), [looting.clone(), looting]);

    let mut sword = ItemStack::new("minecraft:iron_sword", 1);
    sword.enchant("minecraft:looting", 2);
    let same = |_: &mut LegacyRandom, _: &str, level: u32| level;
    let table = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.5,"enchanted_chance":0.5}],"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","count":{"type":"minecraft:uniform","min":0.0,"max":3.0},"enchantment":"minecraft:looting"}]}]}]});
    for seed in 0..16 {
        let (mut plain, mut asked) = (LegacyRandom::new(seed), LegacyRandom::new(seed));
        let expected = ctx(&items, Some(&sword), &props, "").evaluate(&table, &mut plain);
        let got = LootContext {
            entity_levels: Some(&same),
            ..ctx(&items, Some(&sword), &props, "")
        }
        .evaluate(&table, &mut asked);
        assert_eq!(
            got.iter().map(|s| s.count).collect::<Vec<_>>(),
            expected.iter().map(|s| s.count).collect::<Vec<_>>()
        );
        assert_eq!(asked.next_long(), plain.next_long());
    }
}

/// A draw the answer makes on the roll's random is a draw of the roll.
#[test]
fn a_kills_answer_draws_on_the_rolls_own_random() {
    let (items, props) = empty_loot_inputs();
    let drawing = |random: &mut LegacyRandom, _: &str, level: u32| {
        random.next_int();
        level
    };
    let context = LootContext {
        entity_levels: Some(&drawing),
        ..ctx(&items, None, &props, "")
    };
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","count":1.0,"enchantment":"minecraft:looting"}]}]}]});
    let mut random = LegacyRandom::new(7);
    context.evaluate(&table, &mut random);
    let mut expected = LegacyRandom::new(7);
    expected.next_int();
    assert_eq!(random.next_long(), expected.next_long());
}

/// A mod may answer any level, and it counts as `MAX_LOOT_LEVEL`.
#[test]
fn a_kills_largest_level_counts_as_the_most_a_table_reads() {
    let (items, props) = empty_loot_inputs();
    let huge = |_: &mut LegacyRandom, _: &str, _: u32| u32::MAX;
    let context = LootContext {
        entity_levels: Some(&huge),
        ..ctx(&items, None, &props, "")
    };
    let count = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","count":2.0,"enchantment":"minecraft:looting"}]}]}]});
    let got = context.evaluate(&count, &mut LegacyRandom::new(7));
    assert_eq!(got[0].count, 1 + 2 * MAX_LOOT_LEVEL as u32);
    let squared = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:random_chance_with_enchanted_bonus","enchantment":"minecraft:looting","unenchanted_chance":0.0,"enchanted_chance":{"type":"minecraft:levels_squared","added":0.0}}],"entries":[{"type":"minecraft:item","name":"minecraft:bone"}]}]});
    assert_eq!(
        context.evaluate(&squared, &mut LegacyRandom::new(7)).len(),
        1
    );
}
