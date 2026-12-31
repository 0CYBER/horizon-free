#[test]
fn unrelated_entity_reader_does_not_ask_the_block_listener() {
    let (items, props) = empty_loot_inputs();
    let reads = std::cell::Cell::new(0);
    let levels = |_: &str, _: u32| {
        reads.set(reads.get() + 1);
        3
    };
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone","modifier":[{"type":"minecraft:enchanted_count_increase","enchantment":"minecraft:looting","count":2.0}]}]}]});
    let drops = items.roll_block_table(
        &table,
        "minecraft:stone",
        &props,
        BlockLootRoll {
            levels: Some(&levels),
            ..Default::default()
        },
        &mut LegacyRandom::new(7),
    );
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].count, 1);
    assert_eq!(reads.get(), 0);
}

#[test]
fn unrelated_block_reader_does_not_ask_the_entity_listener() {
    let (items, props) = empty_loot_inputs();
    let reads = std::cell::Cell::new(0);
    let levels = |_: &mut LegacyRandom, _: &str, _: u32| {
        reads.set(reads.get() + 1);
        3
    };
    let context = LootContext {
        entity_levels: Some(&levels),
        ..ctx(&items, None, &props, "")
    };
    let table = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:table_bonus","enchantment":"minecraft:fortune","chances":[0.0,0.0,0.0,1.0]}],"entries":[{"type":"minecraft:item","name":"minecraft:bone"}]}]});
    let mut random = LegacyRandom::new(7);
    assert!(context.evaluate(&table, &mut random).is_empty());
    assert_eq!(reads.get(), 0);
    let mut expected = LegacyRandom::new(7);
    expected.next_float();
    assert_eq!(random.next_long(), expected.next_long());
}

/// The game's answer is the level a block table's count and condition
/// use; the tool keeps its own, and the table's draws stay the formula's.
#[test]
fn a_game_level_replaces_the_tools_in_a_block_table() {
    let (items, props) = empty_loot_inputs();
    let mut pick = ItemStack::new("minecraft:iron_pickaxe", 1);
    pick.enchant("minecraft:fortune", 1);
    let reads = std::cell::RefCell::new(Vec::new());
    let levels = |_: &mut LegacyRandom, id: &str, level: u32| {
        reads.borrow_mut().push((id.to_owned(), level));
        3
    };
    let answered = |pick| LootContext {
        block_levels: Some(&levels),
        target: None,
        interact_target: None,
        interact_actor: None,
        ..ctx(&items, pick, &props, "minecraft:stone")
    };
    let count = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond","modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:uniform_bonus_count","parameters":{"bonusMultiplier":2}}]}]}]});
    let mut random = LegacyRandom::new(7);
    let got = answered(Some(&pick)).evaluate(&count, &mut random);
    let mut expected = LegacyRandom::new(7);
    let bonus = expected.next_int_bound(7).unwrap() as u32;
    assert_eq!(got[0].count, 1 + bonus);
    assert_eq!(random.next_int(), expected.next_int());
    assert_eq!(*reads.borrow(), [("minecraft:fortune".to_owned(), 1)]);
    assert_eq!(pick.enchantment_level("minecraft:fortune"), 1);

    let chance = json!({"pools":[{"rolls":1,"conditions":[{"type":"minecraft:table_bonus","enchantment":"minecraft:fortune","chances":[0.0,0.0,0.0,1.0]}],"entries":[{"type":"minecraft:item","name":"minecraft:apple"}]}]});
    assert!(
        ctx(&items, None, &props, "minecraft:stone")
            .evaluate(&chance, &mut LegacyRandom::new(7))
            .is_empty()
    );
    let got = answered(None).evaluate(&chance, &mut LegacyRandom::new(7));
    assert_eq!(&*got[0].item, "minecraft:apple");
    assert_eq!(reads.borrow()[1], ("minecraft:fortune".to_owned(), 0));
}

/// A mod can answer any level, and it counts as `MAX_LOOT_LEVEL`: no
/// formula overflows, and `binomial_with_bonus_count` draws once a level
/// up to there, so its loop stays short.
#[test]
fn the_largest_level_counts_as_the_most_a_table_reads() {
    let (items, props) = empty_loot_inputs();
    let levels = |_: &mut LegacyRandom, _: &str, _: u32| u32::MAX;
    let context = LootContext {
        block_levels: Some(&levels),
        target: None,
        interact_target: None,
        interact_actor: None,
        ..ctx(&items, None, &props, "minecraft:stone")
    };
    for bonus in [
        json!({"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:ore_drops"}),
        json!({"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:uniform_bonus_count","parameters":{"bonusMultiplier":2}}),
    ] {
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond","modifier":[bonus, bonus, bonus]}]}]});
        for seed in 0..32 {
            let drops = context.evaluate(&table, &mut LegacyRandom::new(seed));
            assert!(drops.iter().all(|stack| stack.count <= i32::MAX as u32));
        }
    }
    let binomial = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:wheat_seeds","modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:binomial_with_bonus_count","parameters":{"extra":3,"probability":1.0}}]}]}]});
    let mut random = LegacyRandom::new(7);
    let drops = context.evaluate(&binomial, &mut random);
    assert_eq!(drops[0].count, 1 + MAX_LOOT_LEVEL as u32 + 3);
    let mut expected = LegacyRandom::new(7);
    for _ in 0..MAX_LOOT_LEVEL + 3 {
        expected.next_float();
    }
    assert_eq!(random.next_long(), expected.next_long());
}

