use horizon_core::nbt::Tag;

fn data_remainder(items: &super::Items, stack: &super::ItemStack) -> Option<super::ItemStack> {
    items
        .get(&stack.item)?
        .crafting_remainder
        .as_deref()
        .map(|id| super::ItemStack::new(id, 1))
}

use super::*;

fn content_brewing_root(name: &str, condition: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-content-brewing-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
    std::fs::create_dir_all(root.join("data/example/recipe/brewing")).unwrap();
    std::fs::write(
        root.join(horizon_items::content_namespaces::MARKER),
        br#"["example"]"#,
    )
    .unwrap();
    std::fs::write(root.join("data/example/recipe/brewing/test.json"), format!(r#"{{"type":"minecraft:brewing","input":{{"item":"minecraft:potion"}},"reagent":{{"item":"minecraft:nether_wart"}},"output":{{"id":"minecraft:diamond"}}{condition}}}"#)).unwrap();
    root
}

#[test]
fn crafting_remainder_brewing_fuel_and_ingredient_use_current_stack() {
    let items = Items::for_tests(Default::default());
    let brewing = Brewing {
        recipes: Vec::new(),
        reagents: HashSet::new(),
        inputs: HashSet::new(),
    };
    let mut fuel = ItemStack {
        damage: 2,
        ..ItemStack::new("test:tool", 1)
    };
    fuel.data_mut().set_loot_component(
        "minecraft:brewing_fuel",
        &Some(Tag::compound([
            ("uses", Tag::Int(7)),
            ("speed_multiplier", Tag::Float(1.0_f32.to_bits())),
        ])),
    );
    let worn = |s: &ItemStack| {
        Some(ItemStack {
            count: 1,
            damage: s.damage + 1,
            ..s.clone()
        })
    };
    let mut stand = BrewingStand::new();
    stand.items[4] = Some(fuel);
    stand.tick_to_brew(&brewing, &items, &Providers::empty(), &worn);
    assert_eq!(
        stand.items[4].as_ref().map(|s| (s.damage, s.count)),
        Some((3, 1))
    );
    assert_eq!(stand.fuel, 7);
    stand.items[3] = Some(ItemStack {
        damage: 2,
        ..ItemStack::new("test:tool", 1)
    });
    let mut out = BrewTick::default();
    stand.brew(&brewing, &worn, &mut out);
    assert_eq!(
        stand.items[3].as_ref().map(|s| (s.damage, s.count)),
        Some((3, 1))
    );
    assert!(out.brewed);
    assert!(out.drops.is_empty());
}

#[test]
fn content_brewing_recipe_is_loaded() {
    let root = content_brewing_root("loaded", "");
    std::fs::create_dir_all(root.join("data/minecraft/recipe/brewing")).unwrap();
    std::fs::write(
        root.join("data/minecraft/recipe/brewing/test.json"),
        br#"{"type":"minecraft:brewing","output":{"id":"minecraft:emerald","components":{"minecraft:custom_data":{"a":0.5}}}}"#,
    )
    .unwrap();
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
    // Raw data keeps the types vanilla gives it, as an ingredient reads them.
    let made = recipes.recipes[1].output.custom_data().unwrap();
    assert_eq!(made.get(&"a".into()), Some(&Tag::Float(0.5f32.to_bits())));
    assert_eq!(recipes.recipes[0].id, "example:brewing/test");
    assert_eq!(&*recipes.recipes[0].output.item, "minecraft:diamond");
    assert_eq!(recipes.recipes[1].id, "minecraft:brewing/test");
    std::fs::remove_dir_all(root).unwrap();
}

/// Vanilla loads every `recipe/**` file and the `type` field decides:
/// a brewing recipe outside `recipe/brewing/` brews, and its reagent is
/// accepted in the stand's slot.
#[test]
fn brewing_type_outside_the_brewing_directory_loads() {
    let root = content_brewing_root("flat", "");
    std::fs::write(
        root.join("data/example/recipe/flat.json"),
        br#"{"type":"minecraft:brewing","input":{"item":"minecraft:glass_bottle"},"reagent":{"item":"minecraft:sugar"},"output":{"id":"minecraft:emerald"}}"#,
    )
    .unwrap();
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
    let flat = recipes
        .recipes
        .iter()
        .find(|r| r.id == "example:flat")
        .expect("brewing-typed file outside brewing/ is loaded");
    assert_eq!(&*flat.output.item, "minecraft:emerald");
    let found = recipes
        .find(
            &ItemStack::new("minecraft:glass_bottle", 1),
            &ItemStack::new("minecraft:sugar", 1),
        )
        .expect("the flat recipe brews");
    assert_eq!(found.id, "example:flat");
    assert!(recipes.is_reagent(&ItemStack::new("minecraft:sugar", 1)));
    std::fs::remove_dir_all(root).unwrap();
}

/// The live matcher walks the same ingredient shapes as the typed
/// snapshot (an intersection of two potion items) and qualifies a bare
/// potion id, so the recipe the snapshot describes is the one that brews.
#[test]
fn brewing_bare_potion_and_intersection_ingredient_match() {
    let root = content_brewing_root("bare", "");
    std::fs::write(
        root.join("data/example/recipe/brewing/bare.json"),
        br#"{"type":"minecraft:brewing","input":{"item":{"type":"neoforge:intersection","children":["minecraft:potion","minecraft:potion"]},"potion_contents":{"potions":"water"}},"reagent":{"item":"minecraft:nether_wart"},"output":{"id":"minecraft:potion","components":{"minecraft:potion_contents":{"potion":"minecraft:awkward"}}}}"#,
    )
    .unwrap();
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
    let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
    let wart = ItemStack::new("minecraft:nether_wart", 1);
    let found = recipes
        .find(&water, &wart)
        .expect("the bare-potion intersection recipe brews");
    assert_eq!(found.id, "example:brewing/bare");
    assert_eq!(
        found
            .input
            .potions
            .as_ref()
            .map(|p| p.contains("minecraft:water")),
        Some(true)
    );
    let poison = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:poison");
    assert_ne!(
        recipes.find(&poison, &wart).map(|r| r.id.as_str()),
        Some("example:brewing/bare")
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// A `neoforge:components` reagent brews only with a stack carrying the
/// named component, as the typed snapshot's ingredient tests it: a plain
/// stack of the named item is refused.
#[test]
fn brewing_components_reagent_needs_the_component() {
    let root = content_brewing_root("components-reagent", "");
    std::fs::write(
        root.join("data/example/recipe/brewing/damaged.json"),
        br#"{"type":"minecraft:brewing","input":{"item":"minecraft:potion"},"reagent":{"item":{"type":"neoforge:components","items":["minecraft:diamond_sword"],"components":{"minecraft:damage":5}}},"output":{"id":"minecraft:emerald"}}"#,
    )
    .unwrap();
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
    let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
    let plain = ItemStack::new("minecraft:diamond_sword", 1);
    assert_ne!(
        recipes.find(&water, &plain).map(|r| r.id.as_str()),
        Some("example:brewing/damaged")
    );
    let mut damaged = plain.clone();
    damaged.damage = 5;
    let found = recipes
        .find(&water, &damaged)
        .expect("the damaged sword brews");
    assert_eq!(found.id, "example:brewing/damaged");
    std::fs::remove_dir_all(root).unwrap();
}

/// A mod kind brews by the answer the load resolved for it, the same
/// list the typed snapshot carries, instead of failing to an empty set.
#[test]
fn brewing_custom_kind_uses_the_resolved_answer() {
    let items = Items::for_tests(Default::default());
    let sources = vec![(
        "example:brewing/custom".to_owned(),
        serde_json::json!({"type":"minecraft:brewing","input":{"item":"minecraft:glass_bottle"},"reagent":{"item":{"type":"fixture:thing","horizon:resolved_items":["minecraft:sugar"]}},"output":{"id":"minecraft:emerald"}}),
    )];
    let recipes = Brewing::from_sources(sources, &items);
    let found = recipes
        .find(
            &ItemStack::new("minecraft:glass_bottle", 1),
            &ItemStack::new("minecraft:sugar", 1),
        )
        .expect("the resolved custom kind brews");
    assert_eq!(found.id, "example:brewing/custom");
    let bottle = ItemStack::new("minecraft:glass_bottle", 1);
    let stone = ItemStack::new("minecraft:stone", 1);
    assert!(recipes.find(&bottle, &stone).is_none());
}

#[test]
fn content_brewing_recipe_condition_is_applied() {
    let root = content_brewing_root(
        "condition",
        r#", "neoforge:conditions":[{"type":"neoforge:not","value":{"type":"neoforge:true"}}]"#,
    );
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
    assert!(recipes.recipes.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn overlay_replaces_content_brewing_recipe() {
    let root = content_brewing_root("overlay", "");
    let files = [("recipe/example:brewing/test".to_owned(), vec![br#"{"type":"minecraft:brewing","input":{"item":"minecraft:potion"},"reagent":{"item":"minecraft:nether_wart"},"output":{"id":"minecraft:emerald"}}"#.to_vec()])];
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::new(&files));
    assert_eq!(recipes.recipes.len(), 1);
    assert_eq!(&*recipes.recipes[0].output.item, "minecraft:emerald");
    std::fs::remove_dir_all(root).unwrap();
}

/// `Ingredient.CODEC` (`HolderSetCodec`): a bare item id or `#tag` names
/// `minecraft`'s, so `nether_wart` matches `minecraft:nether_wart` and
/// `#planks` resolves the `minecraft:planks` tag.
#[test]
fn bare_ingredient_ids_name_minecrafts() {
    let mut tags = std::collections::HashMap::new();
    tags.insert(
        "minecraft:planks".to_owned(),
        ["minecraft:oak_planks".to_owned()]
            .into_iter()
            .collect::<HashSet<_>>(),
    );
    let items = Items::for_tests(tags);
    let item = PotionIngredient::parse(&serde_json::json!({"item": "nether_wart"}), &items);
    assert!(item.test(&ItemStack::new("minecraft:nether_wart", 1)));
    let tag = PotionIngredient::parse(&serde_json::json!({"item": "#planks"}), &items);
    assert!(tag.test(&ItemStack::new("minecraft:oak_planks", 1)));
    assert!(!tag.test(&ItemStack::new("minecraft:stone", 1)));
}

#[test]
fn a_mods_potion_is_named_coloured_and_brewed() {
    assert!(register_mod_potions([ModPotionRegistration {
        id: "gems:haste".into(),
        name: "haste".into(),
        effects: vec![("minecraft:haste".into(), 3600, 0)],
    }]));
    let haste = potion("gems:haste").unwrap();
    assert_eq!(haste.effects, [("haste", 3600, 0)]);
    assert_eq!(haste.namespaced_id(), "gems:haste");
    assert_eq!(all_potions().last().map(|p| p.id), Some("gems:haste"));
    // Haste's colour.
    assert_eq!(potion_color(Some("gems:haste")), 14270531);
    assert_eq!(
        potion_name_key("minecraft:tipped_arrow", Some("gems:haste")),
        "item.minecraft.tipped_arrow.effect.haste"
    );
    let root = content_brewing_root("mod-potion", "");
    std::fs::write(
        root.join("data/example/recipe/haste.json"),
        br#"{"type":"minecraft:brewing",
            "input":{"item":"minecraft:potion","potion_contents":{"potions":"minecraft:awkward"}},
            "reagent":{"item":"minecraft:emerald"},
            "output":{"id":"minecraft:potion",
                "components":{"minecraft:potion_contents":{"potion":"gems:haste"}}}}"#,
    )
    .unwrap();
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
    let brewed = recipes
        .find(
            &ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
            &ItemStack::new("minecraft:emerald", 1),
        )
        .unwrap();
    assert_eq!(brewed.output.potion(), Some("gems:haste"));
    std::fs::remove_dir_all(root).unwrap();
}

/// `ItemStackTemplate.CODEC` reads `output.id` via `Item.CODEC`: a bare id
/// names `minecraft`'s.
#[test]
fn bare_output_id_names_minecrafts() {
    let root = content_brewing_root("bare-output", "");
    std::fs::create_dir_all(root.join("data/minecraft/recipe/brewing")).unwrap();
    std::fs::write(
        root.join("data/minecraft/recipe/brewing/bare.json"),
        br#"{"type":"minecraft:brewing","output":{"id":"emerald"}}"#,
    )
    .unwrap();
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
    let bare = recipes
        .recipes
        .iter()
        .find(|r| r.id == "minecraft:brewing/bare")
        .unwrap();
    assert_eq!(&*bare.output.item, "minecraft:emerald");
    std::fs::remove_dir_all(root).unwrap();
}

/// `BrewingRecipe.output` is a whole `ItemStackTemplate`: a pack's
/// custom name and potion contents beyond the potion id reach the brew.
#[test]
fn output_keeps_its_components() {
    let root = content_brewing_root("components", "");
    std::fs::write(
        root.join("data/example/recipe/brewing/named.json"),
        br#"{"type":"minecraft:brewing","input":{"item":"minecraft:potion"},"reagent":{"item":"minecraft:sugar"},"output":{"id":"minecraft:splash_potion","count":2,"components":{"minecraft:custom_name":"Zoom","minecraft:potion_contents":{"potion":"minecraft:swiftness","custom_color":16711680,"custom_effects":[{"id":"minecraft:speed","duration":600,"amplifier":2}]}}}}"#,
    )
    .unwrap();
    let items = Items::for_tests(Default::default());
    let recipes = Brewing::load(&root, &items, &PackOverlay::NONE);
    let out = &recipes
        .recipes
        .iter()
        .find(|r| r.id == "example:brewing/named")
        .unwrap()
        .output;
    assert_eq!(&*out.item, "minecraft:splash_potion");
    assert_eq!(out.count, 2);
    assert_eq!(out.custom_name().as_deref(), Some("Zoom"));
    assert_eq!(out.potion(), Some("minecraft:swiftness"));
    assert_eq!(
        out.custom_potion_effects(),
        vec![("minecraft:speed".to_owned(), 600, 2)]
    );
    let color = out
        .data()
        .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == "custom_color"))
        .and_then(|(_, t)| horizon_client_core::nbt_value::number(Some(t)));
    assert_eq!(color, Some(16711680));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn stack_fuel_controls_brew_duration_and_consumption() {
    let items = Items::for_tests(Default::default());
    let brewing = Brewing {
        reagents: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
        inputs: HashSet::new(),
        recipes: vec![BrewingRecipe {
            id: "awkward".into(),
            input: PotionIngredient {
                items: ["minecraft:potion".to_owned()].into_iter().collect(),
                potions: Some(["minecraft:water".to_owned()].into_iter().collect()),
                ingredient: None,
            },
            reagent: PotionIngredient {
                items: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
                potions: None,
                ingredient: None,
            },
            output: ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
        }],
    };
    for uses in [Tag::Byte(7), Tag::Short(7), Tag::Int(7), Tag::Long(7)] {
        let mut fuel = ItemStack::new("minecraft:stone", 2);
        fuel.data_mut().set_loot_component(
            "minecraft:brewing_fuel",
            &Some(Tag::compound([
                ("uses", uses),
                ("speed_multiplier", Tag::Float(2.5_f32.to_bits())),
            ])),
        );
        let mut stand = BrewingStand::new();
        stand.items[0] = Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"));
        stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 1));
        stand.items[4] = Some(fuel);
        let providers = Providers::empty();
        stand.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s));
        assert_eq!((stand.brew_time, stand.fuel, stand.total_fuel), (160, 6, 7));
        assert_eq!(stand.items[4].as_ref().unwrap().count, 1);
        for _ in 1..160 {
            assert!(
                !stand
                    .tick(&brewing, &items, &providers, &|s| data_remainder(&items, s))
                    .brewed
            );
        }
        assert!(
            stand
                .tick(&brewing, &items, &providers, &|s| data_remainder(&items, s))
                .brewed
        );
        assert_eq!(
            stand.items[0].as_ref().unwrap().potion(),
            Some("minecraft:awkward")
        );
        assert_eq!(stand.fuel, 6);
        assert_eq!(stand.items[4].as_ref().unwrap().count, 1);
    }
}

#[test]
fn potion_colours_and_names() {
    // Swiftness: speed colour 3402751 = 0x33EBFF.
    assert_eq!(potion_color(Some("minecraft:swiftness")), 0x33EBFF);
    assert_eq!(potion_color(Some("minecraft:water")), BASE_POTION_COLOR);
    // Turtle master mixes slowness x4 and resistance x3.
    let (s, r) = (9154528u32, 9520880u32);
    let mix = |sh: u32| ((s >> sh & 255) * 4 + (r >> sh & 255) * 3) / 7;
    assert_eq!(
        potion_color(Some("minecraft:turtle_master")),
        mix(16) << 16 | mix(8) << 8 | mix(0)
    );
    assert_eq!(
        potion_name_key("minecraft:splash_potion", Some("minecraft:long_swiftness")),
        "item.minecraft.splash_potion.effect.swiftness"
    );
    // A potion or a tipped arrow is named by its contents, over its
    // item_name; one whose contents were taken off is not.
    let mut swift = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:long_swiftness");
    swift
        .data_mut()
        .set_other("minecraft:item_name", Some(Tag::String("Bottle".into())));
    assert_eq!(
        contents_name_key(&swift).as_deref(),
        Some("item.minecraft.potion.effect.swiftness")
    );
    assert_eq!(
        contents_name_key(&ItemStack::new("minecraft:splash_potion", 1)).as_deref(),
        Some("item.minecraft.splash_potion.effect.empty")
    );
    let mut own = ItemStack::new("minecraft:tipped_arrow", 1).with_potion("minecraft:poison");
    own.data_mut()
        .potion_extra
        .push(("custom_name".into(), Tag::String("luck".into())));
    assert_eq!(
        contents_name_key(&own).as_deref(),
        Some("item.minecraft.tipped_arrow.effect.luck")
    );
    let mut taken = ItemStack::new("minecraft:potion", 1);
    taken.data_mut().set_other(
        "!minecraft:potion_contents",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(contents_name_key(&taken), None);
    assert_eq!(
        contents_name_key(&ItemStack::new("minecraft:stone", 1)),
        None
    );
    assert_eq!(format_tick_duration(9600, 20.0), "08:00");
    assert_eq!(format_tick_duration(450, 20.0), "00:22");
    assert_eq!(format_tick_duration(140, 20.0), "00:07");
    assert_eq!(format_tick_duration(1800, 20.0), "01:30");
    assert_eq!(format_tick_duration(72000, 20.0), "01:00:00");
    assert_eq!(format_tick_duration(9600, 40.0), "04:00");
    let poison = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:strong_poison");
    let t = tooltip(&poison, 1.0, 20.0, &|_| None);
    assert_eq!(t[0].0, "poison II (00:21)");
    assert_eq!(POTIONS.len(), 48);
}

#[test]
fn brewing_stand_brews_after_400_ticks() {
    let mut item_tags = std::collections::HashMap::new();
    item_tags.insert("x".into(), HashSet::new());
    let items = Items::for_tests(item_tags);
    let recipe = BrewingRecipe {
        id: "awkward".into(),
        input: PotionIngredient {
            items: ["minecraft:potion".to_owned()].into_iter().collect(),
            potions: Some(["minecraft:water".to_owned()].into_iter().collect()),
            ingredient: None,
        },
        reagent: PotionIngredient {
            items: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
            potions: None,
            ingredient: None,
        },
        output: ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
    };
    let brewing = Brewing {
        reagents: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
        inputs: HashSet::new(),
        recipes: vec![recipe],
    };
    let providers = Providers::empty();
    let mut stand = BrewingStand::new();
    stand.fuel = 1;
    stand.items[0] = Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"));
    stand.items[2] = Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"));
    stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 2));
    let first = stand.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s));
    assert_eq!(first.bottles, Some([true, false, true]));
    assert_eq!((stand.brew_time, stand.fuel), (400, 0));
    let mut brewed_at = 0;
    for t in 1..=400 {
        if stand
            .tick(&brewing, &items, &providers, &|s| data_remainder(&items, s))
            .brewed
        {
            brewed_at = t;
        }
    }
    assert_eq!(brewed_at, 400);
    assert_eq!(
        stand.items[0].as_ref().unwrap().potion(),
        Some("minecraft:awkward")
    );
    // The awkward potion had no recipe and stays.
    assert_eq!(
        stand.items[2].as_ref().unwrap().potion(),
        Some("minecraft:awkward")
    );
    assert_eq!(stand.items[3].as_ref().unwrap().count, 1);
    // No fuel left: nothing more brews.
    stand.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s));
    assert_eq!(stand.brew_time, 0);
}

