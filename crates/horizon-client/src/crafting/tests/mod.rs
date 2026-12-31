fn serialized<'a>(recipes: &'a super::Recipes, serializer: &str) -> Vec<&'a super::RecipeSnapshot> {
    recipes
        .by_type
        .values()
        .flat_map(|entries| entries.iter())
        .filter(|recipe| recipe.json["type"] == serializer)
        .collect()
}

fn lc() -> &'static LoopContext {
    crate::test_resources::server_loop_context()
}
use super::*;
use crate::banner::BannerLayer;
use std::fs;

pub(crate) fn registry(names: &[&str]) -> Items {
    let mut items = Items::empty();
    items.items = Arc::new(
        names
            .iter()
            .map(|name| {
                let id: Arc<str> = qualified(name).into();
                (
                    id.clone(),
                    crate::items::ItemInfo {
                        id,
                        max_stack: 64,
                        ..Default::default()
                    },
                )
            })
            .collect(),
    );
    items
}

/// A recipe type without a namespace, or with an empty one, is vanilla's, as
/// `Identifier.parse` reads it: `crafting_shapeless` and `:crafting_shapeless` are
/// `minecraft:crafting_shapeless`.
#[test]
fn a_recipe_type_without_a_namespace_is_vanillas() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("data/minecraft/recipe");
    fs::create_dir_all(&folder).unwrap();
    let recipe = |kind: &str| {
        format!(
            r#"{{"type":"{kind}","ingredients":["minecraft:stone"],"result":{{"id":"minecraft:stick","count":3}}}}"#
        )
    };
    fs::write(folder.join("bare.json"), recipe("crafting_shapeless")).unwrap();
    fs::write(folder.join("empty.json"), recipe(":crafting_shapeless")).unwrap();
    let items = registry(&["stone", "stick"]);
    let load = crate::test_resources::server_load();
    let recipes = Recipes::load(root.path(), &items, &PackOverlay::NONE, &load).unwrap();
    assert_eq!(recipes.crafting.len(), 2);
    let ids: Vec<&str> = recipes.by_type["minecraft:crafting"]
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(ids, ["minecraft:bare", "minecraft:empty"]);
}

#[test]
fn recipes_naming_unknown_items_fail_the_load_together() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("data/minecraft/recipe");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("unknown_ingredient.json"),
        r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:unknown_item"],"result":{"id":"minecraft:stick"}}"#,
    )
    .unwrap();
    fs::write(
        folder.join("unknown_result.json"),
        r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stick"],"result":{"id":"minecraft:unknown_result"}}"#,
    )
    .unwrap();
    fs::write(
        folder.join("known.json"),
        r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:stick"],"result":{"id":"minecraft:stick"}}"#,
    )
    .unwrap();
    let mut items = Items::for_tests(Default::default());
    let mut table = HashMap::new();
    table.insert(
        Arc::from("minecraft:stick"),
        crate::items::ItemInfo {
            id: Arc::from("minecraft:stick"),
            ..Default::default()
        },
    );
    items.items = Arc::new(table);

    let error = Recipes::load(
        root.path(),
        &items,
        &PackOverlay::NONE,
        &crate::test_resources::server_load(),
    )
    .err()
    .unwrap()
    .to_string();

    assert!(
        error.lines().any(|line| line.contains("unknown_ingredient")
            && line.contains("minecraft:unknown_item")
            && !line.contains("minecraft:stick")),
        "{error}"
    );
    assert!(
        error.lines().any(|line| line.contains("unknown_result")
            && line.contains("minecraft:unknown_result")
            && !line.contains("minecraft:stick")),
        "{error}"
    );
}