/// Vanilla's levels stop at 255, below the bound: such a level reads and
/// draws in full.
#[test]
fn the_largest_vanilla_level_is_read_in_full() {
    let (items, props) = empty_loot_inputs();
    let mut pick = ItemStack::new("minecraft:iron_pickaxe", 1);
    pick.enchant("minecraft:fortune", 255);
    let binomial = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:wheat_seeds","modifier":[{"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune","formula":"minecraft:binomial_with_bonus_count","parameters":{"extra":3,"probability":1.0}}]}]}]});
    let context = ctx(&items, Some(&pick), &props, "minecraft:stone");
    let drops = context.evaluate(&binomial, &mut LegacyRandom::new(7));
    assert_eq!(drops[0].count, 1 + 255 + 3);
}
/// `/loot give` and every other table this engine rolls: set_name and
/// set_components reach the stack, as they do in a chest's roll.
#[test]
fn set_name_and_set_components_reach_the_rolled_item() {
    let mut items = Items::for_tests(HashMap::new());
    // The apple's prototype carries `food`, as the prepared game's does:
    // a removal marker survives only for a component the prototype has.
    let (food, _) = horizon_core::nbt::parse_snbt(r#"{"minecraft:food":{}}"#).unwrap();
    let Tag::Compound(food) = food else {
        panic!("a prototype compound");
    };
    items.component_defaults = Arc::new(HashMap::from([("minecraft:apple".to_owned(), food)]));
    let props = horizon_world::chunk::BlockProperties::new();
    let effects = json!({"custom_effects":[{"id":"minecraft:absorption","duration":2400}]});
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
        "modifier":[
            {"type":"minecraft:set_components","components":{"minecraft:potion_contents":effects,"custom_data":{"a":1,"b":0.5}}},
            {"type":"minecraft:set_name","target":"item_name","name":{"text":"Potion of 1-Up","italic":false}},
            {"type":"minecraft:set_name","name":"Lucky"},
            {"type":"minecraft:set_name"}]}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
    let saved = crate::item_data::encode_components(&drops[0]).expect("components");
    // Custom data has vanilla's number types, as a recipe's or a trade's has.
    assert_eq!(
        saved.get("minecraft:custom_data"),
        Some(&Tag::compound([
            ("a", Tag::Byte(1)),
            ("b", Tag::Float(0.5f32.to_bits()))
        ]))
    );
    let saved = horizon_client_core::scoreboard::tag_to_json(&saved);
    assert_eq!(saved["minecraft:custom_name"], "Lucky");
    assert_eq!(saved["minecraft:item_name"]["text"], "Potion of 1-Up");
    let effect = &saved["minecraft:potion_contents"]["custom_effects"][0];
    assert_eq!(effect["id"], "minecraft:absorption");
    assert_eq!(effect["duration"], 2400);
    // The potion's effect is where drinking reads it, not only saved.
    assert_eq!(
        drops[0].custom_potion_effects(),
        [("minecraft:absorption".to_owned(), 2400, 0)]
    );
    // `!id` takes away a component the item has by default.
    let apple = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:apple",
        "modifier":{"type":"minecraft:set_components","components":{"!food":{}}}}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&apple, &mut LegacyRandom::new(1));
    let saved = crate::item_data::encode_components(&drops[0]).expect("components");
    assert!(saved.get("!minecraft:food").is_some());
}

/// `LimitCount`: one number is both bounds, and a bound may be a provider.
#[test]
fn limit_count_reads_exact_and_provider_bounds() {
    let (items, props) = empty_loot_inputs();
    let constant = |n: i32| json!({"type":"minecraft:constant","value":n});
    for (limit, expected) in [
        (json!(3), 3),
        (json!(12), 12),
        (json!({"max": constant(4)}), 4),
        (json!({"min": constant(11)}), 11),
        (json!({"min": 1, "max": 20}), 10),
        (json!({"max": -1}), 0),
    ] {
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
        "modifier":[
            {"type":"minecraft:set_count","count":10},
            {"type":"minecraft:limit_count","limit":limit}]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        let count: u32 = drops.iter().map(|s| s.count).sum();
        assert_eq!(count, expected, "{limit}");
    }
}

