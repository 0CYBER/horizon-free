// Included in content/tests.rs to keep test paths unchanged.

#[test]
fn a_non_sign_wall_pair_has_one_owner_and_no_other_item() {
    let block = |id: &str, item, wall: Option<&str>| Block {
        id: id.into(),
        template: "minecraft:stone".into(),
        item,
        wall_block: wall.map(str::to_owned),
        ..Block::default()
    };
    let primary = block("ruby:sconce", true, Some("ruby:wall"));
    let wall = block("ruby:wall", false, None);
    let check = |blocks: &[Block]| Content::declared("ruby").declare(blocks, &[]);
    assert!(check(&[primary.clone(), wall.clone()]).is_ok());

    for (pair, why) in [
        (
            vec![block("ruby:sconce", true, Some("ruby:sconce"))],
            "distinct block",
        ),
        (
            vec![block("ruby:sconce", true, Some("other:wall")), wall.clone()],
            "not one of this mod's blocks",
        ),
        (
            vec![
                primary.clone(),
                block("ruby:wall", true, Some("ruby:sconce")),
            ],
            "cannot itself declare wall_block",
        ),
        (
            vec![
                primary.clone(),
                wall.clone(),
                block("ruby:other", true, Some("ruby:wall")),
            ],
            "already paired",
        ),
        (
            vec![
                primary.clone(),
                Block {
                    block_item: Some("minecraft:stick".into()),
                    ..wall.clone()
                },
            ],
            "declares no block_item",
        ),
        (
            vec![
                primary,
                Block {
                    pick_item: Some("minecraft:stick".into()),
                    ..wall
                },
            ],
            "declares no pick_item",
        ),
    ] {
        assert!(check(&pair).unwrap_err().contains(why), "{why}");
    }
}

/// A creative tab: a title, an icon and its items, all item ids.
#[test]
fn world_fluid_generated_names_cannot_collide() {
    let files: &[(&str, &[u8])] = &[
        ("data/ruby/horizon/fluid/oil.json", br#"{"world":{}}"#),
        (
            "data/ruby/horizon/fluid/flowing_oil.json",
            br#"{"world":{}}"#,
        ),
    ];
    assert!(
        hmod("fluid-collision", MANIFEST_TEXT, files)
            .unwrap_err()
            .contains("declared twice")
    );
}

#[test]
fn a_world_fluid_brings_its_block_and_bucket() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/fluid/oil.json",
            br#"{"tint":4278190080,"world":{"tick_delay":20,"drop_off":2,"slope_find_distance":2}}"#,
        ),
        (
            "data/ruby/horizon/fluid/mist.json",
            br#"{"world":{"bucket":false}}"#,
        ),
    ];
    let content = hmod("world-fluid", MANIFEST_TEXT, files).unwrap();
    let oil = content.fluids.iter().find(|f| f.id == "ruby:oil").unwrap();
    assert_eq!(oil.flowing_id(), "ruby:flowing_oil");
    assert_eq!(oil.world.as_ref().unwrap().tick_delay, 20);
    assert!(!oil.world.as_ref().unwrap().source_conversion);
    let block = content.blocks.iter().find(|b| b.id == "ruby:oil").unwrap();
    assert_eq!(block.template, "minecraft:water");
    assert!(!block.item, "the fluid's block has no block item");
    let bucket = content
        .items
        .iter()
        .find(|i| i.id == "ruby:oil_bucket")
        .unwrap();
    assert_eq!(bucket.template, "minecraft:water_bucket");
    assert!(content.blocks.iter().any(|b| b.id == "ruby:mist"));
    assert!(!content.items.iter().any(|i| i.id == "ruby:mist_bucket"));
}

