//! Chest loot's functions against what vanilla 26.4.1 left in a chest with the same functions;
//! tools/test_loot_functions_parity.py runs both games over most of them.
use super::*;
use horizon_core::nbt::parse_snbt;
use serde_json::json;

const LORE: &str = "minecraft:lore";
const DATA: &str = "minecraft:custom_data";

/// What `item` becomes under `modifier`, or `None` when nothing is left.
fn rolled(name: &str, item: &str, modifier: Value) -> Option<(LootData, LootStack)> {
    let root = std::env::temp_dir().join(format!("loot-fn-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let table = json!({"type": "minecraft:chest", "pools": [{"rolls": 1, "entries": [
        {"type": "minecraft:item", "name": format!("minecraft:{item}"), "modifier": modifier}]}]});
    let sword = json!({"minecraft:max_damage": 1561, "minecraft:damage": 0, "minecraft:max_stack_size": 1, "minecraft:enchantments": {},
        "minecraft:attribute_modifiers": [{"type": "minecraft:attack_damage", "id": "minecraft:base_attack_damage",
            "amount": 6, "operation": "add_value", "slot": "mainhand"}]});
    for (path, value) in [
        ("data/minecraft/loot_table/test.json", table),
        ("data/example/item_modifier/four.json", count(4)),
        (
            "data/example/tags/item_modifier/all.json",
            json!({"values": ["example:four"]}),
        ),
        (
            "data/example/tags/trim_material/metal.json",
            json!({"values": ["minecraft:gold"]}),
        ),
        ("data/minecraft/trim_material/gold.json", json!({})),
        (
            "data/minecraft/enchantment/sharpness.json",
            json!({"supported_items": "minecraft:diamond_sword", "max_level": 1}),
        ),
        (
            "items.json",
            json!({"minecraft:diamond_sword": sword, "minecraft:diamond": {"minecraft:lore": [], "minecraft:item_name": {"translate": "d"}},
                "minecraft:firework_rocket": {"minecraft:fireworks": {"flight_duration": 1}},
                "minecraft:shulker_box": {"minecraft:container": []},
                "example:worn": {"minecraft:max_damage": 100, "minecraft:damage": 50, "minecraft:custom_data": {"a": 1}},
                "minecraft:goat_horn": {"minecraft:instrument": "minecraft:ponder_goat_horn"}}),
        ),
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value.to_string()).unwrap();
    }
    let defaults = crate::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &super::super::PackOverlay::NONE, &defaults).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let mut random = horizon_core::random::LegacyRandom::new(1);
    let drops = data.roll("minecraft:test", &mut random, 0.0, None, None);
    // The splitter has already cut the stack to its item's size.
    let total = drops.iter().map(LootStack::get_count).sum();
    let mut stack = drops.into_iter().find(|s| !s.is_empty())?;
    stack.count = total;
    Some((data, stack))
}

fn count(n: i32) -> Value {
    json!({"type": "minecraft:set_count", "count": n})
}
fn discard() -> Value {
    json!({"type": "minecraft:discard"})
}
fn set_item(item: &str) -> Value {
    json!({"type": "minecraft:set_item", "item": item})
}
fn data(tag: &str) -> Value {
    json!({"type": "minecraft:set_custom_data", "tag": tag})
}
fn lore(mode: &str, lines: Vec<&str>) -> Value {
    json!({"type": "minecraft:set_lore", "mode": mode, "lore": lines})
}
fn trim() -> Value {
    components(
        json!({"minecraft:trim": {"material": "minecraft:gold", "pattern": "minecraft:coast"}}),
    )
}
fn randomly() -> Value {
    json!({"type": "minecraft:enchant_randomly", "options": "minecraft:sharpness"})
}
fn stew(seconds: i32) -> Value {
    json!({"type": "minecraft:set_stew_effect", "effects": [{"type": "minecraft:night_vision", "duration": seconds}]})
}
fn enchant(levels: Value) -> Value {
    json!({"type": "minecraft:set_enchantments", "enchantments": levels})
}
fn components(components: Value) -> Value {
    json!({"type": "minecraft:set_components", "components": components})
}

/// A mod's item can have a damage and custom data of its own.
#[test]
fn a_function_reads_and_replaces_a_default_of_a_mods_item() {
    let half = json!({"type": "minecraft:set_damage", "damage": 0.5});
    let removed = components(json!({"!minecraft:custom_data": {}}));
    let functions = json!([set_item("example:worn"), half, removed, data("{}")]);
    let (loot, stack) = rolled("mod-defaults", "diamond", functions).unwrap();
    assert_eq!(stack.damage, 50);
    assert_eq!(loot.component(&stack, DATA), None);
}