#[test]
fn an_ordinary_datapack_rejects_legacy_ingredient_objects() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("data/minecraft/recipe");
    fs::create_dir_all(&folder).unwrap();
    for (name, ingredient) in [
        ("item", r#"{"item":"minecraft:stone"}"#),
        ("tag", r#"{"tag":"minecraft:planks"}"#),
    ] {
        fs::write(
            folder.join(format!("{name}.json")),
            format!(
                r#"{{"type":"minecraft:crafting_shapeless","ingredients":[{ingredient}],"result":{{"id":"minecraft:stick"}}}}"#
            ),
        )
        .unwrap();
    }

    let items = registry(&["stone", "stick"]);
    let error = Recipes::load(
        root.path(),
        &items,
        &PackOverlay::NONE,
        &crate::test_resources::server_load(),
    )
    .err()
    .unwrap()
    .to_string();
    for file in ["item.json", "tag.json"] {
        assert!(
            error
                .lines()
                .any(|line| line.contains(file) && line.contains("invalid ingredient object")),
            "{error}"
        );
    }
}

/// ItemStackTemplate.apply applies the result patch after the input patch.
#[test]
fn transmute_result_patch_preserves_inheritance_and_explicit_removals() {
    let input_tag = json_tag(&serde_json::json!({
        "minecraft:damage": 5, "minecraft:lore": ["Old"]
    }));
    let (damage, extra) = crate::item_data::decode_components(Some(&input_tag));
    let input = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: "minecraft:wooden_sword".into(),
        count: 1,
        damage,
        extra,
    };
    for (components, expected_damage, removed) in [
        (
            serde_json::json!({"minecraft:custom_name": "Kept"}),
            5,
            false,
        ),
        (
            serde_json::json!({"minecraft:custom_name": "Up", "!minecraft:damage": {}}),
            0,
            true,
        ),
        (
            serde_json::json!({"minecraft:custom_name": "Zero", "minecraft:damage": 0}),
            0,
            false,
        ),
    ] {
        let template = Template::parse(&serde_json::json!({
            "id": "minecraft:stone_sword", "components": components
        }))
        .unwrap();
        let output = template.over(&input, 0);
        assert_eq!(output.item.as_ref(), "minecraft:stone_sword");
        assert_eq!(output.damage, expected_damage);
        let encoded = crate::item_data::encode_components(&output).unwrap();
        assert_eq!(
            encoded.get("minecraft:lore"),
            input_tag.get("minecraft:lore")
        );
        assert_eq!(
            encoded.get("minecraft:custom_name"),
            Some(&json_tag(&components["minecraft:custom_name"]))
        );
        assert_eq!(encoded.get("!minecraft:damage").is_some(), removed);
        // A result patch setting zero must survive until the output's prototype is
        // known: that prototype may itself start damaged after native registration.
        assert_eq!(
            encoded.get("minecraft:damage"),
            (!removed).then_some(&Tag::Int(expected_damage as i32))
        );
    }
    let mut map = input.clone();
    map.data_mut().map_post_processing = Some(1);
    let template = Template::parse(&serde_json::json!({"id": "minecraft:filled_map"})).unwrap();
    let output = template.over(&map, 0);
    assert_eq!(output.data().unwrap().map_post_processing, Some(1));
    assert!(
        crate::item_data::encode_components(&output)
            .unwrap()
            .get("minecraft:map_post_processing")
            .is_none()
    );
}

