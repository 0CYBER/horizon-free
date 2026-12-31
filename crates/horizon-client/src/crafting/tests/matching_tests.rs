use super::*;

#[test]
fn recipe_ids_keep_the_first_matching_spelling_after_edits() {
    let mut recipes = Recipes::empty();
    for (id, count) in [
        ("mod:other", 1),
        ("oak", 2),
        ("minecraft:oak", 3),
        ("oak", 4),
    ] {
        recipes.crafting.push((
            id.into(),
            Recipe::Shapeless {
                ingredients: vec![ingredient(&["minecraft:oak_log"])],
                result: Template::parse(&serde_json::json!({"id":"minecraft:stick","count":count}))
                    .unwrap(),
            },
        ));
    }
    let grid = [Some(ItemStack::new("minecraft:oak_log", 1))];
    let check = |recipes: &Recipes| {
        for id in [
            "mod:other",
            "oak",
            "minecraft:oak",
            "minecraft:minecraft:oak",
            "missing",
        ] {
            let bare = id.strip_prefix("minecraft:").unwrap_or(id);
            let first = recipes.crafting.iter().find(|(n, _)| n == id || n == bare);
            assert_eq!(
                recipes.recipe(id).map(std::ptr::from_ref),
                first.map(|(_, r)| std::ptr::from_ref(r)),
                "{id}"
            );
            let (name, stack) = recipes
                .find_hinted(lc(), Crafter::NOBODY, &grid, 1, Some(id), &|_| None)
                .unwrap();
            let (expected, recipe) = first.unwrap_or(&recipes.crafting[0]);
            let Recipe::Shapeless { result, .. } = recipe else {
                unreachable!()
            };
            assert_eq!(
                (name, stack.count),
                (expected.as_str(), result.count),
                "{id}"
            );
        }
    };
    check(&recipes);
    recipes.crafting.swap(1, 2);
    check(&recipes);
    recipes.crafting[2].0 = "mod:renamed".into();
    check(&recipes);
    assert!(recipes.recipe("mod:renamed").is_some());
    assert!(recipes.recipe_matches(lc(), "minecraft:minecraft:oak", &grid, 1));
}

#[test]
fn cooking_ids_strip_one_prefix_but_placement_strips_all() {
    let mut recipes = cooking_book();
    recipes.cooking.truncate(3);
    for (recipe, id) in recipes
        .cooking
        .iter_mut()
        .zip(["oak", "minecraft:oak", "oak"])
    {
        recipe.id = id.into();
    }
    for id in ["oak", "minecraft:oak", "minecraft:minecraft:oak", "missing"] {
        let bare = id.strip_prefix("minecraft:").unwrap_or(id);
        let expected = recipes.cooking.iter().find(|c| c.id == bare);
        assert_eq!(
            recipes.cooking_recipe(id).map(|c| &c.ingredient.items),
            expected.map(|c| &c.ingredient.items),
            "{id}"
        );
    }
    let placement = recipes.placement("minecraft:minecraft:oak").unwrap();
    assert_eq!(
        placement.ingredients[0].items,
        recipes.cooking[0].ingredient.items
    );
}