#[test]
fn a_filter_tests_every_part_of_its_item_predicate() {
    let sharp = json!({"minecraft:sharpness": 3});
    let bundle =
        components(json!({"minecraft:bundle_contents": [{"id": "minecraft:stick", "count": 2}]}));
    let holds = |n: i32| {
        json!({"predicates": {"minecraft:bundle_contents": {"items": {"contains":
            [{"items": "minecraft:stick", "count": n}]}}}})
    };
    let damage = |bounds: Value| json!({"predicates": {"minecraft:damage": bounds}});
    let exact = |id: &str, [have, want]: [Value; 2], passes: bool| {
        let set = components(json!({id: have}));
        let want = json!({"components": {format!("minecraft:{id}"): want}});
        ("diamond", vec![set], want, passes)
    };
    let inner = |id: &str, a: &str, b: &str| {
        [a, b].map(|value| json!([{"id": "stick", "components": {id: value}}]))
    };
    let star = json!({"shape": "star", "colors": [255], "has_trail": false});
    let rocket = |want: Value, passes: bool| {
        let set = json!({"type": "minecraft:set_fireworks", "flight_duration": 200,
            "explosions": [{"shape": "star", "colors": [255]}]});
        let want = json!({"components": {"minecraft:fireworks": want}});
        ("firework_rocket", vec![set], want, passes)
    };
    let cases = [
        (
            "diamond_sword",
            vec![],
            damage(json!({"damage": {"min": 1}})),
            false,
        ),
        (
            "diamond_sword",
            vec![json!({"type": "minecraft:set_damage", "damage": 0.5})],
            damage(json!({"durability": {"max": 800}})),
            true,
        ),
        ("stick", vec![], damage(json!({})), false),
        (
            "diamond",
            vec![],
            json!({"components": {"minecraft:max_stack_size": 5}}),
            false,
        ),
        (
            "diamond_sword",
            vec![],
            json!({"components": {"minecraft:max_stack_size": 1}}),
            true,
        ),
        (
            "diamond_sword",
            vec![],
            json!({"predicates": {"minecraft:max_damage": {}}}),
            true,
        ),
        (
            "stick",
            vec![],
            json!({"predicates": {"minecraft:max_damage": {}}}),
            false,
        ),
        ("diamond", vec![], json!({"items": "diamond"}), true),
        (
            "diamond",
            vec![lore("replace_all", vec!["a"])],
            json!({"components": {"minecraft:lore": [{"text": "a"}]}}),
            true,
        ),
        ("bundle", vec![bundle.clone()], holds(2), true),
        ("bundle", vec![bundle], holds(3), false),
        (
            "potion",
            vec![json!({"type": "minecraft:set_potion", "id": "minecraft:swiftness"})],
            json!({"predicates": {"minecraft:potion_contents":
                {"effects": {"contains": [{"minecraft:speed": {}}]}}}}),
            true,
        ),
        // A book's enchantments are stored ones.
        (
            "book",
            vec![enchant(sharp.clone())],
            json!({"predicates": {"minecraft:enchantments": [{"enchantments": "minecraft:sharpness"}]}}),
            false,
        ),
        (
            "book",
            vec![enchant(sharp)],
            json!({"predicates": {"minecraft:stored_enchantments": [{"enchantments": "minecraft:sharpness"}]}}),
            true,
        ),
        // Exact custom data compares number types: the JSON 1 is a byte.
        (
            "stick",
            vec![data("{a:1}")],
            json!({"components": {"minecraft:custom_data": "{a:1}"}}),
            true,
        ),
        (
            "stick",
            vec![data("{a:1}")],
            json!({"components": {"minecraft:custom_data": {"a": 1}}}),
            false,
        ),
        (
            "iron_helmet",
            vec![trim()],
            json!({"predicates": {"minecraft:trim": {"material": "#example:metal"}}}),
            true,
        ),
        (
            "iron_helmet",
            vec![trim()],
            json!({"predicates": {"minecraft:trim": {"material": "#example:none"}}}),
            false,
        ),
        // What the codecs fill in.
        (
            "iron_helmet",
            vec![trim()],
            json!({"components": {"minecraft:trim": {"material": "gold", "pattern": "coast"}}}),
            true,
        ),
        (
            "goat_horn",
            vec![
                json!({"type": "minecraft:set_instrument", "options": "minecraft:sing_goat_horn"}),
            ],
            json!({"components": {"minecraft:instrument": "sing_goat_horn"}}),
            true,
        ),
        (
            "bundle",
            vec![components(
                json!({"minecraft:bundle_contents": [{"id": "minecraft:stick", "count": 1}]}),
            )],
            json!({"components": {"minecraft:bundle_contents": [{"id": "stick"}]}}),
            true,
        ),
        (
            "diamond_sword",
            vec![enchant(json!({"minecraft:sharpness": 3}))],
            json!({"components": {"minecraft:enchantments": {"sharpness": 3}}}),
            true,
        ),
        (
            "potion",
            vec![json!({"type": "minecraft:set_potion", "id": "minecraft:swiftness"})],
            json!({"components": {"minecraft:potion_contents": "swiftness"}}),
            true,
        ),
        (
            "suspicious_stew",
            vec![stew(8)],
            json!({"components": {"minecraft:suspicious_stew_effects": [{"id": "night_vision"}]}}),
            true,
        ),
        (
            "suspicious_stew",
            vec![stew(9)],
            json!({"components": {"minecraft:suspicious_stew_effects": [{"id": "night_vision"}]}}),
            false,
        ),
        ("diamond", vec![count(3)], json!({"count": 3.0}), true),
        (
            "diamond",
            vec![count(3)],
            json!({"count": {"min": 4.0}}),
            false,
        ),
        // `Codec.STRING` and raw NBT keep a bare name; an id has the default namespace.
        exact(
            "custom_model_data",
            [
                json!({"strings": ["a"]}),
                json!({"strings": ["minecraft:a"]}),
            ],
            false,
        ),
        exact(
            "entity_data",
            [
                json!({"id": "pig", "Tags": ["a"]}),
                json!({"id": "minecraft:pig", "Tags": ["minecraft:a"]}),
            ],
            false,
        ),
        exact(
            "entity_data",
            [
                json!({"id": "pig", "Tags": ["a"]}),
                json!({"id": "minecraft:pig", "Tags": ["a"]}),
            ],
            true,
        ),
        exact(
            "potion_contents",
            [
                json!({"potion": "healing", "custom_name": "a"}),
                json!({"potion": "minecraft:healing", "custom_name": "a"}),
            ],
            true,
        ),
        exact(
            "potion_contents",
            [
                json!({"custom_name": "a"}),
                json!({"custom_name": "minecraft:a"}),
            ],
            false,
        ),
        exact(
            "bundle_contents",
            inner("custom_name", "a", "minecraft:a"),
            false,
        ),
        exact(
            "bundle_contents",
            inner("item_model", "a", "minecraft:a"),
            true,
        ),
        exact(
            "tooltip_display",
            [
                json!({"hidden_components": ["lore", "trim"]}),
                json!({"hidden_components": ["minecraft:trim", "lore"]}),
            ],
            true,
        ),
        exact(
            "container_loot",
            [
                json!({"loot_table": "a", "seed": 9007199254740993_i64}),
                json!({"loot_table": "a", "seed": 9007199254740992_i64}),
            ],
            false,
        ),
        rocket(json!({"flight_duration": 200, "explosions": [star]}), true),
        rocket(json!({"flight_duration": 200}), false),
        // An empty stack is air and has no count.
        (
            "diamond",
            vec![count(0)],
            json!({"items": "minecraft:diamond"}),
            false,
        ),
        (
            "diamond",
            vec![count(-3)],
            json!({"items": "minecraft:air", "count": 0}),
            true,
        ),
        // `Codec.FLOAT` reads 32 bits, an attribute's amount has 64.
        exact(
            "custom_model_data",
            [json!({"floats": [0.1]}), json!({"floats": [0.10000000149]})],
            true,
        ),
        exact(
            "custom_model_data",
            [json!({"floats": [0.1]}), json!({"floats": [0.1001]})],
            false,
        ),
        exact(
            "attribute_modifiers",
            [
                json!([{"type": "armor", "id": "a:b", "operation": "add_value", "amount": 0.5}]),
                json!([{"type": "armor", "id": "a:b", "operation": "add_value", "amount": 0.5000000001}]),
            ],
            false,
        ),
        // An override's text is no id.
        exact(
            "attribute_modifiers",
            ["x", "minecraft:x"].map(|text| {
                json!([{"type": "armor", "id": "a:b", "operation": "add_value", "amount": 1,
                    "display": {"type": "override", "value": text}}])
            }),
            false,
        ),
        exact(
            "pot_decorations",
            [
                json!({"back": {"id": "brick"}}),
                json!({"back": {"id": "minecraft:brick", "count": 1, "components": {}}}),
            ],
            true,
        ),
        exact(
            "pot_decorations",
            [json!({"back": "brick"}), json!({"back": "minecraft:brick"})],
            true,
        ),
        exact(
            "bundle_contents",
            [json!(["stick"]), json!([{"id": "stick"}])],
            true,
        ),
        exact(
            "custom_model_data",
            [json!({"floats": [16777216]}), json!({"floats": [16777217]})],
            true,
        ),
        // `Codec.INT` cuts the decimals off where a float would round up.
        exact(
            "food",
            [
                json!({"nutrition": 4, "saturation": 1}),
                json!({"nutrition": 3.99999999, "saturation": 1}),
            ],
            false,
        ),
        exact(
            "food",
            [
                json!({"nutrition": 3, "saturation": 1}),
                json!({"nutrition": 3.99999999, "saturation": 1}),
            ],
            true,
        ),
        // A field at its codec's default is the same as no field.
        exact(
            "tooltip_display",
            [
                json!({}),
                json!({"hide_tooltip": false, "split_lines": true}),
            ],
            true,
        ),
        exact(
            "tooltip_display",
            [json!({}), json!({"split_lines": false})],
            false,
        ),
        exact(
            "custom_model_data",
            [
                json!({"strings": ["a"]}),
                json!({"strings": ["a"], "flags": []}),
            ],
            true,
        ),
        exact(
            "custom_model_data",
            [
                json!({"strings": ["a"]}),
                json!({"strings": ["a"], "flags": [false]}),
            ],
            false,
        ),
        exact(
            "custom_model_data",
            [json!({"colors": [[1, 0, 0]]}), json!({"colors": [-65536]})],
            true,
        ),
        exact(
            "potion_contents",
            [
                json!({"potion": "healing"}),
                json!({"potion": "healing", "custom_effects": []}),
            ],
            true,
        ),
        exact(
            "potion_contents",
            [
                json!({"potion": "healing"}),
                json!({"potion": "healing", "custom_color": 0}),
            ],
            false,
        ),
        // An effect's icon shows with its particles.
        exact(
            "potion_contents",
            [
                json!({"custom_effects": [{"id": "speed", "show_particles": false}]}),
                json!({"custom_effects": [{"id": "speed", "duration": 0, "show_particles": false, "show_icon": false}]}),
            ],
            true,
        ),
        exact(
            "potion_contents",
            [
                json!({"custom_effects": [{"id": "speed", "show_particles": false}]}),
                json!({"custom_effects": [{"id": "speed", "duration": 0, "show_particles": false, "show_icon": true}]}),
            ],
            false,
        ),
    ];
    for (i, (item, mut modifier, filter, passes)) in cases.into_iter().enumerate() {
        modifier.push(json!({"type": "minecraft:filtered", "item_filter": filter,
            "on_pass": count(6), "on_fail": count(7)}));
        let (_, stack) = rolled(&format!("filter-{i}"), item, json!(modifier)).unwrap();
        assert_eq!(stack.count, if passes { 6 } else { 7 }, "{item} {filter}");
    }
}