/// `SetAttributesFunction`: a modifier replaces the entry with its
/// attribute and id; `replace` starts from no modifiers.
#[test]
fn set_attributes_replaces_matching_entry() {
    let (items, props) = empty_loot_inputs();
    let roll = |replace: Option<bool>| {
        let mut table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond_sword",
        "modifier":[
            {"type":"minecraft:set_components","components":{"minecraft:attribute_modifiers":[
                {"type":"minecraft:generic.attack_damage","slot":"mainhand","id":"minecraft:generic.attack_damage","amount":7.0,"operation":"add_value"},
                {"type":"minecraft:generic.movement_speed","slot":"mainhand","id":"minecraft:generic.movement_speed","amount":0.1,"operation":"add_value"}]}},
            {"type":"minecraft:set_attributes","modifiers":[
                {"id":":generic.attack_damage","attribute":":generic.attack_damage","operation":"add_value","amount":2.5,"slot":"mainhand"},
                {"id":"minecraft:generic.attack_speed","attribute":"minecraft:generic.attack_speed","operation":"add_value","amount":-2.4,"slot":"mainhand"}]}
        ]}]}]});
        if let Some(replace) = replace {
            table["pools"][0]["entries"][0]["modifier"][1]["replace"] = json!(replace);
        }
        ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1))
    };
    let rows = |stack: &ItemStack| {
        let tag = stack
            .data()
            .and_then(|d| d.other("minecraft:attribute_modifiers"))
            .cloned()
            .expect("attribute_modifiers");
        let Tag::List(list) = tag else {
            panic!("a list")
        };
        list.iter()
            .map(|e| {
                let amount = match e.get("amount") {
                    Some(Tag::Double(bits)) => f64::from_bits(*bits),
                    Some(Tag::Float(bits)) => f64::from(f32::from_bits(*bits)),
                    Some(Tag::Int(v)) => f64::from(*v),
                    Some(Tag::Long(v)) => *v as f64,
                    Some(Tag::Short(v)) => f64::from(*v),
                    Some(Tag::Byte(v)) => f64::from(*v),
                    other => panic!("amount {other:?}"),
                };
                let ty = match e.get("type") {
                    Some(Tag::String(t)) => t.to_string_lossy(),
                    other => panic!("type {other:?}"),
                };
                (ty, amount)
            })
            .collect::<Vec<_>>()
    };
    // The seeded patch amount keeps its saved double; provider-drawn
    // amounts ride f32, so -2.4 lands as its f32 value.
    assert_eq!(
        rows(&roll(Some(false))[0]),
        [
            ("minecraft:generic.movement_speed".to_string(), 0.1),
            ("minecraft:generic.attack_damage".to_string(), 2.5),
            (
                "minecraft:generic.attack_speed".to_string(),
                f64::from(-2.4f32)
            ),
        ]
    );
    assert_eq!(
        rows(&roll(Some(true))[0]),
        [
            ("minecraft:generic.attack_damage".to_string(), 2.5),
            (
                "minecraft:generic.attack_speed".to_string(),
                f64::from(-2.4f32)
            ),
        ]
    );
    // Omitted `replace` defaults to true, as vanilla's codec does.
    assert_eq!(rows(&roll(None)[0]), rows(&roll(Some(true))[0]));
}

/// `SetAttributesFunction` seeding: with `replace: false` the stack's
/// effective modifiers are its item type's defaults (no patch here),
/// and an addition matching a default's attribute+id replaces it.
#[test]
fn set_attributes_seeds_from_the_item_defaults() {
    let mut items = Items::for_tests(HashMap::new());
    Arc::make_mut(&mut items.items).insert(
        Arc::from("minecraft:stick"),
        ItemInfo {
            id: Arc::from("minecraft:stick"),
            max_stack: 64,
            modifiers: vec![
                crate::item_data::ModifierRow::new(
                    "minecraft:generic.step_height",
                    "minecraft:default_step",
                    1.0,
                    "add_value",
                    "feet",
                ),
                crate::item_data::ModifierRow::new(
                    "minecraft:generic.attack_damage",
                    "minecraft:default_damage",
                    3.0,
                    "add_value",
                    "mainhand",
                ),
            ],
            ..ItemInfo::default()
        },
    );
    let props = horizon_world::chunk::BlockProperties::new();
    let roll = |replace: Option<bool>| {
        let mut table = json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick", "modifier": {"type": "minecraft:set_attributes", "modifiers": [{"id": "minecraft:default_step", "attribute": "minecraft:generic.step_height", "operation": "add_multiplied_total", "amount": 2.5, "slot": "mainhand"}]}}]}]});
        if let Some(replace) = replace {
            table["pools"][0]["entries"][0]["modifier"]["replace"] = json!(replace);
        }
        ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1))
    };
    let rows = |stack: &ItemStack| {
        let tag = stack
            .data()
            .and_then(|d| d.other("minecraft:attribute_modifiers"))
            .cloned()
            .expect("attribute_modifiers");
        horizon_world::loot::attribute_rows_from_tag(&tag)
            .iter()
            .map(|(id, attribute, _, amount, _)| (id.clone(), attribute.clone(), *amount))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows(&roll(None)[0]),
        [(
            "minecraft:default_step".to_string(),
            "minecraft:generic.step_height".to_string(),
            2.5
        )]
    );
    assert_eq!(
        rows(&roll(Some(false))[0]),
        [
            (
                "minecraft:default_damage".to_string(),
                "minecraft:generic.attack_damage".to_string(),
                3.0
            ),
            (
                "minecraft:default_step".to_string(),
                "minecraft:generic.step_height".to_string(),
                2.5
            ),
        ]
    );
}