#[test]
fn only_types_outside_minecraft_are_custom() {
    let kind = |json: &str| {
        let v: Value = serde_json::from_str(json).unwrap();
        custom_type(&v).map(str::to_owned)
    };
    assert_eq!(
        kind(r#"{"type":"mymod:crusher"}"#).as_deref(),
        Some("mymod:crusher")
    );
    assert_eq!(kind(r#"{"type":"minecraft:smelting"}"#), None);
    assert_eq!(kind(r#"{"type":"minecraft:from_a_later_version"}"#), None);
    assert_eq!(kind(r#"{"type":"no_namespace"}"#), None);
    assert_eq!(kind(r#"{"type":7}"#), None);
    assert_eq!(kind("{}"), None);
}
/// Recipes of every type land in `by_type`, in file order, with the id the
/// file has; a data pack overrides by id and adds more; a recipe of a mod's
/// own type is kept as its file says and isn't crafted.
#[test]
fn custom_recipes_load_by_type_with_pack_override() {
    mod_platform::testing::with_recipe_types(
        &["mymod:crusher", "mymod:mixer", "pack:press"],
        || {
            let root =
                std::env::temp_dir().join(format!("horizon-custom-recipes-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
            fs::create_dir_all(root.join("data/mymod/recipe")).unwrap();
            fs::write(
                root.join(horizon_items::content_namespaces::MARKER),
                br#"["mymod"]"#,
            )
            .unwrap();
            let file = |kind: &str, tag: &str| {
                format!(r#"{{"type":"{kind}","tag":"{tag}"}}"#).into_bytes()
            };
            fs::write(
                root.join("data/mymod/recipe/a.json"),
                file("mymod:crusher", "a"),
            )
            .unwrap();
            fs::write(
                root.join("data/mymod/recipe/b.json"),
                file("mymod:crusher", "b"),
            )
            .unwrap();
            fs::write(
                root.join("data/mymod/recipe/c.json"),
                file("mymod:mixer", "c"),
            )
            .unwrap();
            fs::create_dir_all(root.join("data/mymod/recipe/deep/er")).unwrap();
            fs::write(
                root.join("data/mymod/recipe/deep/er/d.json"),
                file("mymod:mixer", "d"),
            )
            .unwrap();
            fs::write(
                root.join("data/minecraft/recipe/later.json"),
                file("minecraft:from_a_later_version", "x"),
            )
            .unwrap();
            // A vanilla type needs ingredients the loader accepts to be a recipe at all.
            let cutting = |tag: &str| {
                format!(
            r#"{{"type":"minecraft:stonecutting","tag":"{tag}","ingredient":"minecraft:stone","result":{{"id":"minecraft:stone_bricks"}}}}"#
        )
        .into_bytes()
            };
            fs::write(
                root.join("data/minecraft/recipe/iron_ingot.json"),
                cutting("vanilla-iron"),
            )
            .unwrap();
            let items = registry(&["stone", "stone_bricks"]);
            let error = Recipes::load(
                &root,
                &items,
                &PackOverlay::NONE,
                &crate::test_resources::server_load(),
            )
            .err()
            .unwrap()
            .to_string();
            assert!(
                error.contains("later.json") && error.contains("minecraft:from_a_later_version"),
                "{error}"
            );
            fs::remove_file(root.join("data/minecraft/recipe/later.json")).unwrap();
            let recipes = Recipes::load(
                &root,
                &items,
                &PackOverlay::NONE,
                &crate::test_resources::server_load(),
            )
            .unwrap();
            let ids = |kind: &str| -> Vec<String> {
                recipes.by_type[kind].iter().map(|r| r.id.clone()).collect()
            };
            assert_eq!(ids("mymod:crusher"), ["mymod:a", "mymod:b"]);
            assert_eq!(ids("mymod:mixer"), ["mymod:c", "mymod:deep/er/d"]);
            // A `minecraft` type 26.3 doesn't have is no recipe, as in `RecipeManager`.
            assert!(
                !recipes
                    .by_type
                    .contains_key("minecraft:from_a_later_version")
            );
            // Vanilla's types answer through the same table (a type the game doesn't parse keeps its file;
            // one it parses and drops, `minecraft:smelting` with no result, is no recipe).
            assert_eq!(ids("minecraft:stonecutting"), ["minecraft:iron_ingot"]);
            // Not crafted, and no recipe-book meta of their own.
            assert!(recipes.crafting.is_empty() && recipes.cooking.is_empty());
            assert!(!recipes.meta.keys().any(|k| k.starts_with("mymod:")));
            // A pack replaces `mymod:b`, and adds `pack:d` and a `minecraft:p` of its own type.
            let packs = [
                (
                    "recipe/mymod:b".to_owned(),
                    vec![file("mymod:crusher", "pack-b")],
                ),
                ("recipe/pack:d".to_owned(), vec![file("mymod:crusher", "d")]),
                (
                    "recipe/minecraft:iron_ingot".to_owned(),
                    vec![cutting("pack-iron")],
                ),
                (
                    "recipe/minecraft:p".to_owned(),
                    vec![file("pack:press", "p")],
                ),
            ];
            let recipes = Recipes::load(
                &root,
                &items,
                &PackOverlay::new(&packs),
                &crate::test_resources::server_load(),
            )
            .unwrap();
            let crusher = &recipes.by_type["mymod:crusher"];
            assert_eq!(
                crusher.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                ["mymod:a", "mymod:b", "pack:d"]
            );
            assert_eq!(crusher[1].json["tag"], "pack-b");
            assert_eq!(recipes.by_type["pack:press"][0].id, "minecraft:p");
            assert_eq!(
                recipes.by_type["minecraft:stonecutting"][0].json["tag"],
                "pack-iron"
            );
            let _ = fs::remove_dir_all(&root);
        },
    );
}
#[test]
fn a_recipe_result_needs_an_item_and_a_sane_count() {
    let result = |json: &str| recipe_result(&serde_json::from_str(json).unwrap());
    let stack = result(r#"{"id":"minecraft:iron_ingot","count":2}"#).unwrap();
    assert_eq!((&*stack.item, stack.count), ("minecraft:iron_ingot", 2));
    assert_eq!(result(r#"{"id":"minecraft:iron_ingot"}"#).unwrap().count, 1);
    assert!(result(r#"{"count":2}"#).is_none());
    assert!(result(r#"{"id":"minecraft:iron_ingot","count":0}"#).is_none());
}
#[test]
fn a_recipe_result_can_be_a_bare_item_id() {
    // `ItemStackTemplate.CODEC` falls back to `Item.CODEC`: `"result": "mod:item"` is one item.
    let result = |json: &str| recipe_result(&serde_json::from_str(json).unwrap());
    let stack = result(r#""ruby:ruby""#).unwrap();
    assert_eq!((&*stack.item, stack.count), ("ruby:ruby", 1));
    // The `item` key of older versions is no `id`, and a number names no item.
    assert!(result(r#"{"item":"ruby:ruby"}"#).is_none());
    assert!(result("42").is_none());
}
#[test]
fn a_shapeless_recipe_makes_the_item_its_bare_result_names() {
    let root = std::env::temp_dir().join(format!("horizon-bare-result-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
    fs::write(
        root.join("data/minecraft/recipe/bare.json"),
        br#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:flint"],"result":"minecraft:stick"}"#,
    )
    .unwrap();
    let items = registry(&["flint", "stick"]);
    let recipes = Recipes::load(
        &root,
        &items,
        &PackOverlay::NONE,
        &crate::test_resources::server_load(),
    )
    .unwrap();
    let grid = [Some(ItemStack::new("minecraft:flint", 1)), None, None, None];
    let (_, made) = recipes.find(lc(), &grid, 2).unwrap();
    assert_eq!((&*made.item, made.count), ("minecraft:stick", 1));
    let _ = fs::remove_dir_all(&root);
}

/// ResourceManagerRegistryLoadTask registers by resource-file Identifier,
/// and RecipeMap keeps that order when taking the first matching recipe,
/// for the crafting grid and the furnaces alike.
#[test]
fn recipe_selection_follows_resource_file_order() {
    let root = std::env::temp_dir().join(format!("horizon-recipe-order-{}", std::process::id()));
    fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
    let items = Items::for_tests(HashMap::new());
    let crafting = |item: &str| {
        serde_json::json!({
            "type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:flint"],
            "result": {"id": item}
        })
    };
    let smelting = |item: &str| {
        serde_json::json!({
            "type": "minecraft:smelting", "ingredient": "minecraft:flint",
            "result": {"id": item}
        })
    };
    let flint = ItemStack::new("minecraft:flint", 1);
    let cases = [
        (vec!["minecraft:z_pick", "parity:a_pick"], "parity:a_pick"),
        (
            vec!["a_priority:z_pick", "z_priority:a_pick"],
            "z_priority:a_pick",
        ),
        (
            vec!["z_priority:equal", "a_priority:equal"],
            "a_priority:equal",
        ),
        // File names include .json: '-' sorts before the parent's '.'.
        (
            vec!["parity:prefix", "parity:prefix-early"],
            "parity:prefix-early",
        ),
        (vec!["z_pick", "parity:a_pick"], "parity:a_pick"),
    ];
    let kinds: [(&str, &dyn Fn(&str) -> serde_json::Value); 2] =
        [("crafting", &crafting), ("smelting", &smelting)];
    for (ids, expected) in cases {
        for (kind, recipe) in kinds {
            for reverse in [false, true] {
                let mut sources: Vec<_> = ids
                    .iter()
                    .map(|id| (id.to_string(), recipe("minecraft:stick")))
                    .collect();
                if reverse {
                    sources.reverse();
                }
                let recipes = Recipes::from_sources(
                    &root,
                    &items,
                    &PackOverlay::NONE,
                    sources,
                    &crate::test_resources::server_load(),
                )
                .unwrap();
                let (id, result) = match kind {
                    "crafting" => recipes.find(lc(), &[Some(flint.clone())], 1).unwrap(),
                    _ => {
                        let c = recipes.cook(lc(), "minecraft:smelting", &flint).unwrap();
                        (c.id.as_str(), c.result.clone())
                    }
                };
                assert_eq!(
                    id, expected,
                    "{kind}, input order: {ids:?}, reversed={reverse}"
                );
                assert_eq!(&*result.item, "minecraft:stick");
            }
        }
    }
    let _ = fs::remove_dir_all(&root);
}

/// A recipe whose `neoforge:conditions` hold loads, one whose don't is
/// silently absent, from the root's own files and a pack's alike.
#[test]
fn load_conditions_gate_recipes() {
    mod_platform::testing::with_recipe_types(&["mymod:crusher"], || {
        let root = std::env::temp_dir().join(format!("horizon-conditions-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        fs::write(
            root.join(horizon_items::content_namespaces::MARKER),
            br#"["mymod"]"#,
        )
        .unwrap();
        fs::write(
            root.join(horizon_mod_package::enabled::MARKER),
            br#"{"mymod":"both"}"#,
        )
        .unwrap();
        let file = |conditions: &str, tag: &str| {
            format!(
                r#"{{"type":"mymod:crusher","tag":"{tag}","neoforge:conditions":{conditions}}}"#
            )
            .into_bytes()
        };
        // `mymod` is in the root, `ic2` is not.
        fs::write(
            root.join("data/minecraft/recipe/yes.json"),
            file(r#"[{"type":"neoforge:mod_loaded","modid":"mymod"}]"#, "yes"),
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/recipe/no.json"),
            file(r#"[{"type":"neoforge:mod_loaded","modid":"ic2"}]"#, "no"),
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/recipe/inverted.json"),
            file(
                r#"[{"type":"neoforge:not","value":{"type":"neoforge:mod_loaded","modid":"ic2"}}]"#,
                "inverted",
            ),
        )
        .unwrap();
        let items = Items::for_tests(HashMap::new());
        let recipes = Recipes::load(
            &root,
            &items,
            &PackOverlay::NONE,
            &crate::test_resources::server_load(),
        )
        .unwrap();
        let ids = &recipes.by_type["mymod:crusher"];
        assert_eq!(
            ids.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["minecraft:inverted", "minecraft:yes"]
        );
        // A pack's gated file answers the same gate.
        let packs = [(
            "recipe/minecraft:pack_yes".to_owned(),
            vec![file(r#"[{"type":"neoforge:true"}]"#, "pack_yes")],
        )];
        let recipes = Recipes::load(
            &root,
            &items,
            &PackOverlay::new(&packs),
            &crate::test_resources::server_load(),
        )
        .unwrap();
        let ids = &recipes.by_type["mymod:crusher"];
        assert!(ids.iter().any(|r| r.id == "minecraft:pack_yes"));
        let _ = fs::remove_dir_all(&root);
    });
}
/// A pack's recipe filter removes a recipe and swaps a mod recipe's input
/// in the loaded tables, after the packs are merged.
#[test]
fn recipe_filters_remove_and_swap() {
    mod_platform::testing::with_recipe_types(&["mymod:crusher"], || {
        let root = std::env::temp_dir().join(format!("horizon-filters-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        let crusher = |input: &str| {
            format!(
                r#"{{"type":"mymod:crusher","input":"{input}","result":{{"id":"mymod:dust"}}}}"#
            )
            .into_bytes()
        };
        fs::write(
            root.join("data/minecraft/recipe/iron.json"),
            crusher("minecraft:iron_ingot"),
        )
        .unwrap();
        fs::write(
            root.join("data/minecraft/recipe/gold.json"),
            crusher("minecraft:gold_ingot"),
        )
        .unwrap();
        let filter = br##"{"filters":[
        {"id":"minecraft:gold","remove":true},
        {"type":"mymod:*","replace_input":{"from":"minecraft:iron_ingot","to":"#c:ingots/iron"}}
    ]}"##;
        let packs = [("recipe_filter/pack:f".to_owned(), vec![filter.to_vec()])];
        let items = Items::for_tests(HashMap::new());
        let recipes = Recipes::load(
            &root,
            &items,
            &PackOverlay::new(&packs),
            &crate::test_resources::server_load(),
        )
        .unwrap();
        let crushed = &recipes.by_type["mymod:crusher"];
        assert_eq!(
            crushed.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["minecraft:iron"]
        );
        assert_eq!(crushed[0].json["input"], "#c:ingots/iron");
        let _ = fs::remove_dir_all(&root);
    });
}
#[test]
fn cook_finds_the_first_recipe_the_scan_finds() {
    let recipes = cooking_book();
    for kind in [
        "smelting",
        "blasting",
        "smoking",
        "campfire_cooking",
        "other",
    ] {
        for n in 0..420 {
            let stack = ItemStack::new(&format!("minecraft:item_{n}"), 1);
            let a = recipes.cook(lc(), kind, &stack).map(|c| &c.id);
            let b = recipes.cook_scan(lc(), kind, &stack).map(|c| &c.id);
            assert_eq!(a, b, "{kind} item_{n}");
        }
    }
}

#[test]
fn banner_duplicate_copies_the_patterns_of_the_same_colour() {
    let recipe = Special::BannerDuplicate {
        banner: ingredient(&["minecraft:white_banner"]),
        result: Template::parse(&serde_json::json!("minecraft:white_banner")).unwrap(),
    };
    let source = patterned("minecraft:white_banner");
    let blank = ItemStack::new("minecraft:white_banner", 1);
    let out = run(&recipe, &[source.clone(), blank.clone()]).expect("copy");
    assert_eq!(out.data().unwrap().banner_patterns.len(), 1);
    // Two blanks, or two patterned banners, do not match.
    assert!(run(&recipe, &[blank.clone(), blank.clone()]).is_none());
    assert!(run(&recipe, &[source.clone(), source.clone()]).is_none());
    // Another colour is not in the recipe's ingredient.
    let other = ItemStack::new("minecraft:red_banner", 1);
    assert!(run(&recipe, &[source, other]).is_none());
}
#[test]
fn imbue_copies_only_the_effective_potion_contents() {
    let mut recipes = Recipes::empty();
    let empty = Tag::Compound(Default::default());
    let key = JavaString::from("minecraft:potion_contents");
    for item in ["minecraft:lingering_potion", "minecraft:tipped_arrow"] {
        Arc::make_mut(&mut recipes.prototypes).insert(
            item.to_owned(),
            [(key.clone(), empty.clone())].into_iter().collect(),
        );
    }
    recipes.crafting.push((
        "tipped_arrow".into(),
        Recipe::Special(Special::Imbue {
            source: ingredient(&["minecraft:lingering_potion"]),
            material: ingredient(&["minecraft:arrow"]),
            result: Template::parse(&serde_json::json!({"id":"minecraft:tipped_arrow","count":8}))
                .unwrap(),
        }),
    ));
    let cases = [
        (r#"{}"#, r#"{}"#),
        (
            r#"{"minecraft:potion_contents":{potion:"minecraft:healing"}}"#,
            r#"{"minecraft:potion_contents":{potion:"minecraft:healing"}}"#,
        ),
        (
            r#"{"minecraft:potion_contents":{custom_color:1234,custom_effects:[{id:"minecraft:speed",amplifier:1,duration:200}]}}"#,
            r#"{"minecraft:potion_contents":{custom_color:1234,custom_effects:[{id:"minecraft:speed",amplifier:1b,duration:200,show_icon:1b}]}}"#,
        ),
        (
            r#"{"minecraft:potion_contents":{potion:"minecraft:healing",custom_color:1234,custom_name:"horizon_test",custom_effects:[{id:"minecraft:speed",amplifier:1,duration:200}]},"minecraft:custom_name":"Do not copy"}"#,
            r#"{"minecraft:potion_contents":{potion:"minecraft:healing",custom_color:1234,custom_name:"horizon_test",custom_effects:[{id:"minecraft:speed",amplifier:1b,duration:200,show_icon:1b}]}}"#,
        ),
        (r#"{"minecraft:potion_contents":{}}"#, r#"{}"#),
        (
            r#"{"!minecraft:potion_contents":{}}"#,
            r#"{"!minecraft:potion_contents":{}}"#,
        ),
        (r#"{"minecraft:custom_name":"Do not copy"}"#, r#"{}"#),
    ];
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let make = |components: &str| {
        let (damage, extra) = crate::item_data::decode_components(Some(&parse(components)));
        let mut cells = vec![Some(ItemStack::new("minecraft:arrow", 1)); 9];
        cells[4] = Some(ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:lingering_potion", 1)
        });
        cells
    };
    for (source, expected) in cases {
        let cells = make(source);
        let (id, made) = recipes.find_outcome(lc(), &cells, 3).unwrap();
        let made = made.unwrap();
        assert_eq!(id, "tipped_arrow");
        assert_eq!((&*made.item, made.count), ("minecraft:tipped_arrow", 8));
        assert_eq!(
            crate::item_data::encode_components(&made).unwrap_or_else(|| empty.clone()),
            parse(expected),
            "source: {source}"
        );
    }
    // A prototype value is copied even when the source has no patch.
    let Tag::Compound(mut prototype) =
        parse(r#"{"minecraft:potion_contents":{potion:"minecraft:healing"}}"#)
    else {
        unreachable!()
    };
    Arc::make_mut(&mut recipes.prototypes)
        .insert("minecraft:lingering_potion".into(), prototype.clone());
    let (_, made) = recipes.find_outcome(lc(), &make("{}"), 3).unwrap();
    assert_eq!(
        crate::item_data::encode_components(&made.unwrap()),
        Some(Tag::Compound(prototype.clone()))
    );
    // Explicit empty and removal each override a nonempty source prototype.
    let (_, made) = recipes
        .find_outcome(lc(), &make(r#"{"minecraft:potion_contents":{}}"#), 3)
        .unwrap();
    assert_eq!(crate::item_data::encode_components(&made.unwrap()), None);
    let (_, made) = recipes
        .find_outcome(lc(), &make(r#"{"!minecraft:potion_contents":{}}"#), 3)
        .unwrap();
    assert_eq!(
        crate::item_data::encode_components(&made.unwrap()),
        Some(parse(r#"{"!minecraft:potion_contents":{}}"#))
    );
    // Unlike an effective empty PotionContents, no component at all removes it.
    prototype.remove(&key);
    Arc::make_mut(&mut recipes.prototypes).insert("minecraft:lingering_potion".into(), prototype);
    let (_, made) = recipes.find_outcome(lc(), &make("{}"), 3).unwrap();
    assert_eq!(
        crate::item_data::encode_components(&made.unwrap()),
        Some(parse(r#"{"!minecraft:potion_contents":{}}"#))
    );
}
#[test]
fn imbue_preserves_unrelated_result_component_overrides() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let key = JavaString::from("minecraft:potion_contents");
    let water = parse(r#"{potion:"minecraft:water"}"#);
    let cases = [
        (
            serde_json::json!({"id":"minecraft:shield","components":{
                "minecraft:banner_patterns":[],
                "minecraft:potion_contents":{"potion":"minecraft:poison"},
                "minecraft:damage":3,
            }}),
            r#"{"minecraft:banner_patterns":[{pattern:"minecraft:cross",color:"red"}]}"#,
            "minecraft:banner_patterns",
            Tag::List(Vec::new()),
            3,
            None,
        ),
        (
            serde_json::json!({"id":"minecraft:filled_map","components":{
                "minecraft:map_decorations":{},
                "minecraft:potion_contents":{"potion":"minecraft:poison"},
                "minecraft:map_post_processing":"scale",
            }}),
            r#"{"minecraft:map_decorations":{a:{type:"minecraft:mansion",x:10.5d,z:-20.0d,rotation:90.0f}}}"#,
            "minecraft:map_decorations",
            Tag::Compound(Default::default()),
            0,
            Some(1),
        ),
    ];
    for (result, defaults, marker, empty, damage, post_processing) in cases {
        let result = Template::parse(&result).unwrap();
        let item = result.item.as_deref().unwrap().to_owned();
        let mut recipes = Recipes::empty();
        let Tag::Compound(mut prototype) = parse(defaults) else {
            unreachable!()
        };
        prototype.insert(key.clone(), water.clone());
        Arc::make_mut(&mut recipes.prototypes).insert(item.clone(), prototype);
        Arc::make_mut(&mut recipes.prototypes).insert(
            "minecraft:lingering_potion".into(),
            [(key.clone(), water.clone())].into_iter().collect(),
        );
        // The context-free result template keeps an explicit empty patch
        // against a custom, nonempty prototype.
        assert_eq!(result.create().data().unwrap().other(marker), Some(&empty));
        recipes.crafting.push((
            "imbue".into(),
            Recipe::Special(Special::Imbue {
                source: ingredient(&["minecraft:lingering_potion"]),
                material: ingredient(&["minecraft:arrow"]),
                result,
            }),
        ));
        for source_patch in [
            r#"{"minecraft:potion_contents":{potion:"minecraft:healing"}}"#,
            r#"{"minecraft:potion_contents":{}}"#,
            r#"{"!minecraft:potion_contents":{}}"#,
            r#"{}"#,
        ] {
            let (source_damage, extra) =
                crate::item_data::decode_components(Some(&parse(source_patch)));
            let source = ItemStack {
                damage: source_damage,
                extra,
                ..ItemStack::new("minecraft:lingering_potion", 1)
            };
            let expected = crate::item_data::effective_components(
                &source,
                recipes.prototypes.get("minecraft:lingering_potion"),
            );
            let mut cells = vec![Some(ItemStack::new("minecraft:arrow", 1)); 9];
            cells[4] = Some(source);
            let (_, made) = recipes.find_outcome(lc(), &cells, 3).unwrap();
            let made = made.unwrap();
            assert_eq!(
                (&*made.item, made.count, made.damage),
                (item.as_str(), 1, damage)
            );
            let data = made.data().unwrap();
            // Inspect the lossless live patch: encode_components would
            // itself elide the explicit empty vanilla prototype marker.
            assert_eq!(data.other(marker), Some(&empty), "{item}, {source_patch}");
            assert_eq!(data.map_post_processing, post_processing);
            let effective =
                crate::item_data::effective_components(&made, recipes.prototypes.get(&item));
            assert_eq!(
                effective.get(&key),
                expected.get(&key),
                "{item}, {source_patch}"
            );
        }
    }
}
#[test]
fn shield_decoration_replaces_component_removals() {
    let recipe = Special::ShieldDecoration {
        banner: ingredient(&["minecraft:red_banner"]),
        target: ingredient(&["minecraft:shield"]),
        result: Template::parse(&serde_json::json!({"id":"minecraft:shield","components":{"!minecraft:base_color":{},"!minecraft:banner_patterns":{}}})).unwrap(),
    };
    let out = run(
        &recipe,
        &[
            patterned("minecraft:red_banner"),
            ItemStack::new("minecraft:shield", 1),
        ],
    )
    .unwrap();
    let patch = crate::item_data::encode_components(&out).unwrap();
    assert_eq!(
        patch.get("minecraft:base_color"),
        Some(&Tag::String("red".into()))
    );
    assert!(patch.get("minecraft:banner_patterns").is_some());
    assert!(patch.get("!minecraft:base_color").is_none());
    assert!(patch.get("!minecraft:banner_patterns").is_none());
}
#[test]
fn shield_decoration_needs_a_bare_shield() {
    let recipe = Special::ShieldDecoration {
        banner: ingredient(&["minecraft:red_banner"]),
        target: ingredient(&["minecraft:shield"]),
        result: Template::parse(&serde_json::json!("minecraft:shield")).unwrap(),
    };
    let banner = patterned("minecraft:red_banner");
    let shield = ItemStack::new("minecraft:shield", 1);
    let out = run(&recipe, &[banner.clone(), shield]).expect("decorated");
    let data = out.data().unwrap();
    assert_eq!(data.base_color.as_deref(), Some("red"));
    assert_eq!(data.banner_patterns.len(), 1);
    // A shield that already has patterns cannot be decorated again.
    assert!(run(&recipe, &[banner, out]).is_none());
}
#[test]
fn shield_decoration_of_a_broken_shield_makes_nothing() {
    let recipe = Special::ShieldDecoration {
        banner: ingredient(&["minecraft:red_banner"]),
        target: ingredient(&["minecraft:shield"]),
        result: Template::parse(&serde_json::json!("minecraft:shield")).unwrap(),
    };
    let banner = patterned("minecraft:red_banner");
    let mut shield = ItemStack::new("minecraft:shield", 1);
    shield.damage = 5;
    shield
        .data_mut()
        .other
        .push(("minecraft:max_damage".to_owned(), Tag::Int(5)));
    // ItemStackTemplate.validateStrict rejects the broken result stack.
    assert!(run(&recipe, &[banner.clone(), shield.clone()]).is_none());
    // One short of broken decorates.
    shield.damage = 4;
    assert!(run(&recipe, &[banner, shield]).is_some());
}
/// `ItemStack.validateStrict` asks the stack for its limit, not the item. A mod that lets
/// menus hold 99 of everything changes nothing.
#[test]
fn copies_past_the_stack_limit_of_the_original_make_nothing() {
    use crate::native_client_hooks::test_hooks;
    test_hooks::install();
    let menus_hold_99 = test_hooks::answering("max_stack_size", "99");
    let template = |id: &str| Template::parse(&serde_json::json!(id)).unwrap();
    let books = Special::BookCloning {
        source: ingredient(&["minecraft:written_book"]),
        material: ingredient(&["minecraft:writable_book"]),
        min: 0,
        max: 1,
        result: template("minecraft:written_book"),
    };
    let maps = Special::Transmute {
        input: ingredient(&["minecraft:filled_map"]),
        material: ingredient(&["minecraft:map"]),
        min: 1,
        max: 8,
        add_count: true,
        result: template("minecraft:filled_map"),
    };
    // Without a limit, the original has had the component removed.
    let copies = |recipe, original: &str, blank: &str, limit: Option<i32>, blanks| {
        let mut original = ItemStack::new(original, 1);
        let data = original.data_mut();
        data.written = Some(Default::default());
        data.other.push(match limit {
            Some(limit) => ("minecraft:max_stack_size".to_owned(), Tag::Int(limit)),
            None => {
                let id = "!minecraft:max_stack_size".to_owned();
                (id, Tag::Compound(Default::default()))
            }
        });
        let mut cells = vec![ItemStack::new(blank, 1); blanks];
        cells.push(original);
        run_in(&menus_hold_99, recipe, &cells).map(|made| made.count)
    };
    let book = |limit, blanks| {
        let (written, blank) = ("minecraft:written_book", "minecraft:writable_book");
        copies(&books, written, blank, limit, blanks)
    };
    assert_eq!(book(Some(1), 1), Some(1));
    assert_eq!(book(Some(1), 2), None);
    assert_eq!(book(Some(2), 2), Some(2));
    assert_eq!(book(None, 2), None);
    let map = |limit, blanks| {
        copies(
            &maps,
            "minecraft:filled_map",
            "minecraft:map",
            limit,
            blanks,
        )
    };
    assert_eq!(map(Some(1), 1), None);
    assert_eq!(map(Some(2), 1), Some(2));
    assert_eq!(map(Some(2), 2), None);
    assert_eq!(map(None, 1), None);
}
#[test]
fn shapeless_matching_assigns_each_stack_one_ingredient() {
    let any = ingredient(&["a", "b"]);
    let only_a = ingredient(&["a"]);
    let (a, b) = (ItemStack::new("a", 1), ItemStack::new("b", 1));
    // Greedy matching would give `a` to the first ingredient and fail.
    assert!(matches_all(lc(), &[any.clone(), only_a.clone()], &[&a, &b]));
    assert!(!matches_all(lc(), &[only_a.clone(), only_a], &[&a, &b]));
    assert!(!matches_all(lc(), &[any], &[&a, &b]));
}
#[test]
fn dyes_blend_like_dyed_item_color() {
    // One red dye on an undyed item gives the dye's own colour.
    assert_eq!(apply_dyes(None, &[14]), 0xB02E26);
}
#[test]
fn borrowed_input_trims_bounds_and_supports_rectangular_and_large_grids() {
    let s = |id: &str| ItemStack::new(id, 1);
    // 3x3 grid with items at (2, 1) and (1, 2): bounding box is left=1, top=1, 2x2.
    let mut grid = vec![None; 9];
    grid[5] = Some(s("a"));
    grid[7] = Some(s("b"));
    let input = Input::of(&grid, 3).unwrap();
    assert_eq!(
        (input.left, input.top, input.width, input.height),
        (1, 1, 2, 2)
    );
    assert_eq!(input.count(), 2);
    assert!(input.get(0, 0).is_none());
    assert_eq!(input.get(1, 0).map(|x| &*x.item), Some("a"));
    assert_eq!(input.get(0, 1).map(|x| &*x.item), Some("b"));
    assert!(input.get(1, 1).is_none());
    // Out-of-bounds coordinates return None rather than wrapping into another row.
    assert!(input.get(2, 0).is_none());
    assert!(input.get(0, 2).is_none());
    let order: Vec<&str> = input.iter_stacks().map(|x| &*x.item).collect();
    assert_eq!(order, ["a", "b"]);
    assert_eq!(
        input.stacks().iter().map(|x| &*x.item).collect::<Vec<_>>(),
        order
    );

    // Rectangular 2x3 view inside a stride-3 grid ignores items outside the 2-wide region.
    let rect = Input::of_rect(&grid, 3, 2, 3).unwrap();
    assert_eq!((rect.left, rect.top, rect.width, rect.height), (1, 2, 1, 1));
    assert_eq!(rect.count(), 1);
    assert_eq!(rect.get(0, 0).map(|x| &*x.item), Some("b"));

    // Large 4x4 grid (>9 occupied slots) uses the heap fallback cleanly.
    let large: Vec<Option<ItemStack>> = (0..16)
        .map(|i| (i < 12).then(|| s(&format!("item_{i}"))))
        .collect();
    let big = Input::of(&large, 4).unwrap();
    assert_eq!(big.count(), 12);
    let big_stacks = InputStacks::from_input(&big);
    assert_eq!(big_stacks.as_slice().len(), 12);
    let ings: Vec<Ingredient> = (0..12)
        .rev()
        .map(|i| ingredient(&[&format!("item_{i}")]))
        .collect();
    assert!(matches_all(lc(), &ings, big_stacks.as_slice()));
}
