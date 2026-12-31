use super::*;
use crate::manifest::Package;

/// `without_mod` names the vanilla block or item read in place of the mod's when the mod is
/// not loaded (horizon-rust/horizon#30612); anything else there is refused.
#[test]
fn without_mod_names_a_vanilla_block_and_item() {
    let content = |block: &str, item: &str| {
        let block = format!(r#"{{"template":"minecraft:barrel","without_mod":"{block}"}}"#);
        let item = format!(r#"{{"template":"minecraft:stick","without_mod":"{item}"}}"#);
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/block/barrel.json", block.as_bytes()),
            ("data/ruby/horizon/item/rod.json", item.as_bytes()),
        ];
        hmod("without-mod", MANIFEST_TEXT, files)
    };
    let ok = content("minecraft:barrel", "minecraft:stick").unwrap();
    assert_eq!(ok.blocks_without_mod["ruby:barrel"], "minecraft:barrel");
    assert_eq!(ok.items_without_mod["ruby:rod"], "minecraft:stick");
    for (block, item) in [
        ("ruby:barrel", "minecraft:stick"),
        ("minecraft:barrel", "stick"),
    ] {
        let error = content(block, item).unwrap_err();
        assert!(error.contains("without_mod"), "{error}");
    }
}

#[test]
fn plain_content_files_over_the_size_limit_are_refused() {
    let dir = scratch("plain-size-limit");
    let name = "assets/ruby/textures/block/huge.png";
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(&path)
        .unwrap()
        .set_len(MAX_FILE + 1)
        .unwrap();
    let mut reader = FileReader::Dir(&dir);
    let error = reader.path(name).unwrap_err();
    assert!(error.contains("is over"), "{error}");
    let error = reader.read(name).unwrap_err();
    assert!(error.contains("is over"), "{error}");
    std::fs::remove_dir_all(dir).unwrap();
}

pub(super) const MANIFEST_TEXT: &str = r#"
id = "ruby"
name = "Ruby"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
const BLOCK: &[u8] = br#"{"template": "minecraft:iron_block",
    "properties": {"hardness": 4.0, "light": 3, "sounds": "minecraft:amethyst_block"}}"#;
const ITEM: &[u8] = br#"{"template": "minecraft:diamond", "rarity": "uncommon"}"#;