/// `CopyNameFunction` from the target entity, `FillPlayerHeadFunction`
/// from its profile, and `CopyCustomDataFunction` from its carried
/// save — with the conditions those sources need (`attacker` is not a
/// slot this engine carries, so its name copy leaves the stack).
#[test]
fn copy_sources_reach_the_rolled_item() {
    let mut items = Items::for_tests(HashMap::new());
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:player_head",
    "modifier":[
        {"type":"minecraft:copy_name","source":"this"},
        {"type":"minecraft:copy_custom_data",
         "source":{"type":"minecraft:context","target":"this"},
         "ops":[{"source":"extra","target":"list","op":"replace"}]},
        {"type":"minecraft:fill_player_head","entity":"this"},
        {"type":"minecraft:copy_name","source":"attacker"}
    ]}]}]});
    items.loot = Arc::new(
        [("minecraft:entities/pig".to_string(), table)]
            .into_iter()
            .collect(),
    );
    let (nbt, _) = horizon_core::nbt::parse_snbt("{extra:[1,2]}").unwrap();
    let mut target = horizon_world::loot::LootEntity::new("minecraft:player");
    target.custom_name = Some(Tag::String("Bob".into()));
    target.nbt = Some(nbt);
    target.profile = Some(Tag::compound([("name", Tag::String("Bob".into()))]));
    let drops = items.entity_drops_with_target(
        "minecraft:entities/pig",
        false,
        None,
        &target,
        &|_, _| true,
        &mut LegacyRandom::new(1),
        false,
    );
    assert_eq!(drops.len(), 1, "{drops:?}");
    let data = drops[0].data().expect("components");
    assert_eq!(data.custom_name_plain().as_deref(), Some("Bob"), "{data:?}");
    assert_eq!(drops[0].profile_name().as_deref(), Some("Bob"));
    let custom = data
        .other("minecraft:custom_data")
        .cloned()
        .expect("custom_data");
    assert_eq!(
        horizon_client_core::scoreboard::tag_to_json(&custom),
        json!({"list": [1, 2]})
    );
}

/// `CopyNameFunction` and `CopyComponentsFunction` from the block
/// entity the place captured, the include filter applied.
#[test]
fn copy_from_the_block_entity_place() {
    let (items, props) = empty_loot_inputs();
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:chest",
    "modifier":[
        {"type":"minecraft:copy_name","source":"block_entity"},
        {"type":"minecraft:copy_components","source":"block_entity","include":["minecraft:custom_data"],"exclude":["minecraft:custom_name"]}
    ]}]}]});
    let place = LootPlace {
        block_entity_components: Some(Tag::compound([
            ("minecraft:custom_name", Tag::String("Loot".into())),
            ("minecraft:custom_data", Tag::compound([("a", Tag::Int(1))])),
        ])),
        ..LootPlace::default()
    };
    let drops = horizon_world::loot::with_native_loot_place(place, || {
        ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1))
    });
    let data = drops[0].data().expect("components");
    assert_eq!(data.custom_name_plain().as_deref(), Some("Loot"));
    assert!(data.other("minecraft:custom_data").is_some(), "{data:?}");
}

/// `SetContainerContentsFunction` fills the named container component
/// of the output stack; `ModifyContainerContentsFunction` runs its
/// modifier over what the stack already holds.
#[test]
fn set_and_modify_contents_rewrite_the_container_components() {
    let (items, props) = empty_loot_inputs();
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:shulker_box",
    "modifier":[
        {"type":"minecraft:set_contents","component":"minecraft:container","entries":[
            {"type":"minecraft:item","name":"minecraft:stick","modifier":{"type":"minecraft:set_count","count":3}},
            {"type":"minecraft:item","name":"minecraft:apple"}
        ]},
        {"type":"minecraft:modify_contents","component":"minecraft:container",
         "modifier":{"type":"minecraft:set_count","count":9}}
    ]}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
    let container = &drops[0].data().expect("components").container;
    assert_eq!(container.len(), 2, "{container:?}");
    assert_eq!(container[0].0, 0);
    assert_eq!(&*container[0].1.item, "minecraft:stick");
    assert_eq!(container[0].1.count, 9);
    assert_eq!(container[1].0, 1);
    assert_eq!(&*container[1].1.item, "minecraft:apple");
}

#[test]
fn nested_set_contents_emits_in_order_and_propagates_a_roll_abort() {
    let (items, props) = empty_loot_inputs();
    let nested_roll = json!({"rolls":1,"entries":[
        {"type":"minecraft:item","name":"minecraft:diamond"}
    ]});
    let overflowing_roll = json!({"rolls":1,"entries":[
        {"type":"minecraft:item","name":"minecraft:apple","weight":2147483647},
        {"type":"minecraft:item","name":"minecraft:stick","weight":2147483647}
    ]});
    let table = |nested_pools: Vec<Value>| {
        json!({"pools":[
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bone"}]},
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:shulker_box",
                "modifier":{"type":"minecraft:set_contents","component":"minecraft:container",
                    "entries":[{"type":"minecraft:sequence","children":[
                        {"type":"minecraft:loot_table","value":{"pools":nested_pools},
                            "modifier":{"type":"minecraft:set_count","count":3}},
                        {"type":"minecraft:item","name":"minecraft:apple",
                            "modifier":{"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1,"max":4}}}
                    ]}]}
            }]}
        ]})
    };
    let context = ctx(&items, None, &props, "");
    let drops = context.evaluate(&table(vec![nested_roll.clone()]), &mut LegacyRandom::new(1));
    let contents = &drops[1].data().expect("nested contents").container;
    assert_eq!(contents.len(), 2);
    assert_eq!(
        (contents[0].0, &*contents[0].1.item, contents[0].1.count),
        (0, "minecraft:diamond", 3)
    );
    assert_eq!(
        (contents[1].0, &*contents[1].1.item),
        (1, "minecraft:apple")
    );

    let mut random = LegacyRandom::new(1);
    let drops = context.evaluate(&table(vec![nested_roll, overflowing_roll]), &mut random);
    assert_eq!(drops.len(), 1, "the throwing container must not be emitted");
    assert_eq!(&*drops[0].item, "minecraft:bone");
    assert_eq!(
        random.next_long(),
        LegacyRandom::new(1).next_long(),
        "no later draws"
    );
}

