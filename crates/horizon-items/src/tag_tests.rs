use crate::{enchant::Enchantments, items::load_tag_lists};
use horizon_world::{item_defaults, loot::PackOverlay};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn tag(registry: &str, id: &str, layers: Vec<Value>) -> (String, Vec<Vec<u8>>) {
    let (namespace, path) = id.split_once(':').unwrap();
    (
        format!("tags/{namespace}:{registry}/{path}"),
        layers
            .into_iter()
            .map(|layer| serde_json::to_vec(&layer).unwrap())
            .collect(),
    )
}

fn diamond(registry: &str, members: [&str; 3]) -> Vec<(String, Vec<Vec<u8>>)> {
    let mut files = Vec::new();
    for depth in 0..40 {
        for side in ["left", "right"] {
            let entries = if depth == 0 && side == "right" {
                json!([members[0], format!("#test:join/{}", depth + 1), members[2]])
            } else {
                json!([format!("#test:join/{}", depth + 1)])
            };
            files.push(tag(
                registry,
                &format!("test:{side}/{depth}"),
                vec![json!({"values": entries})],
            ));
        }
        files.push(tag(
            registry,
            &format!("test:join/{depth}"),
            vec![
                json!({"values": [format!("#test:left/{depth}"), format!("#test:right/{depth}")]}),
            ],
        ));
    }
    files.push(tag(
        registry,
        "test:join/40",
        vec![json!({"values": [members[1], {"id": members[0]}, members[1]]})],
    ));
    files
}

#[test]
fn item_tag_cycle_rejects_every_member_and_its_dependents() {
    let files = [
        tag(
            "item",
            "c:dough",
            vec![json!({"values": ["minecraft:wheat", "#c:doughs", "#c:foods/dough"]})],
        ),
        tag(
            "item",
            "c:doughs",
            vec![json!({"values": ["minecraft:bread", "#c:foods/dough", "#c:dough"]})],
        ),
        tag(
            "item",
            "c:foods/dough",
            vec![json!({"values": ["#c:dough", "minecraft:cookie", "#c:doughs"]})],
        ),
        tag(
            "item",
            "test:dependent",
            vec![json!({"values": ["#c:doughs", "minecraft:egg"]})],
        ),
    ];
    let tags = load_tag_lists(Path::new(""), "item", &PackOverlay::new(&files)).unwrap();
    for id in ["c:dough", "c:doughs", "c:foods/dough", "test:dependent"] {
        assert!(!tags.contains_key(id), "{id}");
    }
}

#[test]
fn acyclic_item_tag_layers_apply_replace_removal_and_readdition_in_order() {
    let files = [
        tag(
            "item",
            "test:recipe",
            vec![
                json!({"values": ["stone"]}),
                json!({"replace": true, "values": ["#test:base", "egg"], "remove": ["#test:removed"]}),
                json!({"values": ["cookie", "bread", "egg"]}),
            ],
        ),
        tag(
            "item",
            "test:base",
            vec![json!({"values": ["cookie", "apple", "wheat"]})],
        ),
        tag("item", "test:removed", vec![json!({"values": ["cookie"]})]),
    ];
    let tags = load_tag_lists(Path::new(""), "item", &PackOverlay::new(&files)).unwrap();
    assert_eq!(
        tags["test:recipe"],
        [
            "minecraft:apple",
            "minecraft:wheat",
            "minecraft:egg",
            "minecraft:cookie",
            "minecraft:bread"
        ]
    );
}

#[test]
fn item_tag_diamond_resolves_past_the_old_depth_limit() {
    let files = diamond(
        "item",
        ["minecraft:stick", "minecraft:apple", "minecraft:bread"],
    );
    let tags = load_tag_lists(Path::new(""), "item", &PackOverlay::new(&files)).unwrap();
    assert_eq!(
        tags["test:join/0"],
        ["minecraft:apple", "minecraft:stick", "minecraft:bread"]
    );
}