fn scratch(name: &str) -> PathBuf {
    // Tests run together and may repeat a name, so each call gets its own folder.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "horizon-content-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
#[test]
fn shape_tables_validate_tuples_defaults_and_collision() {
    let content = hmod("shape-tuples", MANIFEST_TEXT, &[(
        "data/ruby/horizon/block/a.json",
        br#"{"template":"minecraft:stone","shapes":{"properties":["facing","count"],"values":{"north,2":[[0,0,0,1,0.5,1]]},"default":[[0,0,0,1,1,1]]},"collision_shapes":{"default":[]}}"#,
    )]).unwrap();
    let block = &content.blocks[0];
    assert_eq!(
        block.shapes.as_ref().unwrap().properties,
        ["facing", "count"]
    );
    assert_eq!(
        block.collision_shapes.as_ref().unwrap().default,
        Some(vec![])
    );
    for value in [
        r#"{"property":"axis","properties":["axis"],"default":[]}"#,
        r#"{"properties":["axis","axis"],"default":[]}"#,
        r#"{"properties":["Axis"],"default":[]}"#,
        r#"{"properties":["axis","count"],"values":{"x":[]}}"#,
        r#"{"properties":["axis"],"values":{"":[]}}"#,
        r#"{"values":{"x":[]},"default":[]}"#,
        r#"{"default":[[1,0,0,0,1,1]]}"#,
    ] {
        let shapes: BlockShapes = serde_json::from_str(value).unwrap();
        assert!(shapes.check().is_err(), "{value}");
        let declaration = format!(r#"{{"template":"minecraft:stone","collision_shapes":{value}}}"#);
        assert!(
            hmod(
                "bad-collision",
                MANIFEST_TEXT,
                &[("data/ruby/horizon/block/a.json", declaration.as_bytes(),)]
            )
            .is_err(),
            "{value}"
        );
    }
}

#[test]
fn vanilla_block_shapes_files_name_minecraft_blocks_and_valid_shapes() {
    let read = |text: &str| {
        hmod(
            "vanilla-shapes",
            MANIFEST_TEXT,
            &[(
                "data/ruby/horizon/vanilla_block_shapes/fences.json",
                text.as_bytes(),
            )],
        )
    };
    let content = read(
        r#"{"blocks":["minecraft:oak_fence","minecraft:stone_wall"],
            "collision_context_shapes":{"player":{"clip":[0,0,0,1,1,1]},
              "item":{"default":[[0,0,0,1,0.5,1]]}}}"#,
    )
    .unwrap();
    let [shapes] = content.vanilla_shapes.as_slice() else {
        panic!("{:?}", content.vanilla_shapes)
    };
    assert_eq!(
        shapes.blocks,
        ["minecraft:oak_fence", "minecraft:stone_wall"]
    );
    assert_eq!(
        shapes.collision_context_shapes[&ShapeEntityKind::Player],
        VanillaShape::Clip([0.0, 0.0, 0.0, 1.0, 1.0, 1.0])
    );
    assert!(matches!(
        shapes.collision_context_shapes[&ShapeEntityKind::Item],
        VanillaShape::Table(_)
    ));
    for (text, refusal) in [
        (
            r#"{"blocks":["ruby:post"],"collision_context_shapes":{"player":{"clip":[0,0,0,1,1,1]}}}"#,
            "is not a minecraft: block id",
        ),
        (
            r#"{"blocks":["minecraft:oak_fence"],"collision_context_shapes":{"player":{"clip":[0,1,0,1,0,1]}}}"#,
            "ordered bounds",
        ),
        (
            r#"{"blocks":["minecraft:oak_fence"]}"#,
            "no outline or collision",
        ),
        (
            r#"{"blocks":["minecraft:oak_fence"],"collision_context_shapes":{"player":{"clip":[0,0,0,1,1,1],"default":[]}}}"#,
            "unknown field",
        ),
    ] {
        let error = read(text).unwrap_err();
        assert!(error.contains(refusal), "{text}: {error}");
    }
}

#[test]
fn content_package_accepts_legacy_single_property_shapes() {
    let content = hmod(
        "legacy-shapes",
        MANIFEST_TEXT,
        &[(
            "data/ruby/horizon/block/pipe.json",
            br#"{"template":"minecraft:iron_chain","shapes":{"property":"axis","values":{"x":[[0,0.375,0.375,1,0.625,0.625]]}},"collision_shapes":{"property":"axis","values":{"x":[]}}}"#,
        )],
    )
    .unwrap();
    let block = &content.blocks[0];
    let shapes = block.shapes.as_ref().unwrap();
    assert_eq!(shapes.property_names(), ["axis"]);
    assert_eq!(shapes.values["x"], [[0.0, 0.375, 0.375, 1.0, 0.625, 0.625]]);
    let collision = block.collision_shapes.as_ref().unwrap();
    assert_eq!(collision.property_names(), ["axis"]);
    assert!(collision.values["x"].is_empty());
}

/// A mod of more than 65,536 small files loads.
#[test]
fn a_mod_may_hold_more_than_65536_files() {
    let names: Vec<String> = (0..70_000)
        .map(|i| format!("assets/ruby/textures/block/t{i}.png"))
        .collect();
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
    let content = hmod("many-files", MANIFEST_TEXT, &files).unwrap();
    assert_eq!(content.files.len(), 70_000);
}

pub(super) fn hmod(name: &str, manifest: &str, files: &[(&str, &[u8])]) -> Result<Content, String> {
    let dir = scratch(name);
    let path = dir.join("m.hmod");
    std::fs::write(&path, Package::write_files(manifest, files)?).unwrap();
    let package = Package::read(&path);
    let content = package.and_then(|p| Content::read(&path, &p.manifest));
    std::fs::remove_dir_all(&dir).unwrap();
    content
}

#[test]
fn state_light_checks_ranges_selectors_and_native_declarations() {
    let load = |name: &str, table: &str| {
        let declaration = format!(
            r#"{{"template":"minecraft:stone","properties":{{"light":3}},"state_light":{table}}}"#
        );
        hmod(
            name,
            MANIFEST_TEXT,
            &[("data/ruby/horizon/block/lamp.json", declaration.as_bytes())],
        )
    };
    let content = load(
        "state-light-valid",
        r#"{"properties":["facing","lit"],"values":{"north,true":15},"default":0}"#,
    )
    .unwrap();
    assert_eq!(content.blocks[0].properties.light, Some(3));
    let table = content.blocks[0].state_light.as_ref().unwrap();
    assert_eq!(table.default, Some(0));
    assert_eq!(table.values["north,true"], 15);
    for (i, table) in [
        r#"{"default":-1}"#,
        r#"{"default":16}"#,
        r#"{"default":256}"#,
        r#"{"default":2.5}"#,
        r#"{"default":true}"#,
        r#"{"default":"15"}"#,
        r#"{"properties":["axis","axis"],"default":0}"#,
        r#"{"property":"axis","properties":["axis"],"default":0}"#,
        r#"{"properties":["axis","lit"],"values":{"x":15},"default":0}"#,
        r#"{"values":{"x":15},"default":0}"#,
        r#"{}"#,
    ]
    .iter()
    .enumerate()
    {
        assert!(
            load(&format!("state-light-invalid-{i}"), table).is_err(),
            "{table}"
        );
    }
    let mut declared = Content::declared("ruby");
    let mut lamp = content.blocks[0].clone();
    lamp.state_light.as_mut().unwrap().default = Some(16);
    assert!(declared.declare(&[lamp], &[]).is_err());
    assert!(declared.blocks.is_empty());
}

#[test]
fn place_block_checks_files_and_native_declarations() {
    for (i, target) in ["ruby:frame", "minecraft:stone"].iter().enumerate() {
        let text = format!(r#"{{"template":"minecraft:stick","block":"{target}"}}"#);
        let content = hmod(
            &format!("place-block-{i}"),
            MANIFEST_TEXT,
            &[("data/ruby/horizon/item/empty_frame.json", text.as_bytes())],
        )
        .unwrap();
        assert_eq!(content.items[0].block.as_deref(), Some(*target));
    }
    for (i, target) in ["stone", "other:frame", "ruby:Bad", "ruby:"]
        .iter()
        .enumerate()
    {
        let text = format!(r#"{{"template":"minecraft:stick","block":"{target}"}}"#);
        assert!(
            hmod(
                &format!("bad-place-block-{i}"),
                MANIFEST_TEXT,
                &[("data/ruby/horizon/item/empty_frame.json", text.as_bytes())]
            )
            .is_err()
        );
        let mut content = Content::declared("ruby");
        assert!(
            content
                .declare(
                    &[],
                    &[Item {
                        id: "ruby:empty_frame".into(),
                        template: "minecraft:stick".into(),
                        block: Some((*target).into()),
                        ..Default::default()
                    }]
                )
                .is_err()
        );
        assert!(content.items.is_empty());
    }
}

#[test]
fn blocks_and_items_declared_in_code_pass_the_files_checks() {
    let block = |id: &str| Block {
        id: id.into(),
        template: "minecraft:iron_block".into(),
        item: true,
        ..Block::default()
    };
    let item = |id: &str| Item {
        id: id.into(),
        template: "minecraft:diamond".into(),
        ..Item::default()
    };
    let mut content = Content::declared("ruby");
    assert!(content.is_empty());
    let wrench = Item {
        crafting_remainder: Some("ruby:gear".into()),
        ..item("ruby:wrench")
    };
    content
        .declare(&[block("ruby:gear"), block("ruby:casing")], &[wrench])
        .unwrap();
    assert_eq!(content.blocks.len(), 2);
    assert_eq!(content.items[0].id, "ruby:wrench");
    // Each refusal adds nothing.
    let refused = |blocks: &[Block], items: &[Item]| {
        let mut c = Content::declared("ruby");
        c.declare(&[block("ruby:gear")], &[]).unwrap();
        let e = c.declare(blocks, items).unwrap_err();
        assert_eq!((c.blocks.len(), c.items.len()), (1, 0), "{e}");
        e
    };
    for error in [
        refused(&[block("emerald:gear")], &[]),
        refused(&[block("minecraft:gear")], &[]),
        refused(&[], &[item("ruby")]),
    ] {
        assert!(
            error.contains("owned namespaces") && error.contains("ruby"),
            "{error}"
        );
    }
    assert!(refused(&[block("ruby:gear")], &[]).contains("declared twice"));
    assert!(refused(&[], &[item("ruby:gear")]).contains("block's item"));
    let modded = Block {
        template: "ruby:other".into(),
        ..block("ruby:casing")
    };
    assert!(refused(&[modded], &[]).contains("not a vanilla block"));
    let dim = Block {
        properties: BlockProperties {
            light: Some(16),
            ..BlockProperties::default()
        },
        ..block("ruby:lamp")
    };
    assert!(refused(&[dim], &[]).contains("light is 0 to 15"));
    let stack = Item {
        max_stack_size: Some(100),
        ..item("ruby:ingot")
    };
    assert!(refused(&[], &[stack]).contains("max_stack_size"));
    let rest = Item {
        crafting_remainder: Some("emerald:dust".into()),
        ..item("ruby:dust")
    };
    assert!(refused(&[block("ruby:pipe")], &[rest]).contains("crafting_remainder"));
    // A cable's tag comes bare from code.
    let cable = Block {
        template: "minecraft:chorus_plant".into(),
        connects_to: Some("ruby:cables".into()),
        ..block("ruby:cable")
    };
    content.declare(&[cable], &[]).unwrap();
}

#[test]
fn a_connecting_block_file_names_its_tag_with_a_hash() {
    let cable = br#"{"template": "minecraft:chorus_plant", "connects_to": "ruby:cables"}"#;
    let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/cable.json", cable)];
    let e = hmod("bare-tag", MANIFEST_TEXT, files).unwrap_err();
    assert!(e.contains("#namespace:path"), "{e}");
}

#[test]
fn content_only_mod_round_trips() {
    let files: &[(&str, &[u8])] = &[
        ("data/ruby/horizon/block/ruby_block.json", BLOCK),
        ("data/ruby/horizon/item/ruby.json", ITEM),
        ("data/ruby/recipe/ruby_block.json", b"{}"),
        ("data/minecraft/tags/block/mineable/pickaxe.json", b"{}"),
        ("data/c/tags/item/gems/ruby.json", b"{}"),
        ("assets/ruby/textures/block/ruby_block.png", b"png"),
        ("assets/minecraft/atlases/blocks.json", b"{}"),
        ("assets/minecraft/items/apple.json", b"{}"),
    ];
    let content = hmod("ok", MANIFEST_TEXT, files).unwrap();
    assert_eq!(content.files.len(), 8);
    assert_eq!(
        content.blocks,
        [Block {
            id: "ruby:ruby_block".into(),
            template: "minecraft:iron_block".into(),
            menu: None,
            growing_plant: None,
            shapes: None,
            collision_shapes: None,
            outline_context_shapes: BTreeMap::new(),
            collision_context_shapes: BTreeMap::new(),
            interaction_shapes: None,
            state_light: None,
            state_properties: BTreeMap::new(),
            default_state: BTreeMap::new(),
            properties: BlockProperties {
                hardness: Some(4.0),
                light: Some(3),
                sounds: Some("minecraft:amethyst_block".into()),
                ..BlockProperties::default()
            },
            item: true,
            own_item_name: false,
            open_sound: None,
            close_sound: None,
            block_item: None,
            pick_item: None,
            components: BTreeMap::new(),
            connects_to: None,
            thickness: None,
            wood_type: None,
            wall_block: None,
            attachment_direction: None,
            sign_text_color: None,
            sign_text_glow: None,
            base_block: None,
            scaffolding_collision: false,
            shapes_from_block_entity: false,
            suspicious_stew_effects: Vec::new(),
        }]
    );
    assert_eq!(content.items[0].id, "ruby:ruby");
    assert_eq!(content.items[0].rarity, Some(Rarity::Uncommon));
    assert!(content.items[0].components.is_empty());
    assert_eq!(content.items[0].crafting_remainder, None);
}

#[test]
fn items_name_the_block_they_place() {
    let file = "data/ruby/horizon/item/seeds.json";
    let content = hmod(
        "seeds",
        MANIFEST_TEXT,
        &[(
            file,
            br#"{"template":"minecraft:wheat_seeds","block":"ruby:crop"}"#,
        )],
    )
    .unwrap();
    assert_eq!(content.items[0].block.as_deref(), Some("ruby:crop"));
    let error = hmod(
        "bad-block",
        MANIFEST_TEXT,
        &[(
            file,
            br#"{"template":"minecraft:wheat_seeds","block":"crop"}"#,
        )],
    )
    .unwrap_err();
    assert!(
        error.contains("block must be a namespaced block id"),
        "{error}"
    );
}

#[test]
fn items_name_their_crafting_remainder() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/item/a_stew.json",
            br#"{"template": "minecraft:mushroom_stew", "crafting_remainder": "minecraft:bowl"}"#,
        ),
        (
            "data/ruby/horizon/item/b_flask.json",
            br#"{"template": "minecraft:potion", "crafting_remainder": "ruby:c_flask"}"#,
        ),
        ("data/ruby/horizon/item/c_flask.json", ITEM),
    ];
    let content = hmod("remainder", MANIFEST_TEXT, files).unwrap();
    let rests: Vec<_> = content
        .items
        .iter()
        .map(|i| i.crafting_remainder.as_deref())
        .collect();
    assert_eq!(rests, [Some("minecraft:bowl"), Some("ruby:c_flask"), None]);
}

