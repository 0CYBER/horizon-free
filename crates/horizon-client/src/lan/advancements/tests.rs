use super::*;
use horizon_protocol::{
    buf::Reader,
    item::Stack,
    packets::recipes::{HolderSet, RecipeBookAdd, RecipeBookEntry, RecipeDisplay, SlotDisplay},
};
use std::path::PathBuf;

/// The registries `book_entries` looks up, in the game's order
/// (`RecipeBookCategories` and the two display registries).
const REGISTRIES: &str = r#"{
      "minecraft:item": {"entries": {
        "minecraft:raw_copper": {"protocol_id": 0},
        "minecraft:copper_ingot": {"protocol_id": 1},
        "minecraft:redstone_ore": {"protocol_id": 2},
        "minecraft:redstone": {"protocol_id": 3},
        "minecraft:furnace": {"protocol_id": 4},
        "minecraft:blast_furnace": {"protocol_id": 5},
        "minecraft:leather_helmet": {"protocol_id": 6},
        "minecraft:crafting_table": {"protocol_id": 7},
        "minecraft:arrow": {"protocol_id": 8},
        "minecraft:lingering_potion": {"protocol_id": 9},
        "minecraft:tipped_arrow": {"protocol_id": 10}
      }},
      "minecraft:data_component_type": {"entries": {
        "minecraft:dye": {"protocol_id": 46}
      }},
      "minecraft:slot_display": {"entries": {
        "minecraft:empty": {"protocol_id": 0},
        "minecraft:any_fuel": {"protocol_id": 1},
        "minecraft:with_any_potion": {"protocol_id": 2},
        "minecraft:only_with_component": {"protocol_id": 3},
        "minecraft:item": {"protocol_id": 4},
        "minecraft:item_stack": {"protocol_id": 5},
        "minecraft:tag": {"protocol_id": 6},
        "minecraft:dyed": {"protocol_id": 7},
        "minecraft:smithing_trim": {"protocol_id": 8},
        "minecraft:with_remainder": {"protocol_id": 9},
        "minecraft:composite": {"protocol_id": 10}
      }},
      "minecraft:recipe_display": {"entries": {
        "minecraft:crafting_shapeless": {"protocol_id": 0},
        "minecraft:crafting_shaped": {"protocol_id": 1},
        "minecraft:furnace": {"protocol_id": 2},
        "minecraft:stonecutter": {"protocol_id": 3},
        "minecraft:smithing": {"protocol_id": 4}
      }},
      "minecraft:recipe_book_category": {"entries": {
        "minecraft:crafting_building_blocks": {"protocol_id": 0},
        "minecraft:crafting_redstone": {"protocol_id": 1},
        "minecraft:crafting_equipment": {"protocol_id": 2},
        "minecraft:crafting_misc": {"protocol_id": 3},
        "minecraft:furnace_food": {"protocol_id": 4},
        "minecraft:furnace_blocks": {"protocol_id": 5},
        "minecraft:furnace_misc": {"protocol_id": 6},
        "minecraft:blast_furnace_blocks": {"protocol_id": 7},
        "minecraft:blast_furnace_misc": {"protocol_id": 8},
        "minecraft:smoker_food": {"protocol_id": 9},
        "minecraft:stonecutter": {"protocol_id": 10},
        "minecraft:smithing": {"protocol_id": 11},
        "minecraft:campfire": {"protocol_id": 12}
      }}
    }"#;

/// A resources dir with those registries and the given recipe files.
fn resources(name: &str, recipes: &[(&str, &str)]) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("horizon-recipe-book-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/recipe");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(root.join("registries.json"), REGISTRIES).unwrap();
    // The server binds item holders against the catalog before looking
    // up the protocol IDs used for the book.
    let registry: Value = serde_json::from_str(REGISTRIES).unwrap();
    let items: serde_json::Map<_, _> = registry["minecraft:item"]["entries"]
        .as_object()
        .unwrap()
        .keys()
        .map(|name| (name.clone(), serde_json::json!({})))
        .collect();
    std::fs::write(root.join("items.json"), serde_json::to_vec(&items).unwrap()).unwrap();
    for (id, json) in recipes {
        std::fs::write(dir.join(format!("{id}.json")), json).unwrap();
    }
    // The recipes name `#minecraft:dyes`; an ingredient whose tag is missing is no recipe.
    let tags = root.join("data/minecraft/tags/item");
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::write(
        tags.join("dyes.json"),
        r#"{"values":["minecraft:redstone"]}"#,
    )
    .unwrap();
    root
}

/// The server's sync over `root`, and the one entry of `id` read back as
/// the client's `RecipeBookEntry::read` reads it.
fn entry(root: &std::path::Path, id: &str) -> (SyncData, RecipeBookEntry) {
    let defaults = horizon_world::item_defaults::read(root).unwrap();
    let sync = SyncData::load(
        root,
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
        &crate::test_resources::server_sources(root, &horizon_world::loot::PackOverlay::NONE),
    )
    .unwrap();
    let entries = sync
        .advancements
        .book_entries(id, &sync, NOTIFY_AND_HIGHLIGHT);
    assert_eq!(entries.len(), 1, "{id} has one display");
    let mut r = Reader::new(&entries[0]);
    let entry = RecipeBookEntry::read(&mut r).unwrap();
    assert_eq!(r.remaining(), 0, "the entry ends with its flags");
    (sync, entry)
}