#[test]
fn convention_members_follow_material_overrides_without_a_content_marker() {
    use mod_vocab::convention_tags::{block_items, dyes, fluid, item};
    let root = Path::new("");
    let items = load_tag_lists(root, "item", &PackOverlay::NONE).unwrap();
    assert_eq!(
        items[&item::INGOTS_GOLD.to_string()],
        ["minecraft:gold_ingot"]
    );
    assert_eq!(
        items[&dyes::LIGHT_BLUE.to_string()],
        ["minecraft:light_blue_dye"]
    );
    assert_eq!(
        items[&item::ENCHANTING_FUELS.to_string()],
        ["minecraft:lapis_lazuli"]
    );
    let fluids = load_tag_lists(root, "fluid", &PackOverlay::NONE).unwrap();
    assert_eq!(fluids[&fluid::WATER.to_string()], ["minecraft:water"]);
    assert_eq!(fluids[&fluid::LAVA.to_string()], ["minecraft:lava"]);
    let files = [tag(
        "block",
        "c:ores/iron",
        vec![
            json!({"values":["gold_block"],"remove":["iron_ore"]}),
            json!({"values":["iron_ore"]}),
        ],
    )];
    let blocks = load_tag_lists(root, "block", &PackOverlay::new(&files)).unwrap();
    assert_eq!(
        blocks[&block_items::ORES_IRON.to_string()],
        [
            "minecraft:deepslate_iron_ore",
            "minecraft:gold_block",
            "minecraft:iron_ore"
        ]
    );
    assert!(
        blocks["c:ores"]
            .iter()
            .any(|id| id == "minecraft:gold_block")
    );
    assert!(
        !items["c:ores"]
            .iter()
            .any(|id| id == "minecraft:gold_block")
    );
}