#[test]
fn timed_shrink_has_one_use_path() {
    let item = |text: &str| {
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/item/a.json", text.as_bytes())];
        hmod("timed-shrink", MANIFEST_TEXT, files)
    };
    let plain = item(r#"{"template":"minecraft:stick","shrink_after_ticks":20}"#).unwrap();
    assert_eq!(plain.items[0].shrink_after_ticks.unwrap().get(), 20);
    for bad in [
        r#"{"template":"minecraft:apple","shrink_after_ticks":20}"#,
        r#"{"template":"minecraft:stick","shrink_after_ticks":20,"components":{"minecraft:consumable":{}}}"#,
        r#"{"template":"minecraft:stick","shrink_after_ticks":0}"#,
    ] {
        assert!(item(bad).is_err(), "{bad}");
    }
}

#[test]
fn items_name_an_arm_pose() {
    let item = |pose: &str| {
        let text = format!(r#"{{"template": "minecraft:stick", "arm_pose": "{pose}"}}"#);
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/item/a.json", text.as_bytes())];
        hmod("arm-pose", MANIFEST_TEXT, files)
    };
    assert_eq!(
        item("toot_horn").unwrap().items[0].arm_pose,
        Some(ArmPose::TootHorn)
    );
    let refused = item("bow").unwrap_err();
    assert!(
        refused.contains("a.json") && refused.contains("bow"),
        "{refused}"
    );
    let files: &[(&str, &[u8])] = &[("data/ruby/horizon/item/a.json", ITEM)];
    let plain = hmod("arm-pose", MANIFEST_TEXT, files).unwrap();
    assert_eq!(plain.items[0].arm_pose, None);
}

#[test]
fn a_file_item_may_leave_a_code_declared_item_as_its_remainder() {
    // `native_items` declares ruby:wrench in code; a file item names it as its remainder.
    let files: &[(&str, &[u8])] = &[(
        "data/ruby/horizon/item/tool.json",
        br#"{"template": "minecraft:iron_pickaxe", "crafting_remainder": "ruby:wrench"}"#,
    )];
    let read = |declared: &[String]| {
        let dir = scratch("declared-remainder");
        let path = dir.join("m.hmod");
        std::fs::write(&path, Package::write_files(MANIFEST_TEXT, files).unwrap()).unwrap();
        let package = Package::read(&path).unwrap();
        let content = Content::read_declaring(&path, &package.manifest, declared);
        std::fs::remove_dir_all(&dir).unwrap();
        content
    };
    assert!(read(&[]).is_err(), "a remainder nobody declares is refused");
    let content = read(&["ruby:wrench".to_owned()]).expect("the code-declared item is known");
    assert_eq!(
        content.items[0].crafting_remainder.as_deref(),
        Some("ruby:wrench")
    );
}

#[test]
fn items_patch_their_template_components() {
    let sword = br#"{"template": "minecraft:iron_sword", "components": {
        "minecraft:max_damage": 900,
        "minecraft:attribute_modifiers": [{"type": "minecraft:attack_damage",
            "id": "minecraft:base_attack_damage", "amount": 7.0,
            "operation": "add_value", "slot": "mainhand"}],
        "!minecraft:repairable": {}}}"#;
    let files: &[(&str, &[u8])] = &[("data/ruby/horizon/item/ruby_sword.json", sword)];
    let content = hmod("components", MANIFEST_TEXT, files).unwrap();
    let components = &content.items[0].components;
    assert_eq!(
        components.keys().collect::<Vec<_>>(),
        [
            "!minecraft:repairable",
            "minecraft:attribute_modifiers",
            "minecraft:max_damage"
        ]
    );
    assert_eq!(components["minecraft:max_damage"], 900);
}