#[test]
fn functions_leave_the_stack_vanilla_leaves() {
    let sharp = |n: i32| json!({"minecraft:sharpness": n});
    let mending = || enchant(json!({"minecraft:mending": 1}));
    let stored = "minecraft:stored_enchantments";
    let own = "minecraft:enchantments";
    let full: Vec<&str> = vec!["a"; 256];
    let full_snbt = format!("[{}]", vec!["\"a\""; 256].join(","));
    // (item, modifier, item left, count, its components: "" for none)
    type Case<'a> = (&'a str, Value, &'a str, i32, Vec<(&'a str, &'a str)>);
    let left: Vec<Case> = vec![
        (
            "diamond",
            json!([data("{a:1,b:1L,c:[I;1]}")]),
            "diamond",
            1,
            vec![(DATA, "{a:1,b:1L,c:[I;1]}")],
        ),
        (
            "diamond",
            json!([data("{n:{a:1}}"), data("{n:{b:2s}}")]),
            "diamond",
            1,
            vec![(DATA, "{n:{a:1,b:2s}}")],
        ),
        (
            "diamond",
            json!([data("{}")]),
            "diamond",
            1,
            vec![(DATA, "")],
        ),
        (
            "diamond",
            json!([lore("replace_all", full), lore("append", vec!["b"])]),
            "diamond",
            1,
            vec![(LORE, &full_snbt)],
        ),
        (
            "diamond",
            json!([set_item("emerald")]),
            "emerald",
            1,
            vec![],
        ),
        (
            "diamond",
            json!({"type": "minecraft:sequence", "functions": "#example:all"}),
            "diamond",
            4,
            vec![],
        ),
        (
            "diamond",
            json!({"type": "minecraft:sequence", "functions": "example:four"}),
            "diamond",
            4,
            vec![],
        ),
        (
            "diamond",
            json!({"type": "minecraft:sequence", "functions": count(6)}),
            "diamond",
            6,
            vec![],
        ),
        ("diamond", json!("#example:all"), "diamond", 4, vec![]),
        (
            "book",
            json!({"type": "minecraft:set_enchantments"}),
            "enchanted_book",
            1,
            vec![(stored, "")],
        ),
        // Enchanting never lowers a level, and makes a new stack of a book.
        (
            "diamond_sword",
            json!([enchant(sharp(200)), randomly()]),
            "diamond_sword",
            1,
            vec![(own, "{\"minecraft:sharpness\":200}")],
        ),
        (
            "book",
            json!([count(3), lore("replace_all", vec!["a"]), randomly()]),
            "enchanted_book",
            1,
            vec![(stored, "{\"minecraft:sharpness\":1}"), (LORE, "")],
        ),
        // A later write replaces a removal.
        (
            "diamond_sword",
            json!([
                components(json!({"!enchantments": {}})),
                components(json!({"enchantments": sharp(1)})),
                mending(),
                enchant(json!({"minecraft:unbreaking": 1}))
            ]),
            "diamond_sword",
            1,
            vec![(
                own,
                "{\"minecraft:sharpness\":1,\"minecraft:mending\":1,\"minecraft:unbreaking\":1}",
            )],
        ),
        // Each enchantment component keeps its own levels when the item changes.
        (
            "diamond_sword",
            json!([
                enchant(json!({"sharpness": 3})),
                set_item("enchanted_book"),
                mending()
            ]),
            "enchanted_book",
            1,
            vec![
                (own, "{\"minecraft:sharpness\":3}"),
                (stored, "{\"minecraft:mending\":1}"),
            ],
        ),
        (
            "book",
            json!([enchant(sharp(3)), set_item("diamond_sword"), mending()]),
            "diamond_sword",
            1,
            vec![
                (stored, "{\"minecraft:sharpness\":3}"),
                (own, "{\"minecraft:mending\":1}"),
            ],
        ),
        (
            "diamond_sword",
            json!([components(json!({own: sharp(1)})), mending()]),
            "diamond_sword",
            1,
            vec![(own, "{\"minecraft:sharpness\":1,\"minecraft:mending\":1}")],
        ),
        (
            "diamond_sword",
            json!([
                components(json!({"!minecraft:enchantments": {}})),
                mending()
            ]),
            "diamond_sword",
            1,
            vec![(own, "")],
        ),
        // A write to an empty stack stays; an earlier value isn't read, nor an enchantment set.
        (
            "diamond",
            json!([
                lore("replace_all", vec!["a"]),
                count(0),
                lore("append", vec!["b"]),
                count(1)
            ]),
            "diamond",
            1,
            vec![(LORE, "[\"b\"]")],
        ),
        (
            "diamond",
            json!([data("{a:1}"), count(0), data("{b:1}"), count(1)]),
            "diamond",
            1,
            vec![(DATA, "{b:1}")],
        ),
        (
            "book",
            json!([count(0), enchant(sharp(3)), count(1)]),
            "book",
            1,
            vec![(own, ""), (stored, "")],
        ),
        (
            "diamond_sword",
            json!([count(0), {"type": "minecraft:set_damage", "damage": 0.5}, count(1)]),
            "diamond_sword",
            1,
            vec![("minecraft:damage", "0b")],
        ),
        (
            "suspicious_stew",
            json!([{"type": "minecraft:set_stew_effect", "effects": [{"type": "saturation", "duration": 5}]}]),
            "suspicious_stew",
            1,
            vec![(
                "minecraft:suspicious_stew_effects",
                "[{id:\"minecraft:saturation\",duration:5}]",
            )],
        ),
        // An empty stack has no components, so the old color and name are gone.
        (
            "potion",
            json!([
                components(json!({"potion_contents": {"custom_color": 255, "custom_name": "a"}})),
                count(0),
                {"type": "minecraft:set_potion", "id": "swiftness"},
                count(1)
            ]),
            "potion",
            1,
            vec![(
                "minecraft:potion_contents",
                "{potion:\"minecraft:swiftness\"}",
            )],
        ),
    ];
    for (i, (item, modifier, left, count, components)) in left.into_iter().enumerate() {
        let text = modifier.to_string();
        let (data, stack) = rolled(&format!("left-{i}"), item, modifier).unwrap();
        assert_eq!(
            (&*stack.item, stack.count),
            (&*format!("minecraft:{left}"), count),
            "{text}"
        );
        for (id, want) in components {
            let want = (!want.is_empty()).then(|| parse_snbt(want).unwrap().0);
            assert_eq!(data.component(&stack, id), want, "{id} {text}");
        }
    }
    for (i, modifier) in [
        json!([discard(), count(3)]),
        json!([discard(), set_item("minecraft:stick"), count(3)]),
        json!([count(0), set_item("minecraft:stick"), count(3)]),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(rolled(&format!("gone-{i}"), "diamond", modifier).is_none());
    }
}