#[test]
fn a_brewing_stand_is_idle_only_while_its_tick_changes_nothing() {
    let mut stand = BrewingStand::new();
    assert!(!stand.idle());
    stand.last_bottles = Some([false; 3]);
    assert!(stand.idle());
    stand.items[0] = Some(ItemStack::new("minecraft:potion", 1));
    assert!(!stand.idle());
    stand.last_bottles = Some([true, false, false]);
    assert!(stand.idle());
    stand.items[4] = Some(ItemStack::new("minecraft:blaze_powder", 1));
    assert!(!stand.idle());
    stand.fuel = 3;
    assert!(stand.idle());
    stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 1));
    assert!(!stand.idle());
    stand.items[3] = None;
    stand.brew_time = 5;
    assert!(!stand.idle());
}

/// The stand sleeps while `idle`, so its tick must change nothing then: run the real
/// tick on idle stands and compare, and check a stand with fuel to take wakes.
#[test]
fn an_idle_brewing_stand_tick_changes_nothing() {
    let items = Items::for_tests(std::collections::HashMap::new());
    let brewing = Brewing {
        reagents: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
        inputs: HashSet::new(),
        recipes: vec![BrewingRecipe {
            id: "awkward".into(),
            input: PotionIngredient {
                items: ["minecraft:potion".to_owned()].into_iter().collect(),
                potions: Some(["minecraft:water".to_owned()].into_iter().collect()),
                ingredient: None,
            },
            reagent: PotionIngredient {
                items: ["minecraft:nether_wart".to_owned()].into_iter().collect(),
                potions: None,
                ingredient: None,
            },
            output: ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
        }],
    };
    let providers = Providers::empty();
    let water = || Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"));
    let stand = |bottle: bool, fuel: i32, powder: bool| {
        let mut s = BrewingStand::new();
        s.fuel = fuel;
        if bottle {
            s.items[1] = water();
        }
        if powder {
            s.items[4] = Some(ItemStack::new("minecraft:blaze_powder", 1));
        }
        s.last_bottles = Some([false, bottle, false]);
        s
    };
    for before in [
        stand(false, 0, false),
        stand(true, 0, false),
        stand(true, 5, false),
        stand(true, 5, true),
    ] {
        assert!(before.idle(), "{before:?}");
        let mut after = before.clone();
        assert_eq!(
            after.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s)),
            BrewTick::default()
        );
        assert_eq!(format!("{after:?}"), format!("{before:?}"));
    }
    // A brewable ingredient starts the brew: not idle, and the tick changes it.
    let mut brewing_now = stand(true, 5, false);
    brewing_now.items[3] = Some(ItemStack::new("minecraft:nether_wart", 1));
    assert!(!brewing_now.idle());
    brewing_now.tick(&brewing, &items, &providers, &|s| data_remainder(&items, s));
    assert_eq!(brewing_now.brew_time, 400);
}