#[test]
fn potions_take_a_name_and_effects() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/potion/haste.json",
            br#"{"effects": [{"id": "minecraft:haste", "duration": 3600}]}"#,
        ),
        (
            "data/ruby/horizon/potion/long_haste.json",
            br#"{"name": "haste", "effects": [{"id": "minecraft:haste", "duration": -1, "amplifier": 1}]}"#,
        ),
    ];
    let content = hmod("potions", MANIFEST_TEXT, files).unwrap();
    let potions: Vec<_> = content
        .potions
        .iter()
        .map(|p| {
            let e = &p.effects[0];
            (p.id.as_str(), p.name.as_str(), e.duration, e.amplifier)
        })
        .collect();
    assert_eq!(
        potions,
        [
            ("ruby:haste", "haste", 3600, 0),
            ("ruby:long_haste", "haste", -1, 1),
        ]
    );
    for (case, file, why) in [
        (
            "potion-effect-id",
            r#"{"effects": [{"id": "haste", "duration": 1}]}"#,
            "must be a namespaced id",
        ),
        (
            "potion-duration",
            r#"{"effects": [{"id": "minecraft:haste", "duration": -2}]}"#,
            "-1 for ever",
        ),
        ("potion-key", r#"{"colour": 1}"#, "unknown field"),
    ] {
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/potion/a.json", file.as_bytes())];
        let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
        assert!(e.contains(why), "{case}: {e}");
    }
}