/// `ModifyContainerContentsFunction` parity: no contents, no work;
/// container slots keep their indices (`fromItems`: empties are
/// holes, trailing trim only) and each result is limited to its max
/// stack size.
#[test]
fn modify_contents_without_contents_preserves_slots_and_limits() {
    let (items, props) = empty_loot_inputs();
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:bundle",
        "modifier":{"type":"minecraft:modify_contents","component":"minecraft:bundle_contents",
         "modifier":{"type":"minecraft:set_count","count":5}}}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
    assert!(
        drops[0]
            .data()
            .is_none_or(|d| !d.sets_component("minecraft:bundle_contents")),
        "{:?}",
        drops[0].data()
    );

    let roll_container = |stick_count: u32, apple_count: u32, count_delta: i32| {
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:shulker_box",
        "modifier":[
            {"type":"minecraft:set_components","components":{"minecraft:container":[
                {"slot":5,"item":{"id":"minecraft:stick","count":stick_count}},
                {"slot":2,"item":{"id":"minecraft:apple","count":apple_count}}]}},
            {"type":"minecraft:modify_contents","component":"minecraft:container",
             "modifier":{"type":"minecraft:set_count","count":count_delta,"add":true}}
        ]}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        drops[0].data().expect("components").container.clone()
    };
    let container = roll_container(2, 1, 200);
    assert_eq!(container.len(), 2, "{container:?}");
    assert_eq!(container[0].0, 2);
    assert_eq!(&*container[0].1.item, "minecraft:apple");
    assert_eq!(container[0].1.count, 64);
    assert_eq!(container[1].0, 5);
    assert_eq!(&*container[1].1.item, "minecraft:stick");
    assert_eq!(container[1].1.count, 64);
    // Start with valid positive counts. The modifier empties slot 5,
    // leaving only slot 2 at its original index.
    let container = roll_container(2, 3, -2);
    assert_eq!(container.len(), 1, "{container:?}");
    assert_eq!(container[0].0, 2);
    assert_eq!(&*container[0].1.item, "minecraft:apple");
    assert_eq!(container[0].1.count, 1);
}

/// `ItemPredicate` in `match_tool`: a list of items, a count, components and
/// any enchantment in a level range.
#[test]
fn item_predicates_read_lists_counts_and_any_enchantment() {
    let (items, props) = empty_loot_inputs();
    let mut tool = ItemStack::new("minecraft:iron_axe", 1);
    tool.enchant("minecraft:sharpness", 3);
    tool.data_mut()
        .set_loot_name("minecraft:custom_name", &json!("Keep"));
    let any = |levels: Value| json!({"predicates":{"minecraft:enchantments":[{"levels":levels}]}});
    for (predicate, holds) in [
        (
            json!({"items":["minecraft:shears","minecraft:iron_axe"]}),
            true,
        ),
        (json!({"items":["minecraft:shears"]}), false),
        (json!({"count":1}), true),
        (json!({"count":{"min":2}}), false),
        (
            json!({"predicates":{"minecraft:enchantments":[{"enchantments":["sharpness"]}]}}),
            true,
        ),
        (json!({"components":{"custom_name":"Keep"}}), true),
        (json!({"components":{"custom_name":"Other"}}), false),
        (json!({"components":{"minecraft:lore":["x"]}}), false),
        (any(json!({"min":3})), true),
        (any(json!(2)), false),
    ] {
        let table = json!({"pools":[{"rolls":1,
            "condition":{"type":"minecraft:match_tool","predicate":predicate},
            "entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]});
        let drops =
            ctx(&items, Some(&tool), &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert_eq!(!drops.is_empty(), holds, "{predicate}");
    }
}

/// `SetContainerLootTableFunction`, `SetFireworksFunction` and
/// `SetFireworkExplosionFunction` rewrite their components, and
/// `SetRandomDyesFunction`/`SetRandomPotionFunction` pick as vanilla's.
#[test]
fn container_loot_fireworks_dyes_and_potion() {
    let (items, props) = empty_loot_inputs();
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:firework_rocket",
    "modifier":[
        {"type":"minecraft:set_loot_table","loot_table_id":"minecraft:chests/simple_dungeon","seed":42},
        {"type":"minecraft:set_fireworks","flight_duration":2,
         "explosions":{"mode":"append","values":[{"shape":"burst","colors":[255],"has_trail":true}]}},
        {"type":"minecraft:set_firework_explosion","shape":"creeper","colors":[1,2],"has_twinkle":true}
    ]}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
    let data = drops[0].data().expect("components");
    let loot = data
        .other("minecraft:container_loot")
        .expect("container_loot");
    assert_eq!(
        loot.get("loot_table"),
        Some(&Tag::String("minecraft:chests/simple_dungeon".into()))
    );
    assert_eq!(loot.get("seed"), Some(&Tag::Long(42)));
    let (flight, explosions) = data.fireworks.clone().expect("fireworks");
    assert_eq!(flight, 2);
    assert_eq!(explosions.len(), 1);
    assert_eq!(explosions[0].shape, crate::firework::FireworkShape::Burst);
    assert_eq!(explosions[0].colors, [255]);
    assert!(explosions[0].trail);
    let explosion = data.firework_explosion.clone().expect("firework_explosion");
    assert_eq!(explosion.shape, crate::firework::FireworkShape::Creeper);
    assert_eq!(explosion.colors, [1, 2]);
    assert!(explosion.twinkle);

    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:leather_chestplate",
    "modifier":[
        {"type":"minecraft:set_count","count":5},
        {"type":"minecraft:set_random_dyes","number_of_dyes":0},
        {"type":"minecraft:set_random_dyes","number_of_dyes":1}
    ]}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
    assert_eq!(drops[0].count, 1);
    assert!(drops[0].data().is_some_and(|d| d.dyed_color.is_some()));

    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:potion",
        "modifier":{"type":"minecraft:set_random_potion","options":["minecraft:fire_resistance"]}}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
    assert_eq!(drops[0].potion(), Some("minecraft:fire_resistance"));
}

/// `EnchantmentActiveCheck`: with no ENCHANTMENT_ACTIVE parameter in
/// a loot context the check fails either way round.
#[test]
fn enchantment_active_check_never_holds_in_loot() {
    let (items, props) = empty_loot_inputs();
    for active in [true, false] {
        let table = json!({"pools":[{"rolls":1,
            "condition":{"type":"minecraft:enchantment_active_check","active":active},
            "entries":[{"type":"minecraft:item","name":"minecraft:stone"}]}]});
        let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
        assert!(drops.is_empty(), "active={active}");
    }
}

/// A count may be computed from other providers.
#[test]
fn a_count_reads_an_arithmetic_provider() {
    let (items, props) = empty_loot_inputs();
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
        "modifier":{"type":"minecraft:set_count","count":
            {"type":"minecraft:add","inputs":[2, {"type":"minecraft:from_float","input":
                {"type":"minecraft:mul","inputs":[1.5, 3.0]}}]}}}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(1));
    assert_eq!(drops[0].count, 6);
}