/// #3312: `PotionContents.getPotionDescription` names the effects with
/// translatable components, so a Russian game reads them from ru_ru.json
/// (the prepared one; skipped without it), as the tooltip's other lines.
#[test]
fn effect_lines_read_the_selected_language() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("assets/minecraft/lang/ru_ru.json").exists() {
        return;
    }
    let ru = crate::lang::Language::load(&[&root], "ru_ru");
    let translate = |key: &str| ru.get(key).map(str::to_owned);
    let master = ItemStack::new("minecraft:tipped_arrow", 1).with_potion("minecraft:turtle_master");
    let lines = tooltip(&master, 0.125, 20.0, &translate);
    assert_eq!(lines.len(), 2);
    assert!(lines[0].0.starts_with("Замедление IV ("), "{lines:?}");
    assert!(lines[1].0.starts_with("Сопротивление III ("), "{lines:?}");
}

/// Cancelled pre-hook slots replace the brew without consuming an ingredient.
/// Uncancelled pre-hook edits are discarded before vanilla brewing runs.
#[test]
fn a_cancelled_brew_takes_the_mods_slots_and_an_uncancelled_one_brews() {
    let set = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect();
    let brewing = Brewing {
        reagents: set(&["minecraft:nether_wart"]),
        inputs: Default::default(),
        recipes: vec![BrewingRecipe {
            id: "awkward".into(),
            input: PotionIngredient {
                items: set(&["minecraft:potion"]),
                potions: Some(set(&["minecraft:water"])),
                ingredient: None,
            },
            reagent: PotionIngredient {
                items: set(&["minecraft:nether_wart"]),
                potions: None,
                ingredient: None,
            },
            output: ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward"),
        }],
    };
    let items = horizon_items::items::Items::for_tests(Default::default());
    let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
    let awkward = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:awkward");
    let fresh = || {
        let mut stand = BrewingStand::new();
        stand.items[0] = Some(water.clone());
        stand.items[3] = Some(ItemStack::new("minecraft:nether_wart", 2));
        stand
    };
    for cancel in [true, false] {
        let mut stand = fresh();
        let mut edited = stand.items.clone();
        edited[0] = Some(ItemStack::new("minecraft:diamond", 1));
        let mut out = BrewTick::default();
        stand.brew_after_pre(
            Some((edited, cancel)),
            &brewing,
            &|s| data_remainder(&items, s),
            &mut out,
        );
        assert_eq!(out.brewed, !cancel);
        assert_eq!(
            stand.items[0],
            Some(if cancel {
                ItemStack::new("minecraft:diamond", 1)
            } else {
                awkward.clone()
            })
        );
        assert!(stand.items[1].is_none());
        assert_eq!(
            stand.items[3].as_ref().map(|s| s.count),
            Some(if cancel { 2 } else { 1 })
        );
    }
}