#[test]
fn a_world_fluid_refuses_what_cannot_flow_and_a_second_block() {
    for world in [
        br#"{"world":{"tick_delay":0}}"#.as_slice(),
        br#"{"world":{"drop_off":8}}"#,
        br#"{"world":{"slope_find_distance":5}}"#,
        br#"{"world":{"motion_scale":-0.1}}"#,
        br#"{"world":{"fall_distance_modifier":1.5}}"#,
    ] {
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/fluid/oil.json", world)];
        assert!(hmod("bad-world-fluid", MANIFEST_TEXT, files).is_err());
    }
    let files: &[(&str, &[u8])] = &[
        ("data/ruby/horizon/fluid/oil.json", br#"{"world":{}}"#),
        (
            "data/ruby/horizon/block/oil.json",
            br#"{"template":"minecraft:stone"}"#,
        ),
    ];
    assert!(
        hmod("clashing-world-fluid", MANIFEST_TEXT, files)
            .unwrap_err()
            .contains("declared twice")
    );
}

#[test]
fn fluids_declare_custom_bucket_flowing_id_and_light_level() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/fluid/xp_still.json",
            br#"{"bucket_item":"ruby:xp_bucket","light_level":12,"world":{"flowing":"ruby:xp_flowing"}}"#,
        ),
        (
            "data/ruby/horizon/fluid/tank_xp.json",
            br#"{"bucket_item":"other:tank_xp_bucket","light_level":10}"#,
        ),
        (
            "data/ruby/horizon/fluid/custom_world.json",
            br#"{"bucket_item":"other:custom_bucket","light_level":15,"world":{"bucket":false}}"#,
        ),
    ];
    let content = hmod("custom-fluid", MANIFEST_TEXT, files).unwrap();
    let xp = content
        .fluids
        .iter()
        .find(|f| f.id == "ruby:xp_still")
        .unwrap();
    assert_eq!(xp.flowing_id(), "ruby:xp_flowing");
    assert_eq!(xp.bucket_id().as_deref(), Some("ruby:xp_bucket"));
    assert_eq!(xp.light_level, 12);
    assert!(content.items.iter().any(|i| i.id == "ruby:xp_bucket"));
    assert!(!content.items.iter().any(|i| i.id == "ruby:xp_still_bucket"));

    let tank_xp = content
        .fluids
        .iter()
        .find(|f| f.id == "ruby:tank_xp")
        .unwrap();
    assert_eq!(tank_xp.bucket_item.as_deref(), Some("other:tank_xp_bucket"));
    assert_eq!(tank_xp.bucket_id(), None);
    assert_eq!(tank_xp.light_level, 10);

    let custom_world = content
        .fluids
        .iter()
        .find(|f| f.id == "ruby:custom_world")
        .unwrap();
    assert_eq!(
        custom_world.bucket_item.as_deref(),
        Some("other:custom_bucket")
    );
    assert_eq!(custom_world.bucket_id(), None);
    assert_eq!(custom_world.light_level, 15);

    for (bad_json, expected) in [
        (br#"{"light_level":16}"#.as_slice(), "light_level"),
        (br#"{"bucket_item":"no_namespace"}"#, "bucket_item"),
        (
            br#"{"bucket_item":"other:xp_bucket","world":{"bucket":true}}"#,
            "bucket_item",
        ),
        (br#"{"world":{"flowing":"no_namespace"}}"#, "flowing"),
        (br#"{"world":{"flowing":"other:xp_flowing"}}"#, "flowing"),
        (br#"{"world":{"flowing":"ruby:bad"}}"#, "flowing"),
    ] {
        let bad: &[(&str, &[u8])] = &[("data/ruby/horizon/fluid/bad.json", bad_json)];
        let err = hmod("bad-custom-fluid", MANIFEST_TEXT, bad).unwrap_err();
        assert!(err.contains(expected), "{err}");
    }
}

#[test]
fn a_world_fluid_block_emits_the_fluids_light() {
    let look = |light_level| FluidLook {
        id: "ruby:molten".into(),
        sprite: None,
        tint: None,
        bucket_item: None,
        light_level,
        world: Some(WorldFluid::default()),
    };
    assert_eq!(look(15).world_block().unwrap().properties.light, Some(15));
    assert_eq!(look(0).world_block().unwrap().properties.light, None);
}

#[test]
fn many_fluids_load_and_a_flowing_name_taken_by_an_earlier_fluid_is_refused() {
    let names: Vec<String> = (0..300)
        .map(|i| format!("data/ruby/horizon/fluid/f{i}.json"))
        .collect();
    let files: Vec<(&str, &[u8])> = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            (
                n.as_str(),
                if i % 2 == 0 {
                    &b"{}"[..]
                } else {
                    br#"{"world":{}}"#
                },
            )
        })
        .collect();
    let content = hmod("many-fluids", MANIFEST_TEXT, &files).unwrap();
    assert_eq!(content.fluids.len(), 300);
    assert_eq!(content.blocks.len(), 150);
    // `a` flows into `flowing_a`, which a later file may not declare.
    let files: &[(&str, &[u8])] = &[
        ("data/ruby/horizon/fluid/a.json", br#"{"world":{}}"#),
        ("data/ruby/horizon/fluid/flowing_a.json", b"{}"),
    ];
    assert!(
        hmod("flowing-taken", MANIFEST_TEXT, files)
            .unwrap_err()
            .contains("declared twice")
    );
}

#[test]
fn fluids_declare_a_sprite_and_a_tint() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/fluid/steam.json",
            br#"{"sprite":"ruby:gui/fluids/steam","tint":4291343520}"#,
        ),
        ("data/ruby/horizon/fluid/bare.json", b"{}"),
    ];
    let content = hmod("fluid", MANIFEST_TEXT, files).unwrap();
    assert_eq!(
        content.fluids,
        [
            FluidLook {
                id: "ruby:bare".into(),
                sprite: None,
                tint: None,
                bucket_item: None,
                light_level: 0,
                world: None,
            },
            FluidLook {
                id: "ruby:steam".into(),
                sprite: Some("ruby:gui/fluids/steam".into()),
                tint: Some(4291343520),
                bucket_item: None,
                light_level: 0,
                world: None,
            },
        ]
    );
    for sprite in [
        &br#"{"sprite":"steam"}"#[..],
        br#"{"sprite":"ruby:has space"}"#,
        br#"{"sprite":"Ruby:steam"}"#,
        br#"{"sprite":"ruby:"}"#,
    ] {
        let bad: &[(&str, &[u8])] = &[("data/ruby/horizon/fluid/x.json", sprite)];
        let e = hmod("fluid", MANIFEST_TEXT, bad).unwrap_err();
        assert!(e.contains("sprite"), "{e}");
    }
}