/// `SetComponentsFunction`/`applyComponentsAndValidate`: a patch that
/// leaves the stack strict-invalid (here a count of 64 over a lowered
/// max stack size of 16) reverts whole — the harmless companion entry
/// in the same patch goes with it — while a patch that stays valid
/// lands.
#[test]
fn a_strict_invalid_set_components_patch_reverts_whole() {
    let (items, props) = empty_loot_inputs();
    let roll = |patch: serde_json::Value| {
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:ender_pearl",
            "modifier":[
                {"type":"minecraft:set_count","count":64,"add":false},
                {"type":"minecraft:set_components","components":patch}]}]}]});
        ctx(&items, None, &props, "")
            .evaluate(&table, &mut LegacyRandom::new(1))
            .into_iter()
            .next()
            .expect("one drop")
    };
    let reverted = roll(json!({
        "minecraft:max_stack_size": 16,
        "minecraft:custom_data": {"kept": 1},
    }));
    assert_eq!(
        (&*reverted.item, reverted.count),
        ("minecraft:ender_pearl", 64)
    );
    let saved = crate::item_data::encode_components(&reverted);
    assert!(saved.is_none(), "the whole patch reverted: {saved:?}");
    let kept = roll(json!({
        "minecraft:max_stack_size": 99,
        "minecraft:custom_data": {"kept": 1},
    }));
    let saved = crate::item_data::encode_components(&kept).expect("components");
    assert_eq!(
        saved
            .get("minecraft:custom_data")
            .and_then(|t| t.get("kept")),
        Some(&horizon_core::nbt::Tag::Byte(1))
    );
}

/// `/loot give` and every other table this dispatcher rolls: the two
/// enchantment functions (`EnchantWithLevelsFunction`,
/// `EnchantRandomlyFunction`) put their enchantments on the stack.
#[test]
fn loot_enchant_functions_enchant_the_rolled_item() {
    let Some(items) = super::prepared_items() else {
        return;
    };
    let props = horizon_world::chunk::BlockProperties::new();
    let mut random = LegacyRandom::new(11);
    // A sword at levels 20..39 comes out enchanted, as in an End city.
    let levels = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
        "name":"minecraft:diamond_sword","modifier":[
        {"type":"minecraft:enchant_with_levels","levels":{"type":"minecraft:uniform","min":20.0,"max":39.0}}]}]}]});
    let mut enchanted = 0;
    for _ in 0..40 {
        let drops = ctx(&items, None, &props, "").evaluate(&levels, &mut random);
        if drops[0].enchantments().is_empty() {
            continue;
        }
        enchanted += 1;
        assert_eq!(&*drops[0].item, "minecraft:diamond_sword");
        // Levels stay within the enchantment's range.
        for (id, level) in drops[0].enchantments() {
            let max = items
                .enchantments
                .get(id)
                .expect("a known enchantment")
                .max_level;
            assert!((1..=max).contains(level), "{id} at {level}");
        }
    }
    assert!(
        enchanted > 30,
        "only {enchanted} of 40 rolls were enchanted"
    );
    // `enchant_randomly` on a book makes one enchanted book, its levels
    // stored; the pool is the enchantment tag it names.
    let book = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
        "name":"minecraft:book","modifier":[
        {"type":"minecraft:enchant_randomly","options":"#minecraft:on_random_loot"}]}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&book, &mut random);
    assert_eq!(&*drops[0].item, "minecraft:enchanted_book");
    assert_eq!(drops[0].count, 1);
    assert!(drops[0].enchantments().is_empty());
    let stored = drops[0].stored_enchantments();
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert!(
        items
            .enchantments
            .in_tag("minecraft:on_random_loot", &stored[0].0)
    );
    // An item no enchantment accepts keeps none of them.
    let dirt = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
        "name":"minecraft:dirt","modifier":[
        {"type":"minecraft:enchant_with_levels","levels":{"type":"minecraft:constant","value":30.0}}]}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&dirt, &mut random);
    assert!(drops[0].enchantments().is_empty());
}