#[test]
fn infinite_effects_say_the_infinite_sign() {
    // MobEffectInstance.isInfiniteDuration: a -1 duration says the
    // infinite sign, not a time; a short one still says nothing.
    let translate = |key: &str| (key == "effect.duration.infinite").then(|| "∞".to_owned());
    let lines = effect_lines([("minecraft:resistance", -1, 0)], 1.0, 20.0, &translate);
    assert_eq!(lines[0].0, "resistance (∞)");
    let lines = effect_lines([("minecraft:resistance", 15, 0)], 1.0, 20.0, &translate);
    assert_eq!(lines[0].0, "resistance");
}
/// `PotionContents.addPotionTooltip`: the duration counts at the level's
/// tick rate, shows unless the *unscaled* duration ends within 20 ticks
/// (instant effects too), and is `floor(duration * scale)`.
#[test]
fn durations_count_at_the_tick_rate_and_test_the_unscaled_duration() {
    let translate = |_: &str| None;
    let line = |e: &str, duration: i32, scale: f32, rate: f32| {
        effect_lines([(e, duration, 0)], scale, rate, &translate)
            .remove(0)
            .0
    };
    // Swiftness, 3600 ticks: 01:30 at 40 TPS, 03:00 at 20.
    assert_eq!(line("minecraft:speed", 3600, 1.0, 40.0), "speed (01:30)");
    assert_eq!(line("minecraft:speed", 3600, 1.0, 20.0), "speed (03:00)");
    // An instant effect with a duration shows it.
    assert_eq!(
        line("minecraft:instant_health", 200, 1.0, 20.0),
        "instant_health (00:10)"
    );
    // A tipped arrow's 100-tick effect: 12 ticks once scaled, still shown.
    assert_eq!(line("minecraft:speed", 100, 0.125, 20.0), "speed (00:00)");
    // 21 ticks shows, 20 doesn't (`endsWithin` is `duration <= 20`).
    assert_eq!(line("minecraft:speed", 21, 1.0, 20.0), "speed (00:01)");
    assert_eq!(line("minecraft:speed", 20, 1.0, 20.0), "speed");
}
/// `PotionContents.addPotionTooltip` lists `getAllEffects`: the potion's
/// effects, then the custom ones, and a potion with only custom effects
/// is no "No Effects".
#[test]
fn the_tooltip_lists_custom_effects_too() {
    let custom = |id: &str, duration: i32, amplifier: i32| {
        Tag::compound([
            ("id", Tag::String(id.into())),
            ("duration", Tag::Int(duration)),
            ("amplifier", Tag::Int(amplifier)),
        ])
    };
    let mut stack = ItemStack::new("minecraft:potion", 1);
    assert!(tooltip(&stack, 1.0, 20.0, &|_| None).is_empty());
    stack.data_mut().potion_extra = vec![(
        "custom_effects".into(),
        Tag::List(vec![custom("minecraft:speed", 600, 1)]),
    )];
    let lines: Vec<_> = tooltip(&stack, 1.0, 20.0, &|_| None)
        .into_iter()
        .map(|l| l.0)
        .collect();
    assert_eq!(lines, ["speed II (00:30)"]);
    let stack = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:strong_poison");
    let mut mixed = stack.clone();
    mixed.data_mut().potion_extra = vec![(
        "custom_effects".into(),
        Tag::List(vec![custom("minecraft:glowing", 200, 0)]),
    )];
    let lines: Vec<_> = tooltip(&mixed, 1.0, 20.0, &|_| None)
        .into_iter()
        .map(|l| l.0)
        .collect();
    assert_eq!(lines, ["poison II (00:21)", "glowing (00:10)"]);
}
#[test]
fn custom_contents_color_and_empty_semantics() {
    let mut stack = ItemStack::new("minecraft:tipped_arrow", 1);
    assert!(contents_empty(&stack));
    stack
        .data_mut()
        .potion_extra
        .push(("custom_effects".into(), Tag::List(Vec::new())));
    assert!(contents_empty(&stack));
    stack.data_mut().potion_extra = vec![(
        "custom_effects".into(),
        Tag::List(vec![
            Tag::compound([
                ("id", Tag::String("minecraft:glowing".into())),
                ("amplifier", Tag::Int(1)),
            ]),
            Tag::compound([
                ("id", Tag::String("minecraft:poison".into())),
                ("show_particles", Tag::Byte(0)),
            ]),
        ]),
    )];
    assert!(!contents_empty(&stack));
    // Glowing's colour; hidden poison contributes no weight.
    assert_eq!(contents_color(&stack), 0xFF94_A061);
    stack
        .data_mut()
        .potion_extra
        .push(("custom_color".into(), Tag::Int(123456)));
    assert_eq!(contents_color(&stack), 123456);
    stack.data_mut().potion_extra = vec![("custom_name".into(), Tag::String("test".into()))];
    assert!(!contents_empty(&stack));
    assert_eq!(contents_color(&stack), 0xFF38_5DC6);
}

#[test]
fn fresh_brewing_stand_starts_with_zero_totals() {
    let stand = BrewingStand::new();
    assert_eq!(stand.brew_time, 0);
    assert_eq!(stand.total_brew_time, 0);
    assert_eq!(stand.fuel, 0);
    assert_eq!(stand.total_fuel, 0);
    assert_eq!(stand.speed, 1.0);
}