#[test]
fn advancement_icons_roundtrip_count_damage_and_opposite_glint_overrides() {
    use horizon_protocol::{
        item::{Component, component},
        packets::play::UpdateAdvancements,
        registry::Ids,
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../horizon-client/tests/fixtures/advancement-icons/data");
    let tree = Tree::load(&root);
    let mut sync = SyncData::empty();
    sync.advancements.kids = tree.children();
    sync.advancements.layout = tree.layout();
    sync.advancements.tree = std::sync::Arc::new(tree);
    sync.builtin.registries.insert(
        "minecraft:item".into(),
        Ids::from_names(vec![
            "minecraft:air".into(),
            "minecraft:wooden_pickaxe".into(),
        ]),
    );
    let mut types: Vec<_> = (0..=component::ENCHANTMENT_GLINT_OVERRIDE)
        .map(|i| format!("test:unused_{i}"))
        .collect();
    types[component::DAMAGE as usize] = "minecraft:damage".into();
    types[component::ENCHANTMENT_GLINT_OVERRIDE as usize] =
        "minecraft:enchantment_glint_override".into();
    sync.builtin.registries.insert(
        "minecraft:data_component_type".into(),
        Ids::from_names(types),
    );
    let mut progress = Progress::default();
    for id in ["horizon_test:glint", "horizon_test:plain"] {
        progress.grant(id, "done", "2026-01-01 00:00:00 +0000");
    }
    let (bytes, _) = sync.advancements.first_snapshot(&sync, &progress, &[], 0);
    let mut reader = Reader::new(&bytes);
    let packet = UpdateAdvancements::read(&mut reader).unwrap();
    assert_eq!(reader.remaining(), 0);
    assert_eq!(packet.added.len(), 2);
    for (id, foil) in [("horizon_test:glint", true), ("horizon_test:plain", false)] {
        let wire = &packet
            .added
            .iter()
            .find(|a| a.id == id)
            .unwrap()
            .display
            .as_ref()
            .unwrap()
            .icon;
        assert_eq!((wire.item, wire.count, wire.damage()), (1, 3, 7));
        assert_eq!(
            wire.component(component::ENCHANTMENT_GLINT_OVERRIDE),
            Some(&Component::Bool(foil)),
        );
        let icon = crate::item_sync::from_network(wire, &sync.builtin, &sync.dynamic);
        assert_eq!(
            (&*icon.item, icon.count, icon.damage),
            ("minecraft:wooden_pickaxe", 3, 7)
        );
        assert_eq!(icon.has_foil(None), foil);
        assert_eq!(
            icon,
            sync.advancements
                .definition(id)
                .unwrap()
                .display
                .as_ref()
                .unwrap()
                .icon
        );
    }
    // Only the override changes: same advancement id, item, title, count and damage.
    let tree = std::sync::Arc::get_mut(&mut sync.advancements.tree).unwrap();
    let i = tree.by_id["horizon_test:glint"];
    tree.list[i]
        .display
        .as_mut()
        .unwrap()
        .icon
        .data_mut()
        .set_other(
            "minecraft:enchantment_glint_override",
            Some(horizon_core::nbt::Tag::Byte(0)),
        );
    let (without_glint, _) = sync.advancements.first_snapshot(&sync, &progress, &[], 0);
    assert_ne!(bytes, without_glint);
}

#[test]
fn tick_grants_wait_for_listener_before_reward_and_recheck_progress() {
    use crate::advancements::{Advancement, Criterion, Display, Frame, Rewards};
    const REWARD: &str = "minecraft:tick_reward";
    let mut tree = Tree::default();
    tree.list.push(Advancement {
        id: "test:tick".into(),
        parent: None,
        display: Some(Display {
            icon: crate::items::ItemStack::new("minecraft:air", 1),
            title: serde_json::json!("Title"),
            description: serde_json::json!("Description"),
            frame: Frame::Task,
            background: None,
            show_toast: true,
            announce: false,
            hidden: false,
        }),
        criteria: ["first", "second"]
            .into_iter()
            .map(|name| Criterion {
                name: name.into(),
                trigger: "minecraft:tick".into(),
                conditions: Value::Null.into(),
            })
            .collect(),
        requirements: vec![vec!["first".into()], vec!["second".into()]],
        rewards: Rewards {
            recipes: vec![REWARD.into()],
            ..Default::default()
        },
    });
    let root = resources(
        "tick_reward",
        &[(
            "tick_reward",
            r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:raw_copper"],"result":{"id":"minecraft:copper_ingot"}}"#,
        )],
    );
    let (mut sync, display) = entry(&root, REWARD);
    sync.advancements.kids = tree.children();
    sync.advancements.layout = tree.layout();
    sync.advancements.tree = std::sync::Arc::new(tree);
    let _ = std::fs::remove_dir_all(&root);
    let advancement = &sync.advancements;
    let mut progress = Progress::default();
    let mut book = Settings::default();
    let candidates = advancement.tick_candidates(&progress);
    assert_eq!(candidates.len(), 2);
    advancement
        .grant_tick(&mut progress, &candidates[0], 12_345)
        .unwrap();
    assert!(progress.has("test:tick", "first"));
    assert!(!book.knows(REWARD));
    assert!(
        advancement
            .reward_tick(&sync, &progress, &mut book, &candidates[0])
            .is_none(),
        "not yet done: no reward"
    );
    assert!(!book.knows(REWARD));
    advancement
        .grant_tick(&mut progress, &candidates[1], 12_345)
        .unwrap();
    assert!(progress.has("test:tick", "second"));
    // This is where the Game invokes the mod listener: the criterion is
    // visible, and the completion reward is still absent.
    assert!(!book.knows(REWARD));
    let reward = advancement
        .reward_tick(&sync, &progress, &mut book, &candidates[1])
        .unwrap();
    assert!(book.knows(REWARD));
    let packet = RecipeBookAdd::read(&mut Reader::new(&reward)).unwrap();
    assert!(!packet.replace);
    assert_eq!(packet.entries.len(), 1);
    assert_eq!(packet.entries[0].id, display.id);
    assert!(
        advancement
            .grant_tick(&mut progress, &candidates[1], 12_345)
            .is_none()
    );
    assert!(advancement.tick_candidates(&progress).is_empty());
    let (staged, _) = advancement.first_snapshot(&sync, &progress, &candidates, 12_345);
    let original = advancement.first_tick(
        &sync,
        12_345,
        &mut Progress::default(),
        &mut Settings::default(),
        &mut Vec::new(),
    );
    assert_eq!(
        staged, original.update_advancements,
        "the staged first packet keeps the vanilla timestamp"
    );
    assert_eq!(original.recipe_book_add.as_ref(), Some(&reward));

    // The gameplay tick already granted the recipe and queued its delta. Its first
    // flush sends exactly that delta, not another reward now or on the next flush.
    let mut unlocked = vec![REWARD.to_owned()];
    let already_ticked =
        advancement.first_tick(&sync, 12_345, &mut progress, &mut book, &mut unlocked);
    assert_eq!(already_ticked.recipe_book_add.as_ref(), Some(&reward));
    assert!(unlocked.is_empty());

    // If the recipe was taken before the queued delta went out, the advancement
    // stays complete and the first flush neither sends nor awards it again.
    assert_eq!(
        book.remove_recipes(&advancement.displays, &[REWARD.to_owned()]),
        [display.id]
    );
    unlocked.push(REWARD.to_owned());
    let taken = advancement.first_tick(&sync, 12_345, &mut progress, &mut book, &mut unlocked);
    assert!(taken.recipe_book_add.is_none());
    assert!(!book.knows(REWARD));
    assert!(unlocked.is_empty());
}

#[test]
fn content_recipe_unlock_sends_a_display() {
    let root = resources("content_display", &[]);
    std::fs::write(
        root.join(horizon_items::content_namespaces::MARKER),
        br#"["example"]"#,
    )
    .unwrap();
    let dir = root.join("data/example/recipe");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("test.json"), r#"{"type":"minecraft:crafting_shaped","pattern":["X"],"key":{"X":"minecraft:raw_copper"},"result":{"id":"minecraft:copper_ingot"}}"#).unwrap();
    let (sync, display) = entry(&root, "example:test");
    assert_eq!(display.id, 0);
    assert_eq!(
        display.requirements,
        Some(vec![HolderSet::Items(vec![
            sync.id("minecraft:item", "minecraft:raw_copper").unwrap()
        ])])
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// A shaped recipe whose key uses one of NeoForge's ingredient shapes
/// reaches the client with the shape's items, not an empty list.
#[test]
fn a_neoforge_ingredient_in_the_key_reaches_the_client_with_items() {
    let root = resources(
        "compound_key",
        &[(
            "compound_key",
            r#"{"type":"minecraft:crafting_shaped",
                "pattern":["X"],
                "key":{"X":{"type":"neoforge:compound","children":["minecraft:raw_copper","minecraft:redstone"]}},
                "result":{"id":"minecraft:copper_ingot"}}"#,
        )],
    );
    let (sync, e) = entry(&root, "minecraft:compound_key");
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    let raw = item("minecraft:raw_copper");
    let redstone = item("minecraft:redstone");
    let req = e.requirements.as_ref().unwrap();
    assert_eq!(req.len(), 1, "one cell: {req:?}");
    match &req[0] {
        HolderSet::Items(items) => {
            assert!(
                items.contains(&raw) && items.contains(&redstone),
                "the compound's items: {items:?}"
            );
        }
        other => panic!("not an item list: {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// An ingredient's id is read as `Item.CODEC` reads one, before the registry lookup.
#[test]
fn an_ingredient_id_is_read_before_the_item_lookup() {
    let bare = r#"{"type":"minecraft:crafting_shapeless","ingredients":["raw_copper"],"result":{"id":"minecraft:copper_ingot"}}"#;
    let tag = r##"{"type":"minecraft:crafting_shapeless","ingredients":["#minecraft:dyes"],"result":{"id":"minecraft:copper_ingot"}}"##;
    let unknown = r#"{"type":"minecraft:crafting_shapeless","ingredients":["Stick"],"result":{"id":"minecraft:copper_ingot"}}"#;
    let root = resources(
        "ingredient_id",
        &[("bare", bare), ("tag", tag), ("unknown", unknown)],
    );
    // A bad ingredient refuses the cohort rather than sending an empty
    // holder set. The bare ID and tag still work once it is repaired.
    let overlay = horizon_world::loot::PackOverlay::NONE;
    let error = SyncData::load(
        &root,
        &overlay,
        &horizon_world::item_defaults::read(&root).unwrap(),
        &crate::test_resources::server_sources(&root, &overlay),
    )
    .err()
    .unwrap();
    assert!(
        error.contains("unknown.json")
            && error.contains("Stick")
            && !error.contains("bare.json")
            && !error.contains("tag.json"),
        "{error}"
    );
    std::fs::remove_file(root.join("data/minecraft/recipe/unknown.json")).unwrap();
    let (sync, e) = entry(&root, "minecraft:bare");
    let copper = sync.id("minecraft:item", "minecraft:raw_copper").unwrap();
    assert_eq!(e.requirements, Some(vec![HolderSet::Items(vec![copper])]));
    // A `#`-tag keeps its name.
    let (_, e) = entry(&root, "minecraft:tag");
    assert_eq!(
        e.requirements,
        Some(vec![HolderSet::Tag("minecraft:dyes".into())])
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A recipe whose ingredient kind no loader knows stays out of the book:
/// the server does not load it, and an empty ingredient slot in its
/// place would mislead the client.
/// The shared probe: a recipe the player crafts is learned by the
/// name the crafting copy hands out, and rejoining sends what the
/// book knows.
fn crafted_recipe_reaches_the_book(name: &str, pack: bool) {
    let shaped = r#"{"type":"minecraft:crafting_shaped","pattern":["X"],
            "key":{"X":"minecraft:raw_copper"},
            "result":{"id":"minecraft:copper_ingot"}}"#;
    let root = if pack {
        resources(name, &[])
    } else {
        resources(name, &[(name, shaped)])
    };
    let packs = pack.then(|| {
        vec![(
            format!("recipe/minecraft:{name}"),
            vec![shaped.as_bytes().to_vec()],
        )]
    });
    let overlay = match &packs {
        Some(p) => horizon_world::loot::PackOverlay::new(p),
        None => horizon_world::loot::PackOverlay::NONE,
    };
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let sync = SyncData::load(
        &root,
        &overlay,
        &defaults,
        &crate::test_resources::server_sources(&root, &overlay),
    )
    .unwrap();
    // What the craft hands the book: find_with over the crafting
    // copy, the way award_crafted calls it.
    let items = crate::items::Items::catalog(&root, &overlay, &defaults).unwrap();
    let recipes = crate::crafting::Recipes::load(
        &root,
        &items,
        &overlay,
        &crate::test_resources::server_load(),
    )
    .unwrap();
    let grid = vec![Some(horizon_items::items::ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: "minecraft:raw_copper".into(),
        count: 1,
        damage: 0,
        extra: None,
    })];
    let (found, _) = recipes
        .find_with(
            crate::test_resources::server_loop_context(),
            &grid,
            1,
            &|_| None,
        )
        .unwrap_or_else(|| panic!("{name}: the recipe matches a grid"));
    assert_eq!(
        found, name,
        "{name}: the crafting copy names it bare, folder and pack alike"
    );
    // The book learns what the craft awards; rejoining sends it.
    let mut book = crate::recipe_book::Settings::default();
    let (_, unlocked) = book.add_recipes(&sync.advancements.displays, &[found.to_owned()]);
    assert_eq!(
        unlocked,
        [format!("minecraft:{name}")],
        "{name}: the book knows it under its whole id"
    );
    let bytes = sync.advancements.initial_recipe_book(&book, &sync);
    let mut r = Reader::new(&bytes);
    let add = <horizon_protocol::packets::recipes::RecipeBookAdd as horizon_protocol::buf::Codec<
        horizon_protocol::packets::recipes::RecipeBookAdd,
    >>::read(&mut r)
    .unwrap();
    assert!(
        !add.entries.is_empty(),
        "{name}: the crafted recipe reaches the book after rejoining"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_folder_recipe_unlocked_by_crafting_shows_in_the_book() {
    crafted_recipe_reaches_the_book("folder_recipe", false);
}

#[test]
fn a_pack_recipe_unlocked_by_crafting_shows_in_the_book() {
    crafted_recipe_reaches_the_book("pack_recipe", true);
}

#[test]
fn an_owned_content_recipe_reaches_the_client_book() {
    let recipe = r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:raw_copper"],"result":{"id":"minecraft:copper_ingot","count":2}}"#;
    let root = resources("content_namespace", &[("control", recipe)]);
    let dir = root.join("data/recipe_pilot/recipe");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("press.json"), recipe).unwrap();
    std::fs::write(
        root.join(horizon_items::content_namespaces::MARKER),
        br#"["recipe_pilot"]"#,
    )
    .unwrap();
    let (sync, e) = entry(&root, "recipe_pilot:press");
    assert_eq!(
        e.id,
        sync.advancements
            .displays
            .first_display("recipe_pilot:press")
            .unwrap()
    );
    match e.display {
        RecipeDisplay::Shapeless { result, .. } => {
            assert_eq!(result, SlotDisplay::ItemStack(Stack::new(1, 2)));
        }
        other => panic!("not a shapeless content recipe: {other:?}"),
    }
    let _ = entry(&root, "minecraft:control");
    std::fs::remove_dir_all(&root).unwrap();
}

/// DyeRecipe.display: the target, then the dyes kept to what carries the
/// DYE component, the demo of dyeing the target with one, a crafting
/// table; its placement is the target and the dye.
#[test]
fn a_dye_recipe_reaches_the_book_as_its_dyed_demo() {
    let root = resources(
        "dye_recipe",
        &[(
            "leather_helmet_dyed",
            r##"{"type":"minecraft:crafting_dye","dye":"#minecraft:dyes",
                "group":"dyed_armor","result":{"id":"minecraft:leather_helmet"},
                "target":"minecraft:leather_helmet"}"##,
        )],
    );
    let (sync, e) = entry(&root, "minecraft:leather_helmet_dyed");
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    let leather = item("minecraft:leather_helmet");
    let dye = SlotDisplay::OnlyWithComponent(
        Box::new(SlotDisplay::Tag(HolderSet::Tag("minecraft:dyes".into()))),
        sync.id("minecraft:data_component_type", "minecraft:dye")
            .unwrap(),
    );
    assert_eq!(
        e.display,
        RecipeDisplay::Shapeless {
            ingredients: vec![
                SlotDisplay::Tag(HolderSet::Items(vec![leather])),
                dye.clone(),
            ],
            result: SlotDisplay::Dyed {
                dye: Box::new(dye),
                target: Box::new(SlotDisplay::Tag(HolderSet::Items(vec![leather]))),
            },
            station: SlotDisplay::Item(item("minecraft:crafting_table")),
        }
    );
    assert_eq!(
        e.requirements,
        Some(vec![
            HolderSet::Items(vec![leather]),
            HolderSet::Tag("minecraft:dyes".into()),
        ])
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// TransmuteRecipe.resultDisplay: the result template's components
/// ride in its stack's patch, instead of losing the whole entry. An
/// explicitly assigned damage of 0 is an override and rides too.
#[test]
fn a_transmute_recipe_reaches_the_book_with_its_result_components() {
    let root = resources(
        "transmute_components",
        &[
            (
                "oop",
                r#"{"type":"minecraft:crafting_transmute","input":"minecraft:raw_copper",
                    "material":"minecraft:redstone","material_count":{"min":1,"max":1},
                    "result":{"id":"minecraft:copper_ingot","components":{"minecraft:damage":5}}}"#,
            ),
            (
                "oop_zero",
                r#"{"type":"minecraft:crafting_transmute","input":"minecraft:raw_copper",
                    "material":"minecraft:redstone","material_count":{"min":1,"max":1},
                    "result":{"id":"minecraft:copper_ingot","components":{"minecraft:damage":0}}}"#,
            ),
        ],
    );
    let (sync, e) = entry(&root, "minecraft:oop");
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    let mut result = Stack::new(item("minecraft:copper_ingot"), 1);
    result.added = vec![(
        horizon_protocol::item::component::DAMAGE,
        horizon_protocol::item::Component::Int(5),
    )];
    assert_eq!(
        e.display,
        RecipeDisplay::Shapeless {
            ingredients: vec![
                SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:raw_copper")])),
                SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:redstone")])),
            ],
            result: SlotDisplay::ItemStack(result),
            station: SlotDisplay::Item(item("minecraft:crafting_table")),
        }
    );
    // An explicit damage of 0 is an override, not an absent component.
    let (_, zero) = entry(&root, "minecraft:oop_zero");
    let mut zero_result = Stack::new(item("minecraft:copper_ingot"), 1);
    zero_result.added = vec![(
        horizon_protocol::item::component::DAMAGE,
        horizon_protocol::item::Component::Int(0),
    )];
    assert_eq!(
        zero.display,
        RecipeDisplay::Shapeless {
            ingredients: vec![
                SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:raw_copper")])),
                SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:redstone")])),
            ],
            result: SlotDisplay::ItemStack(zero_result),
            station: SlotDisplay::Item(item("minecraft:crafting_table")),
        }
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// ImbueRecipe.display: a 3×3 of four materials, the source kept to any
/// potion, four materials again; the result is potion-wrapped, and the
/// source sits in the middle of the placement.
#[test]
fn an_imbue_recipe_reaches_the_book_with_any_potion() {
    let root = resources(
        "imbue_recipe",
        &[(
            "tipped_arrow",
            r#"{"type":"minecraft:crafting_imbue","material":"minecraft:arrow",
                "result":{"count":8,"id":"minecraft:tipped_arrow"},
                "source":"minecraft:lingering_potion"}"#,
        )],
    );
    let (sync, e) = entry(&root, "minecraft:tipped_arrow");
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    let material = SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:arrow")]));
    let source = SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:lingering_potion")]));
    let mut cells = vec![material.clone(); 4];
    cells.push(SlotDisplay::WithAnyPotion(Box::new(source.clone())));
    cells.extend(std::iter::repeat_n(material, 4));
    assert_eq!(
        e.display,
        RecipeDisplay::Shaped {
            width: 3,
            height: 3,
            ingredients: cells,
            result: SlotDisplay::WithAnyPotion(Box::new(SlotDisplay::ItemStack(Stack::new(
                item("minecraft:tipped_arrow"),
                8,
            )))),
            station: SlotDisplay::Item(item("minecraft:crafting_table")),
        }
    );
    let arrow = HolderSet::Items(vec![item("minecraft:arrow")]);
    let potion = HolderSet::Items(vec![item("minecraft:lingering_potion")]);
    assert_eq!(
        e.requirements,
        Some(vec![
            arrow.clone(),
            arrow.clone(),
            arrow.clone(),
            arrow.clone(),
            potion,
            arrow.clone(),
            arrow.clone(),
            arrow.clone(),
            arrow,
        ])
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_recipe_with_an_unknown_ingredient_kind_stays_out_of_the_book() {
    let root = resources(
        "mymod_kind",
        &[(
            "mymod_kind",
            r#"{"type":"minecraft:crafting_shaped",
                "pattern":["X"],
                "key":{"X":{"type":"mymod:x"}},
                "result":{"id":"minecraft:copper_ingot"}}"#,
        )],
    );
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let sync = SyncData::load(
        &root,
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
        &crate::test_resources::server_sources(&root, &horizon_world::loot::PackOverlay::NONE),
    )
    .unwrap();
    assert!(
        !sync
            .advancements
            .recipes
            .contains_key("minecraft:mymod_kind"),
        "the network copy drops the recipe"
    );
    assert!(
        sync.advancements
            .book_entries("minecraft:mymod_kind", &sync, NOTIFY_AND_HIGHLIGHT)
            .is_empty()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The property sets and the stonecutter read a NeoForge shape's items
/// too, not an empty slot: UpdateRecipes carries them.
#[test]
fn update_recipes_sends_a_neoforge_shapes_items() {
    let root = resources(
        "compound_sets",
        &[
            (
                "compound_smelting",
                r#"{"type":"minecraft:smelting",
                    "ingredient":{"type":"neoforge:compound","children":["minecraft:raw_copper","minecraft:redstone"]},
                    "result":{"id":"minecraft:copper_ingot"}}"#,
            ),
            (
                "compound_stonecutting",
                r#"{"type":"minecraft:stonecutting",
                    "ingredient":{"type":"neoforge:compound","children":["minecraft:raw_copper"]},
                    "result":{"id":"minecraft:copper_ingot"}}"#,
            ),
        ],
    );
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let sync = SyncData::load(
        &root,
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
        &crate::test_resources::server_sources(&root, &horizon_world::loot::PackOverlay::NONE),
    )
    .unwrap();
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    let raw = item("minecraft:raw_copper");
    let redstone = item("minecraft:redstone");
    let mut r = Reader::new(&sync.recipes);
    // The property sets, then the stonecutter's recipes.
    let mut furnace_input = None;
    for _ in 0..r.varint().unwrap() {
        let key = r.string(64).unwrap();
        let ids: Vec<i32> = (0..r.varint().unwrap())
            .filter_map(|_| r.varint().ok())
            .collect();
        if key == "minecraft:furnace_input" {
            furnace_input = Some(ids);
        }
    }
    let ids = furnace_input.expect("furnace_input set present");
    assert!(
        ids.contains(&raw) && ids.contains(&redstone),
        "the compound's items in furnace_input: {ids:?}"
    );
    // The stonecutter's entry: the compound's items, then the result.
    let stone = r.varint().unwrap();
    assert_eq!(stone, 1, "one stonecutting recipe");
    let len = r.varint().unwrap();
    assert!(len >= 2, "an item list, not empty ({len}) nor a tag");
    assert_eq!(len - 1, 1, "the compound's one item");
    assert_eq!(r.varint().unwrap(), raw);
    let _ = std::fs::remove_dir_all(&root);
}

/// The stonecutter's recipes go out in registration order (path, then
/// namespace): a guest's button picks by position in the host's list,
/// which keeps that order too.
#[test]
fn update_recipes_lists_the_stonecutter_in_registration_order() {
    let cut = |input: &str| {
        format!(
            r#"{{"type":"minecraft:stonecutting","ingredient":"{input}",
                "result":{{"id":"minecraft:copper_ingot"}}}}"#
        )
    };
    let vanilla = cut("minecraft:raw_copper");
    let root = resources("stonecutter_order", &[("z_cut", vanilla.as_str())]);
    let packs = [(
        "recipe/pack:a_cut".to_owned(),
        vec![cut("minecraft:redstone").into_bytes()],
    )];
    let overlay = horizon_world::loot::PackOverlay::new(&packs);
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let sync = SyncData::load(
        &root,
        &overlay,
        &defaults,
        &crate::test_resources::server_sources(&root, &overlay),
    )
    .unwrap();
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    let mut r = Reader::new(&sync.recipes);
    for _ in 0..r.varint().unwrap() {
        r.string(64).unwrap();
        for _ in 0..r.varint().unwrap() {
            r.varint().unwrap();
        }
    }
    let mut inputs = Vec::new();
    for _ in 0..r.varint().unwrap() {
        // An item list (its length plus one), then the result's slot
        // display: its type, item, count and two empty component lists.
        let len = r.varint().unwrap();
        inputs.push((1..len).map(|_| r.varint().unwrap()).collect::<Vec<_>>());
        for _ in 0..5 {
            r.varint().unwrap();
        }
    }
    assert_eq!(
        inputs,
        [
            vec![item("minecraft:redstone")],
            vec![item("minecraft:raw_copper")]
        ]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A world's own load over the data its packs gave (`SyncData::load_over`, which keeps
/// that data's recipes) sends what a full read of the same packs sends: their recipes too.
#[test]
fn a_world_load_over_its_packs_data_sends_what_a_full_read_does() {
    let cut = |input: &str| {
        format!(
            r#"{{"type":"minecraft:stonecutting","ingredient":"{input}",
                "result":{{"id":"minecraft:copper_ingot"}}}}"#
        )
    };
    let vanilla_cut = cut("minecraft:raw_copper");
    let root = resources("load_over", &[("z_cut", vanilla_cut.as_str())]);
    let packs = [(
        "recipe/pack:a_cut".to_owned(),
        vec![cut("minecraft:redstone").into_bytes()],
    )];
    let overlay = horizon_world::loot::PackOverlay::new(&packs);
    let vanilla = SyncData::load(
        &root,
        &horizon_world::loot::PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
        &crate::test_resources::server_sources(&root, &horizon_world::loot::PackOverlay::NONE),
    )
    .unwrap();
    let packed = SyncData::load(
        &root,
        &overlay,
        &horizon_world::item_defaults::read(&root).unwrap(),
        &crate::test_resources::server_sources(&root, &overlay),
    )
    .unwrap();
    let over = SyncData::load_over(
        &root,
        &overlay,
        None,
        &packed,
        &horizon_world::item_defaults::read(&root).unwrap(),
        &crate::test_resources::server_sources(&root, &overlay),
    )
    .unwrap();
    let full = SyncData::load_with_kept(
        &root,
        &overlay,
        None,
        Some(&packed),
        &horizon_world::item_defaults::read(&root).unwrap(),
        &crate::test_resources::server_sources(&root, &overlay),
    )
    .unwrap();
    assert_ne!(full.recipes, vanilla.recipes, "the pack's recipe is sent");
    assert_eq!(over.recipes, full.recipes);
    assert_eq!(over.advancements.recipes, full.advancements.recipes);
    let _ = std::fs::remove_dir_all(&root);
}

/// `RecipeManager.getRecipeFromDisplay`, which
/// `handleRecipeBookSeenRecipePacket` asks: the display ids are numbered
/// over the recipes in id order, so display 0 is the first recipe and the
/// id past the last display names nothing.
#[test]
fn a_display_id_names_the_recipe_it_was_numbered_for() {
    let root = resources(
        "seen_display",
        &[
            (
                "aaa_shaped",
                r#"{"type":"minecraft:crafting_shaped","pattern":["X"],
                        "key":{"X":"minecraft:raw_copper"},
                        "result":{"id":"minecraft:copper_ingot"}}"#,
            ),
            (
                "bbb_smelting",
                r#"{"type":"minecraft:smelting","cookingtime":200,"experience":0.7,
                        "ingredient":"minecraft:raw_copper",
                        "result":{"id":"minecraft:copper_ingot"}}"#,
            ),
        ],
    );
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let sync = SyncData::load(
        &root,
        &horizon_world::loot::PackOverlay::NONE,
        &defaults,
        &crate::test_resources::server_sources(&root, &horizon_world::loot::PackOverlay::NONE),
    )
    .unwrap();
    assert_eq!(
        sync.advancements.recipe_of_display(0),
        Some("minecraft:aaa_shaped")
    );
    assert_eq!(
        sync.advancements.recipe_of_display(1),
        Some("minecraft:bbb_smelting")
    );
    assert_eq!(
        sync.advancements.recipe_of_display(2),
        None,
        "past the last display"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn smelting_reaches_the_furnace_book() {
    let root = resources(
        "smelting",
        &[(
            "copper_ingot_from_smelting_raw_copper",
            r#"{"type":"minecraft:smelting","cookingtime":200,"experience":0.7,
                    "group":"copper_ingot","ingredient":"minecraft:raw_copper",
                    "result":{"id":"minecraft:copper_ingot"}}"#,
        )],
    );
    let (sync, e) = entry(&root, "minecraft:copper_ingot_from_smelting_raw_copper");
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    // The fixture's only recipe: display ids are numbered over the sorted ids.
    assert_eq!(e.id, 0);
    assert_eq!(
        e.category,
        sync.id("minecraft:recipe_book_category", "minecraft:furnace_misc")
            .unwrap()
    );
    assert_eq!(e.group, 1, "copper_ingot is the first group");
    assert_eq!(e.flags, NOTIFY_AND_HIGHLIGHT);
    assert_eq!(
        e.requirements,
        Some(vec![HolderSet::Items(vec![item("minecraft:raw_copper")])])
    );
    let RecipeDisplay::Furnace {
        ingredient,
        fuel,
        result,
        station,
        duration,
        experience,
    } = e.display
    else {
        panic!("a smelting recipe shows a furnace display");
    };
    assert_eq!(
        ingredient,
        SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:raw_copper")]))
    );
    assert_eq!(fuel, SlotDisplay::AnyFuel);
    assert_eq!(
        result,
        SlotDisplay::ItemStack(Stack::new(item("minecraft:copper_ingot"), 1))
    );
    assert_eq!(station, SlotDisplay::Item(item("minecraft:furnace")));
    assert_eq!(duration, 200);
    assert_eq!(experience, 0.7);
    let _ = std::fs::remove_dir_all(&root);
}

/// A recipe filter's `replace_input` (#5910) reaches the book swapped:
/// the book writes from the network copy, so the swap must have run
/// there, once, before the ingredient normalization. A world's pack
/// carries the filter (the way the game reads them).
#[test]
fn a_recipe_filters_swapped_input_shows_swapped_in_the_book() {
    let root = resources(
        "filter_swap",
        &[(
            "copper_ingot_from_smelting_raw_copper",
            r#"{"type":"minecraft:smelting","cookingtime":200,"experience":0.7,
                    "ingredient":"minecraft:raw_copper",
                    "result":{"id":"minecraft:copper_ingot"}}"#,
        )],
    );
    let packs = vec![(
        "recipe_filter/minecraft:swap".to_owned(),
        vec![
            br#"{"filters":[{"id":"minecraft:copper_ingot_from_smelting_raw_copper",
                "replace_input":{"from":"minecraft:raw_copper","to":"minecraft:redstone"}}]}"#
                .to_vec(),
        ],
    )];
    let overlay = horizon_world::loot::PackOverlay::new(&packs);
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let sync = SyncData::load(
        &root,
        &overlay,
        &defaults,
        &crate::test_resources::server_sources(&root, &overlay),
    )
    .unwrap();
    let entries = sync.advancements.book_entries(
        "minecraft:copper_ingot_from_smelting_raw_copper",
        &sync,
        NOTIFY_AND_HIGHLIGHT,
    );
    assert_eq!(entries.len(), 1, "the recipe has one display");
    let mut r = Reader::new(&entries[0]);
    let e = RecipeBookEntry::read(&mut r).unwrap();
    assert_eq!(r.remaining(), 0, "the entry ends with its flags");
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    assert_eq!(
        e.requirements,
        Some(vec![HolderSet::Items(vec![item("minecraft:redstone")])]),
        "the filter's swapped input, not the file's"
    );
    let RecipeDisplay::Furnace { ingredient, .. } = e.display else {
        panic!("a smelting recipe shows a furnace display");
    };
    assert_eq!(
        ingredient,
        SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:redstone")])),
        "the display shows the swapped input too"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn blasting_reaches_the_blast_furnace_book() {
    let root = resources(
        "blasting",
        &[(
            "redstone_from_blasting_redstone_ore",
            r#"{"type":"minecraft:blasting","category":"blocks","cookingtime":200,
                    "experience":0.7,"group":"redstone",
                    "ingredient":"minecraft:redstone_ore","result":{"id":"minecraft:redstone"}}"#,
        )],
    );
    let (sync, e) = entry(&root, "minecraft:redstone_from_blasting_redstone_ore");
    let item = |n: &str| sync.id("minecraft:item", n).unwrap();
    assert_eq!(e.id, 0);
    assert_eq!(
        e.category,
        sync.id(
            "minecraft:recipe_book_category",
            "minecraft:blast_furnace_blocks"
        )
        .unwrap()
    );
    let RecipeDisplay::Furnace {
        ingredient,
        station,
        duration,
        experience,
        ..
    } = e.display
    else {
        panic!("a blasting recipe shows a furnace display");
    };
    assert_eq!(
        ingredient,
        SlotDisplay::Tag(HolderSet::Items(vec![item("minecraft:redstone_ore")]))
    );
    assert_eq!(station, SlotDisplay::Item(item("minecraft:blast_furnace")));
    assert_eq!(duration, 200);
    assert_eq!(experience, 0.7);
    let _ = std::fs::remove_dir_all(&root);
}

/// Every recipe the game has, as a Horizon server sends it to a Horizon
/// client: the client's own book keeps its entries, none is taken from the
/// packet (a regression of parity with Horizon on both sides otherwise).
/// Needs the prepared resources (`HORIZON_TEST_RESOURCES`, or the checkout's
/// `.local`); passes without them.
#[test]
fn a_horizon_server_of_the_real_recipes_leaves_the_clients_book_as_it_is() {
    use crate::{
        crafting::Recipes,
        items::Items,
        recipe_book::{Book, PacketNames, RecipeIndex},
    };
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    if !root.join("registries.json").exists() {
        return;
    }
    let none = &horizon_world::loot::PackOverlay::NONE;
    let sync = SyncData::load(
        &root,
        none,
        &horizon_world::item_defaults::read(&root).unwrap(),
        &crate::test_resources::server_sources(&root, none),
    )
    .unwrap();
    let items = Items::catalog(
        &root,
        none,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    let recipes =
        Recipes::load(&root, &items, none, &crate::test_resources::server_load()).unwrap();
    let mut book = Book::build(&recipes, &items);
    book.set_display_ids(&RecipeIndex::load(&root, none));
    let before: Vec<(String, i32, Option<String>)> = book
        .entries
        .iter()
        .map(|e| (e.id.clone(), e.display_id, e.group.clone()))
        .collect();
    let mut sent = Vec::new();
    for id in sync.advancements.recipes.keys() {
        for bytes in sync.advancements.book_entries(id, &sync, 0) {
            sent.push(RecipeBookEntry::read(&mut Reader::new(&bytes)).unwrap());
        }
    }
    assert!(sent.len() > 1000, "{} entries sent", sent.len());
    let by_id = |reg: &str, id: i32| {
        sync.builtin
            .get(reg)
            .and_then(|i| i.name(id))
            .map(str::to_owned)
    };
    book.use_server_entries(
        &sent,
        &PacketNames {
            item: &|id| by_id("minecraft:item", id),
            category: &|id| by_id("minecraft:recipe_book_category", id),
            tag: &|name| items.item_tag_order.get(name).cloned().unwrap_or_default(),
            dye: Some(&|id| items.get(id).and_then(|i| i.dye.as_deref())),
            // As a client decodes a result, its components with it.
            stack: Some(&|sent: &horizon_protocol::item::Stack| {
                Some(horizon_client::item_sync::from_network(
                    sent,
                    &sync.builtin,
                    &sync.dynamic,
                ))
            }),
        },
    );
    let after: Vec<(String, i32, Option<String>)> = book
        .entries
        .iter()
        .map(|e| (e.id.clone(), e.display_id, e.group.clone()))
        .collect();
    let changed: Vec<_> = before
        .iter()
        .zip(&after)
        .filter(|(b, a)| b != a)
        .take(10)
        .collect();
    assert_eq!(after.len(), before.len(), "entries were added");
    assert!(changed.is_empty(), "entries changed: {changed:?}");
    assert!(book.server_requirements.is_empty());
}