#[test]
fn mob_effects_take_a_category_a_colour_and_a_sort_order() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/mob_effect/glow.json",
            br#"{"category": "beneficial", "color": 16711680, "sort_order": -3}"#,
        ),
        (
            "data/ruby/horizon/mob_effect/curse/dark.json",
            br#"{"category": "harmful", "color": 0}"#,
        ),
    ];
    let content = hmod("effects", MANIFEST_TEXT, files).unwrap();
    let effects: Vec<_> = content
        .effects
        .iter()
        .map(|e| (e.id.as_str(), e.category, e.color, e.sort_order))
        .collect();
    assert_eq!(
        effects,
        [
            ("ruby:curse/dark", EffectCategory::Harmful, 0, None),
            ("ruby:glow", EffectCategory::Beneficial, 0xFF0000, Some(-3)),
        ]
    );
    for (case, file, why) in [
        (
            "effect-colour",
            r#"{"category": "neutral", "color": 16777216}"#,
            "color is RGB",
        ),
        (
            "effect-category",
            r#"{"category": "good", "color": 1}"#,
            "unknown variant",
        ),
        (
            "effect-key",
            r#"{"category": "neutral", "color": 1, "id": "x"}"#,
            "unknown field",
        ),
        (
            "effect-missing",
            r#"{"category": "neutral"}"#,
            "missing field",
        ),
        (
            "effect-bad-op",
            r#"{"category": "harmful", "color": 1, "attribute_modifiers": [{"attribute": "minecraft:movement_speed", "id": "ruby:slow", "amount": -0.2, "operation": "multiply"}]}"#,
            "unknown operation",
        ),
        (
            "effect-dup-mod-id",
            r#"{"category": "harmful", "color": 1, "attribute_modifiers": [{"attribute": "minecraft:movement_speed", "id": "ruby:slow", "amount": -0.2, "operation": "add_multiplied_total"}, {"attribute": "minecraft:attack_damage", "id": "ruby:slow", "amount": -1.0, "operation": "add_value"}]}"#,
            "duplicate attribute_modifiers id",
        ),
        (
            "effect-bad-attr-id",
            r#"{"category": "harmful", "color": 1, "attribute_modifiers": [{"attribute": "movement_speed", "id": "ruby:slow", "amount": -0.2, "operation": "add_value"}]}"#,
            "must be a namespaced id",
        ),
        (
            "effect-bad-mod-id",
            r#"{"category": "harmful", "color": 1, "attribute_modifiers": [{"attribute": "minecraft:movement_speed", "id": "slow", "amount": -0.2, "operation": "add_value"}]}"#,
            "must be a namespaced id",
        ),
    ] {
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/mob_effect/a.json", file.as_bytes())];
        let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
        assert!(e.contains(why), "{case}: {e}");
    }
}