#[test]
fn an_items_default_instrument_is_no_patch() {
    let horn = |before: Value, options: &str| {
        let set = json!({"type": "minecraft:set_instrument", "options": options});
        let (_, stack) = rolled(
            &format!("horn-{options}"),
            "goat_horn",
            json!([before, set]),
        )
        .unwrap();
        stack.components
    };
    let removed = components(json!({"!minecraft:instrument": {}}));
    assert_eq!(horn(count(1), "ponder_goat_horn"), []);
    assert_eq!(horn(removed, "ponder_goat_horn"), []);
    let sing = Some(Tag::String("minecraft:sing_goat_horn".into()));
    assert_eq!(
        horn(count(1), "sing_goat_horn"),
        [("minecraft:instrument".to_owned(), sing)]
    );
}

/// `PatchedDataComponentMap.remove` on a map still waiting for its search.
#[test]
fn a_removed_map_id_ends_the_map_search() {
    let (data, _) = rolled("map", "diamond", json!([])).unwrap();
    let mut stack = LootStack::new("minecraft:map");
    stack.map = true;
    stack.exploration = Some(Box::new(crate::loot::ExplorationMap::from_json(&json!({}))));
    data.remove_component(&mut stack, "minecraft:map_id");
    assert!(data.component(&stack, "minecraft:map_id").is_none() && stack.exploration.is_none());
}

