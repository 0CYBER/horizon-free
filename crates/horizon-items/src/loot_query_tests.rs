thread_local! {
    static OBSERVED_CONTEXT: std::cell::RefCell<Option<(String, Option<horizon_world::loot::LootStack>)>> = const { std::cell::RefCell::new(None) };
    static OBSERVED_ABILITY: std::cell::RefCell<Option<(String, String)>> = const { std::cell::RefCell::new(None) };
}
use super::*;
use horizon_core::random::LegacyRandom;
use horizon_world::loot::query;
use serde_json::json;
use std::rc::Rc;
fn data(tables: Vec<(&str, Value)>) -> Items {
    let mut items = Items::for_tests(HashMap::new());
    items.loot = Arc::new(tables.into_iter().map(|(k, v)| (k.into(), v)).collect());
    items
}
fn table(id: &str) -> Value {
    json!({"pools":[{"rolls":1,"condition":{"type":"neoforge:loot_table_id","loot_table_id":id},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]})
}
#[test]
fn queried_id_is_written_after_root_and_first_wins() {
    for (guard, preset, count) in [
        ("minecraft:blocks/short_grass", None, 0),
        ("neoforge:unknown_loot_table", None, 1),
        (
            "minecraft:blocks/short_grass",
            Some("minecraft:blocks/short_grass"),
            1,
        ),
    ] {
        let data = data(vec![("minecraft:blocks/short_grass", table(guard))]);
        let query = Rc::new(query::LootQuery::default());
        if let Some(id) = preset {
            query.set_id(id);
        }
        let drops = query::with_query(query.clone(), || {
            data.loot_table(
                "minecraft:blocks/short_grass",
                false,
                None,
                &mut LegacyRandom::new(7),
            )
        });
        assert_eq!(drops.len(), count);
        if count == 1 {
            assert_eq!((&*drops[0].item, drops[0].count), ("minecraft:diamond", 1));
        }
        assert_eq!(query.table_id(), "minecraft:blocks/short_grass");
    }
}
#[test]
fn queried_id_nested_and_unnamed_roots() {
    let data = data(vec![
        (
            "minecraft:chests/simple_dungeon",
            json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","value":"test:b"}]}]}),
        ),
        ("test:b", table("neoforge:unknown_loot_table")),
    ]);
    let query = Rc::new(query::LootQuery::default());
    let drops = query::with_query(query.clone(), || {
        data.loot_table(
            "minecraft:chests/simple_dungeon",
            false,
            None,
            &mut LegacyRandom::new(9),
        )
    });
    assert_eq!(drops.len(), 1);
    assert_eq!(query.table_id(), "minecraft:chests/simple_dungeon");
    let query = Rc::new(query::LootQuery::default());
    let drops = query::with_query(query.clone(), || {
        data.inline_loot_table(
            &table("neoforge:unknown_loot_table"),
            &mut LegacyRandom::new(9),
        )
    });
    assert_eq!(drops.len(), 1);
    assert_eq!(query.table_id(), "neoforge:unknown_loot_table");
    let query = Rc::new(query::LootQuery::default());
    let inline = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","value":table("neoforge:unknown_loot_table")}]}]});
    let drops = query::with_query(query.clone(), || {
        data.inline_loot_table(&inline, &mut LegacyRandom::new(9))
    });
    assert_eq!(drops.len(), 1);
    assert_eq!(query.table_id(), "neoforge:unknown_loot_table");
}

#[test]
fn queried_context_and_ability_reach_native_adapter() {
    use horizon_world::native_load_hooks::{self, NativeLoadHooks};
    assert!(
        native_load_hooks::install(NativeLoadHooks {
            item_ability_default: |item, ability, tags| match ability {
                "shears_dig" => item == "minecraft:shears",
                "sword_sweep" => tags.contains("item", "minecraft:swords", item),
                _ => false,
            },
            loot_table_load: |_, _, _| {},
            modify_default_components: |_, _, _| {},
            loot_function: |_, _, _, _, _| {},
            loot_condition: |kind, _, ctx, holds, _| {
                if kind == "test:without_entity" {
                    *holds = ctx.entity.is_none();
                }
                if kind == "test:query" {
                    OBSERVED_CONTEXT.with(|v| {
                        *v.borrow_mut() =
                            Some((ctx.table_id().to_owned(), ctx.queried_stack.clone()))
                    });
                    *holds = true;
                }
            },
            loot_ability: |tool, ability, holds| {
                OBSERVED_ABILITY
                    .with(|v| *v.borrow_mut() = Some((tool.item.clone(), ability.to_owned())));
                if tool.item == "test:grant" && ability == "shears_dig" {
                    *holds = true;
                }
                if tool.item == "test:deny" {
                    *holds = false;
                }
            },
        })
        .is_ok()
    );
    // A death or advancement table has THIS_ENTITY for vanilla predicates.
    // Existing items-engine condition hooks still see the documented absence.
    let rewards = data(vec![(
        "test:reward",
        json!({"pools":[{"rolls":1,"condition":{"type":"test:without_entity"},
            "entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}),
    )]);
    let player = horizon_world::loot::LootEntity::new("minecraft:player");
    let mut random = LegacyRandom::new(7);
    for drops in [
        rewards.loot_table_with_target(
            "test:reward",
            false,
            None,
            &player,
            &|_, _| true,
            &mut random,
        ),
        rewards.entity_drops_with_target(
            "test:reward",
            false,
            None,
            &player,
            &|_, _| true,
            &mut random,
            false,
        ),
    ] {
        assert_eq!(drops, [ItemStack::new("minecraft:emerald", 1)]);
    }
    let stack = || {
        super::loot_of(&ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: Arc::from("minecraft:stick"),
            count: 3,
            damage: 0,
            extra: None,
        })
    };
    for (tool, expected) in [
        (None, 0),
        (Some("minecraft:stick"), 0),
        (Some("minecraft:shears"), 1),
        (Some("minecraft:stone_pickaxe"), 0),
        (Some("test:grant"), 1),
        (Some("test:deny"), 0),
    ] {
        for ability in ["shears_dig", "minecraft:shears_dig", "unknown_ability"] {
            let table = json!({"pools":[{"rolls":1,"condition":{"type":"neoforge:can_item_perform_ability","ability":ability},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
            let data = data(vec![
                (
                    "test:a",
                    json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","value":"test:b"}]}]}),
                ),
                ("test:b", table),
            ]);
            let query = query::LootQuery::new(
                None,
                tool.map(|item| {
                    let mut s = stack();
                    s.item = item.into();
                    s
                }),
            );
            let query = Rc::new(query);
            let held = tool.map(|item| ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: Arc::from(item),
                count: 1,
                damage: 0,
                extra: None,
            });
            let drops = query::with_query(query, || {
                data.loot_table("test:a", false, held.as_ref(), &mut LegacyRandom::new(9))
            });
            assert_eq!(
                OBSERVED_ABILITY.with(|v| v.take()),
                tool.map(|item| (item.to_owned(), ability.to_owned()))
            );
            assert_eq!(
                drops.len(),
                if ability == "shears_dig" { expected } else { 0 }
            );
        }
    }
    // vanilla's `HAS_SHEARS` (leaves, cobweb, grass) asks `shears_dig`, as NeoForge's tables do;
    // a match_tool with more to its predicate is not the shears check and asks no mod
    for (tool, expected) in [
        (None, 0),
        (Some("minecraft:stick"), 0),
        (Some("minecraft:shears"), 1),
        (Some("test:grant"), 1),
        (Some("test:deny"), 0),
    ] {
        let held = tool.map(|item| ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: Arc::from(item),
            count: 1,
            damage: 0,
            extra: None,
        });
        let drops_with = |condition: Value| {
            let table = json!({"pools":[{"rolls":1,"condition":condition,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
            let data = data(vec![("test:leaves", table)]);
            let query = Rc::new(query::LootQuery::new(None, None));
            query::with_query(query, || {
                data.loot_table(
                    "test:leaves",
                    false,
                    held.as_ref(),
                    &mut LegacyRandom::new(9),
                )
            })
            .len()
        };
        // the inline check and vanilla's named predicate, which data without it falls back to
        for condition in [
            json!({"type":"minecraft:match_tool","predicate":{"items":"minecraft:shears"}}),
            json!({"type":"match_tool","predicate":{"items":"minecraft:shears"}}),
            json!("minecraft:tool/can_shear"),
        ] {
            assert_eq!(drops_with(condition), expected, "{tool:?}");
            assert_eq!(
                OBSERVED_ABILITY.with(|v| v.take()),
                tool.map(|item| (item.to_owned(), "shears_dig".to_owned()))
            );
        }
        let enchanted = json!({"type":"minecraft:match_tool","predicate":{"items":"minecraft:shears","predicates":{"minecraft:enchantments":[{"enchantments":"minecraft:silk_touch"}]}}});
        assert_eq!(drops_with(enchanted), 0, "{tool:?}");
        // vanilla's `minecraft:tool/can_silk_touch`: a one-key predicate without items, asked
        // when the shears check fails (leaves broken without shears)
        let silk = json!({"type":"minecraft:match_tool","predicate":{"predicates":{"minecraft:enchantments":[{"enchantments":"minecraft:silk_touch","levels":{"min":1}}]}}});
        assert_eq!(drops_with(silk), 0, "{tool:?}");
        assert_eq!(OBSERVED_ABILITY.with(|v| v.take()), None);
    }
    let empty_shears = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: Arc::from("minecraft:shears"),
        count: 0,
        damage: 0,
        extra: None,
    };
    let guard = json!({"pools":[{"rolls":1,"condition":{"type":"neoforge:can_item_perform_ability","ability":"shears_dig"},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
    let empty = data(vec![("test:a", guard)]).loot_table(
        "test:a",
        false,
        Some(&empty_shears),
        &mut LegacyRandom::new(9),
    );
    assert_eq!(empty.len(), 0);
    assert_eq!(OBSERVED_ABILITY.with(|v| v.take()), None);
    let table = json!({"pools":[{"rolls":1,"condition":{"type":"test:query"},"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]});
    let data = data(vec![
        (
            "test:a",
            json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:loot_table","value":"test:b"}]}]}),
        ),
        ("test:b", table),
    ]);
    let query = query::LootQuery::new(Some(stack()), None);
    let query = Rc::new(query);
    query.set_id("minecraft:blocks/short_grass");
    let drops = query::with_query(query, || {
        data.loot_table("test:a", false, None, &mut LegacyRandom::new(9))
    });
    assert_eq!(drops.len(), 1);
    let (id, stack) = OBSERVED_CONTEXT.with(|v| v.take()).expect("query callback");
    assert_eq!(id, "minecraft:blocks/short_grass");
    let stack = stack.expect("queried stack");
    assert_eq!((&*stack.item, stack.count), ("minecraft:stick", 3));
}

#[test]
fn queried_ability_default_sets_have_literal_outcomes() {
    let items = Items::for_tests(HashMap::new());
    for (item, abilities) in [
        (
            "minecraft:shears",
            &[
                "shears_dig",
                "shears_harvest",
                "shears_remove_armor",
                "shears_carve",
                "shears_disarm",
                "shears_trim",
            ][..],
        ),
        ("minecraft:fishing_rod", &["fishing_rod_cast"][..]),
        ("minecraft:trident", &["trident_throw"][..]),
        ("minecraft:brush", &["brush_brush"][..]),
        ("minecraft:flint_and_steel", &["firestarter_light"][..]),
        ("minecraft:fire_charge", &["firestarter_light"][..]),
        ("minecraft:spyglass", &["spyglass_scope"][..]),
    ] {
        for ability in abilities {
            assert!(
                items.vanilla_can_perform(item, ability),
                "{item}: {ability}"
            );
        }
    }
    for item in [
        "minecraft:shears",
        "minecraft:stone_pickaxe",
        "minecraft:shield",
        "minecraft:bow",
        "minecraft:crossbow",
        "minecraft:mace",
        "minecraft:diamond_axe",
        "minecraft:diamond_hoe",
        "minecraft:diamond_shovel",
    ] {
        for ability in [
            "unknown_ability",
            "minecraft:shears_dig",
            "SHEARS_DIG",
            "shield_block",
            "axe_strip",
            "pickaxe_dig",
        ] {
            assert!(!items.vanilla_can_perform(item, ability));
        }
    }
    assert!(!items.vanilla_can_perform("minecraft:stone_pickaxe", "shears_dig"));
    assert!(!items.vanilla_can_perform("minecraft:diamond_sword", "sword_sweep"));
}
#[test]
#[ignore = "daily"]
fn queried_ability_tags_use_prepared_item_sets() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .or_else(|| std::env::var_os("HORIZON_RESOURCES"))
            .expect("prepared resources"),
    );
    let (registry, _) = BlockRegistry::from_facts_json_with_flags(
        std::fs::File::open(root.join("facts.json")).unwrap(),
    )
    .unwrap();
    let facts = crate::blocks::BlockFacts::load(&root, &registry).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let items = Items::load(&root, &registry, &facts, &PackOverlay::NONE, &defaults).unwrap();
    assert!(items.vanilla_can_perform("minecraft:diamond_sword", "sword_sweep"));
    assert!(items.vanilla_can_perform("minecraft:diamond_shovel", "shovel_douse"));
    assert!(!items.vanilla_can_perform("minecraft:diamond_axe", "sword_sweep"));
    assert!(!items.vanilla_can_perform("minecraft:diamond_sword", "minecraft:sword_sweep"));
    let guard = json!({"type":"neoforge:can_item_perform_ability","ability":"sword_sweep"});
    let props = horizon_world::chunk::BlockProperties::new();
    let tool = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: Arc::from("minecraft:diamond_sword"),
        count: 1,
        damage: 0,
        extra: None,
    };
    let context = LootContext {
        query: query::current_query(),
        items: &items,
        block: "",
        properties: &props,
        held: Some(&tool),
        killed_by_player: false,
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
    };
    assert!(context.condition(&guard, &mut LegacyRandom::new(9)));
    for invalid in [
        json!({"type":"neoforge:can_item_perform_ability"}),
        json!({"type":"neoforge:can_item_perform_ability","ability":7}),
        json!({"type":"neoforge:can_item_perform_ability","ability":"unknown_ability"}),
    ] {
        assert!(!context.condition(&invalid, &mut LegacyRandom::new(9)));
    }
}

/// `set_count` reads an int provider, whose constant `Codec.INT` truncates
/// (DFU on 26.3's libraries: 2.5 and 2.7 give 2, -2.5 gives -2).
#[test]
fn set_count_truncates_a_fractional_constant() {
    let data = data(vec![]);
    for (modifier, expected) in [
        (json!({"type":"minecraft:set_count","count":2.5}), 2),
        // Beyond the int range Number.intValue keeps the low 32 bits.
        (
            json!({"type":"minecraft:set_count","count":4294967298u64}),
            2,
        ),
        (
            json!({"type":"minecraft:set_count","count":9223372036854775809u64}),
            1,
        ),
        (
            json!({"type":"minecraft:set_count","count":{"type":"minecraft:constant","value":2.7}}),
            2,
        ),
        (
            json!([{"type":"minecraft:set_count","count":5},{"type":"minecraft:set_count","count":-2.5,"add":true}]),
            3,
        ),
    ] {
        let table = json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald","modifier":modifier}]}]});
        let drops = data.inline_loot_table(&table, &mut LegacyRandom::new(9));
        assert_eq!(
            drops.iter().map(|d| d.count).sum::<u32>(),
            expected,
            "{modifier}"
        );
    }
}

/// The types of entries, functions, conditions and number providers are read by
/// `Registry.byNameCodec`, so one written without a namespace is `minecraft`'s.
#[test]
fn a_type_without_a_namespace_is_minecrafts() {
    let data = data(vec![]);
    let stone = json!({"type":"minecraft:item","name":"minecraft:stone"});
    let with = |field: &str, value: Value| {
        let mut entry = stone.clone();
        entry[field] = value;
        json!({"pools":[{"rolls":1,"entries":[entry]}]})
    };
    for (long, count) in [
        (
            json!({"pools":[{"rolls":1,"entries":[{"type":"minecraft:alternatives","children":[
                {"type":"minecraft:sequence","children":[{"type":"minecraft:group","children":[
                    {"type":"minecraft:loot_table","value":{"pools":[{"rolls":1,"entries":[stone]}]}}]}]}]}]}]}),
            Some(1),
        ),
        (
            with(
                "modifier",
                json!({"type":"minecraft:set_count","count":{"type":"minecraft:binomial","n":7,"p":1.0}}),
            ),
            Some(7),
        ),
        // The key older data dispatches a function on.
        (
            with(
                "modifier",
                json!({"function":"minecraft:set_count","count":{"type":"minecraft:constant","value":5}}),
            ),
            Some(5),
        ),
        (
            with(
                "modifier",
                json!({"type":"minecraft:apply_bonus","enchantment":"minecraft:fortune",
                    "formula":"minecraft:binomial_with_bonus_count",
                    "parameters":{"extra":3,"probability":1.0}}),
            ),
            Some(4),
        ),
        (
            with(
                "condition",
                json!({"type":"minecraft:inverted","term":{"type":"minecraft:any_of","terms":[]}}),
            ),
            Some(1),
        ),
        (
            with(
                "modifier",
                json!({"type":"minecraft:set_contents","component":"minecraft:container",
                    "entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}),
            ),
            Some(1),
        ),
        (
            json!({"pools":[{"rolls":{"type":"minecraft:uniform","min":1,"max":4},"entries":[stone],
                "condition":{"type":"minecraft:random_chance",
                    "chance":{"type":"minecraft:uniform","min":1.0,"max":2.0}},
                "modifier":{"type":"minecraft:set_count",
                    "count":{"type":"minecraft:uniform","min":1,"max":64}}}]}),
            None,
        ),
    ] {
        let mut text = long.to_string();
        for key in ["type", "function", "formula"] {
            text = text.replace(&format!(r#""{key}":"minecraft:"#), &format!(r#""{key}":""#));
        }
        let short: Value = serde_json::from_str(&text).unwrap();
        let mut randoms = [LegacyRandom::new(7), LegacyRandom::new(7)];
        let [expected, drops] =
            [(0, &long), (1, &short)].map(|(i, t)| data.inline_loot_table(t, &mut randoms[i]));
        assert!(!expected.is_empty(), "{long}");
        assert_eq!(drops, expected, "{short}");
        if let Some(count) = count {
            assert_eq!(drops.iter().map(|d| d.count).sum::<u32>(), count, "{short}");
        }
        let [mut long, mut short] = randoms;
        assert_eq!(short.next_long(), long.next_long());
    }
}

/// `Identifier.CODEC` reads the ids in loot data, so one written without a namespace, or with an
/// empty one, is `minecraft`'s.
#[test]
fn an_id_without_a_namespace_is_minecrafts() {
    let table = |entry: Value| json!({"pools":[{"rolls":1,"entries":[entry]}]});
    let stone = |field: &str, value: Value| {
        let mut entry = json!({"type":"minecraft:item","name":"minecraft:stone"});
        entry[field] = value;
        entry
    };
    let clay = json!({"type":"minecraft:item","name":"minecraft:clay"});
    let mut data = data(vec![("minecraft:blocks/clay", table(clay))]);
    data.item_tag_order
        .insert("minecraft:mud".into(), vec!["minecraft:mud".into()]);
    data.predicates = Arc::new(HashMap::from([(
        "minecraft:always".to_owned(),
        json!({"type":"minecraft:all_of","terms":[]}),
    )]));
    let pickaxe = crate::item_data::stack_from_hover(&json!({"id":"minecraft:diamond_pickaxe",
        "components":{"minecraft:enchantments":{"minecraft:fortune":3}}}))
    .unwrap();
    let roll = |entry: Value| {
        let mut random = LegacyRandom::new(7);
        let mut drops =
            data.inline_loot_table_with_tool(&table(entry), Some(&pickaxe), &mut random);
        assert_eq!(drops.len(), 1);
        drops.remove(0)
    };
    for empty in ["", ":"] {
        let id = |path: &str| format!("{empty}{path}");
        for (entry, item, count) in [
            (
                json!({"type":"minecraft:item","name":id("dirt")}),
                "minecraft:dirt",
                1,
            ),
            (
                json!({"type":"minecraft:tag","items":id("dirt")}),
                "minecraft:dirt",
                1,
            ),
            (
                json!({"type":"minecraft:tag","items":[id("dirt")],"expand":true}),
                "minecraft:dirt",
                1,
            ),
            (
                json!({"type":"minecraft:tag","items":format!("#{}", id("mud"))}),
                "minecraft:mud",
                1,
            ),
            (
                json!({"type":"minecraft:loot_table","value":id("blocks/clay")}),
                "minecraft:clay",
                1,
            ),
            (
                stone("condition", json!(id("always"))),
                "minecraft:stone",
                1,
            ),
            (
                stone(
                    "condition",
                    json!({"type":"minecraft:table_bonus","enchantment":id("fortune"),
                        "chances":[0.0,0.0,0.0,1.0]}),
                ),
                "minecraft:stone",
                1,
            ),
            (
                stone(
                    "modifier",
                    json!({"type":"minecraft:apply_bonus","enchantment":id("fortune"),
                        "formula":"minecraft:binomial_with_bonus_count",
                        "parameters":{"extra":0,"probability":1.0}}),
                ),
                "minecraft:stone",
                4,
            ),
        ] {
            let text = entry.to_string();
            let given = roll(entry);
            assert_eq!((&*given.item, given.count), (item, count), "{text}");
        }
        let potion = json!({"type":"minecraft:set_potion","id":id("swiftness")});
        let potion = roll(stone("modifier", potion));
        assert_eq!(potion.potion(), Some("minecraft:swiftness"));
    }
    let glass = json!({"blocks":"glass"});
    let props = horizon_world::chunk::BlockProperties::new();
    assert!(data.matches_block_state(&glass, "minecraft:glass", &props));
    assert!(!data.matches_block_state(&glass, "minecraft:dirt", &props));
}

/// `ItemStack.getComponents` of an empty stack is empty, so the color doesn't come back with
/// the count.
#[test]
fn a_potion_set_on_an_emptied_stack_drops_the_old_contents() {
    let data = data(vec![]);
    let roll = |modifier: Value| {
        let table = json!({"pools":[{"rolls":1,"entries":[
            {"type":"minecraft:item","name":"minecraft:potion","modifier":modifier}]}]});
        let mut random = LegacyRandom::new(7);
        let mut drops = data.inline_loot_table_with_tool(&table, None, &mut random);
        assert_eq!(drops.len(), 1);
        drops.remove(0)
    };
    let count = |count: i32| json!({"type":"minecraft:set_count","count":count});
    let color = json!({"type":"minecraft:set_components",
        "components":{"minecraft:potion_contents":{"custom_color":255}}});
    for potion in [
        json!({"type":"minecraft:set_potion","id":"minecraft:swiftness"}),
        json!({"type":"minecraft:set_random_potion","options":["minecraft:swiftness"]}),
    ] {
        let colored = roll(json!([color, potion]));
        let emptied = roll(json!([color, count(0), potion, count(1)]));
        assert_eq!(colored.potion(), Some("minecraft:swiftness"));
        let color = &colored.data().unwrap().potion_extra;
        assert_eq!(color.len(), 1);
        assert_eq!(color[0].0, "custom_color");
        assert_eq!(
            horizon_world::item_predicate::int_of(&color[0].1),
            Some(255)
        );
        assert_eq!(emptied.potion(), Some("minecraft:swiftness"));
        assert_eq!(emptied.data().unwrap().potion_extra, []);
    }
}

/// `LootPool.addRandomItems`: base `rolls` draws before `bonus_rolls`
/// (`rolls.getInt(context) + Mth.floor(bonusRolls.getFloat(context) * context.getLuck())`).
#[test]
fn pool_draws_base_rolls_before_bonus_rolls() {
    let items = Items::for_tests(HashMap::new());
    let props = horizon_world::chunk::BlockProperties::new();
    let table = json!({
        "pools": [{
            "rolls": {"type": "minecraft:uniform", "min": 1, "max": 10},
            "bonus_rolls": {"type": "minecraft:uniform", "min": 0.0, "max": 4.0},
            "entries": [{"type": "minecraft:item", "name": "minecraft:stone"}]
        }]
    });
    let luck = 2.0_f32;
    let context = LootContext {
        query: query::current_query(),
        items: &items,
        block: "",
        properties: &props,
        held: None,
        killed_by_player: false,
        luck,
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
    };
    let mut saw_order_difference = false;
    for seed in 0..32_i64 {
        let mut rng = LegacyRandom::new(seed);
        let drops = context.evaluate(&table, &mut rng);

        let mut expected = LegacyRandom::new(seed);
        let base = 1 + expected.next_int_bound(10).unwrap();
        let bonus = expected.next_float() * 4.0;
        let want = (base + (bonus * luck).floor() as i32).max(0) as usize;

        let mut reversed = LegacyRandom::new(seed);
        let rev_bonus = reversed.next_float() * 4.0;
        let rev_base = 1 + reversed.next_int_bound(10).unwrap();
        let rev_want = (rev_base + (rev_bonus * luck).floor() as i32).max(0) as usize;
        if want != rev_want {
            saw_order_difference = true;
        }

        assert_eq!(drops.len(), want, "seed {seed}");
        assert_eq!(rng.next_long(), expected.next_long(), "seed {seed}");
    }
    assert!(
        saw_order_difference,
        "test seeds must distinguish base-before-bonus from bonus-before-base"
    );

    // Negative luck can reduce total rolls to <= 0, emitting no items.
    let neg_table = json!({
        "pools": [{
            "rolls": 1,
            "bonus_rolls": 2.0,
            "entries": [{"type": "minecraft:item", "name": "minecraft:stone"}]
        }]
    });
    let neg_ctx = LootContext {
        luck: -1.0,
        ..context
    };
    assert!(
        neg_ctx
            .evaluate(&neg_table, &mut LegacyRandom::new(7))
            .is_empty()
    );
}

fn luck_context<'a>(
    items: &'a Items,
    props: &'a horizon_world::chunk::BlockProperties,
    luck: f32,
) -> LootContext<'a, LegacyRandom> {
    LootContext {
        query: query::current_query(),
        items,
        block: "",
        properties: props,
        held: None,
        killed_by_player: false,
        luck,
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

/// The pool consumer keeps entries by effective weight
/// (`floor(weight + quality * luck)` clamped at 0), not raw weight.
#[test]
fn pool_filters_by_effective_weight() {
    let items = Items::for_tests(HashMap::new());
    let props = horizon_world::chunk::BlockProperties::new();
    let ctx = luck_context(&items, &props, 1.0);
    let table =
        |entries: Value, rolls: i32| json!({"pools": [{"rolls": rolls, "entries": entries}]});
    let entry = |name: &str, weight: i32, quality: i32| json!({"type": "minecraft:item", "name": name, "weight": weight, "quality": quality});
    fn names(drops: &[ItemStack]) -> Vec<&str> {
        drops.iter().map(|d| &*d.item).collect()
    }
    // A(1,-1) is lucked to 0: B is the sole survivor, no weight draw.
    let t = table(
        json!([entry("minecraft:a", 1, -1), entry("minecraft:b", 1, 0)]),
        3,
    );
    for seed in 0..8 {
        let mut rng = LegacyRandom::new(seed);
        let drops = ctx.evaluate(&t, &mut rng);
        assert_eq!(names(&drops), ["minecraft:b", "minecraft:b", "minecraft:b"]);
        assert_eq!(
            rng.next_long(),
            LegacyRandom::new(seed).next_long(),
            "seed {seed}"
        );
    }
    // Sole A(0,2) at luck 1 drops (effective 2), with no draw.
    let t = table(json!([entry("minecraft:a", 0, 2)]), 1);
    let mut rng = LegacyRandom::new(5);
    assert_eq!(names(&ctx.evaluate(&t, &mut rng)), ["minecraft:a"]);
    assert_eq!(rng.next_long(), LegacyRandom::new(5).next_long());
    // Sole A(0,0) drops nothing (effective 0), with no draw.
    let t = table(json!([entry("minecraft:a", 0, 0)]), 1);
    let mut rng = LegacyRandom::new(5);
    assert!(ctx.evaluate(&t, &mut rng).is_empty());
    assert_eq!(rng.next_long(), LegacyRandom::new(5).next_long());
    // A(0,2)=2 against B(1,0)=1: one bound(3) draw, A below 2.
    let t = table(
        json!([entry("minecraft:a", 0, 2), entry("minecraft:b", 1, 0)]),
        1,
    );
    for seed in 0..32 {
        let mut expected = LegacyRandom::new(seed);
        let want = if expected.next_int_bound(3).unwrap() < 2 {
            "minecraft:a"
        } else {
            "minecraft:b"
        };
        let mut rng = LegacyRandom::new(seed);
        assert_eq!(names(&ctx.evaluate(&t, &mut rng)), [want], "seed {seed}");
        assert_eq!(rng.next_long(), expected.next_long(), "seed {seed}");
    }
}

/// The pool total is a wrapping Java `int`: two i32::MAX entries wrap it
/// to -2 and `nextInt(-2)` throws before drawing, aborting the roll with
/// the stacks already emitted kept; three wrap it to a positive total
/// that draws once and always picks the first entry.
#[test]
fn pool_total_wraps_and_negative_aborts() {
    let items = Items::for_tests(HashMap::new());
    let props = horizon_world::chunk::BlockProperties::new();
    let ctx = luck_context(&items, &props, 0.0);
    let big = |name: &str| json!({"type": "minecraft:item", "name": name, "weight": i32::MAX});
    let plain = |name: &str| json!({"type": "minecraft:item", "name": name});
    let t = json!({"pools": [
        {"rolls": 1, "entries": [plain("minecraft:stone")]},
        {"rolls": 1, "entries": [big("minecraft:a"), big("minecraft:b")]},
        {"rolls": 1, "entries": [plain("minecraft:diamond")]},
    ]});
    let mut rng = LegacyRandom::new(3);
    let drops = ctx.evaluate(&t, &mut rng);
    assert_eq!(
        drops.iter().map(|d| &*d.item).collect::<Vec<_>>(),
        ["minecraft:stone"]
    );
    assert_eq!(rng.next_long(), LegacyRandom::new(3).next_long());
    let t = json!({"pools": [{"rolls": 1, "entries": [
        big("minecraft:a"), big("minecraft:b"), big("minecraft:c"),
    ]}]});
    for seed in 0..8 {
        let mut expected = LegacyRandom::new(seed);
        expected.next_int_bound(2_147_483_645).unwrap();
        let mut rng = LegacyRandom::new(seed);
        let drops = ctx.evaluate(&t, &mut rng);
        assert_eq!(
            drops.iter().map(|d| &*d.item).collect::<Vec<_>>(),
            ["minecraft:a"],
            "seed {seed}"
        );
        assert_eq!(rng.next_long(), expected.next_long(), "seed {seed}");
    }
}

/// A nested table that throws mid-roll keeps the stacks it already
/// emitted (with their modifiers), the outer roll aborts without rolling
/// later pools, and nothing draws for the throwing pick. Every rolls
/// provider here is constant, so the stream ends exactly at the seed.
#[test]
fn nested_table_abort_keeps_pre_throw_stacks() {
    let big = |name: &str| json!({"type": "minecraft:item", "name": name, "weight": i32::MAX});
    let plain = |name: &str| json!({"type": "minecraft:item", "name": name});
    let inner = json!({"pools": [
        {"rolls": 1, "entries": [plain("minecraft:stone")]},
        {"rolls": 1, "entries": [big("minecraft:a"), big("minecraft:b")]},
    ]});
    let items = data(vec![("minecraft:inner", inner)]);
    let props = horizon_world::chunk::BlockProperties::new();
    let ctx = luck_context(&items, &props, 0.0);
    let outer = json!({"pools": [
        {"rolls": 1, "entries": [{"type": "minecraft:loot_table", "value": "minecraft:inner"}]},
        {"rolls": 1, "entries": [plain("minecraft:diamond")]},
    ]});
    let mut rng = LegacyRandom::new(3);
    let drops = ctx.evaluate(&outer, &mut rng);
    assert_eq!(
        drops.iter().map(|d| &*d.item).collect::<Vec<_>>(),
        ["minecraft:stone"]
    );
    assert_eq!(rng.next_long(), LegacyRandom::new(3).next_long());
}

/// Vanilla streams each nested stack through the outer entry's and pool's
/// functions before creating the next stack, so their draws interleave
/// per stack: entry, pool, entry, pool. Buffering the inner roll first
/// would draw entry, entry, pool, pool and assign different counts.
#[test]
fn nested_stacks_stream_through_outer_modifiers_in_order() {
    let uniform = json!({"type": "minecraft:uniform", "min": 1, "max": 100});
    let inner = json!({"pools": [{"rolls": 2, "entries": [
        {"type": "minecraft:item", "name": "minecraft:stone"},
    ]}]});
    let items = data(vec![("minecraft:inner_stream", inner)]);
    let props = horizon_world::chunk::BlockProperties::new();
    let ctx = luck_context(&items, &props, 0.0);
    let outer = json!({"pools": [{
        "rolls": 1,
        "modifier": [{"type": "minecraft:set_count", "count": uniform, "add": true}],
        "entries": [{
            "type": "minecraft:loot_table",
            "value": "minecraft:inner_stream",
            "modifier": [{"type": "minecraft:set_count", "count": uniform}],
        }],
    }]});
    let mut saw_buffered_difference = false;
    for seed in 0..16_i64 {
        let mut expected = LegacyRandom::new(seed);
        let mut want = Vec::new();
        let mut buffered = Vec::new();
        let mut draws = Vec::new();
        for _ in 0..4 {
            draws.push(1 + expected.next_int_bound(100).unwrap());
        }
        for pair in draws.chunks(2) {
            want.push(pair[0] + pair[1]);
        }
        // The buffered order pairs the first entry draw with the first
        // pool draw drawn after both entry draws.
        buffered.push(draws[0] + draws[2]);
        buffered.push(draws[1] + draws[3]);
        if want != buffered {
            saw_buffered_difference = true;
        }
        let mut rng = LegacyRandom::new(seed);
        let drops = ctx.evaluate(&outer, &mut rng);
        assert_eq!(
            drops.iter().map(|d| d.count).collect::<Vec<_>>(),
            want.iter().map(|n| *n as u32).collect::<Vec<_>>(),
            "seed {seed}"
        );
        assert_eq!(rng.next_long(), expected.next_long(), "seed {seed}");
    }
    assert!(
        saw_buffered_difference,
        "test seeds must distinguish streamed from buffered modifier order"
    );
}

#[test]
fn add_table_on_an_items_engine_root_roll_adds_the_item() {
    let root = std::env::temp_dir().join(format!(
        "horizon-items-glm-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("data/minecraft/loot_table/gameplay")).unwrap();
    std::fs::create_dir_all(root.join("data/test/loot_table")).unwrap();
    std::fs::create_dir_all(root.join("data/test/loot_modifiers")).unwrap();
    std::fs::write(
        root.join("data/minecraft/loot_table/gameplay/piglin_bartering.json"),
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:obsidian"}]}]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("data/test/loot_table/barter_bonus.json"),
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("data/test/loot_modifiers/barter_bonus.json"),
        r#"{"type":"neoforge:add_table","table":"test:barter_bonus"}"#,
    )
    .unwrap();
    let overlay = horizon_world::loot::PackOverlay::NONE;
    let tables = horizon_world::loot::shared_tables(&root, &overlay).unwrap();
    let modifiers = horizon_world::loot::load_global_loot_modifiers(&root, &overlay, &tables);
    let mut items = Items::for_tests(HashMap::new());
    items.set_loot_tables(tables);
    items.set_global_loot_modifiers(modifiers);
    let drops = items.loot_table(
        "minecraft:gameplay/piglin_bartering",
        false,
        None,
        &mut LegacyRandom::new(1),
    );
    let ids: Vec<&str> = drops.iter().map(|s| s.item.as_ref()).collect();
    assert_eq!(ids, ["minecraft:obsidian", "minecraft:emerald"]);
    let _ = std::fs::remove_dir_all(&root);
}

fn abort_pools() -> &'static str {
    r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone"}]},{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:a","weight":2147483647},{"type":"minecraft:item","name":"minecraft:b","weight":2147483647}]},{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#
}

fn items_with_modifiers(tag: &str, files: &[(&str, &str)]) -> (std::path::PathBuf, Items) {
    let root = std::env::temp_dir().join(format!(
        "horizon-items-glm-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    for (rel, body) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    let overlay = horizon_world::loot::PackOverlay::NONE;
    let tables = horizon_world::loot::shared_tables(&root, &overlay).unwrap();
    let modifiers = horizon_world::loot::load_global_loot_modifiers(&root, &overlay, &tables);
    let mut items = Items::for_tests(HashMap::new());
    items.set_loot_tables(tables);
    items.set_global_loot_modifiers(modifiers);
    (root, items)
}

#[test]
fn aborted_base_roll_skips_global_modifiers_and_keeps_rng() {
    let (root, items) = items_with_modifiers(
        "base-abort",
        &[
            (
                "data/minecraft/loot_table/gameplay/piglin_bartering.json",
                abort_pools(),
            ),
            (
                "data/test/loot_table/bonus.json",
                r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}"#,
            ),
            (
                "data/test/loot_modifiers/bonus.json",
                r#"{"type":"neoforge:add_table","condition":{"type":"minecraft:random_chance","chance":1.0},"table":"test:bonus"}"#,
            ),
        ],
    );
    let mut rng = LegacyRandom::new(3);
    let drops = items.loot_table("minecraft:gameplay/piglin_bartering", false, None, &mut rng);
    let ids: Vec<&str> = drops.iter().map(|s| s.item.as_ref()).collect();
    assert_eq!(ids, ["minecraft:stone"]);
    assert_eq!(rng.next_long(), LegacyRandom::new(3).next_long());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn aborted_add_table_keeps_pre_abort_stacks_and_skips_later_modifiers() {
    let (root, items) = items_with_modifiers(
        "mod-abort",
        &[
            (
                "data/minecraft/loot_table/gameplay/piglin_bartering.json",
                r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:obsidian"}]}]}"#,
            ),
            ("data/test/loot_table/partial.json", abort_pools()),
            (
                "data/test/loot_table/later.json",
                r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}"#,
            ),
            (
                "data/test/loot_modifiers/partial.json",
                r#"{"type":"neoforge:add_table","table":"test:partial","priority":1001}"#,
            ),
            (
                "data/test/loot_modifiers/later.json",
                r#"{"type":"neoforge:add_table","condition":{"type":"minecraft:random_chance","chance":1.0},"table":"test:later"}"#,
            ),
        ],
    );
    let mut rng = LegacyRandom::new(3);
    let drops = items.loot_table("minecraft:gameplay/piglin_bartering", false, None, &mut rng);
    let ids: Vec<&str> = drops.iter().map(|s| s.item.as_ref()).collect();
    assert_eq!(ids, ["minecraft:obsidian", "minecraft:stone"]);
    assert_eq!(rng.next_long(), LegacyRandom::new(3).next_long());
    let _ = std::fs::remove_dir_all(&root);
}

/// LootPool.addRandomItems floors the bonus even for negative luck. The
/// nested pool's two entries change places at luck 1, without a weight draw.
#[test]
fn named_roll_luck_reaches_nested_bonus_rolls_and_quality() {
    let items = data(vec![
        (
            "test:outer",
            json!({"pools":[{"rolls":1,"entries":[
                {"type":"minecraft:loot_table","value":"test:inner"}
            ]}]}),
        ),
        (
            "test:inner",
            json!({"pools":[{"rolls":2,"bonus_rolls":0.75,"entries":[
                {"type":"minecraft:item","name":"minecraft:flint","weight":1,"quality":-1},
                {"type":"minecraft:item","name":"minecraft:diamond","weight":0,"quality":1}
            ]}]}),
        ),
    ]);
    for (luck, name, count) in [
        (-0.5, "minecraft:flint", 1),
        (0.0, "minecraft:flint", 2),
        (2.5, "minecraft:diamond", 3),
    ] {
        let mut random = LegacyRandom::new(7);
        let drops = items
            .roll_loot_table_with(
                "test:outer",
                LootTableRoll {
                    luck,
                    ..Default::default()
                },
                &mut random,
            )
            .unwrap();
        assert_eq!(drops, vec![ItemStack::new(name, 1); count]);
        assert_eq!(random.next_long(), LegacyRandom::new(7).next_long());
    }
}

/// ExplosionCondition and ApplyExplosionDecay on Java Random(7). The first
/// float exceeds 1/2, then only draws 4, 5 and 6 survive. A present radius
/// of zero or one still consumes all nine draws, while absence consumes none.
#[test]
fn named_roll_distinguishes_absent_and_present_explosion_radius() {
    let items = data(vec![(
        "test:blast",
        json!({"pools":[
            {"rolls":1,"condition":{"type":"minecraft:survives_explosion"},
             "entries":[{"type":"minecraft:item","name":"minecraft:flint"}]},
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
             "modifier":[{"type":"minecraft:set_count","count":8},{"type":"minecraft:explosion_decay"}]}]}
        ]}),
    )]);
    for (explosion_radius, survives, sticks, next) in [
        (None, true, 8, 12_259_095),
        (Some(0.0), true, 8, 9_548_746),
        (Some(1.0), true, 8, 9_548_746),
        (Some(2.0), false, 3, 9_548_746),
    ] {
        let mut random = LegacyRandom::new(7);
        let drops = items
            .roll_loot_table_with(
                "test:blast",
                LootTableRoll {
                    explosion_radius,
                    ..Default::default()
                },
                &mut random,
            )
            .unwrap();
        let mut expected = Vec::new();
        if survives {
            expected.push(ItemStack::new("minecraft:flint", 1));
        }
        expected.push(ItemStack::new("minecraft:stick", sticks));
        assert_eq!(drops, expected);
        assert_eq!(random.next_int_bound(1 << 24).unwrap(), next);
    }
}