#[test]
fn mob_effects_parse_attribute_modifiers() {
    let files: &[(&str, &[u8])] = &[(
        "data/ruby/horizon/mob_effect/bind.json",
        br#"{
            "category": "harmful",
            "color": 3355443,
            "attribute_modifiers": [
                {
                    "attribute": "minecraft:movement_speed",
                    "id": "ruby:effect.bind_speed",
                    "amount": -0.3,
                    "operation": "add_multiplied_total"
                },
                {
                    "attribute": "minecraft:attack_damage",
                    "id": "ruby:effect.bind_damage",
                    "amount": -2.0,
                    "operation": "add_value"
                }
            ]
        }"#,
    )];
    let content = hmod("effect-modifiers", MANIFEST_TEXT, files).unwrap();
    assert_eq!(content.effects.len(), 1);
    assert_eq!(
        content.effects[0].attribute_modifiers,
        vec![
            EffectAttributeModifier {
                attribute: "minecraft:movement_speed".into(),
                id: "ruby:effect.bind_speed".into(),
                amount: -0.3,
                operation: "add_multiplied_total".into(),
            },
            EffectAttributeModifier {
                attribute: "minecraft:attack_damage".into(),
                id: "ruby:effect.bind_damage".into(),
                amount: -2.0,
                operation: "add_value".into(),
            },
        ]
    );
}