#[test]
fn result_count_is_bounded_like_vanilla() {
    let parse = |s: &str| Template::parse(&serde_json::from_str(s).unwrap());
    assert_eq!(parse(r#"{"id":"minecraft:stone"}"#).unwrap().count, 1);
    let top = parse(r#"{"id":"minecraft:stone","count":99}"#);
    assert_eq!(top.unwrap().count, 99);
    for bad in [
        "0",
        "100",
        "2147483648",
        "4294967295",
        "4294967296",
        "-1",
        "1.5",
        "\"2\"",
    ] {
        let json = format!(r#"{{"id":"minecraft:stone","count":{bad}}}"#);
        assert!(parse(&json).is_none(), "count {bad} must be rejected");
    }
}

/// A mod's recipe whose ingredient is one of NeoForge's standard shapes
/// loads and carries the resolved items, where the plain string parser
/// used to drop the file whole.
#[test]
fn a_neoforge_ingredient_recipe_loads() {
    let root = std::env::temp_dir().join(format!("horizon-neo-ingredient-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
    fs::create_dir_all(root.join("data/mymod/recipe")).unwrap();
    fs::write(
        root.join(horizon_items::content_namespaces::MARKER),
        br#"["mymod"]"#,
    )
    .unwrap();
    let recipe = r##"{
        "type": "minecraft:crafting_shapeless",
        "ingredients": [
            {"neoforge:ingredient_type": "neoforge:compound",
             "children": ["minecraft:oak_planks", "minecraft:birch_planks"]},
            {"type": "neoforge:difference",
             "base": ["minecraft:oak_planks", "minecraft:birch_planks"],
             "subtracted": "minecraft:birch_planks"}
        ],
        "result": {"id": "minecraft:stick", "count": 4}
    }"##;
    fs::write(root.join("data/mymod/recipe/treated.json"), recipe).unwrap();
    let items = registry(&["oak_planks", "birch_planks", "stick"]);
    let recipes = Recipes::load(
        &root,
        &items,
        &PackOverlay::NONE,
        &crate::test_resources::server_load(),
    )
    .unwrap();
    assert_eq!(recipes.crafting.len(), 1);
    assert_eq!(recipes.crafting[0].0, "mymod:treated");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn repeated_tag_cells_keep_their_loads_members_and_order() {
    let load = |members: &[&str]| {
        let mut items = Items::for_tests(HashMap::new());
        items.set_tags(
            crate::items::TagRegistry::Item,
            HashMap::from([(
                "test:wood".into(),
                members.iter().map(|s| s.to_string()).collect(),
            )]),
        );
        let shaped = serde_json::json!({
            "type": "minecraft:crafting_shaped", "pattern": ["AA"],
            "key": {"A": "#test:wood"}, "result": {"id": "minecraft:stick"}
        });
        Recipes::from_sources(
            &std::env::temp_dir(),
            &items,
            &PackOverlay::NONE,
            vec![("test:sticks".into(), shaped)],
            &crate::test_resources::server_load(),
        )
        .unwrap()
    };
    let old = load(&["test:oak", "test:birch"]);
    let new = load(&["test:pine"]);
    let oak = ItemStack::new("test:oak", 1);
    for (recipes, expected, accepts) in [
        (&old, &["test:oak", "test:birch"][..], true),
        (&new, &["test:pine"][..], false),
    ] {
        let listed = serialized(recipes, "minecraft:crafting_shaped");
        let cells = &listed[0].ingredients;
        assert_eq!(cells.len(), 2);
        for cell in cells {
            assert_eq!(cell.order, expected);
            assert_eq!(cell.test_in(lc(), &oak), accepts);
        }
    }
}

/// `recipes_of_type` lists what the game parsed, typed from that parse:
/// a shaped recipe with an unreadable key is in force nowhere, so it is
/// not listed, and the readable one carries its cells and result.
#[test]
fn recipes_of_type_lists_only_what_the_game_parsed() {
    let recipe = |s: &str| {
        let file = Arc::new(serde_json::from_str::<Value>(s).unwrap());
        (file.clone(), file)
    };
    let named = |name: &str, s: &str| {
        let (file, resolved) = recipe(s);
        ResolvedRecipe {
            name: format!("mymod:{name}"),
            file,
            resolved,
        }
    };
    let sources = ResolvedSources {
        recipes: vec![
            named(
                "good",
                r#"{"type":"minecraft:crafting_shaped","group":"g","pattern":["AA"," A"],
                    "key":{"A":"minecraft:stone"},"result":{"id":"minecraft:stick","count":2}}"#,
            ),
            named(
                "bad",
                r#"{"type":"minecraft:crafting_shaped","pattern":["AB"],
                    "key":{"A":"minecraft:stone","B":{"type":"mymod:nope"}},
                    "result":{"id":"minecraft:stick"}}"#,
            ),
        ],
        ..ResolvedSources::default()
    };
    let items = registry(&["stone", "stick"]);
    let recipes =
        Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
            .unwrap();
    let listed = &serialized(&recipes, "minecraft:crafting_shaped");
    assert_eq!(listed.len(), 1, "the dropped recipe is not listed");
    assert_eq!(listed[0].id, "mymod:good");
    assert_eq!(listed[0].group, "g");
    assert_eq!(listed[0].ingredients.len(), 3, "its three filled cells");
    assert_eq!(listed[0].results[0].item.as_ref(), "minecraft:stick");
    assert_eq!(listed[0].results[0].count, 2);
}

#[test]
fn recipe_rule_views_share_station_and_crafting_parses() {
    mod_platform::testing::with_recipe_types(&["example:machine"], || {
        let named = |name: &str, json: &str| {
            let file = Arc::new(serde_json::from_str::<Value>(json).unwrap());
            ResolvedRecipe {
                name: name.into(),
                resolved: file.clone(),
                file,
            }
        };
        let sources = ResolvedSources {
            recipes: vec![
                named(
                    "cut",
                    r#"{"type":"minecraft:stonecutting","ingredient":"minecraft:stone","result":{"id":"minecraft:stick","count":2}}"#,
                ),
                named(
                    "smith",
                    r#"{"type":"minecraft:smithing_transform","template":"minecraft:stick","base":"minecraft:stone","addition":"minecraft:iron_ingot","result":{"id":"minecraft:diamond"}}"#,
                ),
                named(
                    "transmute",
                    r#"{"type":"minecraft:crafting_transmute","input":"minecraft:stone","material":"minecraft:stick","material_count":{"min":2,"max":4},"add_material_count_to_result":true,"result":{"id":"minecraft:diamond","count":2,"components":{"minecraft:damage":0,"!minecraft:custom_name":{}}}}"#,
                ),
                named(
                    "trim",
                    r#"{"type":"minecraft:smithing_trim","template":"minecraft:stick","base":"minecraft:stone","addition":"minecraft:iron_ingot","pattern":"minecraft:coast"}"#,
                ),
                named("custom", r#"{"type":"example:machine","value":42}"#),
            ],
            ..ResolvedSources::default()
        };
        let items = registry(&["stone", "stick", "iron_ingot", "diamond"]);
        let root = std::env::temp_dir();
        let recipes = Recipes::from_resolved(&root, &items, &PackOverlay::NONE, &sources).unwrap();
        let stations = crate::stations::StationRecipes::from_sources(&root, &items, &sources);
        let cuts = &recipes.by_type["minecraft:stonecutting"];
        assert_eq!(cuts.len(), 1);
        let Some(crate::crafting::RecipeRule::Stonecutting { input, result }) = &cuts[0].rule
        else {
            panic!("missing stonecutting rule")
        };
        assert_eq!(input.order, ["minecraft:stone"]);
        assert_eq!(result.count, 2);
        assert_eq!(stations.stonecutting[0].result, *result);
        let smith = &serialized(&recipes, "minecraft:smithing_transform")[0];
        let Some(crate::crafting::RecipeRule::SmithingTransform { base, result, .. }) = &smith.rule
        else {
            panic!("missing smithing rule")
        };
        assert_eq!(base.order, ["minecraft:stone"]);
        assert_eq!(result.item.as_deref(), Some("minecraft:diamond"));
        assert!(
            smith.results.is_empty(),
            "smithing output inherits components"
        );
        let transmute = &serialized(&recipes, "minecraft:crafting_transmute")[0];
        let Some(crate::crafting::RecipeRule::Transmute {
            min,
            max,
            add_count,
            result,
            ..
        }) = &transmute.rule
        else {
            panic!("missing transmute rule")
        };
        assert_eq!((*min, *max, *add_count), (2, 4, true));
        assert_eq!(result.item.as_deref(), Some("minecraft:diamond"));
        let patch = result
            .components
            .as_ref()
            .expect("component patch retained");
        assert!(patch.get("minecraft:damage").is_some());
        assert!(patch.get("!minecraft:custom_name").is_some());
        let trim = &serialized(&recipes, "minecraft:smithing_trim")[0];
        let Some(crate::crafting::RecipeRule::SmithingTrim {
            pattern, addition, ..
        }) = &trim.rule
        else {
            panic!("missing smithing trim rule")
        };
        assert!(
            matches!(pattern, crate::crafting::RecipeTrimPattern::Reference(id) if id == "minecraft:coast")
        );
        assert_eq!(addition.order, ["minecraft:iron_ingot"]);
        assert!(trim.results.is_empty());
        assert!(
            transmute.results.is_empty(),
            "grid-dependent output is not fixed"
        );
        let grid = [
            Some(ItemStack::new("minecraft:stone", 1)),
            Some(ItemStack::new("minecraft:stick", 1)),
            Some(ItemStack::new("minecraft:stick", 1)),
            None,
        ];
        let output = recipes.craft(lc(), &grid, 2).expect("transmute matches");
        assert_eq!(output.item.as_ref(), "minecraft:diamond");
        assert_eq!(output.count, 4);
        let custom = &recipes.by_type["example:machine"][0];
        assert!(custom.rule.is_none());
        assert_eq!(custom.json["value"], 42);
    });
}

/// A brewing recipe's snapshot carries its typed rule: the bottle and
/// reagent potion ingredients and the fixed output stack.
#[test]
fn brewing_recipes_carry_a_typed_rule() {
    let file = Arc::new(
        serde_json::from_str::<Value>(
            r#"{"type":"minecraft:brewing",
                "input":{"item":"minecraft:potion","potion_contents":{"potions":"minecraft:water"}},
                "reagent":{"item":"minecraft:nether_wart"},
                "output":{"id":"minecraft:potion","components":{"minecraft:potion_contents":{"potion":"minecraft:awkward"}}}}"#,
        )
        .unwrap(),
    );
    let sources = ResolvedSources {
        recipes: vec![ResolvedRecipe {
            name: "brewing/test".into(),
            resolved: file.clone(),
            file,
        }],
        ..ResolvedSources::default()
    };
    let items = registry(&["potion", "nether_wart"]);
    let recipes =
        Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
            .unwrap();
    let brews = &recipes.by_type["minecraft:brewing"];
    assert_eq!(brews.len(), 1);
    let Some(crate::crafting::RecipeRule::Brewing {
        input,
        reagent,
        result,
    }) = &brews[0].rule
    else {
        panic!("missing brewing rule");
    };
    assert_eq!(input.ingredient.order, ["minecraft:potion"]);
    assert_eq!(
        input.potions.as_deref(),
        Some(&["minecraft:water".to_owned()][..])
    );
    assert_eq!(reagent.ingredient.order, ["minecraft:nether_wart"]);
    assert_eq!(reagent.potions, None);
    assert_eq!(result.item.as_ref(), "minecraft:potion");
    assert_eq!(result.potion(), Some("minecraft:awkward"));
}

#[test]
fn recipe_template_patch_survives_special_and_smithing_parse() {
    let items = registry(&["diamond", "white_banner", "shield", "stone"]);
    let template =
        r#"{"id":"minecraft:diamond","count":2,"components":{"minecraft:custom_data":{"rule":1}}}"#;
    let named = |name: &str, json: String| {
        let file = Arc::new(serde_json::from_str::<Value>(&json).unwrap());
        ResolvedRecipe {
            name: name.into(),
            resolved: file.clone(),
            file,
        }
    };
    let sources = ResolvedSources {
        recipes: vec![
            named(
                "banner",
                format!(
                    r#"{{"type":"minecraft:crafting_special_bannerduplicate","banner":"minecraft:white_banner","result":{template}}}"#
                ),
            ),
            named(
                "shield",
                format!(
                    r#"{{"type":"minecraft:crafting_special_shielddecoration","banner":"minecraft:white_banner","target":"minecraft:shield","result":{template}}}"#
                ),
            ),
            named(
                "smith",
                format!(
                    r#"{{"type":"minecraft:smithing_transform","base":"minecraft:stone","result":{template}}}"#
                ),
            ),
        ],
        ..ResolvedSources::default()
    };
    let recipes =
        Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
            .unwrap();
    for kind in [
        "minecraft:crafting_special_bannerduplicate",
        "minecraft:crafting_special_shielddecoration",
        "minecraft:smithing_transform",
    ] {
        let result = match serialized(&recipes, kind)[0].rule.as_ref().unwrap() {
            crate::crafting::RecipeRule::BannerDuplicate { result, .. }
            | crate::crafting::RecipeRule::ShieldDecoration { result, .. }
            | crate::crafting::RecipeRule::SmithingTransform { result, .. } => result,
            _ => panic!("wrong rule"),
        };
        assert_eq!(result.item.as_deref(), Some("minecraft:diamond"));
        assert_eq!(result.count, 2);
        assert_eq!(
            result
                .components
                .as_ref()
                .unwrap()
                .get("minecraft:custom_data")
                .unwrap()
                .get("rule"),
            Some(&Tag::Byte(1))
        );
    }
}

#[test]
fn all_special_rule_variants_project_from_loaded_recipes() {
    let cases = [
        (
            "crafting_special_bannerduplicate",
            r#"{"banner":"test:banner","result":"test:banner"}"#,
        ),
        (
            "crafting_special_shielddecoration",
            r#"{"banner":"test:banner","target":"test:shield","result":"test:shield"}"#,
        ),
        (
            "crafting_dye",
            r#"{"target":"test:target","dye":"test:dye","result":"test:result"}"#,
        ),
        (
            "crafting_imbue",
            r#"{"source":"test:source","material":"test:material","result":"test:result"}"#,
        ),
        (
            "crafting_special_bookcloning",
            r#"{"source":"test:source","material":"test:material","allowed_generations":{"min":0,"max":2},"result":"test:result"}"#,
        ),
        (
            "crafting_special_firework_rocket",
            r#"{"shell":"test:shell","fuel":"test:fuel","star":"test:star","result":"test:result"}"#,
        ),
        (
            "crafting_special_firework_star",
            r#"{"dye":"test:dye","fuel":"test:fuel","trail":"test:trail","twinkle":"test:twinkle","shapes":{"star":"test:shape"},"result":"test:result"}"#,
        ),
        (
            "crafting_special_firework_star_fade",
            r#"{"dye":"test:dye","target":"test:target","result":"test:result"}"#,
        ),
        (
            "crafting_special_mapextending",
            r#"{"map":"test:map","material":"test:material","result":"test:result"}"#,
        ),
        (
            "crafting_decorated_pot",
            r#"{"back":"test:back","left":"test:left","right":"test:right","front":"test:front","result":"test:result"}"#,
        ),
        ("crafting_special_repairitem", "{}"),
    ];
    let sources = ResolvedSources {
        recipes: cases
            .iter()
            .map(|(kind, json)| {
                let mut v: Value = serde_json::from_str(json).unwrap();
                v["type"] = format!("minecraft:{kind}").into();
                let file = Arc::new(v);
                ResolvedRecipe {
                    name: format!("test:{kind}"),
                    resolved: file.clone(),
                    file,
                }
            })
            .collect(),
        ..ResolvedSources::default()
    };
    let items = registry(&[
        "test:banner",
        "test:shield",
        "test:target",
        "test:dye",
        "test:result",
        "test:source",
        "test:material",
        "test:shell",
        "test:fuel",
        "test:star",
        "test:trail",
        "test:twinkle",
        "test:shape",
        "test:map",
        "test:back",
        "test:left",
        "test:right",
        "test:front",
    ]);
    let recipes =
        Recipes::from_resolved(&std::env::temp_dir(), &items, &PackOverlay::NONE, &sources)
            .unwrap();
    for (kind, _) in cases {
        let entries = serialized(&recipes, &format!("minecraft:{kind}"));
        assert_eq!(entries.len(), 1, "{kind}");
        let rule = entries[0].rule.as_ref().expect(kind);
        use crate::crafting::RecipeRule as R;
        assert!(
            matches!(
                (kind, rule),
                (
                    "crafting_special_bannerduplicate",
                    R::BannerDuplicate { .. }
                ) | (
                    "crafting_special_shielddecoration",
                    R::ShieldDecoration { .. }
                ) | ("crafting_dye", R::Dye { .. })
                    | ("crafting_imbue", R::Imbue { .. })
                    | ("crafting_special_bookcloning", R::BookCloning { .. })
                    | ("crafting_special_firework_rocket", R::FireworkRocket { .. })
                    | ("crafting_special_firework_star", R::FireworkStar { .. })
                    | (
                        "crafting_special_firework_star_fade",
                        R::FireworkStarFade { .. }
                    )
                    | ("crafting_special_mapextending", R::MapExtending { .. })
                    | ("crafting_decorated_pot", R::DecoratedPot { .. })
                    | ("crafting_special_repairitem", R::RepairItem)
            ),
            "{kind}: {rule:?}"
        );
        assert!(entries[0].results.is_empty(), "{kind} is dynamic");
    }
}

/// NeoForge's standard ingredient shapes resolve to their flat item
/// lists; a kind the loader doesn't know still fails the file.
#[test]
fn an_unclaimed_ingredient_kind_fails_and_dedup_keeps_order() {
    let items = Items::for_tests(HashMap::new());
    let json = |s: &str| serde_json::from_str::<Value>(s).unwrap();
    assert!(
        Ingredient::parse(&json(r#"{"type":"mymod:aspect","aspect":"fire"}"#), &items).is_none()
    );
    assert!(Ingredient::parse(&json(r#"{"type":"minecraft:future_shape"}"#), &items).is_none());
    assert!(Ingredient::parse(&json(r#"{"type":"aspect"}"#), &items).is_none());
    let mut list = vec!["b".to_string(), "a".to_string(), "b".to_string()];
    mod_api::__private::dedup_keep_order(&mut list);
    assert_eq!(list, vec!["b".to_string(), "a".to_string()]);
}

/// NeoForge's shapes keep their children, and matching a concrete
/// stack asks each child its own way — any for compound, all for
/// intersection, base-but-not-subtracted for difference. A mod's own
/// kind among the children answers through its hook the same way
/// (proven on a staged build).
#[test]
fn nested_shapes_test_each_child_their_own_way() {
    let items = Items::for_tests(HashMap::new());
    let parse =
        |s: &str| Ingredient::parse(&serde_json::from_str::<Value>(s).unwrap(), &items).unwrap();
    let stack = |n: &str| ItemStack::new(n, 1);
    let compound = parse(
        r#"{"type":"neoforge:compound","children":["minecraft:oak_planks","minecraft:birch_planks"]}"#,
    );
    assert!(compound.children.is_some(), "the children stay with it");
    assert!(compound.test_in(lc(), &stack("minecraft:oak_planks")));
    assert!(compound.test_in(lc(), &stack("minecraft:birch_planks")));
    assert!(!compound.test_in(lc(), &stack("minecraft:stone")));
    let inter = parse(
        r#"{"type":"neoforge:intersection","ingredients":["minecraft:oak_planks",["minecraft:oak_planks","minecraft:birch_planks"]]}"#,
    );
    assert!(inter.test_in(lc(), &stack("minecraft:oak_planks")));
    assert!(!inter.test_in(lc(), &stack("minecraft:birch_planks")));
    let diff = parse(
        r#"{"type":"neoforge:difference","base":["minecraft:oak_planks","minecraft:birch_planks"],"subtracted":"minecraft:birch_planks"}"#,
    );
    assert!(diff.test_in(lc(), &stack("minecraft:oak_planks")));
    assert!(!diff.test_in(lc(), &stack("minecraft:birch_planks")));
}

#[test]
fn neoforge_ingredient_shapes_parse() {
    let mut tags = HashMap::new();
    tags.insert(
        "minecraft:planks".to_owned(),
        ["minecraft:oak_planks", "minecraft:birch_planks"]
            .iter()
            .map(|s| s.to_string())
            .collect::<HashSet<_>>(),
    );
    let items = Items::for_tests(tags);
    let json = |s: &str| serde_json::from_str::<Value>(s).unwrap();
    // Compound (`CompoundIngredient`): any child matching is enough —
    // the union of their items, a tag beside an item gives both.
    let union = Ingredient::parse(
        &json(r##"{"neoforge:ingredient_type":"neoforge:compound","children":["#minecraft:planks","minecraft:stone"]}"##),
        &items)
    .unwrap();
    // The tag's items come from a HashSet: their order is not fixed.
    let mut all = union.order.clone();
    all.sort();
    assert_eq!(
        all,
        [
            "minecraft:birch_planks",
            "minecraft:oak_planks",
            "minecraft:stone"
        ]
    );
    // Intersection: every child must match — only the items all name.
    let both = Ingredient::parse(
        &json(r##"{"type":"neoforge:intersection","children":["#minecraft:planks","minecraft:oak_planks"]}"##),
        &items)
    .unwrap();
    assert_eq!(both.order, ["minecraft:oak_planks"]);
    // Difference: the base without the subtracted.
    let no_oak = Ingredient::parse(
        &json(r##"{"type":"neoforge:difference","base":"#minecraft:planks","subtracted":"minecraft:oak_planks"}"##),
        &items)
    .unwrap();
    assert_eq!(no_oak.order, ["minecraft:birch_planks"]);
    // An empty intersection and an unknown kind fail the file, as today.
    let empty = Ingredient::parse(
        &json(
            r#"{"type":"neoforge:intersection","children":["minecraft:oak_planks","minecraft:birch_planks"]}"#,
        ),
        &items,
    );
    assert!(empty.is_none());
    let unknown = Ingredient::parse(&json(r#"{"type":"mymod:aspect","aspect":"fire"}"#), &items);
    assert!(unknown.is_none());
}

fn ingredient(items: &[&str]) -> Ingredient {
    Ingredient::of(items.iter().map(|s| (*s).to_owned()).collect())
}
fn patterned(item: &str) -> ItemStack {
    let mut s = ItemStack::new(item, 1);
    s.data_mut().banner_patterns = vec![BannerLayer::new("minecraft:cross", "red")];
    s
}
/// About vanilla's count of cooking recipes: four kinds, ingredients of
/// one to twelve items, overlapping (several recipes take some items).
fn cooking_book() -> Recipes {
    let kinds = ["smelting", "blasting", "smoking", "campfire_cooking"];
    let cooking = (0..320usize)
        .map(|i| Cooking {
            id: format!("r{i}"),
            category: "misc".into(),
            group: String::new(),
            kind: kinds[i % 4].into(),
            ingredient: Ingredient::of(
                (0..1 + i % 12)
                    .map(|k| format!("minecraft:item_{}", (i * 7 + k * 13) % 400))
                    .collect(),
            ),
            result: ItemStack::new("minecraft:stone", 1),
            experience: 0.1,
            time: 200,
        })
        .collect::<Vec<_>>();
    Recipes {
        mod_read_only: Vec::new(),
        mod_crafting: false,
        crafting: Vec::new().into(),
        cooking: cooking.into(),
        by_type: HashMap::new(),
        meta: HashMap::new(),
        items: Default::default(),
        dye_items: Default::default(),
        prototypes: Default::default(),
        curses: HashSet::new(),
        cook_index: Default::default(),
        property_additions: PropertyAdditions::default(),
    }
}

/// A furnace's recipe lookup, once per lit furnace per tick.
#[test]
#[ignore]
fn cook_cost() {
    let recipes = cooking_book();
    let stacks: Vec<ItemStack> = (0..1000)
        .map(|n| ItemStack::new(&format!("minecraft:item_{}", n % 400), 1))
        .collect();
    let t = std::time::Instant::now();
    let a = stacks
        .iter()
        .filter(|s| recipes.cook_scan(lc(), "smelting", s).cloned().is_some())
        .count();
    let before = t.elapsed().as_secs_f64() * 1e3;
    recipes.cook(lc(), "smelting", &stacks[0]);
    let t = std::time::Instant::now();
    let b = stacks
        .iter()
        .filter(|s| recipes.cook(lc(), "smelting", s).is_some())
        .count();
    let after = t.elapsed().as_secs_f64() * 1e3;
    assert_eq!(a, b);
    println!("1000 furnace lookups (scan and clone -> index): {before:.3} ms -> {after:.3} ms");
}
fn run(special: &Special, cells: &[ItemStack]) -> Option<ItemStack> {
    run_in(lc(), special, cells)
}
fn run_in(context: &LoopContext, special: &Special, cells: &[ItemStack]) -> Option<ItemStack> {
    let recipes = Recipes {
        mod_read_only: Vec::new(),
        mod_crafting: false,
        crafting: Vec::new().into(),
        cooking: Vec::new().into(),
        by_type: HashMap::new(),
        meta: HashMap::new(),
        items: Default::default(),
        dye_items: Default::default(),
        prototypes: Default::default(),
        curses: HashSet::new(),
        cook_index: Default::default(),
        property_additions: PropertyAdditions::default(),
    };
    let ctx = Context {
        recipes: &recipes,
        context,
        map_scale: &|_| None,
    };
    let mut grid: Vec<Option<ItemStack>> = cells.iter().cloned().map(Some).collect();
    grid.resize(9, None);
    let input = Input::of(&grid, 3)?;
    let stacks = InputStacks::from_input(&input);
    special
        .matches(&ctx, &input, stacks.as_slice())
        .then(|| special.assemble(&ctx, &input, stacks.as_slice()))
        .flatten()
}

mod matching_tests;
