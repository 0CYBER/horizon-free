use super::*;
use serde_json::json;

/// A pack's `filter` hides the game's own advancements: a pack blocking
/// `advancement/` takes the vanilla tree away.
#[test]
fn a_pack_filter_hides_the_games_advancements() {
    let data =
        std::env::temp_dir().join(format!("horizon-advancement-filter-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(data.join("minecraft/advancement/story")).unwrap();
    let plain = json!({"criteria":{"never":{"trigger":"minecraft:impossible"}}});
    std::fs::write(
        data.join("minecraft/advancement/story/root.json"),
        plain.to_string(),
    )
    .unwrap();
    let filter = horizon_world::pack_filter::PackFilter::from_meta(
        "file/test",
        &json!({"filter":{"block":[{"namespace":"minecraft","path":"advancement/.*"}]}}),
    )
    .unwrap();
    let hidden = [filter];
    let overlay = horizon_world::loot::PackOverlay {
        hidden: &hidden,
        ..horizon_world::loot::PackOverlay::NONE
    };
    assert!(
        Tree::shared(&data, &overlay)
            .get("minecraft:story/root")
            .is_none()
    );
    assert!(
        Tree::shared(&data, &horizon_world::loot::PackOverlay::NONE)
            .get("minecraft:story/root")
            .is_some()
    );
    std::fs::remove_dir_all(data).unwrap();
}
/// `SlotsPredicate.matches`: a range matches when one of its slots holds
/// a stack the `ItemPredicate` accepts, including its components.
#[test]
fn slots_predicate_matches_an_item_in_a_range() {
    let mut view = mob("minecraft:zombie");
    view.slots.insert(
        98,
        ItemView {
            id: "minecraft:diamond_sword".into(),
            count: 1,
            damage: 5,
            ..Default::default()
        },
    );
    let ask = |v: Value| entity(&v, &view, &Flat, [0.0; 3]);
    assert!(ask(json!({"minecraft:slots": {
        "weapon.mainhand": {"items": "minecraft:diamond_sword"}
    }})));
    assert!(ask(json!({"minecraft:slots": {
        "weapon.mainhand": {
            "items": "minecraft:diamond_sword",
            "components": {"minecraft:damage": 5}
        }
    }})));
    assert!(!ask(json!({"minecraft:slots": {
        "weapon.mainhand": {"components": {"minecraft:damage": 4}}
    }})));
    assert!(!ask(json!({"minecraft:slots": {
        "weapon.mainhand": {"items": "minecraft:iron_sword"}
    }})));
    // `weapon.*` checks the main hand and the off hand; one match is enough.
    assert!(ask(json!({"minecraft:slots": {
        "weapon.*": {"items": "minecraft:diamond_sword"}
    }})));
}
/// A range the view cannot supply fails instead of matching an invented
/// stack; a real empty slot still takes an empty predicate.
#[test]
fn slots_predicate_fails_for_a_missing_slot() {
    let missing = mob("minecraft:zombie");
    assert!(!entity(
        &json!({"minecraft:slots": {"weapon.mainhand": {}}}),
        &missing,
        &Flat,
        [0.0; 3]
    ));
    let mut empty = mob("minecraft:zombie");
    empty.slots.insert(
        98,
        ItemView {
            id: "minecraft:air".into(),
            ..Default::default()
        },
    );
    assert!(entity(
        &json!({"minecraft:slots": {"weapon.mainhand": {}}}),
        &empty,
        &Flat,
        [0.0; 3]
    ));
    assert!(!entity(
        &json!({"minecraft:slots": {
            "weapon.mainhand": {"items": "minecraft:diamond_sword"}
        }}),
        &empty,
        &Flat,
        [0.0; 3]
    ));
    assert!(!entity(
        &json!({"minecraft:slots": {"not.a.range": {}}}),
        &empty,
        &Flat,
        [0.0; 3]
    ));
}
/// `SlotRanges` selects the player inventory slots vanilla numbers:
/// hotbar 0..9, inventory 9..36, container 0..54, the cursor 499 and the
/// 2x2 crafting grid 500..504.
#[test]
fn player_slot_ranges_select_inventory_slots() {
    assert_eq!(slot_range_ids("hotbar.*"), Some((0..9).collect()));
    assert_eq!(slot_range_ids("hotbar.2"), Some(vec![2]));
    assert_eq!(slot_range_ids("inventory.*"), Some((9..36).collect()));
    assert_eq!(slot_range_ids("inventory.0"), Some(vec![9]));
    assert_eq!(slot_range_ids("container.*"), Some((0..54).collect()));
    assert_eq!(slot_range_ids("player.cursor"), Some(vec![499]));
    assert_eq!(
        slot_range_ids("player.crafting.*"),
        Some((500..504).collect())
    );
    assert_eq!(slot_range_ids("armor.head"), Some(vec![103]));
    assert_eq!(slot_range_ids("weapon.offhand"), Some(vec![99]));
    assert_eq!(slot_range_ids("enderchest.26"), Some(vec![226]));
    assert_eq!(slot_range_ids("enderchest.27"), None);
    assert_eq!(slot_range_ids("container.54"), None);
    assert_eq!(slot_range_ids("weapon.mainhand.1"), None);

    let mut slots = BTreeMap::new();
    slots.insert(
        9,
        ItemView {
            id: "minecraft:diamond".into(),
            count: 1,
            ..Default::default()
        },
    );
    let view = EntityView {
        kind: "minecraft:player".into(),
        slots,
        ..Default::default()
    };
    let ask = |v: Value| entity(&v, &view, &Flat, [0.0; 3]);
    assert!(ask(json!({"minecraft:slots": {
        "inventory.0": {"items": "minecraft:diamond"}
    }})));
    assert!(!ask(json!({"minecraft:slots": {
        "hotbar.0": {"items": "minecraft:diamond"}
    }})));
}
#[test]
fn conditional_advancements_select_before_filtering_and_cache_by_inventory() {
    let data = std::env::temp_dir().join(format!(
        "horizon-advancement-conditions-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(data.join("demo/advancement")).unwrap();
    let plain = json!({"criteria":{"never":{"trigger":"minecraft:impossible"}}});
    let mut conditional = plain.clone();
    conditional["neoforge:conditions"] = json!([{"type":"neoforge:mod_loaded","modid":"provider"}]);
    std::fs::write(
        data.join("demo/advancement/entry.json"),
        conditional.to_string(),
    )
    .unwrap();
    let enabled = horizon_world::conditions::LoadConditions::new(["provider"]);
    let off = Tree::shared(&data, &horizon_world::loot::PackOverlay::NONE);
    let on_overlay = horizon_world::loot::PackOverlay {
        conditions: &enabled,
        ..horizon_world::loot::PackOverlay::NONE
    };
    let on = Tree::shared(&data, &on_overlay);
    assert!(off.get("demo:entry").is_none());
    assert!(on.get("demo:entry").is_some());
    assert!(!Arc::ptr_eq(&off, &on));
    assert!(Arc::ptr_eq(&on, &Tree::shared(&data, &on_overlay)));
    let files = [(
        "advancement/demo:entry".into(),
        vec![
            plain.to_string().into_bytes(),
            json!({"neoforge:conditions":[{"type":"unsupported"}]})
                .to_string()
                .into_bytes(),
        ],
    )];
    let overridden = Tree::shared(
        &data,
        &horizon_world::loot::PackOverlay {
            files: &files,
            ..on_overlay
        },
    );
    assert!(overridden.get("demo:entry").is_none());
    std::fs::remove_dir_all(data).unwrap();
}

/// NeoForge judges `tag_empty` and `item_exists` for an advancement as for the
/// recipe it unlocks. A world pack that fills the item tag gets its own answer,
/// not the shared tree's.
#[test]
fn an_advancements_load_conditions_ask_the_worlds_items() {
    let root =
        std::env::temp_dir().join(format!("horizon-advancement-items-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |path: &str, value: serde_json::Value| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value.to_string()).unwrap();
    };
    write("items.json", json!({"minecraft:string": {}}));
    write(
        "data/minecraft/tags/item/cords.json",
        json!({"values": ["minecraft:string"]}),
    );
    let filled =
        |tag: &str| json!({"type":"neoforge:not","value":{"type":"neoforge:tag_empty","tag":tag}});
    for (name, condition) in [
        ("cords", filled("minecraft:cords")),
        ("beads", filled("demo:beads")),
        (
            "string",
            json!({"type":"neoforge:item_exists","item":"minecraft:string"}),
        ),
        (
            "bead",
            json!({"type":"neoforge:item_exists","item":"demo:bead"}),
        ),
    ] {
        write(
            &format!("data/demo/advancement/{name}.json"),
            json!({"criteria":{"never":{"trigger":"minecraft:impossible"}},
                "neoforge:conditions":[condition]}),
        );
    }
    let data = root.join("data");
    let loaded = |tree: &Tree| {
        let mut ids: Vec<_> = tree.list.iter().map(|a| a.id.clone()).collect();
        ids.sort();
        ids
    };
    let plain = horizon_world::loot::PackOverlay::NONE;
    let files = [(
        "tags/demo:item/beads".into(),
        vec![
            json!({"values": ["minecraft:string"]})
                .to_string()
                .into_bytes(),
        ],
    )];
    let pack = horizon_world::loot::PackOverlay {
        files: &files,
        ..plain
    };
    // The pack's world first: its answer must not become the shared one.
    let packed = Tree::shared(&data, &pack);
    assert_eq!(loaded(&packed), ["demo:beads", "demo:cords", "demo:string"]);
    let shared = Tree::shared(&data, &plain);
    assert_eq!(loaded(&shared), ["demo:cords", "demo:string"]);
    assert!(Arc::ptr_eq(&shared, &Tree::shared(&data, &plain)));
    // And with the shared tree held, the pack's world still asks for itself.
    drop(packed);
    let packed = Tree::shared(&data, &pack);
    assert_eq!(loaded(&packed), ["demo:beads", "demo:cords", "demo:string"]);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn advancement_reward_function_is_optional_and_namespaced() {
    for (raw, expected) in [
        ("parity:reward", "parity:reward"),
        ("reward", "minecraft:reward"),
    ] {
        let input = json!({
            "criteria": {"never": {"trigger": "minecraft:impossible"}},
            "rewards": {"function": raw, "experience": 7, "recipes": ["minecraft:bread"]}
        });
        let advancement = parse("parity:test", &input).unwrap();
        assert_eq!(advancement.rewards.function.as_deref(), Some(expected));
        assert_eq!(advancement.rewards.experience, 7);
        assert_eq!(advancement.rewards.recipes, ["minecraft:bread"]);
    }
    let without = parse(
        "parity:empty",
        &json!({
            "criteria": {"never": {"trigger": "minecraft:impossible"}}
        }),
    )
    .unwrap();
    assert!(without.rewards.function.is_none());
}
/// The criteria an inventory change and a recipe unlock test, on vanilla's tree:
/// `cargo test -p horizon-client --lib -- --ignored --nocapture index_on_vanilla_tree`
/// with HORIZON_TEST_RESOURCES set to the prepared resources.
#[test]
#[ignore = "daily"]
fn index_on_vanilla_tree() {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
    );
    let data = root.join("data");
    let t = std::time::Instant::now();
    let tree = Tree::load(&data);
    let load = t.elapsed();
    let tags = data.join("minecraft/tags/item");
    let tag_items: HashMap<String, Vec<String>> = std::fs::read_dir(&tags)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
            let name = format!("minecraft:{}", e.path().file_stem()?.to_string_lossy());
            let values = v["values"]
                .as_array()?
                .iter()
                .filter_map(|x| x.as_str().map(str::to_owned));
            Some((name, values.collect()))
        })
        .collect();
    let t = std::time::Instant::now();
    let index = InventoryIndex::build(&tree, |tag| {
        tag_items
            .get(tag)
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default()
    });
    let build = t.elapsed();
    let all = tree
        .by_trigger
        .get("minecraft:inventory_changed")
        .map_or(0, Vec::len);
    let held = [
        "minecraft:iron_ingot",
        "minecraft:oak_log",
        "minecraft:cobblestone",
        "minecraft:diamond_pickaxe",
        "minecraft:bread",
        "minecraft:torch",
        "minecraft:oak_planks",
        "minecraft:stick",
        "minecraft:coal",
    ];
    let t = std::time::Instant::now();
    let mut candidates = 0;
    for _ in 0..1000 {
        candidates = index.candidates(held).len();
    }
    let per_change = t.elapsed() / 1000;
    let recipes = tree
        .by_trigger
        .get("minecraft:recipe_unlocked")
        .map_or(0, Vec::len);
    let per_recipe = tree.recipe_criteria("minecraft:iron_pickaxe").len();
    eprintln!(
        "tree {load:?}; inventory_changed: {all} criteria, index built in {build:?}, \
         a 9-stack inventory tests {candidates} (looked up in {per_change:?}); \
         recipe_unlocked: {recipes} criteria, iron_pickaxe tests {per_recipe}"
    );
    assert!(candidates < all / 10);
}
struct Flat;
impl World for Flat {
    fn item_prototype(&self, item: &str) -> Option<horizon_core::nbt::Tag> {
        (item == "minecraft:firework_rocket").then(|| {
            let fireworks = json!({"minecraft:fireworks": {"flight_duration": 1}});
            crate::scoreboard::json_to_tag(&fireworks)
        })
    }
    fn dimension(&self) -> &str {
        "minecraft:overworld"
    }
    fn weather(&self) -> (bool, bool) {
        (false, false)
    }
    fn clock_time(&self, clock: &str) -> Option<i64> {
        (clock == "minecraft:overworld").then_some(38000)
    }
    fn biome(&self, _: [i32; 3]) -> String {
        "minecraft:plains".into()
    }
    fn structures(&self, _: [i32; 3]) -> Vec<String> {
        vec!["minecraft:village_plains".into()]
    }
    fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
        ("minecraft:stone".into(), BTreeMap::new())
    }
    fn fluid(&self, _: [i32; 3]) -> Option<String> {
        None
    }
    fn can_see_sky(&self, _: [i32; 3]) -> bool {
        true
    }
    fn light(&self, _: [i32; 3]) -> i32 {
        15
    }
    fn smokey(&self, _: [i32; 3]) -> bool {
        false
    }
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        (tag == "minecraft:stone_tool_materials" && id == "minecraft:cobblestone")
            || (registry == "jukebox_song" && tag == "example:music" && id == "minecraft:cat")
            || (tag == "minecraft:sulfur_cube_archetype/explosive" && id == "minecraft:tnt")
            || (tag == "minecraft:is_projectile"
                && matches!(id, "minecraft:fireball" | "minecraft:arrow"))
    }
}
/// `FluidPredicate.matches` tests the fluid state: `fluids`, a tag too, and
/// `state`. A dry block holds the empty fluid; an unloaded one fails.
#[test]
fn a_locations_fluid_tests_tags_state_and_the_empty_fluid() {
    /// Source water at x 0, a flow of level 5 at x 1, dry at x 2, unloaded past it.
    struct Pool;
    impl World for Pool {
        fn dimension(&self) -> &str {
            Flat.dimension()
        }
        fn weather(&self) -> (bool, bool) {
            Flat.weather()
        }
        fn biome(&self, p: [i32; 3]) -> String {
            Flat.biome(p)
        }
        fn structures(&self, p: [i32; 3]) -> Vec<String> {
            Flat.structures(p)
        }
        fn block(&self, p: [i32; 3]) -> (String, BTreeMap<String, String>) {
            Flat.block(p)
        }
        fn fluid(&self, [x, ..]: [i32; 3]) -> Option<String> {
            match x {
                0 | 1 => Some("minecraft:water".into()),
                2 => Some("minecraft:empty".into()),
                _ => None,
            }
        }
        fn fluid_properties(&self, [x, ..]: [i32; 3]) -> BTreeMap<String, String> {
            let (source, level) = match x {
                0 => ("true", "8"),
                1 => ("false", "5"),
                _ => return BTreeMap::new(),
            };
            [("source", source), ("level", level)]
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .into()
        }
        fn can_see_sky(&self, p: [i32; 3]) -> bool {
            Flat.can_see_sky(p)
        }
        fn light(&self, p: [i32; 3]) -> i32 {
            Flat.light(p)
        }
        fn smokey(&self, p: [i32; 3]) -> bool {
            Flat.smokey(p)
        }
        fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
            (registry, tag, id) == ("fluid", "minecraft:water", "minecraft:water")
        }
    }
    // Which of the source, the flow, the dry block and the unloaded one match.
    for (fluid, expected) in [
        (json!({}), [true, true, true, false]),
        (json!({"fluids": "water"}), [true, true, false, false]),
        (
            json!({"fluids": "#minecraft:water"}),
            [true, true, false, false],
        ),
        (
            json!({"fluids": "minecraft:empty"}),
            [false, false, true, false],
        ),
        (
            json!({"state": {"source": "true"}}),
            [true, false, false, false],
        ),
        (
            json!({"state": {"level": "5"}}),
            [false, true, false, false],
        ),
        (
            json!({"state": {"level": {"min": "6"}}}),
            [true, false, false, false],
        ),
        (
            json!({"state": {"level": {"max": "7"}}}),
            [false, true, false, false],
        ),
        (json!({"state": {"depth": {"min": "1"}}}), [false; 4]),
        // A dry block has no level, so no value is its level.
        (json!({"state": {"level": ""}}), [false; 4]),
        // `Integer.parseInt` reads the wanted number.
        (
            json!({"state": {"level": "05"}}),
            [false, true, false, false],
        ),
        (
            json!({"state": {"level": "+5"}}),
            [false, true, false, false],
        ),
        (json!({"state": {"level": " 5"}}), [false; 4]),
        (json!({"state": {"level": "9"}}), [false; 4]),
    ] {
        let at = |x: i32| {
            location(
                &json!({"fluid": fluid}),
                [f64::from(x) + 0.5, 64.0, 0.5],
                &Pool,
            )
        };
        assert_eq!([0, 1, 2, 3].map(at), expected, "{fluid}");
    }
}
/// `BlockPredicate.matchesBlockEntity`: an `nbt` test needs a block
/// entity whose `saveWithFullMetadata` contains the pattern
/// (`NbtPredicate.matches`), so it never matches a plain block.
#[test]
fn a_block_predicates_nbt_needs_the_block_entitys_data() {
    let w = Flat;
    let stone = json!({"blocks": "minecraft:stone", "nbt": "{}"});
    assert!(!block(&stone, [0, 0, 0], &w), "stone has no block entity");
    assert!(block(&json!({"blocks": "minecraft:stone"}), [0, 0, 0], &w));
    /// An unpowered beacon: its saved data has `Levels:0`.
    struct Beacon;
    impl World for Beacon {
        fn dimension(&self) -> &str {
            Flat.dimension()
        }
        fn weather(&self) -> (bool, bool) {
            Flat.weather()
        }
        fn biome(&self, p: [i32; 3]) -> String {
            Flat.biome(p)
        }
        fn structures(&self, p: [i32; 3]) -> Vec<String> {
            Flat.structures(p)
        }
        fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
            ("minecraft:beacon".into(), BTreeMap::new())
        }
        fn fluid(&self, _: [i32; 3]) -> Option<String> {
            None
        }
        fn can_see_sky(&self, _: [i32; 3]) -> bool {
            true
        }
        fn light(&self, _: [i32; 3]) -> i32 {
            15
        }
        fn smokey(&self, _: [i32; 3]) -> bool {
            false
        }
        fn in_tag(&self, _: &str, _: &str, _: &str) -> bool {
            false
        }
        fn block_entity_nbt(&self, _: [i32; 3]) -> Option<horizon_core::nbt::Tag> {
            horizon_core::nbt::parse_snbt(r#"{id:"minecraft:beacon",x:0,y:0,z:0,Levels:0}"#)
                .ok()
                .map(|(t, _)| t)
        }
    }
    let beacon = |nbt: &str| json!({"blocks": "minecraft:beacon", "nbt": nbt});
    assert!(block(&beacon("{Levels:0}"), [0, 0, 0], &Beacon));
    assert!(block(&beacon("{}"), [0, 0, 0], &Beacon));
    assert!(!block(&beacon("{Levels:4}"), [0, 0, 0], &Beacon));
    assert!(
        !block(&beacon("{Levels:0b}"), [0, 0, 0], &Beacon),
        "an int, not a byte"
    );
}
#[test]
fn weather_conditions_leave_absent_fields_unconstrained_and_compose() {
    let ctx = Entities {
        this: None,
        origin: [0.0; 3],
        tool: None,
        block_pos: None,
    };
    for (mut predicate, expected) in [
        (json!({}), true),
        (json!({"raining": false}), true),
        (json!({"raining": true}), false),
        (json!({"thundering": false}), true),
        (json!({"thundering": true}), false),
        (json!({"raining": false, "thundering": false}), true),
        (json!({"raining": false, "thundering": true}), false),
    ] {
        predicate["type"] = "minecraft:weather_check".into();
        assert_eq!(conditions(&predicate, &ctx, &Flat), expected, "{predicate}");
    }
    let dry = json!({"type": "minecraft:weather_check", "raining": false});
    let wet = json!({"type": "minecraft:inverted", "term": dry});
    assert!(!conditions(&wet, &ctx, &Flat));
    assert!(conditions(
        &json!({"type": "minecraft:all_of", "terms": [dry]}),
        &ctx,
        &Flat
    ));
    assert!(!conditions(
        &json!({"type": "minecraft:any_of", "terms": [wet]}),
        &ctx,
        &Flat
    ));
}
/// `TimeCheck.test` through the predicate view: `Flat`'s Overworld clock is at
/// 38000, the second day's 14000.
#[test]
fn time_conditions_ask_the_worlds_clock() {
    let ctx = Entities {
        this: None,
        origin: [0.0; 3],
        tool: None,
        block_pos: None,
    };
    let check = |clock: &str, value: serde_json::Value| {
        let c = json!({"type": "minecraft:time_check", "clock": clock,
            "period": 24000, "value": value});
        conditions(&c, &ctx, &Flat)
    };
    let night = json!({"min": 13000, "max": 23000});
    assert!(check("minecraft:overworld", night.clone()));
    assert!(!check("minecraft:overworld", json!({"max": 12999})));
    assert!(!check("test:unknown", night));
}
/// A `recipe_crafted` criterion names `minecraft:x`; the craft hands
/// the recipe book and the trigger the same whole id (`award_crafted`
/// qualifies). The bare name the crafting copy uses never matched —
/// the second half of #7186.
#[test]
fn a_recipe_crafted_criterion_matches_the_whole_id_only() {
    let w = Flat;
    let criterion = json!({"recipes": "minecraft:folder_recipe"});
    assert!(
        !id_matches(&criterion["recipes"], "recipe", "folder_recipe", &w),
        "the crafting copy's bare name never matched the criterion"
    );
    assert!(
        id_matches(
            &criterion["recipes"],
            "recipe",
            &crate::crafting::qualified("folder_recipe"),
            &w
        ),
        "the whole id award_crafted passes matches"
    );
}
/// `SimpleCriterionTrigger.trigger` tests `player` for every trigger. Breeding,
/// changing dimension, unlocking a recipe and using an item on a block used to
/// skip it.
#[test]
fn breeding_travel_and_recipes_test_the_player() {
    let standing = EntityView {
        kind: "minecraft:player".into(),
        ..Default::default()
    };
    let sneaking = EntityView {
        sneaking: true,
        ..standing.clone()
    };
    let mob = |kind: &str| EntityView {
        kind: kind.into(),
        ..Default::default()
    };
    let (horse, donkey, mule) = (
        mob("minecraft:horse"),
        mob("minecraft:donkey"),
        mob("minecraft:mule"),
    );
    // The old inline predicate and the condition list are both read.
    let inline = json!({"minecraft:flags": {"is_sneaking": true}});
    let listed = json!([{
        "condition": "minecraft:entity_properties", "entity": "this", "predicate": inline}]);
    for player in [inline, listed] {
        let bred = json!({"player": player, "parent": {"minecraft:entity_type": "minecraft:donkey"},
            "child": {"minecraft:entity_type": "minecraft:mule"}});
        let breed = |me, child| bred_animals(&bred, me, [&horse, &donkey], child, &Flat);
        assert!(breed(&sneaking, Some(&mule)), "the parents in either order");
        assert!(!breed(&standing, Some(&mule)));
        assert!(!breed(&sneaking, None), "a child was asked for");

        let travel = json!({"player": player, "to": "the_nether"});
        let go = |me, to| changed_dimension(&travel, me, "minecraft:overworld", to, &Flat);
        assert!(go(&sneaking, "minecraft:the_nether"));
        assert!(!go(&standing, "minecraft:the_nether"));
        assert!(!go(&sneaking, "minecraft:the_end"));

        let torch = ItemView {
            id: "minecraft:torch".into(),
            count: 1,
            ..Default::default()
        };
        let place = json!({"player": player, "location": [
            {"condition": "minecraft:match_tool", "predicate": {"items": "minecraft:torch"}}]});
        let put = |me, tool| used_on_block(&place, me, [4, 64, 4], tool, &Flat);
        assert!(put(&sneaking, Some(&torch)));
        assert!(!put(&standing, Some(&torch)));
        assert!(!put(&sneaking, None), "the tool is tested too");

        let unlock = json!({"player": player, "recipes": "stick"});
        assert!(recipe_unlocked(
            &unlock,
            &sneaking,
            "minecraft:stick",
            &Flat
        ));
        assert!(!recipe_unlocked(
            &unlock,
            &standing,
            "minecraft:stick",
            &Flat
        ));
        assert!(!recipe_unlocked(&unlock, &sneaking, "minecraft:bow", &Flat));
    }
    let any = json!({});
    assert!(bred_animals(
        &any,
        &standing,
        [&horse, &donkey],
        None,
        &Flat
    ));
    assert!(changed_dimension(
        &any,
        &standing,
        "minecraft:the_end",
        "minecraft:overworld",
        &Flat
    ));
    for list in [json!([null]), json!(["minecraft:bow", null])] {
        let malformed = json!({"recipes": list});
        assert!(!recipe_unlocked(
            &malformed,
            &standing,
            "minecraft:stick",
            &Flat
        ));
    }
    // `location` is seen from the block, eight blocks from the player's feet.
    let far = json!({"location": {"minecraft:distance": {"absolute": {"min": 8.0}}}});
    assert!(used_on_block(&far, &standing, [8, 0, 0], None, &Flat));
    assert!(!used_on_block(&far, &standing, [0, 0, 0], None, &Flat));
    assert!(
        !recipe_unlocked(&any, &standing, "minecraft:stick", &Flat),
        "`recipes` is required"
    );
}
/// `RecipeCraftedTrigger.TriggerInstance.matches`, for a player's craft and a
/// crafter's: a recipe id may leave out its namespace, and each `ingredients`
/// entry needs a stack of its own among those used.
#[test]
fn a_recipe_crafted_criterion_tests_the_recipe_and_its_ingredients() {
    let stack = |id: &str| ItemView {
        id: id.into(),
        count: 1,
        ..Default::default()
    };
    let used = [stack("minecraft:oak_planks"), stack("minecraft:oak_planks")];
    let test = |c: serde_json::Value| recipe_crafted(&c, "minecraft:stick", &used, &Flat);
    let planks = json!({"items": "minecraft:oak_planks"});
    let diamond = json!({"items": "minecraft:diamond"});
    assert!(test(json!({})));
    assert!(test(json!({"recipes": "minecraft:stick"})));
    assert!(test(json!({"recipes": "stick"})));
    assert!(test(
        json!({"recipes": ["minecraft:crafter", "minecraft:stick"]})
    ));
    assert!(!test(json!({"recipes": ["minecraft:crafter"]})));
    assert!(test(
        json!({"recipes": "minecraft:stick", "ingredients": [planks, planks]})
    ));
    assert!(!test(
        json!({"recipes": "minecraft:stick", "ingredients": [diamond]})
    ));
    assert!(
        !test(json!({"ingredients": [planks, planks, planks]})),
        "only two were used"
    );
}
/// `LockCode.canUnlock` for a chest with
/// `lock:{items:"minecraft:gold_ingot"}`: a gold ingot opens it, an empty
/// hand or another item does not, and a spectator always does.
#[test]
fn a_lock_takes_its_item_and_any_spectator() {
    let lock = json!({"items": "minecraft:gold_ingot"});
    let gold = ItemView {
        id: "minecraft:gold_ingot".into(),
        count: 1,
        ..Default::default()
    };
    let stick = ItemView {
        id: "minecraft:stick".into(),
        count: 1,
        ..Default::default()
    };
    assert!(can_unlock(&lock, false, Some(&gold), &Flat));
    assert!(!can_unlock(&lock, false, Some(&stick), &Flat));
    assert!(!can_unlock(&lock, false, None, &Flat));
    assert!(can_unlock(&lock, true, None, &Flat));
    assert!(can_unlock(&lock, true, Some(&stick), &Flat));
    // `LockCode.NO_LOCK` is the empty predicate: it takes any stack, and
    // `unlocksWith(EMPTY)` too.
    let none = json!({});
    assert!(can_unlock(&none, false, None, &Flat));
}
/// `ItemPredicate`'s `components` and `predicates` are keyed by registry
/// ids, so a key without a namespace is a `minecraft:` one. An unread key
/// used to be skipped, which let every stack pass.
#[test]
fn item_predicate_reads_bare_component_keys() {
    let potion = ItemView {
        id: "minecraft:potion".into(),
        count: 1,
        potion: Some("minecraft:swiftness".into()),
        ..Default::default()
    };
    let sword = ItemView {
        id: "minecraft:iron_sword".into(),
        count: 1,
        damage: 3,
        enchantments: vec![("minecraft:sharpness".into(), 2)],
        ..Default::default()
    };
    let cases = [
        (
            json!({"components": {"potion_contents": "minecraft:swiftness"}}),
            json!({"components": {"potion_contents": "minecraft:healing"}}),
            &potion,
        ),
        (
            json!({"components": {"damage": 3}}),
            json!({"components": {"damage": 4}}),
            &sword,
        ),
        (
            json!({"predicates": {"enchantments": [
                {"enchantments": "sharpness", "levels": 2}
            ]}}),
            json!({"predicates": {"enchantments": [
                {"enchantments": "sharpness", "levels": {"min": 3}}
            ]}}),
            &sword,
        ),
        (
            json!({"predicates": {"damage": {"damage": {"max": 3}}}}),
            json!({"predicates": {"damage": {"damage": {"min": 4}}}}),
            &sword,
        ),
    ];
    for (yes, no, stack) in cases {
        assert!(item(&yes, stack, &Flat), "{yes} should match");
        assert!(!item(&no, stack, &Flat), "{no} should not match");
    }
    // The potion is a registry id too.
    let bare = json!({"components": {"minecraft:potion_contents": "swiftness"}});
    assert!(item(&bare, &potion, &Flat));
}
/// `DataComponentExactPredicate.test` compares decoded values: a codec's default may be
/// written out and a float has 32 bits, but a text or an entity's raw NBT is as written.
#[test]
fn exact_components_compare_decoded_values() {
    use horizon_core::nbt::Tag;
    let horn = |text: &str| json!({"sound_event": "a", "use_duration": 1.0, "range": 1.0, "description": text});
    let bundled = |id: &str, value: serde_json::Value| json!([{"id": "minecraft:chest", "components": {id: value}}]);
    let lock = |name: &str| json!({"components": {"minecraft:custom_name": name}});
    let bee = |health: Tag| {
        let bee = Tag::compound([("id", Tag::String("bee".into())), ("Health", health)]);
        let bee = Tag::compound([
            ("entity_data", bee),
            ("ticks_in_hive", Tag::Int(1)),
            ("min_ticks_in_hive", Tag::Int(2)),
        ]);
        Tag::List(vec![bee])
    };
    let tag = |v: serde_json::Value| crate::scoreboard::json_to_tag(&v);
    let cases = [
        (
            "tooltip_display",
            tag(json!({})),
            tag(json!({"hide_tooltip": false})),
            true,
        ),
        (
            "tooltip_display",
            tag(json!({})),
            tag(json!({"hide_tooltip": true})),
            false,
        ),
        (
            "custom_model_data",
            tag(json!({"floats": [0.1]})),
            tag(json!({"floats": [0.10000000149], "flags": []})),
            true,
        ),
        (
            "instrument",
            tag(horn("minecraft:x")),
            tag(horn("x")),
            false,
        ),
        // A text of a mod's component or of a lock is no id, also inside a stack.
        (
            "bundle_contents",
            tag(bundled("example:label", json!("a"))),
            tag(bundled("example:label", json!("minecraft:a"))),
            false,
        ),
        (
            "bundle_contents",
            tag(bundled("lock", lock("a"))),
            tag(bundled("minecraft:lock", lock("minecraft:a"))),
            false,
        ),
        (
            "bundle_contents",
            tag(bundled("minecraft:lock", lock("a"))),
            tag(bundled("minecraft:lock", lock("a"))),
            true,
        ),
        ("bees", bee(Tag::Byte(1)), bee(Tag::Byte(1)), true),
        ("bees", bee(Tag::Byte(1)), bee(Tag::Int(1)), false),
    ];
    for (id, have, want, equal) in cases {
        let id = format!("minecraft:{id}");
        assert_eq!(
            same_component(&id, &want, &have),
            equal,
            "{id} {have:?} {want:?}"
        );
    }
    // A bare potion is contents without a color.
    let potion = |contents: serde_json::Value| ItemView {
        id: "minecraft:potion".into(),
        count: 1,
        potion: Some("minecraft:healing".into()),
        prototype: Some(tag(json!({"minecraft:potion_contents": contents}))),
        ..Default::default()
    };
    let bare = json!({"components": {"minecraft:potion_contents": "healing"}});
    let plain = json!({"potion": "minecraft:healing"});
    let colored = json!({"potion": "minecraft:healing", "custom_color": 255});
    assert!(item(&bare, &potion(plain), &Flat));
    assert!(!item(&bare, &potion(colored), &Flat));
}
/// `JukeboxPlayablePredicate`: "Sound of Music"
/// (`adventure/play_jukebox_in_meadows`) tests its tool with only
/// `{"predicates": {"minecraft:jukebox_playable": {}}}`, so a stack without the
/// component must fail. The predicate used to be skipped, which let any item
/// used on a meadow jukebox count.
#[test]
fn jukebox_playable_predicate_needs_the_component_and_its_song() {
    let tag = |v: serde_json::Value| Some(crate::scoreboard::json_to_tag(&v));
    let any = json!({"predicates": {"minecraft:jukebox_playable": {}}});
    let song = |v: serde_json::Value| json!({"predicates": {"jukebox_playable": {"song": v}}});
    let cat = song("cat".into());
    let thirteen = song("minecraft:13".into());
    let either = song(json!(["minecraft:13", "minecraft:cat"]));

    let disc = ItemView {
        id: "minecraft:music_disc_cat".into(),
        count: 1,
        prototype: tag(json!({"minecraft:jukebox_playable": "minecraft:cat"})),
        ..Default::default()
    };
    assert!(
        item(&any, &disc, &Flat),
        "a disc has the component by default"
    );
    assert!(item(&cat, &disc, &Flat));
    assert!(item(&either, &disc, &Flat));
    assert!(!item(&thirteen, &disc, &Flat), "cat is not 13");
    let tagged = song("#example:music".into());
    assert!(item(&tagged, &disc, &Flat), "cat is in the tag");

    let stick = ItemView {
        id: "minecraft:stick".into(),
        count: 1,
        prototype: tag(json!({"minecraft:max_stack_size": 64})),
        ..Default::default()
    };
    assert!(
        !item(&any, &stick, &Flat),
        "a stick has no jukebox_playable"
    );

    let removed = ItemView {
        components: tag(json!({"!minecraft:jukebox_playable": {}})),
        ..disc.clone()
    };
    assert!(
        !item(&any, &removed, &Flat),
        "the patch takes the default away"
    );

    let changed = ItemView {
        components: tag(json!({"minecraft:jukebox_playable": "minecraft:13"})),
        ..disc
    };
    assert!(
        item(&thirteen, &changed, &Flat),
        "the stack's own song wins"
    );
    assert!(!item(&cat, &changed, &Flat));
    assert!(!item(&tagged, &changed, &Flat), "13 is not in the tag");

    // An inline song has the component but no registry key.
    let inline = ItemView {
        components: tag(json!({"minecraft:jukebox_playable": {
            "sound_event": "minecraft:music_disc.cat",
            "description": "Mine",
            "length_in_seconds": 5.0,
            "comparator_output": 1
        }})),
        ..stick
    };
    assert!(item(&any, &inline, &Flat));
    assert!(!item(&cat, &inline, &Flat));
}
/// `ItemPredicate.test` checks every `DataComponentPredicate` it holds. These
/// were skipped, so any stack passed them.
#[test]
fn item_predicates_test_books_fireworks_trims_and_containers() {
    let view = |id: &str, components: serde_json::Value| ItemView {
        id: id.into(),
        count: 1,
        components: Some(crate::scoreboard::json_to_tag(&components)),
        ..Default::default()
    };
    let book = view(
        "minecraft:written_book",
        json!({"minecraft:written_book_content": {
            "title": {"raw": "Diary"}, "author": "Alex", "generation": 1,
            "pages": [{"raw": "One"}]}}),
    );
    let rocket = view(
        "minecraft:firework_rocket",
        json!({"minecraft:fireworks": {"flight_duration": 2,
            "explosions": [{"shape": "star", "has_trail": true}]}}),
    );
    let plate = view(
        "minecraft:iron_chestplate",
        json!({"minecraft:trim": {"material": "minecraft:gold", "pattern": "minecraft:coast"}}),
    );
    let barrel = view(
        "minecraft:barrel",
        json!({"minecraft:container": [
            {"slot": 0, "item": {"id": "minecraft:diamond", "count": 3}}]}),
    );
    let cases = [
        (
            &book,
            "written_book_content",
            json!({"title": "Diary"}),
            json!({"title": "Notes"}),
        ),
        (
            &book,
            "written_book_content",
            json!({"generation": {"max": 1}}),
            json!({"generation": 0}),
        ),
        (
            &book,
            "written_book_content",
            json!({"pages": {"contains": ["One"]}}),
            json!({"pages": {"contains": ["Two"]}}),
        ),
        (
            &rocket,
            "fireworks",
            json!({"flight_duration": 2}),
            json!({"flight_duration": {"min": 3}}),
        ),
        (
            &rocket,
            "fireworks",
            json!({"explosions": {"contains": [{"shape": "star"}]}}),
            json!({"explosions": {"contains": [{"shape": "burst"}]}}),
        ),
        (
            &plate,
            "trim",
            json!({"material": "gold"}),
            json!({"material": "minecraft:iron"}),
        ),
        (
            &barrel,
            "container",
            json!({"items": {"contains": [{"items": "minecraft:diamond", "count": {"min": 3}}]}}),
            json!({"items": {"contains": [{"items": "minecraft:diamond", "count": {"min": 4}}]}}),
        ),
    ];
    let stick = view("minecraft:stick", json!({}));
    for (stack, kind, yes, no) in cases {
        let test = |p: &serde_json::Value, it| item(&json!({"predicates": {kind: p}}), it, &Flat);
        assert!(test(&yes, stack), "{kind} {yes} should match");
        assert!(!test(&no, stack), "{kind} {no} should not match");
        assert!(!test(&yes, &stick), "a stick has no {kind}");
    }
}
#[test]
fn potion_contents_only_normalizes_the_potion_holder() {
    let matches = |want, have| {
        same_component(
            "minecraft:potion_contents",
            &crate::scoreboard::json_to_tag(&want),
            &crate::scoreboard::json_to_tag(&have),
        )
    };
    let swift = json!({"potion":"minecraft:swiftness"});
    for want in [
        json!("swiftness"),
        json!("minecraft:swiftness"),
        json!({"potion":"swiftness"}),
    ] {
        assert!(matches(want.clone(), swift.clone()));
        assert!(matches(swift.clone(), want));
    }
    assert!(!matches(json!("poison"), swift.clone()));
    let named = json!({"potion":"swiftness","custom_name":"swift"});
    assert!(!matches(named.clone(), swift));
    assert!(!matches(
        named,
        json!({"potion":"swiftness","custom_name":"minecraft:swift"})
    ));
}