fn reload_enchantments(
    name: &str,
    opening: &[(&str, Value)],
    reloading: &[(&str, Value)],
) -> Items {
    let root = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("items.json"),
        r#"{"minecraft:book":{},"minecraft:enchanted_book":{},"minecraft:diamond_sword":{},"minecraft:stick":{}}"#,
    ).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let load = |files: &[(&str, Value)], kept: Option<&crate::enchant::Enchantments>| {
        let files: Vec<_> = files
            .iter()
            .map(|(key, value)| ((*key).to_owned(), vec![serde_json::to_vec(value).unwrap()]))
            .collect();
        Items::load_with(
            &root,
            &HashMap::new(),
            &PackOverlay::new(&files),
            &defaults,
            kept,
        )
        .unwrap()
    };
    let open = load(opening, None);
    let items = load(reloading, Some(&open.enchantments));
    fs::remove_dir_all(root).unwrap();
    items
}

#[test]
fn reloading_rebinds_original_enchantment_holder_set_expressions() {
    let definition = json!({
        "supported_items": {"type": "neoforge:or", "values": ["#test:eligible"]},
        "primary_items": {"type": "neoforge:or", "values": ["#test:eligible"]},
        "exclusive_set": {"type": "neoforge:or", "values": ["#test:conflicts"]}
    });
    let eligible = "tags/test:item/eligible";
    let conflicts = "tags/test:enchantment/conflicts";
    let items = reload_enchantments(
        "holder-reload",
        &[
            ("enchantment/test:bound", definition),
            ("enchantment/test:other", json!({})),
            (eligible, json!({"values":["minecraft:diamond_sword"]})),
            (conflicts, json!({"values":["test:other"]})),
        ],
        &[
            (eligible, json!({"values":["minecraft:stick"]})),
            (conflicts, json!({"values":[]})),
        ],
    );
    let e = &items.enchantments;
    assert!(e.is_primary(&items, e.get("test:bound").unwrap(), "minecraft:stick"));
    assert!(!e.can_enchant(&items, "test:bound", "minecraft:diamond_sword"));
    assert!(e.compatible("test:bound", "test:other"));
}

#[test]
fn book_loot_only_draws_from_the_open_enchantment_registry() {
    let items = reload_enchantments(
        "book-reload",
        &[
            ("enchantment/test:old", json!({"max_level":1})),
            (
                "enchantment/test:rejected",
                json!({"effects":{"minecraft:damage":[
                    {"effect":{"type":"missing:damage"}}
                ]}}),
            ),
        ],
        &[
            ("enchantment/test:new", json!({"max_level":1})),
            (
                "tags/test:enchantment/required",
                json!({"values":["test:old","test:new"]}),
            ),
            (
                "tags/test:enchantment/optional",
                json!({"values":["test:old",{"id":"test:new","required":false},
                    {"id":"test:rejected","required":false}]}),
            ),
        ],
    );
    // `TagLoader.tryBuildTag` rejects a whole tag for a missing required
    // entry, but only skips that entry when optional.
    assert!(items.enchantments.tag_members("test:required").is_none());
    assert_eq!(
        items.enchantments.tag("test:optional"),
        &[Arc::<str>::from("test:old")]
    );
    let props = horizon_world::chunk::BlockProperties::new();
    let roll = |options| {
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
            "name":"minecraft:book","modifier":[
            {"type":"minecraft:enchant_randomly","options":options}]}]}]});
        ctx(&items, None, &props, "")
            .evaluate(&table, &mut LegacyRandom::new(0))
            .remove(0)
    };
    assert_eq!(&*roll("#test:required").item, "minecraft:book");
    assert_eq!(&*roll("test:new").item, "minecraft:book");
    assert_eq!(
        roll("#test:optional").stored_enchantments(),
        [(Arc::<str>::from("test:old"), 1)]
    );
}

/// `Mth.nextInt(random, 1, max)` returns `1` without drawing when the
/// enchantment has one level (`EnchantRandomlyFunction.enchantItem`), so
/// the rolls after it must not shift. Vanilla with `LegacyRandom(11)`: a
/// Mending book, then `set_count` uniform 1..64, is 46.
#[test]
fn a_single_level_enchantment_draws_no_level() {
    let Some(items) = super::prepared_items() else {
        return;
    };
    let props = horizon_world::chunk::BlockProperties::new();
    let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item",
        "name":"minecraft:book","modifier":[
        {"type":"minecraft:enchant_randomly","options":"minecraft:mending"},
        {"type":"minecraft:set_count","count":{"type":"minecraft:uniform","min":1.0,"max":64.0}}]}]}]});
    let drops = ctx(&items, None, &props, "").evaluate(&table, &mut LegacyRandom::new(11));
    assert_eq!(drops.len(), 1);
    assert_eq!(&*drops[0].item, "minecraft:enchanted_book");
    assert_eq!(
        drops[0].stored_enchantments(),
        [("minecraft:mending".to_owned().into(), 1)],
        "the book keeps its single-level enchantment"
    );
    // 46 is vanilla's count for this seed; an extra level draw gives 28.
    assert_eq!(drops[0].count, 46);
}