#[test]
fn only_valid_replacements_clear_convention_members() {
    let root = std::env::temp_dir().join(format!("horizon-tag-replace-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join(crate::content_namespaces::MARKER),
        br#"["fixture"]"#,
    )
    .unwrap();
    for (kind, path, seed) in [
        ("item", "ingots/gold", "minecraft:gold_ingot"),
        ("block", "ores/iron", "minecraft:iron_ore"),
        ("fluid", "water", "minecraft:water"),
        ("enchantment", "increase_block_drops", "minecraft:fortune"),
    ] {
        let file = root.join(format!("data/c/tags/{kind}/{path}.json"));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, br#"{"replace":true,"values":"invalid"}"#).unwrap();
        let id = format!("c:{path}");
        let files = [tag(
            kind,
            &id,
            vec![json!({"replace":true,"values":[false]})],
        )];
        let loaded = load_tag_lists(&root, kind, &PackOverlay::new(&files)).unwrap();
        assert!(loaded[&id].iter().any(|entry| entry == seed), "{kind}");
        let files = [tag(kind, &id, vec![json!({"replace":true,"values":[]})])];
        let cleared = load_tag_lists(&root, kind, &PackOverlay::new(&files)).unwrap();
        assert!(cleared[&id].is_empty(), "{kind}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn vanilla_convention_item_tags_are_below_content_mod_tags() {
    let root = std::env::temp_dir().join(format!(
        "horizon-convention-item-tags-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let iron = root.join("data/c/tags/item/ingots/iron.json");
    fs::create_dir_all(iron.parent().unwrap()).unwrap();
    fs::write(
        root.join(crate::content_namespaces::MARKER),
        br#"["fixture"]"#,
    )
    .unwrap();
    fs::write(
        root.join("command-registries.json"),
        json!({"by_registry":{"minecraft:item":{"ids":[
            "minecraft:iron_ingot",
            "minecraft:copper_ingot",
            "minecraft:iron_nugget",
            "minecraft:redstone",
            "minecraft:glass",
            "minecraft:gold_ingot"
        ]}}})
        .to_string(),
    )
    .unwrap();
    fs::write(&iron, br#"{"values":["minecraft:gold_ingot"]}"#).unwrap();

    let tags = load_tag_lists(&root, "item", &PackOverlay::NONE).unwrap();
    let _ = fs::remove_dir_all(&root);

    assert_eq!(
        tags["c:ingots/iron"],
        ["minecraft:iron_ingot", "minecraft:gold_ingot"]
    );
    assert_eq!(tags["c:ingots/copper"], ["minecraft:copper_ingot"]);
    assert_eq!(tags["c:nuggets/iron"], ["minecraft:iron_nugget"]);
    assert_eq!(tags["c:dusts/redstone"], ["minecraft:redstone"]);
    assert_eq!(tags["c:glass_blocks/colorless"], ["minecraft:glass"]);
}

#[test]
fn pack_filter_hides_vanilla_convention_item_tag_seeds() {
    let root = std::env::temp_dir().join(format!(
        "horizon-filtered-convention-item-tags-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let iron = root.join("data/c/tags/item/ingots/iron.json");
    fs::create_dir_all(iron.parent().unwrap()).unwrap();
    fs::write(
        root.join(crate::content_namespaces::MARKER),
        br#"["fixture"]"#,
    )
    .unwrap();
    fs::write(
        root.join("command-registries.json"),
        json!({"by_registry":{"minecraft:item":{"ids":[
            "minecraft:iron_ingot",
            "minecraft:gold_ingot"
        ]}}})
        .to_string(),
    )
    .unwrap();
    fs::write(&iron, br#"{"values":["minecraft:iron_ingot"]}"#).unwrap();

    let filter = horizon_world::pack_filter::PackFilter::from_meta(
        "file/test",
        &json!({"filter":{"block":[{"namespace":"c","path":"^tags/item/"}]}}),
    )
    .unwrap();
    let hidden = [filter];
    let files = [tag(
        "item",
        "c:ingots/iron",
        vec![json!({"values":["minecraft:gold_ingot"]})],
    )];
    let overlay = PackOverlay {
        files: &files,
        hidden: &hidden,
        ..PackOverlay::NONE
    };
    let tags = load_tag_lists(&root, "item", &overlay).unwrap();
    let _ = fs::remove_dir_all(&root);

    assert_eq!(tags["c:ingots/iron"], ["minecraft:gold_ingot"]);
}

/// #20838 `TagLoader.build`: a world pack's block tag naming a block the
/// registry doesn't have fails to load and is omitted, the game's own
/// stone with it; another tag of the same registry still loads.
#[test]
fn pack_block_tag_missing_a_required_block_is_omitted() {
    let root = std::env::temp_dir().join(format!("horizon-tag-required-{}", std::process::id()));
    let tags = root.join("data/minecraft/tags/block/mineable");
    fs::create_dir_all(&tags).unwrap();
    fs::write(
        tags.join("pickaxe.json"),
        r#"{"values":["minecraft:stone"]}"#,
    )
    .unwrap();
    fs::write(
        root.join("command-registries.json"),
        json!({"by_registry": {"minecraft:block": {"ids": ["minecraft:stone", "minecraft:oak_log"]}}})
            .to_string(),
    )
    .unwrap();
    let files = [
        tag(
            "block",
            "minecraft:mineable/pickaxe",
            vec![json!({"values": ["minecraft:not_a_block"]})],
        ),
        tag(
            "block",
            "minecraft:logs",
            vec![json!({"values": ["oak_log"]})],
        ),
    ];
    let loaded = load_tag_lists(&root, "block", &PackOverlay::new(&files)).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(!loaded.contains_key("minecraft:mineable/pickaxe"));
    assert_eq!(loaded["minecraft:logs"], ["minecraft:oak_log"]);
}

/// Block entity type tags resolve against `registries.json` entries,
/// including content mods' types: an optional unknown member drops, a
/// required unknown member omits the whole tag, and registered members stay.
#[test]
fn block_entity_tag_members_validate_against_registries_json() {
    let root = std::env::temp_dir().join(format!(
        "horizon-tag-block-entity-required-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/tags/block_entity_type")).unwrap();
    fs::write(
        root.join("registries.json"),
        json!({"minecraft:block_entity_type": {"entries": {
            "minecraft:furnace": {},
            "test:machine": {}
        }}})
        .to_string(),
    )
    .unwrap();
    let files = [
        tag(
            "block_entity_type",
            "minecraft:machines",
            vec![json!({"replace": true, "values": [
                "minecraft:furnace",
                "test:machine",
                {"id": "test:absent", "required": false}
            ]})],
        ),
        tag(
            "block_entity_type",
            "minecraft:broken",
            vec![json!({"values": ["minecraft:furnace", "test:absent"]})],
        ),
    ];
    let loaded = load_tag_lists(&root, "block_entity_type", &PackOverlay::new(&files)).unwrap();
    let _ = fs::remove_dir_all(&root);
    assert_eq!(
        loaded["minecraft:machines"],
        ["minecraft:furnace", "test:machine"]
    );
    assert!(!loaded.contains_key("minecraft:broken"));
}

/// A goat-horn instrument tag naming an instrument no pack defines: an
/// optional element adds nothing, a required one fails its tag (which
/// `TagLoader.build` omits, publishing only built tags), and pack-defined
/// instruments resolve.
#[test]
fn instrument_tag_elements_resolve_against_the_loaded_instruments() {
    let root = std::env::temp_dir().join(format!("horizon-tag-instrument-{}", std::process::id()));
    for (ns, name) in [("minecraft", "ponder_goat_horn"), ("test", "pack_horn")] {
        let dir = root.join(format!("data/{ns}/instrument"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{name}.json")), "{}").unwrap();
    }
    let files = [
        tag(
            "instrument",
            "minecraft:regular_goat_horns",
            vec![json!({"replace": true, "values": [
                "test:pack_horn",
                {"id": "test:missing", "required": false},
                "minecraft:ponder_goat_horn",
            ]})],
        ),
        tag(
            "instrument",
            "minecraft:screaming_goat_horns",
            vec![json!({"values": [{"id": "test:missing", "required": true}]})],
        ),
        tag(
            "instrument",
            "minecraft:empty_horns",
            vec![json!({"values": []})],
        ),
    ];
    let loaded = load_tag_lists(&root, "instrument", &PackOverlay::new(&files)).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(
        loaded["minecraft:regular_goat_horns"],
        ["test:pack_horn", "minecraft:ponder_goat_horn"]
    );
    assert!(!loaded.contains_key("minecraft:screaming_goat_horns"));
    assert!(loaded["minecraft:empty_horns"].is_empty());
}

/// #22352: a fluid tag naming a tank-only fluid a mod declared with
/// `declare_fluid` loads (vanilla registers every declared fluid), while
/// one naming a fluid nobody declared still fails as a whole.
#[test]
fn pack_fluid_tag_may_name_a_declared_tank_fluid() {
    let root =
        std::env::temp_dir().join(format!("horizon-tag-declared-fluid-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("command-registries.json"),
        json!({"by_registry": {"minecraft:fluid": {"ids": ["minecraft:water"]}}}).to_string(),
    )
    .unwrap();
    let files = [
        tag(
            "fluid",
            "test_mod:gases",
            vec![json!({"values": ["test_code:gas"]})],
        ),
        tag(
            "fluid",
            "test_mod:missing",
            vec![json!({"values": ["test_code:missing"]})],
        ),
    ];
    horizon_world::tag_layers::install_declared_fluids(|| vec!["test_code:gas".to_owned()]);
    let loaded = load_tag_lists(&root, "fluid", &PackOverlay::new(&files)).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(loaded["test_mod:gases"], ["test_code:gas"]);
    assert!(!loaded.contains_key("test_mod:missing"));
}

fn load_enchantments(fixture: &str, files: &[(String, Vec<Vec<u8>>)]) -> Enchantments {
    let root = std::env::temp_dir().join(format!(
        "horizon-enchantment-tags-{fixture}-{}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    // Register the vanilla entries independently of the tags so all
    // required references in the cycle and ordering fixtures exist.
    let registry = root.join("data/minecraft/enchantment");
    fs::create_dir_all(&registry).unwrap();
    for id in [
        "efficiency",
        "fortune",
        "mending",
        "protection",
        "sharpness",
        "silk_touch",
        "unbreaking",
    ] {
        fs::write(registry.join(format!("{id}.json")), "{}").unwrap();
    }
    let defaults = item_defaults::read(&root).unwrap();
    let enchantments = Enchantments::load_with(&root, &PackOverlay::new(files), &defaults);
    fs::remove_dir_all(root).unwrap();
    enchantments.unwrap()
}

#[test]
fn enchantment_tag_cycle_rejects_its_dependent_tooltip_order() {
    let files = [
        tag(
            "enchantment",
            "test:acyclic",
            vec![json!({"values": ["sharpness", "unbreaking", "mending", "protection"]})],
        ),
        tag(
            "enchantment",
            "test:a",
            vec![json!({"values": ["sharpness", "#test:b", "#test:c"]})],
        ),
        tag(
            "enchantment",
            "test:b",
            vec![json!({"values": ["unbreaking", "#test:c", "#test:a"]})],
        ),
        tag(
            "enchantment",
            "test:c",
            vec![json!({"values": ["mending", "#test:a", "#test:b"]})],
        ),
        tag(
            "enchantment",
            "minecraft:tooltip_order",
            vec![json!({"values": ["protection", "#test:b", "mending"]})],
        ),
    ];
    let enchantments = load_enchantments("cycle", &files);
    assert_eq!(enchantments.tag("test:acyclic").len(), 4);
    for id in ["test:a", "test:b", "test:c", "minecraft:tooltip_order"] {
        assert!(enchantments.tag(id).is_empty(), "{id}");
    }
}

/// A data pack adding an enchantment to `#prevents_bee_spawns_when_mining`
/// changes what `EnchantmentHelper.hasTag` answers for a stack carrying it,
/// not only for the tag's built-in silk touch; a pack replacing the tag
/// without silk touch takes the built-in answer away again.
#[test]
fn a_pack_added_enchantment_satisfies_has_tag() {
    let files = [tag(
        "enchantment",
        "minecraft:prevents_bee_spawns_when_mining",
        vec![
            json!({"values": ["silk_touch"]}),
            json!({"values": ["fortune"]}),
        ],
    )];
    let enchantments = load_enchantments("bee-has-tag", &files);
    let mut pick = crate::items::ItemStack::new("minecraft:diamond_pickaxe", 1);
    pick.enchant("minecraft:fortune", 3);
    assert!(enchantments.has_tag(&pick, "minecraft:prevents_bee_spawns_when_mining"));
    let mut silk = crate::items::ItemStack::new("minecraft:diamond_pickaxe", 1);
    silk.enchant("minecraft:silk_touch", 1);
    assert!(enchantments.has_tag(&silk, "minecraft:prevents_bee_spawns_when_mining"));
    let mut sharp = crate::items::ItemStack::new("minecraft:diamond_sword", 1);
    sharp.enchant("minecraft:sharpness", 5);
    assert!(!enchantments.has_tag(&sharp, "minecraft:prevents_bee_spawns_when_mining"));
    assert!(!enchantments.has_tag(
        &crate::items::ItemStack::new("minecraft:diamond_pickaxe", 1),
        "minecraft:prevents_bee_spawns_when_mining"
    ));
    // A pack layer replacing the tag with fortune alone: silk touch no
    // longer satisfies it, fortune still does.
    let files = [tag(
        "enchantment",
        "minecraft:prevents_bee_spawns_when_mining",
        vec![
            json!({"values": ["silk_touch"]}),
            json!({"replace": true, "values": ["fortune"]}),
        ],
    )];
    let enchantments = load_enchantments("bee-has-tag-replaced", &files);
    assert!(enchantments.has_tag(&pick, "minecraft:prevents_bee_spawns_when_mining"));
    assert!(!enchantments.has_tag(&silk, "minecraft:prevents_bee_spawns_when_mining"));
}

#[test]
fn enchantment_tag_diamond_preserves_first_seen_order_at_depth() {
    let mut files = diamond("enchantment", ["unbreaking", "mending", "sharpness"]);
    files.push(tag(
        "enchantment",
        "minecraft:in_enchanting_table",
        vec![json!({"values": ["efficiency", "#test:join/0", "mending"]})],
    ));
    let enchantments = load_enchantments("diamond", &files);
    let order: Vec<&str> = enchantments
        .tag("minecraft:in_enchanting_table")
        .iter()
        .map(AsRef::as_ref)
        .collect();
    assert_eq!(
        order,
        [
            "minecraft:efficiency",
            "minecraft:mending",
            "minecraft:unbreaking",
            "minecraft:sharpness"
        ]
    );
}