/// `PatchedDataComponentMap.fromPatch`, which reads a saved stack and gives another item its
/// patch: what the item's defaults make redundant is dropped.
#[test]
fn a_new_item_drops_the_patches_it_makes_redundant() {
    let modify = |modifier: Value| json!({"type": "minecraft:modify_contents", "component": "minecraft:container", "modifier": modifier});
    let held = |components: Value| json!({"container": [{"slot": 0, "item": {"id": "diamond_sword", "components": components}}]});
    let name = json!({"type": "minecraft:set_name", "name": "hi"});
    let damage = |damage: f32| json!({"type": "minecraft:set_damage", "damage": damage});
    let stick = json!({"container": [{"slot": 0, "item": {"id": "stick",
        "components": {"max_damage": 100, "damage": 50}}}]});
    let slot = |item: &str, components: &str| {
        format!("[{{slot:0,item:{{id:\"minecraft:{item}\",components:{{{components}}}}}}}]")
    };
    // (item, modifier, component, its value: "" for no patch)
    let cases = [
        (
            "diamond",
            json!([
                components(json!({"max_stack_size": 1})),
                set_item("minecraft:diamond_sword")
            ]),
            "max_stack_size",
            String::new(),
        ),
        (
            "diamond_sword",
            json!([
                components(json!({"!max_damage": {}})),
                set_item("minecraft:diamond")
            ]),
            "max_damage",
            String::new(),
        ),
        (
            "diamond",
            json!({"type": "minecraft:set_name", "target": "item_name", "name": {"translate": "d"}}),
            "item_name",
            String::new(),
        ),
        (
            "shulker_box",
            json!([
                components(held(json!({"max_stack_size": 1, "!lore": {}}))),
                modify(name.clone())
            ]),
            "container",
            slot("diamond_sword", "\"minecraft:custom_name\":\"hi\""),
        ),
        // A damage of 0 the item has no default for stays, so it can be damaged again.
        (
            "shulker_box",
            json!([components(stick), modify(damage(1.0)), modify(damage(0.5))]),
            "container",
            slot(
                "stick",
                "\"minecraft:max_damage\":100,\"minecraft:damage\":50",
            ),
        ),
        (
            "shulker_box",
            json!([
                components(held(
                    json!({"ominous_bottle_amplifier": 0, "suspicious_stew_effects": []})
                )),
                modify(name)
            ]),
            "container",
            slot(
                "diamond_sword",
                "\"minecraft:ominous_bottle_amplifier\":0,\"minecraft:suspicious_stew_effects\":[],\"minecraft:custom_name\":\"hi\"",
            ),
        ),
    ];
    for (i, (item, modifier, id, want)) in cases.into_iter().enumerate() {
        let text = modifier.to_string();
        let (data, stack) = rolled(&format!("redundant-{i}"), item, modifier).unwrap();
        if want.is_empty() {
            assert!(
                stack.components.is_empty() && stack.names.is_empty(),
                "{stack:?} {text}"
            );
        } else {
            let have = data.component(&stack, &format!("minecraft:{id}")).unwrap();
            let want = parse_snbt(&want).unwrap().0;
            assert!(same_value(&have, &want, false), "{have:?} {text}");
        }
    }
}