#[test]
fn a_block_names_the_menu_it_opens_and_only_one_of_its_own() {
    let chest = br#"{"template": "minecraft:chest", "menu": "ruby:press"}"#;
    let files: &[(&str, &[u8])] = &[
        ("data/ruby/horizon/block/press.json", chest),
        ("data/ruby/horizon/menu/press.json", br#"{"slots": 27}"#),
    ];
    let content = hmod("block-menu", MANIFEST_TEXT, files).unwrap();
    assert_eq!(content.blocks[0].menu.as_deref(), Some("ruby:press"));

    let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/press.json", chest)];
    let e = hmod("block-menu-undeclared", MANIFEST_TEXT, files).unwrap_err();
    assert!(
        e.contains("menu \"ruby:press\" is not one of this mod's menu/ declarations"),
        "{e}"
    );
}

#[test]
fn menu_types_take_slots_data_slots_and_results() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/menu/press.json",
            br#"{"slots": 9, "data_slots": 2, "results": [7, 8], "inputs": [0, 1]}"#,
        ),
        ("data/ruby/horizon/menu/bag.json", br#"{"slots": 4}"#),
        (
            "data/ruby/horizon/menu/station.json",
            br#"{"slots": 16, "results": [11], "inputs": [10, 12], "crafting": {"grid": 1, "result": 0}, "links": {"from": 12, "count": 4}}"#,
        ),
    ];
    let content = hmod("menus", MANIFEST_TEXT, files).unwrap();
    let menus: Vec<_> = content
        .menu_types
        .iter()
        .map(|m| {
            (
                m.id.as_str(),
                m.slots,
                m.data_slots,
                m.results.clone(),
                m.inputs.clone(),
            )
        })
        .collect();
    assert_eq!(
        menus,
        [
            ("ruby:bag", 4, 0, vec![], vec![]),
            ("ruby:press", 9, 2, vec![7, 8], vec![0, 1]),
            ("ruby:station", 16, 0, vec![11], vec![10, 12])
        ]
    );
    let links: Vec<_> = content.menu_types.iter().map(|m| m.links).collect();
    assert_eq!(
        links,
        [None, None, Some(super::MenuLinks { from: 12, count: 4 })]
    );
    let crafting: Vec<_> = content.menu_types.iter().map(|m| m.crafting).collect();
    assert_eq!(
        crafting,
        [
            None,
            None,
            Some(super::MenuCrafting {
                grid: 1,
                size: 3,
                result: 0
            })
        ]
    );
    assert!(content.menu_types.iter().all(|m| !m.player_equipment));
    let equip_files: &[(&str, &[u8])] = &[(
        "data/ruby/horizon/menu/charger.json",
        br#"{"slots": 2, "player_equipment": true}"#,
    )];
    let equip_content = hmod("menu-equipment", MANIFEST_TEXT, equip_files).unwrap();
    assert_eq!(equip_content.menu_types.len(), 1);
    assert!(equip_content.menu_types[0].player_equipment);
    for (case, file, why) in [
        ("menu-empty", r#"{"slots": 0}"#, "slots is 1 to 256"),
        ("menu-large", r#"{"slots": 257}"#, "slots is 1 to 256"),
        (
            "menu-data",
            r#"{"slots": 1, "data_slots": 257}"#,
            "data_slots 0 to 256",
        ),
        (
            "menu-result",
            r#"{"slots": 3, "results": [3]}"#,
            "result 3 is past the last slot, 2",
        ),
        (
            "menu-twice",
            r#"{"slots": 3, "results": [1, 1]}"#,
            "result 1 is listed twice",
        ),
        (
            "menu-input-past",
            r#"{"slots": 3, "inputs": [3]}"#,
            "input 3 is past the last slot, 2",
        ),
        (
            "menu-input-twice",
            r#"{"slots": 3, "inputs": [1, 1]}"#,
            "input 1 is listed twice",
        ),
        (
            "menu-input-result",
            r#"{"slots": 3, "results": [2], "inputs": [2]}"#,
            "input 2 is also a result",
        ),
        (
            "craft-inputs-grid",
            r#"{"slots": 10, "inputs": [2], "crafting": {"grid": 0, "result": 9}}"#,
            "inputs lists a crafting slot",
        ),
        (
            "craft-inputs-result",
            r#"{"slots": 10, "inputs": [9], "crafting": {"grid": 0, "result": 9}}"#,
            "inputs lists a crafting slot",
        ),
        ("menu-key", r#"{"slots": 3, "rows": 1}"#, "unknown field"),
        (
            "craft-size",
            r#"{"slots": 20, "crafting": {"grid": 0, "size": 4, "result": 19}}"#,
            "crafting size is 2 or 3",
        ),
        (
            "craft-past",
            r#"{"slots": 9, "crafting": {"grid": 1, "result": 0}}"#,
            "grid and result are slots below 9",
        ),
        (
            "craft-result-past",
            r#"{"slots": 9, "crafting": {"grid": 0, "size": 2, "result": 9}}"#,
            "grid and result are slots below 9",
        ),
        (
            "craft-overlap",
            r#"{"slots": 10, "crafting": {"grid": 0, "result": 4}}"#,
            "the crafting result is in its grid",
        ),
        (
            "craft-results",
            r#"{"slots": 10, "results": [2], "crafting": {"grid": 0, "result": 9}}"#,
            "results lists a crafting slot",
        ),
        (
            "craft-key",
            r#"{"slots": 10, "crafting": {"grid": 0, "result": 9, "width": 3}}"#,
            "unknown field",
        ),
        (
            "links-past",
            r#"{"slots": 10, "links": {"from": 8, "count": 3}}"#,
            "links are 1 or more slots below 10",
        ),
        (
            "links-empty",
            r#"{"slots": 10, "links": {"from": 2, "count": 0}}"#,
            "links are 1 or more slots below 10",
        ),
        (
            "links-results",
            r#"{"slots": 10, "results": [5], "links": {"from": 4, "count": 2}}"#,
            "results lists a linked slot",
        ),
        (
            "links-grid",
            r#"{"slots": 20, "crafting": {"grid": 1, "result": 0}, "links": {"from": 9, "count": 4}}"#,
            "links overlap the crafting slots",
        ),
        (
            "links-key",
            r#"{"slots": 10, "links": {"from": 2, "count": 2, "rows": 1}}"#,
            "unknown field",
        ),
        ("menu-missing", r#"{"data_slots": 1}"#, "missing field"),
    ] {
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/menu/a.json", file.as_bytes())];
        let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
        assert!(e.contains(why), "{case}: {e}");
    }
}

include!("blocks_tests.rs");
include!("fluids_and_tabs_tests.rs");