#[test]
fn creative_tabs_name_their_items() {
    let tab = |json: &str| {
        let files: &[(&str, &[u8])] =
            &[("data/ruby/horizon/creative_tab/gems.json", json.as_bytes())];
        hmod("tab", MANIFEST_TEXT, files)
    };
    let content =
        tab(r#"{"title": "Ruby Gems", "icon": "ruby:ruby", "items": ["ruby:ruby", "minecraft:diamond"]}"#)
            .unwrap();
    assert_eq!(
        content.creative_tabs,
        [CreativeTab {
            id: "ruby:gems".into(),
            title: "Ruby Gems".into(),
            icon: "ruby:ruby".into(),
            icon_components: None,
            items: vec![
                CreativeTabItem {
                    id: "ruby:ruby".into(),
                    components: None,
                },
                CreativeTabItem {
                    id: "minecraft:diamond".into(),
                    components: None,
                },
            ],
            before: None,
            after: None,
        }]
    );
    let e = tab(r#"{"title": "Gems", "icon": "ruby", "items": []}"#).unwrap_err();
    assert!(e.contains("item ids"), "{e}");
    let e = tab(r#"{"title": "Gems", "icon": "ruby:ruby", "items": ["ruby"]}"#).unwrap_err();
    assert!(e.contains("item ids"), "{e}");
}

#[test]
fn creative_tab_icon_stacks_and_ordering_use_namespaced_keys() {
    let tab = |fields: &str| {
        let json = format!(r#"{{"title":"Gems","items":[],{fields}}}"#);
        hmod(
            "tab-icon",
            MANIFEST_TEXT,
            &[("data/ruby/horizon/creative_tab/gems.json", json.as_bytes())],
        )
    };
    let content = tab(
        r#""icon":{"id":"ruby:ruby","components":{"minecraft:custom_name":{"text":"Gems"}}},"before":"other:first","after":"other:last""#,
    )
    .unwrap();
    let tab_info = &content.creative_tabs[0];
    assert_eq!(tab_info.icon, "ruby:ruby");
    assert_eq!(
        tab_info
            .icon_components
            .as_ref()
            .and_then(|components| components.get("minecraft:custom_name")),
        Some(&horizon_core::nbt::Tag::Compound(BTreeMap::from([(
            "text".into(),
            horizon_core::nbt::Tag::String("Gems".into()),
        )])))
    );
    assert_eq!(tab_info.before.as_deref(), Some("other:first"));
    assert_eq!(tab_info.after.as_deref(), Some("other:last"));

    for (fields, error) in [
        (r#""icon":{"id":"not namespaced"}"#, "icon.id"),
        (
            r#""icon":{"id":"ruby:ruby","components":{"custom_name":"Gems"}}"#,
            "component \"custom_name\"",
        ),
        (r#""icon":"ruby:ruby","before":"Bad:tab""#, "before"),
        (r#""icon":"ruby:ruby","after":"minecraft:search""#, "after"),
        (r#""icon":"ruby:ruby","after":"ruby:missing""#, "undeclared"),
    ] {
        assert!(tab(fields).unwrap_err().contains(error), "{fields}");
    }
}

#[test]
fn creative_tab_items_accept_component_stacks() {
    let tab = |json: &str| {
        let files: &[(&str, &[u8])] =
            &[("data/ruby/horizon/creative_tab/gems.json", json.as_bytes())];
        hmod("tab-item-stacks", MANIFEST_TEXT, files)
    };
    let named = horizon_core::nbt::Tag::Compound(BTreeMap::from([(
        "minecraft:custom_name".into(),
        horizon_core::nbt::Tag::Compound(BTreeMap::from([(
            "text".into(),
            horizon_core::nbt::Tag::String("Gems".into()),
        )])),
    )]));
    let content = tab(
        r#"{"title":"Gems","icon":{"id":"ruby:ruby","components":{"minecraft:custom_name":{"text":"Gems"}}},"items":["ruby:ruby",{"id":"ruby:ruby","components":{"minecraft:custom_name":{"text":"Gems"}}},{"id":"minecraft:diamond"},{"id":"minecraft:diamond","components":{}},"ruby:ruby"]}"#,
    )
    .unwrap();
    let tab_info = &content.creative_tabs[0];
    assert_eq!(tab_info.icon_components.as_ref(), Some(&named));
    assert_eq!(
        tab_info.items,
        [
            CreativeTabItem {
                id: "ruby:ruby".into(),
                components: None,
            },
            CreativeTabItem {
                id: "ruby:ruby".into(),
                components: Some(named.clone()),
            },
            CreativeTabItem {
                id: "minecraft:diamond".into(),
                components: None,
            },
            CreativeTabItem {
                id: "minecraft:diamond".into(),
                components: None,
            },
            CreativeTabItem {
                id: "ruby:ruby".into(),
                components: None,
            },
        ]
    );
    assert_eq!(tab_info.items[1].components, tab_info.icon_components);

    for (json, error) in [
        (
            r#"{"title":"Gems","icon":"ruby:ruby","items":[{"id":"ruby:ruby","components":{"custom_name":"Gems"}}]}"#,
            "items[0]",
        ),
        (
            r#"{"title":"Gems","icon":"ruby:ruby","items":[{"id":"ruby:ruby","components":{"custom_name":"Gems"}}]}"#,
            "component \"custom_name\"",
        ),
        (
            r#"{"title":"Gems","icon":"ruby:ruby","items":["ruby:ruby",{"id":"not namespaced"}]}"#,
            "items[1].id",
        ),
        (
            r#"{"title":"Gems","icon":"ruby:ruby","items":["ruby"]}"#,
            "item ids",
        ),
    ] {
        assert!(tab(json).unwrap_err().contains(error), "{json}");
    }
}

#[test]
fn creative_tab_ordering_rejects_a_cycle_within_a_package() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/creative_tab/a.json",
            br#"{"title":"A","icon":"ruby:ruby","items":[],"before":"ruby:b"}"#,
        ),
        (
            "data/ruby/horizon/creative_tab/b.json",
            br#"{"title":"B","icon":"ruby:ruby","items":[],"before":"ruby:a"}"#,
        ),
    ];
    let error = hmod("tab-cycle", MANIFEST_TEXT, files).unwrap_err();
    assert!(error.contains("ordering cycle"), "{error}");
    assert!(
        error.contains("ruby:a") && error.contains("ruby:b"),
        "{error}"
    );
}

/// An archive entry is checked under the name every reader sees: one with `\`, a leading
/// `/` or an empty part refuses the archive, even beside valid files, as the resource
/// loader would read `data\minecraft\...` as `data/minecraft/...`.
#[test]
fn an_archive_entry_with_another_separator_is_refused() {
    use std::io::Write;

    let read = |name: &str, extra: &str| {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        let entries: [(&str, &[u8]); 3] = [
            ("horizon-mod.toml", MANIFEST_TEXT.as_bytes()),
            ("data/ruby/horizon/block/ruby_block.json", BLOCK),
            (extra, b"{}"),
        ];
        for (entry, bytes) in entries {
            zip.start_file(entry, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        let dir = scratch(name);
        let path = dir.join("m.hmod");
        std::fs::write(&path, zip.finish().unwrap().into_inner()).unwrap();
        let manifest = Manifest::parse(MANIFEST_TEXT).unwrap();
        let package = Package::read(&path).map(|_| ());
        let content = Content::read(&path, &manifest).map(|_| ());
        std::fs::remove_dir_all(&dir).unwrap();
        (package, content)
    };
    let (package, content) = read(
        "plain-entry",
        "data/minecraft/tags/block/mineable/pickaxe.json",
    );
    assert!(
        package.is_ok() && content.is_ok(),
        "{package:?} {content:?}"
    );
    for bad in [
        "data\\minecraft\\tags\\block\\mineable\\pickaxe.json",
        "data/minecraft\\recipe/stone.json",
        "/data/ruby/a.json",
        "data//ruby/a.json",
    ] {
        let (package, content) = read("alias-entry", bad);
        for e in [package.unwrap_err(), content.unwrap_err()] {
            assert!(e.contains("invalid package path"), "{bad}: {e}");
        }
    }
}

#[test]
fn adds_villager_work_blocks_but_nothing_else_of_horizon() {
    let farmer = br#"{"values": ["ruby:ruby_block"]}"#;
    let files: &[(&str, &[u8])] = &[
        ("data/ruby/horizon/block/ruby_block.json", BLOCK),
        (
            "data/horizon/tags/block/villager_secondary_poi/farmer.json",
            farmer,
        ),
        ("data/horizon/tags/block/golem_heads.json", farmer),
    ];
    let content = hmod("villager-poi", MANIFEST_TEXT, files).unwrap();
    assert_eq!(content.files.len(), 3);
    for name in [
        "data/horizon/tags/block/other.json",
        "data/horizon/tags/item/golem_heads.json",
        "assets/horizon/tags/block/golem_heads.json",
        "data/horizon/tags/item/villager_secondary_poi/farmer.json",
        "data/horizon/recipe/stone.json",
        "assets/horizon/tags/block/villager_secondary_poi/farmer.json",
        "data/horizon/tags/block/villager_secondary_poi/nested/farmer.json",
        "data/horizon/tags/block/villager_secondary_poi/farmer.txt",
        "data/horizon/tags/block/villager_secondary_poi/farmer.json.",
        "data/horizon/tags/block/villager_secondary_poi/.json",
        "data/horizon/tags/block/villager_secondary_poi/far.mer.json",
    ] {
        let e = hmod("horizon-ns", MANIFEST_TEXT, &[(name, farmer)]).unwrap_err();
        // `farmer.json.` is already refused as a path part ending in a dot.
        let expected = if name.ends_with("farmer.json.") {
            "not a plain"
        } else {
            "own namespaces"
        };
        assert!(e.contains(expected), "{name}: {e}");
    }
    // A mod can't take the game's namespace as its id to step past the fence.
    let as_horizon = MANIFEST_TEXT.replacen("id = \"ruby\"", "id = \"horizon\"", 1);
    let e = hmod(
        "horizon-id",
        &as_horizon,
        &[("data/horizon/recipe/stone.json", b"{}")],
    )
    .unwrap_err();
    assert!(e.contains("no mod may claim"), "{e}");
}

#[test]
fn refuses_content_outside_its_fence() {
    let refused = |name: &str, files: &[(&str, &[u8])]| {
        let e = hmod(name, MANIFEST_TEXT, files).unwrap_err();
        assert!(!e.is_empty());
        e
    };
    let e = refused("other-ns", &[("data/other/horizon/block/a.json", BLOCK)]);
    assert!(e.contains("own namespaces"), "{e}");
    refused(
        "vanilla-asset",
        &[("assets/minecraft/textures/block/stone.png", b"x")],
    );
    refused(
        "nested-item-definition",
        &[("assets/minecraft/items/sub/apple.json", b"{}")],
    );
    refused(
        "item-definition-wrong-ext",
        &[("assets/minecraft/items/apple.png", b"x")],
    );
    refused(
        "item-definition-uppercase",
        &[("assets/minecraft/items/Apple.json", b"{}")],
    );
    refused(
        "vanilla-recipe",
        &[("data/minecraft/recipe/stone.json", b"{}")],
    );
    refused("convention-recipe", &[("data/c/recipe/stone.json", b"{}")]);
    refused("convention-asset", &[("assets/c/lang/en_us.json", b"{}")]);
    let e = refused(
        "modded-template",
        &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template": "ruby:other"}"#,
        )],
    );
    assert!(e.contains("not a vanilla block"), "{e}");
    refused(
        "light",
        &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template": "minecraft:stone", "properties": {"light": 16}}"#,
        )],
    );
    refused(
        "unknown-key",
        &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template": "minecraft:stone", "glow": true}"#,
        )],
    );
    let e = refused(
        "push-reaction",
        &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template":"minecraft:stone","properties":{"push_reaction":"NORMAL"}}"#,
        )],
    );
    assert!(e.contains("push_reaction"), "{e}");
    let e = refused(
        "instrument",
        &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template":"minecraft:stone","properties":{"instrument":"KAZOO"}}"#,
        )],
    );
    assert!(e.contains("instrument") && e.contains("KAZOO"), "{e}");
    refused("shape-reversed", &[("data/ruby/horizon/block/a.json", br#"{"template":"minecraft:stone","shapes":{"properties":["axis"],"values":{"x":[[1,0,0,0,1,1]]}}}"#)]);
    refused("shape-malformed", &[("data/ruby/horizon/block/a.json", br#"{"template":"minecraft:stone","shapes":{"properties":["axis"],"values":{"x":[[0,0,0,1,1]]}}}"#)]);
    refused(
        "shape-no-values",
        &[(
            "data/ruby/horizon/block/a.json",
            br#"{"template":"minecraft:stone","shapes":{"properties":["axis"],"values":{}}}"#,
        )],
    );
    let e = refused(
        "clash",
        &[
            ("data/ruby/horizon/block/a.json", BLOCK),
            ("data/ruby/horizon/item/a.json", ITEM),
        ],
    );
    assert!(e.contains("also a block's item"), "{e}");
    refused("other-kind", &[("data/ruby/horizon/entity/a.json", b"{}")]);
    refused(
        "stack",
        &[(
            "data/ruby/horizon/item/a.json",
            br#"{"template": "minecraft:stick", "max_stack_size": 100}"#,
        )],
    );
    for (case, components, why) in [
        (
            "bare-component",
            r#"{"max_damage": 3}"#,
            "must be namespaced",
        ),
        (
            "uppercase-path",
            r#"{"minecraft:Foo": 3}"#,
            "must be namespaced and valid",
        ),
        (
            "uppercase-namespace",
            r#"{"Example:charge": 3}"#,
            "must be namespaced and valid",
        ),
        (
            "empty-namespace",
            r#"{":charge": 3}"#,
            "must be namespaced and valid",
        ),
        (
            "empty-path",
            r#"{"example:": 3}"#,
            "must be namespaced and valid",
        ),
        (
            "invalid-removal",
            r#"{"!example:Foo": {}}"#,
            "must be namespaced and valid",
        ),
        (
            "own-key",
            r#"{"minecraft:rarity": "epic"}"#,
            "set rarity instead",
        ),
        (
            "own-removal",
            r#"{"!minecraft:max_stack_size": {}}"#,
            "set max_stack_size",
        ),
        (
            "removal-value",
            r#"{"!minecraft:food": true}"#,
            "a removal's value is {}",
        ),
    ] {
        let item = format!(r#"{{"template": "minecraft:stick", "components": {components}}}"#);
        let e = refused(case, &[("data/ruby/horizon/item/a.json", item.as_bytes())]);
        assert!(e.contains(why), "{case}: {e}");
    }
    let glass = br#"{"template": "minecraft:glass", "item": false}"#;
    for (case, rest) in [
        ("bare-remainder", "bowl"),
        ("missing-remainder", "ruby:bowl"),
        ("other-mod-remainder", "jade:bowl"),
        ("itemless-remainder", "ruby:glass"),
        ("air-remainder", "minecraft:air"),
    ] {
        let item = format!(r#"{{"template": "minecraft:stick", "crafting_remainder": "{rest}"}}"#);
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/item/a.json", item.as_bytes()),
            ("data/ruby/horizon/block/glass.json", glass),
        ];
        let e = refused(case, files);
        assert!(e.contains("crafting_remainder"), "{case}: {e}");
    }
    for (case, block, why) in [
        (
            "block-removal-value",
            r#"{"template": "minecraft:stone", "components": {"!minecraft:lore": []}}"#,
            "a removal's value is {}",
        ),
        (
            "block-stack-zero",
            r#"{"template": "minecraft:stone", "components": {"minecraft:max_stack_size": 0}}"#,
            "integer 1 to 99",
        ),
        (
            "block-stack-100",
            r#"{"template": "minecraft:stone", "components": {"minecraft:max_stack_size": 100}}"#,
            "integer 1 to 99",
        ),
        (
            "block-stack-string",
            r#"{"template": "minecraft:stone", "components": {"minecraft:max_stack_size": "16"}}"#,
            "integer 1 to 99",
        ),
        (
            "block-rarity",
            r#"{"template": "minecraft:stone", "components": {"minecraft:rarity": "bogus"}}"#,
            "common, uncommon",
        ),
        (
            "block-without-item",
            r#"{"template": "minecraft:glass", "item": false,
                "components": {"minecraft:max_stack_size": 16}}"#,
            "item is false",
        ),
    ] {
        let e = refused(
            case,
            &[("data/ruby/horizon/block/a.json", block.as_bytes())],
        );
        assert!(e.contains(why), "{case}: {e}");
    }
}

#[test]
fn listed_namespaces_hold_content() {
    let manifest = format!("{MANIFEST_TEXT}namespaces = [\"kaisyn\"]\n");
    let files: &[(&str, &[u8])] = &[
        ("data/kaisyn/worldgen/template_pool/a.json", b"{}"),
        ("data/kaisyn/structure/a.nbt", b"nbt"),
        ("assets/kaisyn/lang/en_us.json", b"{}"),
    ];
    let content = hmod("listed", &manifest, files).unwrap();
    assert_eq!(content.files.len(), 3);
    assert_eq!(content.namespaces, ["ruby", "kaisyn"]);
    // Files and code share the manifest-owned namespace fence.
    let decl: &[(&str, &[u8])] = &[("data/kaisyn/horizon/block/a.json", BLOCK)];
    let content = hmod("listed-decl", &manifest, decl).unwrap();
    assert_eq!(content.blocks[0].id, "kaisyn:a");
    let mut code = Content::declared("ruby");
    code.namespaces.push("kaisyn".into());
    code.declare(&content.blocks, &[]).unwrap();
    assert_eq!(code.blocks[0].id, "kaisyn:a");
    let mut foreign = content.blocks[0].clone();
    foreign.id = "unowned:a".into();
    let error = code.declare(&[foreign], &[]).unwrap_err();
    assert!(
        error.contains("unowned:a")
            && error.contains("owned namespaces")
            && error.contains("ruby")
            && error.contains("kaisyn"),
        "{error}"
    );
    // A namespace it does not list is still outside.
    let other: &[(&str, &[u8])] = &[("data/other/structure/a.nbt", b"nbt")];
    assert!(hmod("listed-other", &manifest, other).is_err());
}

#[test]
fn mods_sharing_a_namespace_clash() {
    let t_and_t = ["t_and_t".to_owned(), "kaisyn".to_owned()];
    let kaisyn = ["kaisyn".to_owned()];
    let ruby = ["ruby".to_owned(), "gems".to_owned()];
    assert_eq!(
        clash(("t_and_t", &t_and_t), ("kaisyn", &kaisyn)).as_deref(),
        Some("mods t_and_t and kaisyn both use the namespace kaisyn; turn one of them off")
    );
    assert_eq!(clash(("t_and_t", &t_and_t), ("ruby", &ruby)), None);
}

#[test]
fn paths_are_plain() {
    assert!(check_path("assets/ruby/textures/block/ruby_block.png").is_ok());
    assert!(check_path("data/ruby/loot_table/blocks/a.json").is_ok());
    for near in ["console.json", "com0.json", "lpt10.json", "nul_block.json"] {
        assert!(
            check_path(&format!("data/ruby/recipe/{near}")).is_ok(),
            "{near}"
        );
    }
    // 255 bytes is the longest file name the common file systems take.
    assert!(check_path(&format!("data/ruby/{}.json", "a".repeat(250))).is_ok());
    assert!(check_path(&format!("data/ruby/{}.json", "a".repeat(251))).is_err());
    for bad in [
        "data/ruby/recipe/nul.json",
        "data/ruby/recipe/com1.json",
        "assets/ruby/aux/a.png",
        "data/ruby/recipe/lpt9.tar.json",
        "assets/ruby",
        "assets/../x/y",
        "assets/ruby//a",
        "assets/Ruby/a",
        "assets/ruby/a b",
        "/assets/ruby/a",
        "other/ruby/a",
        "assets\\ruby\\a",
        "data/ruby/a.",
        "data/ruby./a",
        "assets/ruby/a./b",
    ] {
        assert!(check_path(bad).is_err(), "{bad}");
    }
}