/// `PatchedDataComponentMap.set`: a function's value replaces an earlier patch or removal, and
/// one equal to the item's default is no patch.
#[test]
fn a_function_replaces_earlier_patches_of_its_component() {
    let function = |kind: &str, mut fields: Value| {
        fields["type"] = json!(format!("minecraft:{kind}"));
        fields
    };
    let removed = |id: &str| components(json!({format!("!minecraft:{id}"): {}}));
    let damage = |add: bool, damage: f32| {
        let before = components(json!({"minecraft:damage": 1000}));
        json!([
            before,
            function("set_damage", json!({"damage": damage, "add": add}))
        ])
    };
    let attributes = |replace: bool| {
        let row = json!({"id": "example:x", "attribute": "attack_damage", "amount": 3, "operation": "add_value", "slot": "hand"});
        let set = json!({"modifiers": [row], "replace": replace});
        json!([
            removed("attribute_modifiers"),
            function("set_attributes", set)
        ])
    };
    let row = "[{type:\"minecraft:attack_damage\",id:\"example:x\",amount:3.0d,operation:\"add_value\",slot:\"hand\"}]";
    let contents = |entry: Value| {
        function(
            "set_contents",
            json!({"component": "minecraft:container", "entries": [entry]}),
        )
    };
    let stick = json!({"type": "minecraft:item", "name": "minecraft:stick"});
    let swift = || function("set_potion", json!({"id": "swiftness"}));
    // (item, modifier, component, its patch: "" for none)
    let cases = [
        (
            "diamond_sword",
            attributes(true),
            "attribute_modifiers",
            row,
        ),
        (
            "diamond_sword",
            attributes(false),
            "attribute_modifiers",
            row,
        ),
        (
            "diamond_sword",
            json!(function(
                "set_attributes",
                json!({"modifiers": [], "replace": false})
            )),
            "attribute_modifiers",
            "",
        ),
        ("diamond_sword", damage(true, 0.5), "damage", "219"),
        ("diamond_sword", damage(false, 1.0), "damage", ""),
        (
            "diamond_sword",
            json!([
                function("set_damage", json!({"damage": 0.5})),
                components(json!({"damage": 0}))
            ]),
            "damage",
            "",
        ),
        (
            "firework_rocket",
            json!(function(
                "set_fireworks",
                json!({"explosions": [{"shape": "star"}]})
            )),
            "fireworks",
            "{explosions:[{shape:\"star\"}],flight_duration:1b}",
        ),
        (
            "firework_rocket",
            json!([
                components(json!({"fireworks": {"flight_duration": 200}})),
                function("set_fireworks", json!({"explosions": [{"shape": "star"}]}))
            ]),
            "fireworks",
            "{explosions:[{shape:\"star\"}],flight_duration:-56b}",
        ),
        (
            "firework_rocket",
            json!(function("set_fireworks", json!({"flight_duration": 1}))),
            "fireworks",
            "",
        ),
        (
            "potion",
            json!([
                components(json!({"potion_contents": {"potion": "healing", "custom_color": 5}})),
                swift()
            ]),
            "potion_contents",
            "{potion:\"minecraft:swiftness\",custom_color:5b}",
        ),
        (
            "potion",
            json!([removed("potion_contents"), swift()]),
            "potion_contents",
            "{potion:\"minecraft:swiftness\"}",
        ),
        (
            "ominous_bottle",
            json!([
                components(json!({"ominous_bottle_amplifier": 3})),
                function("set_ominous_bottle_amplifier", json!({"amplifier": 1}))
            ]),
            "ominous_bottle_amplifier",
            "1",
        ),
        (
            "suspicious_stew",
            json!([
                components(json!({"suspicious_stew_effects": [{"id": "speed"}]})),
                stew(5)
            ]),
            "suspicious_stew_effects",
            "[{id:\"minecraft:speed\",duration:160},{id:\"minecraft:night_vision\",duration:100}]",
        ),
        (
            "shulker_box",
            json!([removed("container"), contents(stick)]),
            "container",
            "[{slot:0,item:{id:\"minecraft:stick\"}}]",
        ),
        (
            "shulker_box",
            contents(json!({"type": "minecraft:empty"})),
            "container",
            "",
        ),
    ];
    let removals = [
        (enchant(json!({"minecraft:sharpness": 3})), "enchantments"),
        (function("set_damage", json!({"damage": 0.5})), "damage"),
        (data("{a:1}"), "custom_data"),
        (function("set_name", json!({"name": "hi"})), "custom_name"),
        (components(json!({"max_damage": 5})), "max_damage"),
    ];
    for (i, (set, id)) in removals.into_iter().enumerate() {
        let (data, stack) = rolled(
            &format!("removed-{i}"),
            "diamond_sword",
            json!([set, removed(id)]),
        )
        .unwrap();
        let id = format!("minecraft:{id}");
        let kept = data.default_component(&stack.item, &id).is_some();
        assert_eq!(data.component(&stack, &id), None, "{id}");
        let removal = (format!("!{id}"), Some(Tag::Compound(Compound::default())));
        assert_eq!(stack.components, if kept { vec![removal] } else { vec![] });
        assert!(stack.names.is_empty() && stack.enchantments.is_empty() && stack.damage == 0);
    }
    for (i, (item, modifier, id, want)) in cases.into_iter().enumerate() {
        let text = modifier.to_string();
        let (data, stack) = rolled(&format!("over-{i}"), item, modifier).unwrap();
        let id = format!("minecraft:{id}");
        if want.is_empty() {
            assert_eq!(stack.components, [], "{text}");
            assert_eq!(
                data.component(&stack, &id),
                data.default_component(&stack.item, &id),
                "{text}"
            );
        } else {
            let have = data.component(&stack, &id).unwrap();
            let want = parse_snbt(want).unwrap().0;
            assert!(same_value(&have, &want, false), "{have:?} {text}");
            assert!(stack.components.len() < 2, "{:?} {text}", stack.components);
        }
    }
    // The item goes on being damageable when only its patches make it so.
    let patched = components(json!({"max_damage": 100, "damage": 50}));
    let repaired = function("set_damage", json!({"damage": 1.0}));
    let (data, stack) = rolled("over-zero", "stick", json!([patched, repaired])).unwrap();
    assert_eq!(
        data.component(&stack, "minecraft:damage"),
        Some(Tag::Int(0))
    );
    // Ids inside a container get their namespaces too.
    let inner = json!({"id": "diamond_sword", "components": {"damage": 5}});
    let held = components(json!({"container": [{"slot": 0, "item": inner}]}));
    let half = function("set_damage", json!({"damage": 0.5}));
    let modify = function(
        "modify_contents",
        json!({"component": "container", "modifier": half}),
    );
    let (data, stack) = rolled("over-inner", "shulker_box", json!([held, modify])).unwrap();
    let want =
        "[{slot:0,item:{id:\"minecraft:diamond_sword\",components:{\"minecraft:damage\":780}}}]";
    let want = parse_snbt(want).unwrap().0;
    assert_eq!(data.component(&stack, "minecraft:container"), Some(want));
    let name = function("set_name", json!({"name": "hi"}));
    let (_, stack) = rolled(
        "over-name",
        "diamond",
        json!([removed("custom_name"), name]),
    )
    .unwrap();
    assert_eq!(
        (stack.components.len(), &*stack.names[0].0),
        (0, "minecraft:custom_name")
    );
}