/// An unpatched rocket holds its item's default fireworks, whose numbers are as
/// the data file wrote them; naming every field still equals them.
#[test]
fn a_default_rocket_equals_its_fireworks_written_in_full() {
    let want = |flight: i32| {
        json!({"items": "minecraft:firework_rocket", "components": {
            "minecraft:fireworks": {"flight_duration": flight, "explosions": []}}})
    };
    let rocket = ItemView {
        id: "minecraft:firework_rocket".into(),
        count: 1,
        prototype: Flat.item_prototype("minecraft:firework_rocket"),
        ..Default::default()
    };
    assert!(item(&want(1), &rocket, &Flat));
    assert!(!item(&want(2), &rocket, &Flat));

    let barrel = ItemView {
        id: "minecraft:barrel".into(),
        count: 1,
        components: Some(crate::scoreboard::json_to_tag(
            &json!({"minecraft:container": [
            {"slot": 0, "item": {"id": "minecraft:firework_rocket", "count": 1}}]}),
        )),
        ..Default::default()
    };
    let holds = |flight| {
        json!({"predicates": {"minecraft:container": {
            "items": {"contains": [want(flight)]}}}})
    };
    assert!(item(&holds(1), &barrel, &Flat));
    assert!(!item(&holds(2), &barrel, &Flat));
}
/// `DamagePredicate.matches`: the stack needs the damage component, and
/// `durability` is what is left of `max_damage`.
#[test]
fn item_damage_predicate_reads_durability_and_needs_the_component() {
    let view = |components, prototype| ItemView {
        id: "minecraft:iron_sword".into(),
        count: 1,
        components: Some(crate::scoreboard::json_to_tag(&components)),
        prototype: Some(crate::scoreboard::json_to_tag(&prototype)),
        ..Default::default()
    };
    let sword = json!({"minecraft:max_damage": 250, "minecraft:damage": 0});
    let new = view(json!({}), sword.clone());
    let worn = ItemView {
        damage: 200,
        ..view(json!({"minecraft:damage": 200}), sword)
    };
    let stone = view(json!({}), json!({"minecraft:max_stack_size": 64}));
    let test = |p: serde_json::Value, it| item(&json!({"predicates": {"damage": p}}), it, &Flat);
    assert!(test(json!({"durability": 250}), &new));
    assert!(test(json!({"durability": {"max": 50}}), &worn));
    assert!(!test(json!({"durability": {"max": 49}}), &worn));
    assert!(test(json!({"damage": 0}), &new));
    assert!(!test(json!({"damage": {"min": 1}}), &new));
    assert!(
        !test(json!({"damage": {"max": 3}}), &stone),
        "stone takes no damage"
    );
    let exact = |damage: u32, it| item(&json!({"components": {"damage": damage}}), it, &Flat);
    assert!(exact(0, &new) && exact(200, &worn));
    assert!(!exact(1, &new) && !exact(0, &worn));
    let empty = ItemView {
        id: "minecraft:air".into(),
        ..Default::default()
    };
    assert!(!exact(0, &stone) && !exact(0, &empty));
}
/// `PassengerPredicate.matches`: ride_a_boat_with_a_goat's vehicle holds a goat.
#[test]
fn passenger_predicate_needs_a_matching_passenger() {
    let want = json!({
        "minecraft:entity_type": "minecraft:oak_boat",
        "minecraft:passenger": {"minecraft:entity_type": "minecraft:goat"}
    });
    let mut boat = mob("minecraft:oak_boat");
    assert!(!entity(&want, &boat, &Flat, [0.0; 3]));
    boat.passengers = vec![mob("minecraft:player")];
    assert!(!entity(&want, &boat, &Flat, [0.0; 3]));
    boat.passengers.push(mob("minecraft:goat"));
    assert!(entity(&want, &boat, &Flat, [0.0; 3]));
}
/// `VehiclePredicate.matches` asks a passenger's `getVehicle`, however the passenger was reached.
#[test]
fn a_passengers_vehicle_is_what_it_rides() {
    let mut goat = mob("minecraft:goat");
    goat.passengers = vec![mob("minecraft:chicken")];
    let mut boat = mob("minecraft:oak_boat");
    boat.passengers = vec![goat];
    let is = |kind: &str| json!({"entity_type": format!("minecraft:{kind}")});
    for (want, holds) in [
        (json!({"passenger": {"vehicle": is("oak_boat")}}), true),
        (json!({"passenger": {"vehicle": is("goat")}}), false),
        (
            json!({"passenger": {"passenger": {"vehicle": is("goat")}}}),
            true,
        ),
        (
            json!({"passenger": {"passenger": {"vehicle": {"vehicle": is("oak_boat")}}}}),
            true,
        ),
        (json!({"passenger": {"vehicle": {"vehicle": {}}}}), false),
        (json!({"vehicle": {}}), false),
    ] {
        assert_eq!(entity(&want, &boat, &Flat, [0.0; 3]), holds, "{want}");
    }
}
/// `EntityNbtPredicate.matches`: the entity's saved compound holds the
/// pattern (`NbtUtils.compareNbt(…, true)`); without one it fails.
#[test]
fn an_entity_predicates_nbt_tests_the_saved_compound() {
    let snbt = |s: &str| horizon_core::nbt::parse_snbt(s).unwrap().0;
    let view = |kind: &str, nbt: &str| EntityView {
        kind: kind.into(),
        nbt: Some(snbt(nbt)),
        ..Default::default()
    };
    let check = |v: serde_json::Value, e: &EntityView| super::entity(&v, e, &Flat, [0.0; 3]);
    let nbt = |s: &str| json!({"minecraft:nbt": s});
    let axolotl = view("minecraft:axolotl", "{Variant:1,FromBucket:1b}");
    assert!(check(nbt("{Variant:1}"), &axolotl));
    assert!(check(nbt("{}"), &axolotl));
    assert!(!check(nbt("{Variant:0}"), &axolotl));
    assert!(
        !check(nbt("{FromBucket:1}"), &axolotl),
        "a byte, not an int"
    );
    let pig = json!({"minecraft:entity_type": "minecraft:pig",
        "minecraft:nbt": "{Variant:1}"});
    assert!(
        !check(pig, &axolotl),
        "the other sub-predicates still apply"
    );
    let villager = view(
        "minecraft:villager",
        r#"{VillagerData:{level:2,profession:"minecraft:farmer",type:"minecraft:taiga"}}"#,
    );
    assert!(check(
        nbt(r#"{VillagerData:{profession:"minecraft:farmer"}}"#),
        &villager
    ));
    assert!(!check(
        nbt(r#"{VillagerData:{profession:"minecraft:librarian"}}"#),
        &villager
    ));
    let player = view(
        "minecraft:player",
        r#"{Inventory:[{Slot:0b,id:"minecraft:spyglass",count:1},{Slot:3b,id:"minecraft:stick",count:2}],SelectedItem:{id:"minecraft:spyglass",count:1}}"#,
    );
    assert!(check(
        nbt(r#"{Inventory:[{id:"minecraft:stick"}]}"#),
        &player
    ));
    assert!(!check(
        nbt(r#"{Inventory:[{id:"minecraft:stick",count:3}]}"#),
        &player
    ));
    assert!(
        !check(nbt("{Inventory:[]}"), &player),
        "an empty list wants an empty one"
    );
    assert!(check(
        nbt(r#"{SelectedItem:{id:"minecraft:spyglass"}}"#),
        &player
    ));
    let bare = EntityView {
        kind: "minecraft:axolotl".into(),
        ..Default::default()
    };
    assert!(!check(nbt("{}"), &bare), "no compound known");
    assert!(!check(nbt("{Variant:"), &axolotl), "unparsable");
    assert!(!check(json!({"minecraft:nbt": 3}), &axolotl));
}
/// Return to Sender's `killing_blow`: only the ghast's own fireball, as a
/// projectile, kills it for the advancement; a sword or an arrow does not.
#[test]
fn killing_blow_needs_the_fireball() {
    let blow = json!({
        "direct_entity": {"minecraft:entity_type": "minecraft:fireball"},
        "tags": [{"expected": true, "id": "#minecraft:is_projectile"}]
    });
    let player = mob("minecraft:player");
    let fireball = DamageView {
        kind: "minecraft:fireball".into(),
        direct: Some(mob("minecraft:fireball")),
        source: Some(player.clone()),
        ..Default::default()
    };
    assert!(damage_source(&blow, &fireball, &Flat, [0.0; 3]));
    let sword = DamageView {
        kind: "minecraft:player_attack".into(),
        direct: Some(player.clone()),
        source: Some(player.clone()),
        is_direct: true,
        ..Default::default()
    };
    assert!(!damage_source(&blow, &sword, &Flat, [0.0; 3]));
    let arrow = DamageView {
        kind: "minecraft:arrow".into(),
        direct: Some(mob("minecraft:arrow")),
        source: Some(player),
        ..Default::default()
    };
    assert!(!damage_source(&blow, &arrow, &Flat, [0.0; 3]));
    assert!(damage_source(&Value::Null, &sword, &Flat, [0.0; 3]));
}
fn mob(kind: &str) -> EntityView {
    EntityView {
        kind: kind.into(),
        ..Default::default()
    }
}
/// `TeamPredicate.matches`: the effective team's name, exactly.
#[test]
fn team_predicate_needs_the_exact_team_name() {
    let team = |v: &str| json!({ v: "audit_team" });
    let member = EntityView {
        team: Some("audit_team".into()),
        ..mob("minecraft:zombie")
    };
    for key in ["team", "minecraft:team"] {
        assert!(entity(&team(key), &member, &Flat, [0.0; 3]));
    }
    let other = EntityView {
        team: Some("Audit_Team".into()),
        ..mob("minecraft:zombie")
    };
    assert!(!entity(&team("team"), &other, &Flat, [0.0; 3]));
    assert!(!entity(
        &team("team"),
        &mob("minecraft:zombie"),
        &Flat,
        [0.0; 3]
    ));
}
/// `MovementAffectedByPredicate.matches`: the location predicate at the
/// centre of the block below the entity whose movement it affects, from
/// the main supporting block when there is one.
#[test]
fn movement_affected_by_predicate_uses_the_supporting_block() {
    let o = [0.0; 3];
    let mut e = mob("minecraft:zombie");
    e.position = [1.0, 5.0, 2.0];
    e.supporting_block = Some([3, 4, 2]);
    let want = json!({"minecraft:movement_affected_by": {
        "position": {"x": 3.5, "y": 4.5, "z": 2.5}
    }});
    assert!(entity(&want, &e, &Flat, o), "the supporting block's column");
    assert!(!entity(
        &json!({"minecraft:movement_affected_by": {
            "position": {"y": 3.5}
        }}),
        &e,
        &Flat,
        o
    ));
    // Without a supporting block the column below the feet is used.
    e.supporting_block = None;
    assert!(entity(
        &json!({"minecraft:movement_affected_by": {
            "position": {"x": 1.5, "y": 4.5, "z": 2.5}
        }}),
        &e,
        &Flat,
        o
    ));
}
/// `SteppingOnPredicate.matches`: only while on the ground, at the centre
/// of `Entity.getOnPos()` (the supporting block, or the column below).
#[test]
fn stepping_on_predicate_needs_ground_and_uses_the_supporting_block() {
    let o = [0.0; 3];
    let mut e = mob("minecraft:zombie");
    e.position = [1.0, 5.0, 2.0];
    e.supporting_block = Some([3, 4, 2]);
    let want = json!({"minecraft:stepping_on": {
        "position": {"x": 3.5, "y": 4.5, "z": 2.5}
    }});
    assert!(!entity(&want, &e, &Flat, o), "not on the ground");
    e.on_ground = true;
    assert!(entity(&want, &e, &Flat, o));
    e.supporting_block = None;
    assert!(entity(
        &json!({"minecraft:stepping_on": {
            "position": {"x": 1.5, "y": 4.5, "z": 2.5}
        }}),
        &e,
        &Flat,
        o
    ));
}
/// `TargetedEntityPredicate.matches`: the nested predicate tests
/// `Mob.getTarget()`, resolved by the world on demand, and recurses into
/// it; an entity without a target never matches, even an empty predicate.
#[test]
fn targeted_entity_predicate_tests_the_mobs_target() {
    use crate::mobs::Who;
    /// Targets by entity id, as `Mob.getTarget` names them.
    struct Targeted(Vec<(u32, EntityView)>);
    impl World for Targeted {
        fn dimension(&self) -> &str {
            Flat.dimension()
        }
        fn weather(&self) -> (bool, bool) {
            Flat.weather()
        }
        fn biome(&self, p: [i32; 3]) -> String {
            Flat.biome(p)
        }
        fn structures(&self, p: [i32; 3]) -> Vec<String> {
            Flat.structures(p)
        }
        fn block(&self, p: [i32; 3]) -> (String, BTreeMap<String, String>) {
            Flat.block(p)
        }
        fn fluid(&self, p: [i32; 3]) -> Option<String> {
            Flat.fluid(p)
        }
        fn can_see_sky(&self, p: [i32; 3]) -> bool {
            Flat.can_see_sky(p)
        }
        fn light(&self, p: [i32; 3]) -> i32 {
            Flat.light(p)
        }
        fn smokey(&self, p: [i32; 3]) -> bool {
            Flat.smokey(p)
        }
        fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
            Flat.in_tag(registry, tag, id)
        }
        fn entity_view(&self, who: Who) -> Option<EntityView> {
            match who {
                Who::Mob(id) => self
                    .0
                    .iter()
                    .find(|(mob, _)| *mob == id)
                    .map(|(_, view)| view.clone()),
                Who::Player => None,
            }
        }
    }
    let o = [0.0; 3];
    let golem = mob("minecraft:iron_golem");
    let prey = EntityView {
        targeted_entity: Some(Who::Mob(8)),
        ..mob("minecraft:pig")
    };
    let world = Targeted(vec![(7, prey), (8, golem)]);
    let hunter = EntityView {
        targeted_entity: Some(Who::Mob(7)),
        ..mob("minecraft:zombie")
    };
    assert!(
        !entity(
            &json!({"minecraft:targeted_entity": {}}),
            &mob("minecraft:zombie"),
            &world,
            o
        ),
        "an empty nested predicate still needs a target"
    );
    assert!(entity(
        &json!({"minecraft:targeted_entity": {}}),
        &hunter,
        &world,
        o
    ));
    assert!(entity(
        &json!({"minecraft:targeted_entity": {
            "minecraft:entity_type": "minecraft:pig"
        }}),
        &hunter,
        &world,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:targeted_entity": {
            "minecraft:entity_type": "minecraft:cow"
        }}),
        &hunter,
        &world,
        o
    ));
    // The nested predicate recurses: the pig targets the golem.
    assert!(entity(
        &json!({"minecraft:targeted_entity": {
            "minecraft:targeted_entity": {
                "minecraft:entity_type": "minecraft:iron_golem"
            }
        }}),
        &hunter,
        &world,
        o
    ));
    // A target the world cannot resolve is a missing projection and fails.
    let orphan = EntityView {
        targeted_entity: Some(Who::Mob(99)),
        ..mob("minecraft:zombie")
    };
    assert!(!entity(
        &json!({"minecraft:targeted_entity": {}}),
        &orphan,
        &world,
        o
    ));
}
/// `EntityTagPredicate.matches`: any_of, all_of and none_of over the
/// entity's command tags; an omitted list asks nothing and an absent
/// projection fails.
#[test]
fn entity_tags_predicate_splits_any_all_none() {
    let o = [0.0; 3];
    let mut e = mob("minecraft:zombie");
    e.entity_tags = Some(
        ["alpha".to_owned(), "beta".to_owned()]
            .into_iter()
            .collect(),
    );
    let ask = |v: Value| entity(&v, &e, &Flat, o);
    assert!(ask(json!({"minecraft:entity_tags": {
        "any_of": ["beta"]
    }})));
    assert!(!ask(json!({"minecraft:entity_tags": {
        "any_of": ["gamma"]
    }})));
    assert!(
        !ask(json!({"minecraft:entity_tags": {"any_of": []}})),
        "an empty any_of wants at least one tag"
    );
    assert!(ask(json!({"minecraft:entity_tags": {
        "all_of": ["alpha", "beta"]
    }})));
    assert!(!ask(json!({"minecraft:entity_tags": {
        "all_of": ["alpha", "gamma"]
    }})));
    assert!(ask(json!({"minecraft:entity_tags": {
        "none_of": ["gamma"]
    }})));
    assert!(!ask(json!({"minecraft:entity_tags": {
        "none_of": ["alpha"]
    }})));
    assert!(ask(json!({"minecraft:entity_tags": {}})));
    e.entity_tags = None;
    assert!(
        !entity(&json!({"minecraft:entity_tags": {}}), &e, &Flat, o),
        "no tags projected"
    );
}
/// `EntityPartialComponentsPredicate.matches`: only component predicates an
/// entity can carry are read — `custom_data`, `custom_name` and
/// `villager/variant`; a missing custom-data projection fails and an
/// item-component predicate never matches an entity.
#[test]
fn entity_predicates_read_custom_data_and_villager_variant() {
    let o = [0.0; 3];
    let mut e = mob("minecraft:villager");
    e.custom_data = Some(horizon_core::nbt::parse_snbt("{h289:1b}").unwrap().0);
    e.variant = Some("minecraft:taiga".into());
    let ask = |v: Value| entity(&v, &e, &Flat, o);
    assert!(ask(json!({"minecraft:predicates": {
        "minecraft:custom_data": "{h289:1b}",
        "minecraft:villager/variant": "minecraft:taiga"
    }})));
    assert!(!ask(json!({"minecraft:predicates": {
        "minecraft:custom_data": "{h289:2b}"
    }})));
    assert!(!ask(json!({"minecraft:predicates": {
        "minecraft:villager/variant": "minecraft:desert"
    }})));
    assert!(
        !ask(json!({"minecraft:predicates": {
            "minecraft:damage": {"damage": {"min": 0}}
        }})),
        "an entity carries no item damage component"
    );
    // `custom_name` (`AnyValue` on `CUSTOM_NAME`): the unit codec takes
    // any map (contents dropped) and rejects a non-map, and matching is
    // presence only, so a named entity takes every map value and no
    // scalar, whatever text the map or the name says.
    assert!(
        !ask(json!({"minecraft:predicates": {
            "minecraft:custom_name": {}
        }})),
        "an unnamed entity carries no custom name"
    );
    let _ = ask;
    e.custom_name = Some(json!("Bob"));
    let ask = |v: Value| entity(&v, &e, &Flat, o);
    assert!(ask(json!({"minecraft:predicates": {
        "minecraft:custom_name": {}
    }})));
    assert!(ask(json!({"minecraft:predicates": {
        "minecraft:custom_name": {"text": "Alice"}
    }})));
    assert!(!ask(json!({"minecraft:predicates": {
        "minecraft:custom_name": "Bob"
    }})));
    assert!(!ask(json!({"minecraft:predicates": {
        "minecraft:custom_name": ["Bob"]
    }})));
    let mut bare = mob("minecraft:villager");
    bare.variant = Some("minecraft:taiga".into());
    assert!(
        !entity(
            &json!({"minecraft:predicates": {
                "minecraft:custom_data": "{}"
            }}),
            &bare,
            &Flat,
            o
        ),
        "no custom-data projection"
    );
}
/// `MobEffectsPredicate.MobEffectInstancePredicate`: an expected `ambient`
/// or `visible` must equal the instance's flag; an omitted one asks
/// nothing, and the instance still has to exist.
#[test]
fn entity_effects_predicate_reads_ambient_and_visible() {
    let player = EntityView {
        kind: "minecraft:player".into(),
        effects: vec![
            EffectView {
                id: "minecraft:speed".into(),
                amplifier: 0,
                duration: 100,
                ambient: true,
                visible: false,
            },
            EffectView {
                id: "minecraft:regeneration".into(),
                amplifier: 1,
                duration: 200,
                ambient: false,
                visible: true,
            },
        ],
        ..Default::default()
    };
    let ask = |v: Value| entity(&v, &player, &Flat, [0.0; 3]);
    assert!(ask(json!({"minecraft:effects": {
        "minecraft:speed": {"ambient": true, "visible": false}
    }})));
    assert!(!ask(json!({"minecraft:effects": {
        "minecraft:speed": {"ambient": false}
    }})));
    assert!(!ask(json!({"minecraft:effects": {
        "minecraft:speed": {"visible": true}
    }})));
    // An omitted flag asks nothing of the instance.
    assert!(ask(json!({"minecraft:effects": {
        "minecraft:regeneration": {"amplifier": 1}
    }})));
    assert!(!ask(json!({"minecraft:effects": {
        "minecraft:slowness": {"ambient": true}
    }})));
}
/// `EntityFlagsPredicate.matches`: `is_in_water` reads `isInWater`,
/// `is_fall_flying` reads `isFallFlying`, and `is_flying` is a glide or a
/// player's creative flight.
#[test]
fn entity_flags_predicate_reads_water_and_fall_flying() {
    let o = [0.0; 3];
    let zombie = EntityView {
        in_water: true,
        fall_flying: true,
        ..mob("minecraft:zombie")
    };
    let ask = |v: Value| entity(&v, &zombie, &Flat, o);
    assert!(ask(json!({"minecraft:flags": {
        "is_in_water": true, "is_fall_flying": true, "is_flying": true
    }})));
    assert!(!ask(json!({"minecraft:flags": {"is_in_water": false}})));
    assert!(!ask(json!({"minecraft:flags": {"is_fall_flying": false}})));
    // Creative flight is flying without a glide.
    let player = EntityView {
        flying: true,
        ..mob("minecraft:player")
    };
    assert!(entity(
        &json!({"minecraft:flags": {"is_flying": true, "is_fall_flying": false}}),
        &player,
        &Flat,
        o
    ));
    // A non-living entity passes `is_fall_flying: false`, as vanilla's
    // `instanceof LivingEntity` arm does.
    assert!(entity(
        &json!({"minecraft:flags": {"is_fall_flying": false, "is_in_water": false}}),
        &mob("minecraft:item"),
        &Flat,
        o
    ));
}
/// `SheepPredicate.matches`: only a sheep, then the optional `sheared`
/// flag.
#[test]
fn sheep_predicate_reads_the_sheared_flag() {
    let o = [0.0; 3];
    let sheep = EntityView {
        sheep_sheared: Some(true),
        ..mob("minecraft:sheep")
    };
    assert!(entity(
        &json!({"minecraft:type_specific/sheep": {"sheared": true}}),
        &sheep,
        &Flat,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:type_specific/sheep": {"sheared": false}}),
        &sheep,
        &Flat,
        o
    ));
    assert!(entity(
        &json!({"minecraft:type_specific/sheep": {}}),
        &sheep,
        &Flat,
        o
    ));
    // Not a sheep, so even an empty predicate fails.
    assert!(!entity(
        &json!({"minecraft:type_specific/sheep": {}}),
        &mob("minecraft:cow"),
        &Flat,
        o
    ));
}
/// `CubeMobPredicate.matches`: only a cube mob, then the `size` bounds.
#[test]
fn cube_mob_predicate_reads_the_size() {
    let o = [0.0; 3];
    let slime = EntityView {
        cube_size: Some(2),
        ..mob("minecraft:slime")
    };
    assert!(entity(
        &json!({"minecraft:type_specific/cube_mob": {"size": 2}}),
        &slime,
        &Flat,
        o
    ));
    assert!(entity(
        &json!({"minecraft:type_specific/cube_mob": {
            "size": {"min": 2, "max": 3}
        }}),
        &slime,
        &Flat,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:type_specific/cube_mob": {"size": {"max": 1}}}),
        &slime,
        &Flat,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:type_specific/cube_mob": {}}),
        &mob("minecraft:zombie"),
        &Flat,
        o
    ));
    // A cube mob whose size was never set fails instead of inventing one.
    assert!(!entity(
        &json!({"minecraft:type_specific/cube_mob": {"size": 1}}),
        &mob("minecraft:slime"),
        &Flat,
        o
    ));
}
/// `RaiderPredicate.matches`: only a raider, then `has_raid` and
/// `is_captain`, both false unless the data says otherwise.
#[test]
fn raider_predicate_reads_raid_and_captain() {
    let o = [0.0; 3];
    let captain = EntityView {
        raider: Some(RaiderView {
            has_raid: false,
            is_captain: true,
        }),
        ..mob("minecraft:pillager")
    };
    assert!(entity(
        &json!({"minecraft:type_specific/raider": {
            "has_raid": false, "is_captain": true
        }}),
        &captain,
        &Flat,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:type_specific/raider": {"is_captain": false}}),
        &captain,
        &Flat,
        o
    ));
    let plain = EntityView {
        raider: Some(RaiderView {
            has_raid: false,
            is_captain: false,
        }),
        ..mob("minecraft:pillager")
    };
    assert!(entity(
        &json!({"minecraft:type_specific/raider": {}}),
        &plain,
        &Flat,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:type_specific/raider": {"has_raid": true}}),
        &plain,
        &Flat,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:type_specific/raider": {}}),
        &mob("minecraft:zombie"),
        &Flat,
        o
    ));
}
/// `PeriodicEntityTickPredicate.matches`: `entity.tickCount` modulo the
/// period, which the codec keeps positive.
#[test]
fn periodic_tick_predicate_reads_the_tick_count() {
    let o = [0.0; 3];
    let zombie = EntityView {
        tick_count: Some(20),
        ..mob("minecraft:zombie")
    };
    assert!(entity(
        &json!({"minecraft:periodic_tick": 20}),
        &zombie,
        &Flat,
        o
    ));
    assert!(entity(
        &json!({"minecraft:periodic_tick": 5}),
        &zombie,
        &Flat,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:periodic_tick": 3}),
        &zombie,
        &Flat,
        o
    ));
    // A zero period never matches; the codec only accepts positive ones.
    assert!(!entity(
        &json!({"minecraft:periodic_tick": 0}),
        &zombie,
        &Flat,
        o
    ));
    // No known tick count fails rather than inventing one.
    assert!(!entity(
        &json!({"minecraft:periodic_tick": 20}),
        &mob("minecraft:item"),
        &Flat,
        o
    ));
}
/// `LightningBoltPredicate.matches` needs a lightning bolt before it reads
/// the blocks set on fire or the entities struck.
#[test]
fn lightning_predicate_needs_a_bolt() {
    let o = [0.0; 3];
    assert!(entity(
        &json!({"minecraft:type_specific/lightning": {}}),
        &mob("minecraft:lightning_bolt"),
        &Flat,
        o
    ));
    assert!(!entity(
        &json!({"minecraft:type_specific/lightning": {}}),
        &mob("minecraft:zombie"),
        &Flat,
        o
    ));
    let bolt = EntityView {
        blocks_set_on_fire: 3,
        ..mob("minecraft:lightning_bolt")
    };
    assert!(entity(
        &json!({"minecraft:type_specific/lightning": {
            "blocks_set_on_fire": {"min": 1}
        }}),
        &bolt,
        &Flat,
        o
    ));
}
/// `entity_killed_player` by a mob's melee hit: the mob is the killer and
/// the blow's causing and direct entity.
#[test]
fn entity_killed_player_by_a_mob_names_the_mob() {
    let c = json!({
        "entity": {"minecraft:entity_type": "minecraft:polar_bear"},
        "killing_blow": {"source_entity": {"minecraft:entity_type": "minecraft:polar_bear"}}
    });
    let me = mob("minecraft:player");
    let bear = mob("minecraft:polar_bear");
    let blow = recorded_blow("minecraft:mob_attack".into(), Some(bear.clone()), [0.0; 3]);
    assert!(blow.is_direct);
    assert_eq!(
        blow.direct.as_ref().map(|e| e.kind.as_str()),
        Some("minecraft:polar_bear")
    );
    assert!(killed(&c, &me, &bear, Some(&blow), &Flat));
    let panda = mob("minecraft:panda");
    let blow = recorded_blow("minecraft:mob_attack".into(), Some(panda.clone()), [0.0; 3]);
    assert!(!killed(&c, &me, &panda, Some(&blow), &Flat));
}
/// `entity_killed_player` by a skeleton's arrow: the shooter is the
/// killer and the blow's causing entity, the arrow its direct one.
#[test]
fn entity_killed_player_by_an_arrow_names_the_shooter() {
    let c = json!({
        "entity": {"minecraft:entity_type": "minecraft:skeleton"},
        "killing_blow": {
            "direct_entity": {"minecraft:entity_type": "minecraft:arrow"},
            "source_entity": {"minecraft:entity_type": "minecraft:skeleton"},
            "is_direct": false
        }
    });
    let me = mob("minecraft:player");
    let skeleton = mob("minecraft:skeleton");
    let blow = recorded_blow(
        "minecraft:arrow".into(),
        Some(skeleton.clone()),
        [1.0, 2.0, 3.0],
    );
    assert!(!blow.is_direct);
    assert_eq!(
        blow.direct.as_ref().map(|e| e.position),
        Some([1.0, 2.0, 3.0])
    );
    assert!(killed(&c, &me, &skeleton, Some(&blow), &Flat));
    // Shot point-blank, not with an arrow: the direct entity is the skeleton.
    let melee = recorded_blow(
        "minecraft:mob_attack".into(),
        Some(skeleton.clone()),
        [0.0; 3],
    );
    assert!(!killed(&c, &me, &skeleton, Some(&melee), &Flat));
}
/// A blow with no causing entity fails a `source_entity` test, and with
/// no blow at all any `killing_blow` fails.
#[test]
fn a_blow_with_no_killer_fails_its_entity_tests() {
    let c = json!({
        "killing_blow": {"source_entity": {"minecraft:entity_type": "minecraft:zombie"}}
    });
    let me = mob("minecraft:player");
    let zombie = mob("minecraft:zombie");
    let fall = recorded_blow("minecraft:fall".into(), None, [0.0; 3]);
    assert!(fall.direct.is_none() && fall.source.is_none());
    assert!(!killed(&c, &me, &zombie, Some(&fall), &Flat));
    assert!(!killed(&c, &me, &zombie, None, &Flat));
    assert!(killed(&json!({}), &me, &zombie, None, &Flat));
}
#[test]
fn uh_oh_accepts_either_tnt_event_only_for_adult_sulfur_cubes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client/26.4.1/data/minecraft/advancement/husbandry/uh_oh.json");
    if !path.exists() {
        return;
    }
    let json = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let advancement = parse("minecraft:husbandry/uh_oh", &json).unwrap();
    assert_eq!(advancement.criteria.len(), 2);
    let player = EntityView {
        kind: "minecraft:player".into(),
        ..Default::default()
    };
    let mut target = EntityView {
        kind: "minecraft:sulfur_cube".into(),
        ..Default::default()
    };
    let mut stack = ItemView {
        id: "minecraft:tnt".into(),
        count: 1,
        ..Default::default()
    };
    for criterion in &advancement.criteria {
        assert!(item_entity(
            &criterion.conditions,
            &player,
            &target,
            &stack,
            &Flat
        ));
        let mut progress = Progress::default();
        progress.grant(&advancement.id, &criterion.name, "test");
        assert!(
            progress.done(&advancement),
            "either criterion must award Uh Oh"
        );
        target.baby = true;
        assert!(!item_entity(
            &criterion.conditions,
            &player,
            &target,
            &stack,
            &Flat
        ));
        target.baby = false;
        target.kind = "minecraft:pig".into();
        assert!(!item_entity(
            &criterion.conditions,
            &player,
            &target,
            &stack,
            &Flat
        ));
        target.kind = "minecraft:sulfur_cube".into();
        stack.id = "minecraft:stone".into();
        assert!(!item_entity(
            &criterion.conditions,
            &player,
            &target,
            &stack,
            &Flat
        ));
        stack.id = "minecraft:tnt".into();
    }
}
/// Only the criteria the held items could pass are tested; those that
/// need no particular item always are.
#[test]
fn inventory_index_keeps_the_criteria_the_items_could_pass() {
    let criteria = [
        json!({"items": [{"items": "minecraft:diamond"}]}),
        json!({"items": [{"items": "#minecraft:planks"}]}),
        json!({"items": [{"count": {"min": 2}}]}),
        json!({"items": [{"count": 1}, {"items": ["minecraft:stick", "minecraft:apple"]}]}),
        json!({"slots": {"empty": 0}}),
        json!({"items": [{"items": "#minecraft:no_such_tag"}]}),
    ];
    let mut tree = Tree::default();
    for (i, conditions) in criteria.into_iter().enumerate() {
        tree.list.push(Advancement {
            id: format!("test:{i}"),
            parent: None,
            display: None,
            criteria: vec![Criterion {
                name: "c".into(),
                trigger: "minecraft:inventory_changed".into(),
                conditions: LazyJson::new(&conditions),
            }],
            requirements: vec![vec!["c".into()]],
            rewards: Rewards::default(),
        });
        tree.by_trigger
            .entry("minecraft:inventory_changed".into())
            .or_default()
            .push((i, 0));
    }
    let index = InventoryIndex::build(&tree, |tag| match tag {
        "minecraft:planks" => vec!["minecraft:oak_planks", "minecraft:birch_planks"],
        _ => Vec::new(),
    });
    let found = |held: &[&str]| -> Vec<usize> {
        index
            .candidates(held.iter().copied())
            .into_iter()
            .map(|(ai, _)| ai)
            .collect()
    };
    assert_eq!(found(&[]), [2, 4]);
    assert_eq!(found(&["minecraft:dirt"]), [2, 4]);
    assert_eq!(
        found(&["minecraft:oak_planks", "minecraft:diamond"]),
        [0, 1, 2, 4]
    );
    assert_eq!(found(&["minecraft:apple", "minecraft:apple"]), [2, 3, 4]);
}
/// A recipe unlocked tests only the criteria that name it.
#[test]
fn recipe_index_keeps_the_criteria_of_the_recipe() {
    let mut tree = Tree::default();
    for (i, conditions) in [
        json!({"recipes": "minecraft:oak_planks"}),
        json!({"recipes": "minecraft:stick"}),
        json!({}),
        json!({"recipes": "minecraft:oak_planks"}),
    ]
    .into_iter()
    .enumerate()
    {
        tree.list.push(Advancement {
            id: format!("test:{i}"),
            parent: None,
            display: None,
            criteria: vec![Criterion {
                name: "c".into(),
                trigger: "minecraft:recipe_unlocked".into(),
                conditions: LazyJson::new(&conditions),
            }],
            requirements: vec![vec!["c".into()]],
            rewards: Rewards::default(),
        });
        tree.by_trigger
            .entry("minecraft:recipe_unlocked".into())
            .or_default()
            .push((i, 0));
    }
    tree.index_recipes();
    assert_eq!(
        tree.recipe_criteria("minecraft:oak_planks"),
        [(0, 0), (2, 0), (3, 0)]
    );
    assert_eq!(tree.recipe_criteria("minecraft:stick"), [(1, 0), (2, 0)]);
    assert_eq!(tree.recipe_criteria("minecraft:torch"), [(2, 0)]);
}
#[test]
fn bucket_axolotl_block_advancements_require_the_placed_block() {
    let ctx = Entities {
        this: None,
        origin: [0.0; 3],
        tool: None,
        block_pos: Some([0; 3]),
    };
    let stone = json!({"type":"minecraft:match_block","blocks":"minecraft:stone"});
    let wheat = json!({"type":"minecraft:match_block","blocks":"minecraft:wheat"});
    assert!(conditions(&stone, &ctx, &Flat));
    assert!(!conditions(&wheat, &ctx, &Flat));
    let absent = Entities {
        block_pos: None,
        ..ctx
    };
    assert!(!conditions(&stone, &absent, &Flat));
}
/// Data pack ids, tags and registry keys written without a namespace are
/// `minecraft:` ones (`Identifier.parse`), wherever a predicate reads one.
#[test]
fn bare_ids_and_tags_mean_minecraft() {
    let w = Flat;
    let player = EntityView {
        kind: "minecraft:player".into(),
        position: [0.5, 64.0, 0.5],
        effects: vec![EffectView {
            id: "minecraft:speed".into(),
            amplifier: 0,
            duration: 100,
            ambient: false,
            visible: true,
        }],
        ..Default::default()
    };
    let stone = ItemView {
        id: "minecraft:cobblestone".into(),
        count: 1,
        ..Default::default()
    };
    let ctx = Entities {
        this: Some(&player),
        origin: player.position,
        tool: None,
        block_pos: None,
    };
    let arrow = DamageView {
        kind: "minecraft:arrow".into(),
        ..Default::default()
    };
    let o = [0.0; 3];
    let j = |s: &str| serde_json::from_str::<Value>(s).unwrap();
    let cases = [
        (
            "item id",
            id_matches(&j(r#""cobblestone""#), "item", &stone.id, &w),
        ),
        (
            "item tag",
            id_matches(&j(r##""#stone_tool_materials""##), "item", &stone.id, &w),
        ),
        (
            "item list",
            id_matches(&j(r#"["dirt", "cobblestone"]"#), "item", &stone.id, &w),
        ),
        (
            "item predicate",
            item(&j(r#"{"items": "cobblestone"}"#), &stone, &w),
        ),
        (
            "dimension",
            location(&j(r#"{"dimension": "overworld"}"#), player.position, &w),
        ),
        (
            "biome",
            location(&j(r#"{"biomes": "plains"}"#), player.position, &w),
        ),
        (
            "entity type",
            entity(&j(r#"{"minecraft:entity_type": "player"}"#), &player, &w, o),
        ),
        (
            "sub-predicate key",
            entity(&j(r#"{"entity_type": "minecraft:player"}"#), &player, &w, o),
        ),
        (
            "effect key",
            entity(
                &j(r#"{"minecraft:effects": {"speed": {}}}"#),
                &player,
                &w,
                o,
            ),
        ),
        (
            "damage tag",
            damage_source(
                &j(r##"{"tags": [{"id": "#is_projectile", "expected": true}]}"##),
                &arrow,
                &w,
                o,
            ),
        ),
        (
            "condition type",
            conditions(
                &j(r#"{"type": "entity_properties", "entity": "this",
                    "predicate": {"minecraft:entity_type": "minecraft:player"}}"#),
                &ctx,
                &w,
            ),
        ),
        // `TagPredicate.id` is a holder set: one damage type is that type.
        (
            "damage type",
            damage_source(&j(r#"{"tags": [{"id": "arrow"}]}"#), &arrow, &w, o),
        ),
        // Near misses stay misses.
        (
            "other item",
            !id_matches(&j(r#"["dirt", "stone"]"#), "item", &stone.id, &w),
        ),
        (
            "other dimension",
            !location(&j(r#"{"dimension": "the_nether"}"#), player.position, &w),
        ),
        (
            "other effect",
            !entity(&j(r#"{"effects": {"slowness": {}}}"#), &player, &w, o),
        ),
        (
            "other damage type",
            !damage_source(&j(r#"{"tags": [{"id": "fireball"}]}"#), &arrow, &w, o),
        ),
        (
            "the type key is no sub-predicate",
            !entity(&j(r#"{"type": "player"}"#), &player, &w, o),
        ),
    ];
    let failed: Vec<&str> = cases.iter().filter(|c| !c.1).map(|c| c.0).collect();
    assert!(
        failed.is_empty(),
        "bare ids not read as minecraft: {failed:?}"
    );
}
/// A bare trigger, item or recipe id reaches the indexes as `minecraft:`.
#[test]
fn bare_ids_reach_the_trigger_and_item_indexes() {
    let a = parse(
        "test:a",
        &json!({"criteria": {
            "items": {"trigger": "inventory_changed",
                "conditions": {"items": [{"items": ["cobblestone", "#planks"]}]}},
            "recipe": {"trigger": "recipe_unlocked", "conditions": {"recipes": "stick"}}
        }}),
    )
    .unwrap();
    let mut tree = Tree::default();
    for (ci, c) in a.criteria.iter().enumerate() {
        tree.by_trigger
            .entry(c.trigger.clone())
            .or_default()
            .push((0, ci));
    }
    tree.list.push(a);
    tree.index_recipes();
    let index = InventoryIndex::build(&tree, |tag| match tag {
        "minecraft:planks" => vec!["minecraft:oak_planks"],
        _ => Vec::new(),
    });
    let mut failed = Vec::new();
    if !tree.by_trigger.contains_key("minecraft:inventory_changed") {
        failed.push("trigger");
    }
    if index.candidates(["minecraft:cobblestone"]).is_empty() {
        failed.push("item index id");
    }
    if index.candidates(["minecraft:oak_planks"]).is_empty() {
        failed.push("item index tag");
    }
    if tree.recipe_criteria("minecraft:stick").is_empty() {
        failed.push("recipe index");
    }
    assert!(
        failed.is_empty(),
        "bare ids not read as minecraft: {failed:?}"
    );
}
#[test]
fn predicates_match_tags_ranges_and_locations() {
    let w = Flat;
    let stone = ItemView {
        id: "minecraft:cobblestone".into(),
        count: 3,
        ..Default::default()
    };
    assert!(item(
        &json!({"items": "#minecraft:stone_tool_materials"}),
        &stone,
        &w
    ));
    assert!(!item(&json!({"items": "minecraft:dirt"}), &stone, &w));
    assert!(item(&json!({"count": {"min": 2}}), &stone, &w));
    let player = EntityView {
        kind: "minecraft:player".into(),
        position: [0.5, 64.0, 0.5],
        ..Default::default()
    };
    let cond = json!({
        "type": "minecraft:entity_properties",
        "entity": "this",
        "predicate": {"minecraft:location": {"structures": "minecraft:village_plains"}}
    });
    let ctx = Entities {
        this: Some(&player),
        origin: player.position,
        tool: None,
        block_pos: None,
    };
    assert!(conditions(&cond, &ctx, &w));
    let mut p = Progress::default();
    let a = parse(
        "minecraft:t",
        &json!({"criteria": {"a": {"trigger": "minecraft:tick"}, "b": {"trigger": "minecraft:tick"}},
            "requirements": [["a", "b"]]}),
    )
    .unwrap();
    assert!(!p.done(&a));
    p.grant("minecraft:t", "b", "now");
    assert!(p.done(&a));
}
/// `DisplayInfo.icon` is an `ItemStackTemplate`: the loaded icon keeps its components.
#[test]
fn a_display_icon_keeps_its_components() {
    let a = parse(
        "minecraft:t",
        &json!({
            "display": {
                "icon": {
                    "id": "minecraft:wooden_pickaxe",
                    "components": {"minecraft:enchantment_glint_override": true}
                },
                "title": "t",
                "description": "d",
                "background": "minecraft:gui/advancements/backgrounds/stone"
            },
            "criteria": {"a": {"trigger": "minecraft:tick"}}
        }),
    )
    .unwrap();
    let icon = a.display.unwrap().icon;
    assert_eq!(&*icon.item, "minecraft:wooden_pickaxe");
    assert!(icon.has_foil(None), "the glint override survives the load");
}
/// `Advancement.CODEC` refuses a file whose criteria are empty (`CRITERIA_CODEC`), a shown root
/// without a background or a child with one (`Advancement.validate`), and requirements that don't
/// name exactly the criteria defined (`AdvancementRequirements.validate`): vanilla never loads it.
#[test]
fn vanilla_refuses_advancements_its_codec_rejects() {
    let tick = json!({"a": {"trigger": "minecraft:tick"}});
    let shown = json!({"icon": {"id": "minecraft:stone"}, "title": "t", "description": "d"});
    let mut backed = shown.clone();
    backed["background"] = "minecraft:gui/advancements/backgrounds/stone".into();
    let refused = [
        json!({"criteria": {}, "rewards": {"experience": 100}}),
        json!({"criteria": tick, "display": shown}),
        json!({"parent": "minecraft:root", "criteria": tick, "display": backed}),
        json!({"criteria": tick, "requirements": [["a", "b"]]}),
        json!({"criteria": {"a": {"trigger": "minecraft:tick"}, "b": {"trigger": "minecraft:tick"}},
            "requirements": [["a"]]}),
        json!({"criteria": tick, "requirements": []}),
    ];
    for v in refused {
        assert!(parse("minecraft:t", &v).is_none(), "vanilla refuses {v}");
    }
    let loaded = [
        json!({"criteria": tick, "display": backed}),
        json!({"parent": "minecraft:root", "criteria": tick, "display": shown}),
        json!({"criteria": {"a": {"trigger": "minecraft:tick"}, "b": {"trigger": "minecraft:tick"}},
            "requirements": [["a", "b"], []]}),
    ];
    for v in loaded {
        assert!(parse("minecraft:t", &v).is_some(), "vanilla loads {v}");
    }
}
#[test]
fn layout_spreads_children_like_tree_node_position() {
    let mut tree = Tree::default();
    let shown = Display {
        icon: crate::items::ItemStack::new("minecraft:air", 1),
        title: Value::Null,
        description: Value::Null,
        frame: Frame::Task,
        background: None,
        show_toast: true,
        announce: true,
        hidden: false,
    };
    // Sorted ids; "b" names a parent that sorts after it.
    for (id, parent) in [
        ("a", Some("r")),
        ("b", Some("e")),
        ("c", Some("a")),
        ("d", Some("a")),
        ("e", Some("r")),
        ("r", None),
    ] {
        tree.by_id.insert(id.into(), tree.list.len());
        tree.list.push(Advancement {
            id: id.into(),
            parent: parent.map(Into::into),
            display: Some(shown.clone()),
            criteria: Vec::new(),
            requirements: Vec::new(),
            rewards: Rewards::default(),
        });
    }
    let kids = tree.children();
    assert_eq!(kids[5], vec![0, 4]);
    let l = tree.layout();
    assert_eq!(l[5], Some((0, 1.25)));
    assert_eq!(l[0], Some((1, 0.5)));
    assert_eq!(l[2], Some((2, 0.0)));
    assert_eq!(l[3], Some((2, 1.0)));
    assert_eq!(l[4], Some((1, 2.0)));
    assert_eq!(l[1], Some((2, 2.0)));
}
/// A tree of the given advancements, indexed as `load_with` does.
fn tree_of(list: &[(&str, Value)]) -> Tree {
    let mut tree = Tree::default();
    for (id, v) in list {
        let a = parse(id, v).expect("an advancement");
        for (ci, c) in a.criteria.iter().enumerate() {
            (tree.by_trigger.entry(c.trigger.clone()).or_default()).push((tree.list.len(), ci));
        }
        tree.by_id.insert((*id).into(), tree.list.len());
        tree.list.push(a);
    }
    tree.index_player_facts();
    tree
}
/// Whether the player `facts` match `{"type_specific/player": p}`.
fn player_matches(p: Value, facts: &PlayerFacts) -> bool {
    let me = EntityView {
        kind: "minecraft:player".into(),
        player_facts: facts.clone(),
        ..EntityView::default()
    };
    entity(&json!({"type_specific/player": p}), &me, &Flat, [0.0; 3])
}
#[test]
fn player_level_is_tested_in_its_bounds() {
    let five = PlayerFacts {
        level: Some(5),
        ..PlayerFacts::default()
    };
    for (level, expected) in [
        (json!({"min": 5}), true),
        (json!({"min": 6}), false),
        (json!({"max": 4}), false),
        (json!({"min": 1, "max": 5}), true),
        (json!(5), true),
        (json!(6), false),
    ] {
        assert_eq!(
            player_matches(json!({"level": level}), &five),
            expected,
            "{level}"
        );
    }
    // Not filled: a level asked fails, none asked passes.
    assert!(!player_matches(
        json!({"level": {"min": 0}}),
        &PlayerFacts::default()
    ));
    assert!(player_matches(json!({}), &PlayerFacts::default()));
}
#[test]
fn player_food_tests_level_and_saturation_in_their_bounds() {
    let fed = PlayerFacts {
        food: Some((17, 3.0)),
        ..PlayerFacts::default()
    };
    for (food, expected) in [
        (json!({}), true),
        (json!({"level": {"min": 17}}), true),
        (json!({"level": {"min": 18}}), false),
        (json!({"level": {"max": 16}}), false),
        (json!({"level": 17}), true),
        (json!({"saturation": {"min": 3.0}}), true),
        (json!({"saturation": {"min": 3.5}}), false),
        (json!({"saturation": {"max": 2.9}}), false),
        (
            json!({"level": {"min": 17}, "saturation": {"max": 3.0}}),
            true,
        ),
        (
            json!({"level": {"min": 17}, "saturation": {"min": 3.5}}),
            false,
        ),
        (
            json!({"level": {"min": 18}, "saturation": {"min": 3.0}}),
            false,
        ),
    ] {
        assert_eq!(
            player_matches(json!({"food": food}), &fed),
            expected,
            "{food}"
        );
    }
    // The saturation float widens to a double: 1.2f is 1.2000000476837158.
    let widened = PlayerFacts {
        food: Some((20, 1.2)),
        ..PlayerFacts::default()
    };
    assert!(player_matches(
        json!({"food": {"saturation": {"min": 1.2}}}),
        &widened
    ));
    assert!(!player_matches(
        json!({"food": {"saturation": {"max": 1.2}}}),
        &widened
    ));
    // No food known: food asked fails, even unbounded.
    assert!(!player_matches(
        json!({"food": {}}),
        &PlayerFacts::default()
    ));
}
#[test]
fn player_stats_match_each_counter_by_type_and_id() {
    let mut counts: BTreeMap<String, BTreeMap<String, i32>> = BTreeMap::new();
    (counts.entry("minecraft:custom".into()).or_default())
        .insert("minecraft:walk_one_cm".into(), 1000);
    (counts.entry("minecraft:mined".into()).or_default()).insert("minecraft:stone".into(), 3);
    let facts = PlayerFacts {
        stats: Some(counts),
        ..PlayerFacts::default()
    };
    let stat = |ty: &str, id: &str, value: Value| json!({"type": ty, "stat": id, "value": value});
    for (stats, expected) in [
        (
            vec![stat(
                "minecraft:custom",
                "minecraft:walk_one_cm",
                json!({"min": 1000}),
            )],
            true,
        ),
        (
            vec![stat(
                "minecraft:custom",
                "minecraft:walk_one_cm",
                json!({"min": 1001}),
            )],
            false,
        ),
        (
            vec![stat(
                "minecraft:custom",
                "minecraft:walk_one_cm",
                json!({"max": 999}),
            )],
            false,
        ),
        // Bare ids are `minecraft:` ones.
        (
            vec![stat("custom", "walk_one_cm", json!({"min": 1000}))],
            true,
        ),
        // The same id under another type is another counter: never counted, 0.
        (
            vec![stat(
                "minecraft:mined",
                "minecraft:walk_one_cm",
                json!({"min": 1}),
            )],
            false,
        ),
        (
            vec![stat(
                "minecraft:mined",
                "minecraft:walk_one_cm",
                json!({"max": 0}),
            )],
            true,
        ),
        (
            vec![stat("minecraft:killed", "minecraft:zombie", json!(0))],
            true,
        ),
        // Every entry must match.
        (
            vec![
                stat("minecraft:mined", "minecraft:stone", json!({"min": 3})),
                stat(
                    "minecraft:custom",
                    "minecraft:walk_one_cm",
                    json!({"min": 5000}),
                ),
            ],
            false,
        ),
        (
            vec![
                stat("minecraft:mined", "minecraft:stone", json!({"min": 3})),
                stat(
                    "minecraft:custom",
                    "minecraft:walk_one_cm",
                    json!({"min": 500}),
                ),
            ],
            true,
        ),
    ] {
        let p = json!({"stats": stats});
        assert_eq!(player_matches(p.clone(), &facts), expected, "{p}");
    }
    let walked = json!({"stats": [stat("custom", "walk_one_cm", json!({"min": 0}))]});
    assert!(!player_matches(walked, &PlayerFacts::default()));
}
#[test]
fn player_recipes_are_known_or_not_as_asked() {
    let facts = PlayerFacts {
        recipes: Some(["minecraft:iron_pickaxe".to_owned()].into()),
        ..PlayerFacts::default()
    };
    for (recipes, expected) in [
        (json!({"minecraft:iron_pickaxe": true}), true),
        (json!({"iron_pickaxe": true}), true),
        (json!({"minecraft:iron_pickaxe": false}), false),
        (json!({"minecraft:diamond_pickaxe": false}), true),
        (json!({"minecraft:diamond_pickaxe": true}), false),
        (
            json!({"minecraft:iron_pickaxe": true, "minecraft:diamond_pickaxe": true}),
            false,
        ),
    ] {
        assert_eq!(
            player_matches(json!({"recipes": recipes}), &facts),
            expected,
            "{recipes}"
        );
    }
    let unknown = json!({"recipes": {"minecraft:diamond_pickaxe": false}});
    assert!(!player_matches(unknown, &PlayerFacts::default()));
}
#[test]
fn player_advancements_are_done_or_have_their_criteria_as_asked() {
    let tick = json!({"trigger": "minecraft:tick"});
    let tree = Arc::new(tree_of(&[(
        "pack:a",
        json!({"criteria": {"x": tick, "y": tick}}),
    )]));
    let mut progress = Progress::default();
    progress.grant("pack:a", "x", "2026-11-04 12:00:00 +0000");
    let half = PlayerFacts {
        advancements: Some((tree.clone(), progress.clone())),
        ..PlayerFacts::default()
    };
    for (advancements, expected) in [
        (json!({"pack:a": true}), false),
        (json!({"pack:a": false}), true),
        (json!({"pack:a": {"x": true}}), true),
        (json!({"pack:a": {"x": false}}), false),
        (json!({"pack:a": {"y": true}}), false),
        (json!({"pack:a": {"y": false}}), true),
        (json!({"pack:a": {"x": true, "y": true}}), false),
        // A criterion the advancement doesn't have, or an advancement
        // that isn't loaded, matches nothing.
        (json!({"pack:a": {"z": false}}), false),
        (json!({"pack:missing": false}), false),
    ] {
        assert_eq!(
            player_matches(json!({"advancements": advancements}), &half),
            expected,
            "{advancements}"
        );
    }
    progress.grant("pack:a", "y", "2026-11-04 12:00:01 +0000");
    let done = PlayerFacts {
        advancements: Some((tree, progress)),
        ..PlayerFacts::default()
    };
    assert!(player_matches(
        json!({"advancements": {"pack:a": true}}),
        &done
    ));
    assert!(!player_matches(
        json!({"advancements": {"pack:a": false}}),
        &done
    ));
    let asked = json!({"advancements": {"pack:a": false}});
    assert!(!player_matches(asked, &PlayerFacts::default()));
}
#[test]
fn player_facts_are_asked_by_the_triggers_that_name_them() {
    let player = |p: Value| {
        json!({"player": [{"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:type_specific/player": p}}]})
    };
    let tree = tree_of(&[
        (
            "pack:walk",
            json!({"criteria": {"c": {"trigger": "minecraft:tick",
                "conditions": player(json!({"stats": [{"type": "minecraft:custom",
                    "stat": "minecraft:walk_one_cm", "value": {"min": 1}}]}))}}}),
        ),
        (
            "pack:milestone",
            json!({"criteria": {"c": {"trigger": "minecraft:location",
                "conditions": player(json!({"advancements": {"pack:walk": true},
                    "level": {"min": 30}}))}}}),
        ),
        (
            "pack:ref",
            json!({"criteria": {"c": {"trigger": "minecraft:inventory_changed",
                "conditions": {"player": [{"condition": "minecraft:reference",
                    "name": "pack:p"}]}}}}),
        ),
        (
            "pack:recipe",
            json!({"criteria": {"c": {"trigger": "minecraft:recipe_unlocked",
                "conditions": {"recipe": "minecraft:iron_pickaxe"}},
                "d": {"trigger": "minecraft:using_item",
                "conditions": player(json!({"gamemode": ["survival"]}))}}}),
        ),
    ]);
    let none = FactsAsked::default();
    assert_eq!(
        tree.player_facts_asked("minecraft:tick"),
        FactsAsked {
            stats: true,
            ..none
        }
    );
    assert_eq!(
        tree.player_facts_asked("minecraft:location"),
        FactsAsked {
            advancements: true,
            level: true,
            ..none
        }
    );
    assert_eq!(
        tree.player_facts_asked("minecraft:inventory_changed"),
        FactsAsked::ALL
    );
    assert_eq!(tree.player_facts_asked("minecraft:recipe_unlocked"), none);
    assert_eq!(tree.player_facts_asked("minecraft:using_item"), none);
}
/// A `player` that names a predicate file by its bare id, alone, in a list or
/// inverted, may ask anything of the player: nothing it reads is left out.
#[test]
fn a_player_condition_naming_a_predicate_file_asks_for_everything() {
    let criterion = |trigger: &str, player: Value| json!({"criteria": {"c": {"trigger": trigger, "conditions": {"player": player}}}});
    let mut tree = tree_of(&[
        (
            "pack:a",
            criterion("minecraft:bred_animals", json!("pack:p")),
        ),
        (
            "pack:b",
            criterion("minecraft:changed_dimension", json!(["pack:p"])),
        ),
        (
            "pack:c",
            criterion(
                "minecraft:placed_block",
                json!({"condition": "minecraft:inverted", "term": "pack:p"}),
            ),
        ),
        (
            "pack:d",
            criterion(
                "minecraft:using_item",
                json!({"minecraft:flags": {"is_sneaking": true}}),
            ),
        ),
    ]);
    tree.index_looking_at();
    tree.index_nbt();
    tree.index_slots();
    for named in ["bred_animals", "changed_dimension", "placed_block"] {
        let trigger = format!("minecraft:{named}");
        assert_eq!(
            tree.player_facts_asked(&trigger),
            FactsAsked::ALL,
            "{named}"
        );
        assert!(tree.may_look(&trigger), "{named}");
        assert!(tree.may_test_nbt(&trigger), "{named}");
        assert!(tree.may_test_slots(&trigger), "{named}");
    }
    let inline = "minecraft:using_item";
    assert_eq!(tree.player_facts_asked(inline), FactsAsked::default());
    assert!(!tree.may_look(inline) && !tree.may_test_nbt(inline) && !tree.may_test_slots(inline));
}
#[test]
fn a_command_predicate_asks_only_the_facts_it_names() {
    let player = |p: Value| {
        json!({"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"type_specific/player": p}})
    };
    let none = FactsAsked::default();
    for (v, expected) in [
        // Nothing of the player's records: nothing copied.
        (
            json!({"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"flags": {"is_sneaking": true}}}),
            none,
        ),
        (player(json!({"gamemode": ["survival"]})), none),
        (
            json!({"condition": "minecraft:random_chance", "chance": 0.5}),
            none,
        ),
        // A field named elsewhere than in a player predicate.
        (
            json!({"function": "minecraft:enchant_with_levels", "levels": 30,
            "conditions": [{"condition": "minecraft:inverted",
            "term": {"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:effects": {"minecraft:speed": {}}}}}]}),
            none,
        ),
        (
            player(json!({"level": {"min": 3}})),
            FactsAsked {
                level: true,
                ..none
            },
        ),
        // Nested in a list, under `inverted`, in an item modifier.
        (
            json!([{"function": "minecraft:set_count", "count": 2, "conditions": [
                {"condition": "minecraft:inverted", "term": player(json!({
                    "stats": [], "recipes": {"minecraft:bread": true}}))}]}]),
            FactsAsked {
                stats: true,
                recipes: true,
                ..none
            },
        ),
        (
            json!({"condition": "minecraft:all_of", "terms": [player(json!(
                {"advancements": {"minecraft:story/root": true}}))]}),
            FactsAsked {
                advancements: true,
                ..none
            },
        ),
        // What an entity rides, and who rides it.
        (
            json!({"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"vehicle": {"entity_type": "minecraft:pig"}}}),
            FactsAsked {
                vehicle: true,
                ..none
            },
        ),
        (
            json!({"condition": "minecraft:inverted", "term": {
            "condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:passenger": {}}}}),
            FactsAsked {
                passengers: true,
                ..none
            },
        ),
        // A predicate file could ask anything.
        (
            json!({"condition": "reference", "name": "pack:p"}),
            FactsAsked::ALL,
        ),
        (
            json!([{"function": "minecraft:reference", "name": "pack:m"}]),
            FactsAsked::ALL,
        ),
    ] {
        assert_eq!(facts_asked_in(&v), expected, "{v}");
    }
}
#[test]
fn a_command_builds_the_entitys_nbt_for_a_predicate_that_may_test_it() {
    let entity = |predicate: Value| {
        let kind = "minecraft:entity_properties";
        json!({"type": kind, "entity": "this", "predicate": predicate})
    };
    for (v, asks) in [
        (entity(json!({"nbt": "{Tags:[\"a\"]}"})), true),
        (entity(json!({":nbt": "{}"})), true),
        (
            json!({"type": "all_of", "terms": [entity(json!({"minecraft:nbt": "{}"}))]}),
            true,
        ),
        (json!({"type": "inverted", "term": "pack:file"}), true),
        (json!({"condition": "reference", "name": "pack:a"}), true),
        (
            json!({"type": "set_count", "count": 2, "condition": "pack:file"}),
            true,
        ),
        (json!(["pack:modifier"]), true),
        (entity(json!({"entity_type": ["pig", "cow"]})), false),
        (
            json!({"condition": "minecraft:random_chance", "chance": 0.5}),
            false,
        ),
        (json!({"type": "set_lore", "lore": ["nbt"]}), false),
    ] {
        assert_eq!(nbt_asked_in(&v), asks, "{v}");
    }
}
#[test]
fn saved_dates_read_back_to_their_instant() {
    for secs in [0, 951_782_400, 1_792_216_800, 4_107_542_399] {
        assert_eq!(date_millis(&date_text(secs)), Some(secs * 1000));
    }
    assert_eq!(
        date_millis("2026-10-17 07:30:00 +0200"),
        date_millis("2026-10-17 05:30:00 +0000")
    );
    assert_eq!(date_millis("not a date"), None);
}
#[test]
fn a_date_outside_the_range_is_not_a_date() {
    // the year would overflow the arithmetic; a month or day that does not exist is no date either
    assert_eq!(date_millis("999999999999999 01-01 10:00:00 +0000"), None);
    assert_eq!(
        date_millis("9223372036854775807-05-05 10:00:00 +0000"),
        None
    );
    assert_eq!(date_millis("2026-13-01 10:00:00 +0000"), None);
    assert_eq!(date_millis("2026-05-00 10:00:00 +0000"), None);
    assert_eq!(date_millis(""), None);
}
#[test]
fn simulate_progression_advancements() {
    let mut tree = Tree::default();
    let advs = [
        ("minecraft:story/root", None),
        ("minecraft:story/mine_stone", Some("story/root")),
        (
            "minecraft:story/upgrade_tools",
            Some("minecraft:story/mine_stone"),
        ),
        ("minecraft:story/smelt_iron", Some("story/upgrade_tools")),
        (
            "minecraft:story/obtain_armor",
            Some("minecraft:story/smelt_iron"),
        ),
        (
            "minecraft:story/lava_bucket",
            Some("minecraft:story/smelt_iron"),
        ),
        (
            "minecraft:story/iron_tools",
            Some("minecraft:story/smelt_iron"),
        ),
        (
            "minecraft:story/deflect_arrow",
            Some("minecraft:story/obtain_armor"),
        ),
        (
            "minecraft:story/form_obsidian",
            Some("minecraft:story/lava_bucket"),
        ),
        (
            "minecraft:story/mine_diamond",
            Some("minecraft:story/iron_tools"),
        ),
        (
            "minecraft:story/enter_the_nether",
            Some("minecraft:story/form_obsidian"),
        ),
        (
            "minecraft:story/shiny_gear",
            Some("minecraft:story/mine_diamond"),
        ),
        (
            "minecraft:story/enchant_item",
            Some("minecraft:story/mine_diamond"),
        ),
        (
            "minecraft:story/cure_zombie_villager",
            Some("minecraft:story/enter_the_nether"),
        ),
        (
            "minecraft:story/follow_ender_eye",
            Some("minecraft:story/enter_the_nether"),
        ),
        (
            "minecraft:story/enter_the_end",
            Some("minecraft:story/follow_ender_eye"),
        ),
    ];
    for (id, parent) in advs {
        let a = parse(
            id,
            &json!({
                "parent": parent,
                "criteria": {"crit": {"trigger": "minecraft:tick"}},
                "display": {"icon": {"id": "minecraft:stone"}, "title": "t", "description": "d",
                    "background": parent.is_none().then_some("minecraft:gui/advancements/backgrounds/stone")}
            }),
        )
        .unwrap();
        tree.by_id.insert(id.to_string(), tree.list.len());
        tree.list.push(a);
    }
    for i in 16..124 {
        let id = format!("minecraft:custom/{i}");
        let a = parse(
            &id,
            &json!({
                "criteria": {"crit": {"trigger": "minecraft:tick"}},
                "display": {"icon": {"id": "minecraft:stone"}, "title": "t", "description": "d",
                    "background": "minecraft:gui/advancements/backgrounds/stone"}
            }),
        )
        .unwrap();
        tree.by_id.insert(id, tree.list.len());
        tree.list.push(a);
    }
    fn get_list(tree: &Tree, target: Option<&str>, mode: &str) -> Vec<usize> {
        match target {
            None => (0..tree.list.len()).collect(),
            Some(id) => {
                let i = *tree.by_id.get(id).unwrap();
                let mut out = Vec::new();
                if mode == "until" || mode == "through" {
                    let mut p = tree.list[i].parent.as_ref();
                    while let Some(&pi) = p.and_then(|pid| tree.by_id.get(pid)) {
                        out.push(pi);
                        p = tree.list[pi].parent.as_ref();
                    }
                }
                out.push(i);
                if mode == "from" || mode == "through" {
                    let kids = tree.children();
                    fn add(kids: &[Vec<usize>], i: usize, out: &mut Vec<usize>) {
                        for &c in &kids[i] {
                            out.push(c);
                            add(kids, c, out);
                        }
                    }
                    add(&kids, i, &mut out);
                }
                out
            }
        }
    }
    fn grant(tree: &Tree, prog: &mut Progress, list: &[usize]) -> i32 {
        let mut count = 0;
        for &i in list {
            let a = &tree.list[i];
            if prog.done(a) {
                continue;
            }
            for c in &a.criteria {
                prog.grant(&a.id, &c.name, "now");
            }
            count += 1;
        }
        count
    }
    fn revoke(tree: &Tree, prog: &mut Progress, list: &[usize]) -> i32 {
        let mut count = 0;
        for &i in list {
            let a = &tree.list[i];
            let mut any = false;
            for c in &a.criteria {
                any |= prog.revoke(&a.id, &c.name);
            }
            if any {
                count += 1;
            }
        }
        count
    }

    let mut p = Progress::default();
    let until = get_list(&tree, Some("minecraft:story/smelt_iron"), "until");
    assert_eq!(grant(&tree, &mut p, &until), 4);

    let from = get_list(&tree, Some("minecraft:story/root"), "from");
    assert_eq!(grant(&tree, &mut p, &from), 12);

    let through = get_list(&tree, Some("minecraft:story/iron_tools"), "through");
    assert_eq!(revoke(&tree, &mut p, &through), 8);

    let all = get_list(&tree, None, "everything");
    let granted_everything = grant(&tree, &mut p, &all);
    assert_eq!(granted_everything, 116);
}
#[test]
fn random_chance_literal_matches_official_seeded_float_and_continuation() {
    use horizon_core::random::{LegacyRandom, RandomSource};
    let ctx = Entities {
        this: None,
        origin: [0.0; 3],
        tool: None,
        block_pos: None,
    };
    for line in include_str!("../../../../docs/parity/random-chance-seeded.jsonl").lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let mut random = LegacyRandom::new(row["seed"].as_i64().unwrap());
        let result = conditions_with(&row["input"], &ctx, &mut |v, ctx| {
            literal_random_chance(v, &mut || random.next_float())
                .unwrap_or_else(|| conditions(v, ctx, &Flat))
        });
        assert_eq!(result, row["result"].as_bool().unwrap(), "{row}");
        let next: Vec<i64> = (0..4).map(|_| random.next_long()).collect();
        let expected: Vec<i64> = row["continuation"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap())
            .collect();
        assert_eq!(next, expected, "{row}");
    }
}
#[test]
fn existing_no_random_context_and_traversal_keep_their_behavior() {
    let ctx = Entities {
        this: None,
        origin: [0.0; 3],
        tool: None,
        block_pos: None,
    };
    let z = json!({"type":"minecraft:random_chance","chance":0});
    let o = json!({"type":"minecraft:random_chance","chance":1});
    for (v, expected) in [
        (Value::Null, true),
        (json!([]), true),
        (z.clone(), false),
        (o.clone(), false),
        (json!({"type":"inverted","term":o}), true),
        (
            json!({"type":"all_of","terms":[z.clone(),Value::Null]}),
            false,
        ),
        (
            json!({"type":"any_of","terms":[z.clone(),Value::Null]}),
            true,
        ),
        (json!("h122:unsupported_reference"), false),
    ] {
        assert_eq!(conditions(&v, &ctx, &Flat), expected, "{v}");
    }
    let mut seen = vec![];
    let v = json!({"type":"any_of","terms":[{"type":"all_of","terms":[false,true]},true,false]});
    assert!(conditions_with(&v, &ctx, &mut |v, _| {
        seen.push(v.as_bool().unwrap());
        v.as_bool().unwrap()
    }));
    assert_eq!(seen, vec![false, true]);
}
#[test]
fn unsupported_chance_shapes_keep_prior_false_without_a_draw() {
    let ctx = Entities {
        this: None,
        origin: [0.0; 3],
        tool: None,
        block_pos: None,
    };
    let mut draws = 0;
    for v in [
        json!({"type":"random_chance","chance":{"type":"minecraft:uniform","min":0,"max":1}}),
        json!({"type":"random_chance"}),
        json!({"type":"random_chance","chance":"1"}),
        json!({"type":"random_chance","chance":1,"unsupported":true}),
    ] {
        assert_eq!(
            literal_random_chance(&v, &mut || {
                draws += 1;
                0.0
            }),
            None
        );
        assert!(!conditions(&v, &ctx, &Flat));
    }
    assert_eq!(draws, 0);
}

#[cfg(test)]
mod movement_model_tests {
    use super::*;

    #[test]
    fn added_model_movement_units_exact_bounds_and_squared_bounds() {
        // Source-derived model proof; no moving Java/runtime claim.
        let m = MovementView {
            per_tick: [3.0 / 20.0, -4.0 / 20.0, 0.0],
            fall_distance: 7.25,
        };
        assert_eq!(m.per_tick.map(|n| n * 20.0), [3.0, -4.0, 0.0]);
        for p in [
            json!({"x":3.0,"y":-4.0,"z":0.0}),
            json!({"x":{"min":3.0,"max":3.0}}),
            json!({"speed":5.0,"horizontal_speed":3.0,"vertical_speed":4.0,"fall_distance":7.25}),
            json!({"speed":{"min":5.0,"max":5.0}}),
            // Doubles boundsSqr maps each bound through Mth.square, including its sign.
            json!({"speed":-5.0,"horizontal_speed":{"max":-3.0}}),
            json!({}),
        ] {
            assert!(movement(&p, m), "{p}");
        }
        for p in [
            json!({"x":3.0000000001}),
            json!({"x":{"min":3.0000000001}}),
            json!({"y":{"max":-4.0000000001}}),
            json!({"speed":{"max":4.9999999999}}),
            json!({"horizontal_speed":{"min":-4.0}}),
            json!({"vertical_speed":-4.0}),
            json!({"fall_distance":{"max":7.2499999999}}),
        ] {
            assert!(!movement(&p, m), "{p}");
        }
        assert!(!movement_range(&json!(3.0000000001), 3.0, false));
        assert!(
            range_f(&json!(3.0000000001), 3.0),
            "existing global tolerance is untouched"
        );
    }

    #[test]
    fn added_model_unprojected_is_distinct_from_actual_stationary() {
        let p = json!({"minecraft:movement":{}});
        let view = EntityView {
            kind: "minecraft:pig".into(),
            ..Default::default()
        };
        // Unprojected is explicitly unsupported, not claimed Java-correct.
        assert!(!entity(&p, &view, &super::Flat, [0.0; 3]));
        let view = EntityView {
            movement: Some(MovementView {
                per_tick: [0.0; 3],
                fall_distance: 0.0,
            }),
            ..view
        };
        assert!(entity(&p, &view, &super::Flat, [0.0; 3]));
    }

    #[test]
    fn distance_reads_float_diffs() {
        // `DistancePredicate.matches`: `(float) (x0 - x1)`. 1.00000005 in
        // f64 is past 1.0 but rounds to 1.0f32 (half the f32 spacing at 1
        // is ~5.96e-8), so a max of 1.0 admits it; the f32 sums of squares
        // carry the horizontal/absolute bounds the same way.
        let a = [0.0; 3];
        let b = [1.00000005, 0.0, 0.0];
        for p in [
            json!({"x": {"max": 1.0}}),
            json!({"horizontal": {"max": 1.0}}),
            json!({"absolute": {"max": 1.0}}),
            json!({"y": {"max": 0.0}, "z": {"max": 0.0}}),
        ] {
            assert!(distance(&p, a, b), "{p}");
        }
        for p in [
            json!({"x": {"max": 1.0}}),
            json!({"horizontal": {"max": 1.0}}),
            json!({"absolute": {"max": 1.0}}),
        ] {
            // Closer only by float rounding than the squared bound allows
            // in the other direction: 1.5 stays past 1.0.
            assert!(!distance(&p, a, [1.5, 0.0, 0.0]), "{p}");
        }
        assert!(!distance(&json!({"x": {"max": 0.9999999}}), a, b));
        assert!(!distance(&json!({"horizontal": {"min": 1.5}}), a, b));
        assert!(distance(
            &json!({"x": {"max": 2.0}}),
            a,
            [2.0000001, 0.0, 0.0]
        ));
    }

    #[test]
    fn input_predicate_reads_every_held_input() {
        // `InputPredicate.matches` against `getLastClientInput`: every
        // listed field must equal the held one (`sneak` = `Input.shift`).
        let view = EntityView {
            kind: "minecraft:player".into(),
            input: InputView {
                forward: true,
                left: true,
                jump: true,
                sprint: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let player = |input: Value| json!({"minecraft:type_specific/player": {"input": input}});
        for input in [
            json!({"forward": true}),
            json!({"backward": false}),
            json!({"left": true, "right": false}),
            json!({"jump": true}),
            json!({"sneak": false}),
            json!({"sprint": true}),
            json!({}),
        ] {
            assert!(
                entity(&player(input.clone()), &view, &super::Flat, [0.0; 3]),
                "{input}"
            );
        }
        for input in [
            json!({"forward": false}),
            json!({"backward": true}),
            json!({"left": false}),
            json!({"right": true}),
            json!({"jump": false}),
            json!({"sneak": true}),
            json!({"sprint": false}),
        ] {
            assert!(
                !entity(&player(input.clone()), &view, &super::Flat, [0.0; 3]),
                "{input}"
            );
        }

        // `Input`'s flag bits (forward 1, backward 2, left 4, right 8,
        // jump 16, shift 32, sprint 64) land on the matching fields.
        assert_eq!(
            InputView::from_flags(1 | 4 | 16 | 32),
            InputView {
                forward: true,
                left: true,
                jump: true,
                shift: true,
                ..Default::default()
            }
        );
        assert_eq!(
            InputView::from_flags(2 | 8 | 64),
            InputView {
                backward: true,
                right: true,
                sprint: true,
                ..Default::default()
            }
        );
    }
}

#[test]
fn tick_filter_never_rejects_matching_entity_views() {
    struct BlockWorld {
        block_name: &'static str,
    }
    impl World for BlockWorld {
        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
        fn weather(&self) -> (bool, bool) {
            (false, false)
        }
        fn biome(&self, _: [i32; 3]) -> String {
            "minecraft:plains".into()
        }
        fn structures(&self, _: [i32; 3]) -> Vec<String> {
            Vec::new()
        }
        fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
            (self.block_name.into(), BTreeMap::new())
        }
        fn fluid(&self, _: [i32; 3]) -> Option<String> {
            None
        }
        fn can_see_sky(&self, _: [i32; 3]) -> bool {
            true
        }
        fn light(&self, _: [i32; 3]) -> i32 {
            15
        }
        fn smokey(&self, _: [i32; 3]) -> bool {
            false
        }
        fn in_tag(&self, _: &str, _: &str, _: &str) -> bool {
            false
        }
    }

    let filter_matches_view = |f: &TickFilter, e: &EntityView, w: &dyn World| -> bool {
        if f.requires_sneaking && !e.sneaking {
            return false;
        }
        if f.requires_sprinting && !e.sprinting {
            return false;
        }
        if f.requires_swimming && !e.swimming {
            return false;
        }
        if f.requires_on_fire && !e.on_fire {
            return false;
        }
        if f.requires_vehicle && e.vehicle.is_none() {
            return false;
        }
        if f.requires_effects && e.effects.is_empty() {
            return false;
        }
        for bit in 0..6 {
            if (f.requires_equipment_mask & (1 << bit)) != 0 && e.equipment[bit].is_none() {
                return false;
            }
        }
        if let Some(wanted) = &f.requires_location_block {
            let pos = [
                e.position[0].floor() as i32,
                e.position[1].floor() as i32,
                e.position[2].floor() as i32,
            ];
            if &w.block(pos).0 != wanted {
                return false;
            }
        }
        true
    };

    let predicates = [
        json!({"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"flags": {"is_sneaking": true}, "equipment": {"feet": {"items": "minecraft:leather_boots"}}}}),
        json!({"condition": "minecraft:all_of", "terms": [
            {"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"flags": {"is_sprinting": true, "is_on_fire": true}}},
            {"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"location": {"block": {"blocks": "minecraft:water"}}}}
        ]}),
        json!({"flags": {"is_swimming": true, "is_flying": true}, "stepping_on": {"block": {"blocks": "minecraft:stone"}}}),
        json!({"vehicle": {"entity_type": "minecraft:horse"}, "effects": {"minecraft:speed": {}}}),
        json!({"condition": "minecraft:inverted", "term": {"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"flags": {"is_sneaking": true}}}}),
        json!({"condition": "minecraft:any_of", "terms": [{"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"flags": {"is_sneaking": true}}}, {"flags": {"is_sprinting": true}}]}),
    ];

    let mut views = Vec::new();
    for sneaking in [false, true] {
        for sprinting in [false, true] {
            for swimming in [false, true] {
                for on_fire in [false, true] {
                    for flying in [false, true] {
                        for has_feet in [false, true] {
                            let mut eq: [Option<ItemView>; 7] = Default::default();
                            if has_feet {
                                eq[5] = Some(ItemView {
                                    id: "minecraft:leather_boots".into(),
                                    count: 1,
                                    ..Default::default()
                                });
                            }
                            views.push(EntityView {
                                kind: "minecraft:player".into(),
                                position: [0.5, 64.0, 0.5],
                                on_fire,
                                sneaking,
                                sprinting,
                                swimming,
                                flying,
                                equipment: eq,
                                vehicle: Some(Box::new(EntityView {
                                    kind: "minecraft:horse".into(),
                                    ..Default::default()
                                })),
                                effects: vec![EffectView {
                                    id: "minecraft:speed".into(),
                                    amplifier: 0,
                                    duration: 100,
                                    ambient: false,
                                    visible: true,
                                }],
                                ..Default::default()
                            });
                        }
                    }
                }
            }
        }
    }
    views.push(EntityView {
        kind: "minecraft:player".into(),
        ..Default::default()
    });

    for block_name in ["minecraft:air", "minecraft:water", "minecraft:stone"] {
        let w = BlockWorld { block_name };
        for p in &predicates {
            let mut filter = TickFilter::default();
            collect_tick_player_filter(p, &mut filter);
            for v in &views {
                let ctx = Entities {
                    this: Some(v),
                    origin: v.position,
                    tool: None,
                    block_pos: None,
                };
                if conditions(p, &ctx, &w) {
                    assert!(
                        filter_matches_view(&filter, v, &w),
                        "TickFilter rejected view accepted by conditions! pred={p} filter={filter:?} view={v:?} block={block_name}"
                    );
                }
            }
        }
    }

    // Gliding/stepping predicates must not constrain the pre-filter (safe wrt #17473).
    let mut fly_step_filter = TickFilter::default();
    collect_tick_player_filter(&predicates[2], &mut fly_step_filter);
    assert!(fly_step_filter.requires_swimming);
    assert!(filter_matches_view(
        &fly_step_filter,
        &EntityView {
            swimming: true,
            flying: false,
            ..Default::default()
        },
        &BlockWorld {
            block_name: "minecraft:air",
        }
    ));
}

#[test]
fn references_valid_fast_path_matches_full_scan() {
    let w = Flat;
    for v in [
        json!(null),
        json!([{"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"flags": {"is_sneaking": true}}}]),
        json!({"condition": "minecraft:all_of", "terms": [{"condition": "minecraft:entity_properties", "predicate": {}}]}),
        json!({"condition": "minecraft:inverted", "term": "missing:ref"}),
        json!({"condition": "minecraft:any_of", "terms": ["missing:ref"]}),
    ] {
        assert_eq!(
            references_valid(&v, &w),
            predicate_references(&v, &w, &mut BTreeSet::new()).is_ok(),
            "{v}"
        );
    }
}

fn tree_from_entries<I>(entries: I) -> Tree
where
    I: IntoIterator<Item = (String, Value)>,
{
    let mut tree = Tree::default();
    for (id, v) in entries {
        if let Some(a) = parse(&id, &v) {
            let index = tree.list.len();
            for (ci, c) in a.criteria.iter().enumerate() {
                tree.by_trigger
                    .entry(c.trigger.clone())
                    .or_default()
                    .push((index, ci));
            }
            tree.by_id.insert(id, index);
            tree.list.push(a);
        }
    }
    tree.index_tick_filters();
    tree
}

#[test]
fn progress_done_and_counts_match_empty_and_partial_states() {
    let tree = tree_from_entries([(
        "minecraft:test/a".to_owned(),
        json!({
            "criteria": {
                "c1": {"trigger": "minecraft:tick", "conditions": {"player": {"flags": {"is_sneaking": true}}}},
                "c2": {"trigger": "minecraft:tick", "conditions": {}}
            },
            "requirements": [["c1", "c2"]]
        }),
    )]);
    assert_eq!(tree.tick_filters().len(), 2);
    let a = &tree.list[0];
    let mut progress = Progress::default();
    assert!(!progress.done(a));
    assert_eq!(progress.counts(a), (0, 1));
    assert!(progress.grant(&a.id, "c1", "2026-01-01"));
    assert!(progress.done(a));
    assert_eq!(progress.counts(a), (1, 1));
}

/// A chain of predicates naming each other, too long to walk, is refused, not followed.
#[test]
fn an_endless_predicate_chain_is_refused() {
    struct Chain(BTreeMap<String, Value>);
    impl World for Chain {
        fn predicate(&self, id: &str) -> Option<&Value> {
            self.0.get(id)
        }
        fn dimension(&self) -> &str {
            unimplemented!()
        }
        fn weather(&self) -> (bool, bool) {
            unimplemented!()
        }
        fn biome(&self, _: [i32; 3]) -> String {
            unimplemented!()
        }
        fn structures(&self, _: [i32; 3]) -> Vec<String> {
            unimplemented!()
        }
        fn block(&self, _: [i32; 3]) -> (String, BTreeMap<String, String>) {
            unimplemented!()
        }
        fn fluid(&self, _: [i32; 3]) -> Option<String> {
            unimplemented!()
        }
        fn can_see_sky(&self, _: [i32; 3]) -> bool {
            unimplemented!()
        }
        fn light(&self, _: [i32; 3]) -> i32 {
            unimplemented!()
        }
        fn smokey(&self, _: [i32; 3]) -> bool {
            unimplemented!()
        }
        fn in_tag(&self, _: &str, _: &str, _: &str) -> bool {
            unimplemented!()
        }
    }
    let mut chain: BTreeMap<String, Value> = (0..100_000)
        .map(|i| {
            let next = Value::String(format!("minecraft:{}", i + 1));
            (format!("minecraft:{i}"), next)
        })
        .collect();
    let always = json!({"condition": "minecraft:all_of", "terms": []});
    chain.insert("minecraft:100000".into(), always);
    let ctx = Entities {
        this: None,
        origin: [0.0; 3],
        tool: None,
        block_pos: None,
    };
    let world = Chain(chain);
    let holds = |id: &str| conditions(&Value::String(id.into()), &ctx, &world);
    assert!(holds("minecraft:99900"));
    assert!(!holds("minecraft:0"));
}

/// `ItemPredicate.test` passes `ItemStack.EMPTY` for a count of 0: a `tick` criterion that asks for
/// it is not skipped while the slot is empty.
#[test]
fn a_tick_filter_keeps_criteria_that_ask_for_an_empty_slot() {
    let mask = |item: &Value| {
        let mut filter = TickFilter::default();
        collect_tick_player_filter(&json!({"equipment": {"mainhand": item}}), &mut filter);
        filter.requires_equipment_mask
    };
    for item in [
        json!({}),
        json!({"count": 0}),
        json!({"count": {"max": 0}}),
        json!({"items": "air"}),
        json!({"items": ["minecraft:stick", "minecraft:air"]}),
        json!({"items": "#probe:any"}),
    ] {
        assert_eq!(mask(&item), 0, "{item}");
    }
    for item in [
        json!({"count": {"min": 1}}),
        json!({"items": "minecraft:stick"}),
        json!({"items": ["minecraft:stick", "minecraft:stone"]}),
        json!({"items": "minecraft:air", "count": 1}),
    ] {
        assert_eq!(mask(&item), 1, "{item}");
    }
}

/// An advancement or predicate that names a crafted item's data in JSON finds it, numbers
/// and all; also on an item from before a result's `1` became a byte.
#[test]
fn an_item_predicate_finds_a_crafted_items_data() {
    let data = json!({"id": "minecraft:pig", "a": 1, "b": 0.5, "c": [300, 0.1]});
    for id in [
        "minecraft:custom_data",
        "minecraft:entity_data",
        "minecraft:block_entity_data",
        "minecraft:bucket_entity_data",
    ] {
        let made = crate::crafting::Template::parse(
            &json!({"id": "minecraft:stick", "count": 1, "components": {id: data}}),
        )
        .unwrap()
        .create();
        let mut older = crate::items::ItemStack::new("minecraft:stick", 1);
        older
            .data_mut()
            .set_loot_component(id, &Some(crate::scoreboard::json_to_tag(&data)));
        for (stack, age) in [(&made, "crafted now"), (&older, "crafted before")] {
            let view = ItemView::of(stack, None);
            let exact = |want: &Value| item(&json!({"components": {id: want}}), &view, &Flat);
            assert!(exact(&data), "{id}, {age}, exact");
            assert!(
                !exact(&json!({"id": "minecraft:pig", "a": 2})),
                "{id}, {age}"
            );
            if id == "minecraft:custom_data" {
                let part = |want: Value| item(&json!({"predicates": {id: want}}), &view, &Flat);
                assert!(part(json!({"a": 1})), "{id}, {age}, a part");
                assert!(part(json!({"b": 0.5})), "{id}, {age}, a part");
                assert!(!part(json!({"a": 2})), "{id}, {age}");
            }
        }
    }
}

/// The same for a crafted item inside a bundle.
#[test]
fn a_bundle_predicate_finds_a_crafted_items_data() {
    let find = |inside: &serde_json::Value, a: i32| {
        let mut bundle = crate::items::ItemStack::new("minecraft:bundle", 1);
        let contents = crate::item_data::item_json_to_tag(&json!([inside]));
        let id = "minecraft:bundle_contents";
        bundle.data_mut().set_loot_component(id, &Some(contents));
        let want = json!({"components": {"minecraft:custom_data": {"a": a}}});
        let want = json!({"predicates": {id: {"items": {"contains": [want]}}}});
        item(&want, &ItemView::of(&bundle, None), &Flat)
    };
    let stick = json!({"id": "minecraft:stick", "count": 1,
        "components": {"minecraft:custom_data": {"a": 1}}});
    assert!(find(&stick, 1));
    assert!(!find(&stick, 2));
}

/// Items are counted by whether either reading of the numbers fits each, not by one reading for all.
#[test]
fn a_bundle_predicate_counts_items_of_any_age() {
    use horizon_core::nbt::Tag;

    let data = json!({"a": 1});
    let id = "minecraft:bundle_contents";
    let old = crate::scoreboard::json_to_tag(&data);
    let new = horizon_core::json_nbt::json_to_tag(&data).unwrap();
    assert_ne!(old, new);
    let holds = |inside: &[&Tag], test: &serde_json::Value, count: i32| {
        let sticks = inside.iter().map(|data| {
            let components = Tag::compound([("minecraft:custom_data", (*data).clone())]);
            Tag::compound([
                ("id", Tag::String("minecraft:stick".into())),
                ("count", Tag::Int(1)),
                ("components", components),
            ])
        });
        let mut bundle = crate::items::ItemStack::new("minecraft:bundle", 1);
        let contents = Tag::List(sticks.collect());
        bundle.data_mut().set_loot_component(id, &Some(contents));
        let want = json!({"items": {"count": [{"test": test, "count": count}]}});
        item(
            &json!({"predicates": {id: want}}),
            &ItemView::of(&bundle, None),
            &Flat,
        )
    };
    for matcher in ["components", "predicates"] {
        let test = json!({matcher: {"minecraft:custom_data": data}});
        for inside in [vec![], vec![&old], vec![&new], vec![&old, &new, &new]] {
            for count in 0..5 {
                assert_eq!(
                    holds(&inside, &test, count),
                    count as usize == inside.len(),
                    "{matcher}, {inside:?}, {count}"
                );
            }
        }
    }
    // Text is read one way.
    let test = json!({"predicates": {"minecraft:custom_data": "{a:1}"}});
    assert!(holds(&[&old, &new], &test, 1));
}