#[test]
fn loot_evaluation_never_emits_positive_air_stacks() {
    let items = Items::for_tests(HashMap::new());
    let empty_with_pool_count = json!({
        "pools": [{
            "rolls": 1,
            "modifier": {"type": "minecraft:set_count", "count": 1},
            "entries": [{
                "type": "minecraft:empty"
            }]
        }]
    });
    let air_item = json!({
        "pools": [{
            "rolls": 1,
            "entries": [{
                "type": "minecraft:item",
                "name": "minecraft:air"
            }]
        }]
    });
    let missing_name = json!({
        "pools": [{
            "rolls": 1,
            "entries": [{
                "type": "minecraft:item"
            }]
        }]
    });
    let empty_name = json!({
        "pools": [{
            "rolls": 1,
            "entries": [{
                "type": "minecraft:item",
                "name": ""
            }]
        }]
    });
    for table in [
        &empty_with_pool_count,
        &air_item,
        &missing_name,
        &empty_name,
    ] {
        let drops =
            items.inline_loot_table_for_command(table, None, &mut LegacyRandom::new(1), false);
        assert!(drops.is_empty(), "expected no air drops, got {drops:?}");
    }
    for table in [&empty_with_pool_count, &missing_name, &empty_name] {
        let drops =
            items.inline_loot_table_for_command(table, None, &mut LegacyRandom::new(1), true);
        assert!(
            drops.is_empty(),
            "expected no emitted entries with keep_empty, got {drops:?}"
        );
    }
    // Explicit air entry with keep_empty=true normalises to count 0 so slots stay empty.
    let air_kept =
        items.inline_loot_table_for_command(&air_item, None, &mut LegacyRandom::new(1), true);
    assert_eq!(air_kept.len(), 1);
    assert_eq!(&*air_kept[0].item, "minecraft:air");
    assert_eq!(air_kept[0].count, 0);

    // Real item reduced to zero preserves its empty position before a later real item.
    let zero_then_diamond = json!({
        "pools": [
            {
                "rolls": 1,
                "entries": [{
                    "type": "minecraft:item",
                    "name": "minecraft:iron_ingot",
                    "modifier": {"type": "minecraft:set_count", "count": 0}
                }]
            },
            {
                "rolls": 1,
                "entries": [{
                    "type": "minecraft:item",
                    "name": "minecraft:diamond"
                }]
            }
        ]
    });
    let kept = items.inline_loot_table_for_command(
        &zero_then_diamond,
        None,
        &mut LegacyRandom::new(1),
        true,
    );
    assert_eq!(kept.len(), 2);
    assert_eq!((&*kept[0].item, kept[0].count), ("minecraft:iron_ingot", 0));
    assert_eq!((&*kept[1].item, kept[1].count), ("minecraft:diamond", 1));
}

/// A content root's remainders reach the mods' items; vanilla's stay its own.
#[test]
fn mod_items_take_their_crafting_remainders() {
    let root =
        std::env::temp_dir().join(format!("horizon-craft-remainders-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    let items = r#"{"minecraft:bowl": {}, "minecraft:milk_bucket": {}, "ruby:stew": {}}"#;
    fs::write(root.join("items.json"), items).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let catalog = |root: &Path| Items::catalog(root, &PackOverlay::NONE, &defaults).unwrap();
    let remainder = |items: &Items, id: &str| items.items[id].crafting_remainder.clone();
    let vanilla = catalog(&root);
    assert_eq!(remainder(&vanilla, "ruby:stew"), None);
    fs::write(
        root.join(MOD_CRAFT_REMAINDERS),
        r#"{"ruby:stew": "minecraft:bowl"}"#,
    )
    .unwrap();
    let modded = catalog(&root);
    assert_eq!(
        remainder(&modded, "ruby:stew").as_deref(),
        Some("minecraft:bowl")
    );
    assert_eq!(
        remainder(&modded, "minecraft:milk_bucket").as_deref(),
        Some("minecraft:bucket")
    );
    assert_eq!(remainder(&modded, "minecraft:bowl"), None);
    fs::remove_dir_all(&root).unwrap();
}

/// A content root's templates make the mods' items what they copy (`ItemInfo::is`).
#[test]
fn mod_items_are_their_templates() {
    let root = std::env::temp_dir().join(format!("horizon-item-templates-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    let items = r#"{"minecraft:fishing_rod": {}, "minecraft:stick": {}, "ruby:rod": {}}"#;
    fs::write(root.join("items.json"), items).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let catalog = |root: &Path| Items::catalog(root, &PackOverlay::NONE, &defaults).unwrap();
    let vanilla = catalog(&root);
    assert!(!vanilla.items["ruby:rod"].is("minecraft:fishing_rod"));
    fs::write(
        root.join(MOD_ITEM_TEMPLATES),
        r#"{"ruby:rod": "minecraft:fishing_rod"}"#,
    )
    .unwrap();
    let modded = catalog(&root);
    let rod = &modded.items["ruby:rod"];
    assert_eq!(rod.template.as_deref(), Some("minecraft:fishing_rod"));
    assert!(rod.is("minecraft:fishing_rod"));
    assert!(rod.is("ruby:rod"));
    assert!(!rod.is("minecraft:stick"));
    assert!(modded.items["minecraft:fishing_rod"].is("minecraft:fishing_rod"));
    assert!(!modded.items["minecraft:stick"].is("minecraft:fishing_rod"));
    assert_eq!(modded.items["minecraft:fishing_rod"].template, None);
    fs::remove_dir_all(&root).unwrap();
}
