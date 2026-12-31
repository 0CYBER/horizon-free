// Included in content/tests.rs to keep test paths unchanged.

#[test]
fn machine_recipes_are_read_and_checked() {
    let files: &[(&str, &[u8])] = &[(
        "data/ruby/horizon/machine/crushing.json",
        br##"{"recipes": [
            {"inputs": ["minecraft:iron_ore", "#c:raw_materials"],
             "outputs": [{"id": "ruby:gem", "count": 2}, {"id": "minecraft:gravel", "chance": 0.25}],
             "time": 200, "energy": 400}
        ]}"##,
    )];
    let content = hmod("machines", MANIFEST_TEXT, files).unwrap();
    let machine = &content.machines[0];
    assert_eq!(machine.id, "ruby:crushing");
    let recipe = &machine.recipes[0];
    assert_eq!(
        recipe.inputs,
        [
            serde_json::json!("minecraft:iron_ore"),
            serde_json::json!("#c:raw_materials")
        ]
    );
    assert_eq!(
        recipe.outputs,
        [
            MachineOutput {
                id: "ruby:gem".into(),
                count: 2,
                chance: None
            },
            MachineOutput {
                id: "minecraft:gravel".into(),
                count: 1,
                chance: Some(0.25)
            }
        ]
    );
    assert_eq!((recipe.time, recipe.energy), (200, 400));
    for (case, text, why) in [
        ("machine-empty", r#"{"recipes": []}"#, "no recipes"),
        (
            "machine-input",
            r#"{"recipes": [{"inputs": [1], "outputs": [{"id": "ruby:gem"}], "time": 1}]}"#,
            "ingredient",
        ),
        (
            "machine-output",
            r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "Gem"}], "time": 1}]}"#,
            "namespaced",
        ),
        (
            "machine-count",
            r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "ruby:gem", "count": 0}], "time": 1}]}"#,
            "count is 1 to 99",
        ),
        (
            "machine-chance",
            r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "ruby:gem", "chance": 2.0}], "time": 1}]}"#,
            "chance is 0 to 1",
        ),
        (
            "machine-time",
            r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "ruby:gem"}], "time": 0}]}"#,
            "time is 1 or more",
        ),
        (
            "machine-field",
            r#"{"recipes": [{"inputs": ["minecraft:stone"], "outputs": [{"id": "ruby:gem"}], "time": 1, "slots": 2}]}"#,
            "unknown field",
        ),
    ] {
        let name = format!("data/ruby/horizon/machine/{case}.json");
        let files: &[(&str, &[u8])] = &[(name.as_str(), text.as_bytes())];
        let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
        assert!(e.contains(why), "{case}: {e}");
    }
}

#[test]
fn entity_types_copy_a_throwable_and_name_its_item() {
    let files: &[(&str, &[u8])] = &[
        ("data/ruby/horizon/item/gem.json", ITEM),
        (
            "data/ruby/horizon/entity_type/bolt.json",
            br#"{"template": "minecraft:snowball", "item": "ruby:gem", "damage": 2.5}"#,
        ),
        ("data/ruby/horizon/item/dust.json", ITEM),
        (
            "data/ruby/horizon/entity_type/puff.json",
            br#"{"template": "minecraft:snowball", "item": "ruby:dust"}"#,
        ),
    ];
    let content = hmod("types", MANIFEST_TEXT, files).unwrap();
    let types: Vec<_> = content
        .entity_types
        .iter()
        .map(|t| (t.id.as_str(), t.item.as_deref(), t.damage))
        .collect();
    assert_eq!(
        types,
        [
            ("ruby:bolt", Some("ruby:gem"), 2.5),
            ("ruby:puff", Some("ruby:dust"), 0.0)
        ]
    );
    let snowball = |rest: &str| format!(r#"{{"template": "minecraft:snowball"{rest}}}"#);
    for (case, file, why) in [
        (
            "type-template",
            r#"{"template": "minecraft:egg", "item": "ruby:gem"}"#.to_owned(),
            "is not one of",
        ),
        (
            "type-vanilla-item",
            snowball(r#", "item": "minecraft:stick""#),
            "is not one of this mod's items",
        ),
        (
            "type-unknown-item",
            snowball(r#", "item": "ruby:none""#),
            "is not one of this mod's items",
        ),
        (
            "type-damage",
            snowball(r#", "item": "ruby:gem", "damage": -1"#),
            "damage is 0 or more",
        ),
        (
            "type-key",
            snowball(r#", "item": "ruby:gem", "size": 1"#),
            "unknown field",
        ),
        (
            "type-no-item",
            snowball(""),
            "names the item that throws it",
        ),
        (
            "type-thrown-attributes",
            snowball(r#", "item": "ruby:gem", "attributes": {"minecraft:max_health": 4}"#),
            "only a living type has attributes",
        ),
        (
            "type-thrown-passenger-attachments",
            snowball(r#", "item": "ruby:gem", "passenger_attachments": [0.5]"#),
            "only a living type has passenger attachments",
        ),
    ] {
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/item/gem.json", ITEM),
            ("data/ruby/horizon/entity_type/a.json", file.as_bytes()),
        ];
        let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
        assert!(e.contains(why), "{case}: {e}");
    }
    let shared = snowball(r#", "item": "ruby:gem""#);
    let files: &[(&str, &[u8])] = &[
        ("data/ruby/horizon/item/gem.json", ITEM),
        ("data/ruby/horizon/entity_type/a.json", shared.as_bytes()),
        ("data/ruby/horizon/entity_type/b.json", shared.as_bytes()),
    ];
    let e = hmod("type-shared", MANIFEST_TEXT, files).unwrap_err();
    assert!(e.contains("already throws another entity type"), "{e}");
}

#[test]
fn living_entity_types_copy_a_mob_with_their_own_attributes() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/entity_type/ghoul.json",
            br#"{"template": "minecraft:zombie",
                 "attributes": {"minecraft:max_health": 40, "minecraft:movement_speed": 0.3}}"#,
        ),
        (
            "data/ruby/horizon/entity_type/archer.json",
            br#"{"template": "minecraft:skeleton",
                 "attributes": {"minecraft:max_health": 30}}"#,
        ),
        (
            "data/ruby/horizon/entity_type/kelpie.json",
            br#"{"template": "minecraft:drowned",
                 "attributes": {"minecraft:max_health": 26}}"#,
        ),
        (
            "data/ruby/horizon/entity_type/settler.json",
            br#"{"template": "minecraft:villager"}"#,
        ),
        (
            "data/ruby/horizon/entity_type/merchant.json",
            br#"{"template": "minecraft:wandering_trader"}"#,
        ),
        // The tameable ones (arismoko/horizon#4031).
        (
            "data/ruby/horizon/entity_type/hound.json",
            br#"{"template": "minecraft:wolf", "attributes": {"minecraft:max_health": 20}}"#,
        ),
        (
            "data/ruby/horizon/entity_type/macaw.json",
            br#"{"template": "minecraft:parrot"}"#,
        ),
        (
            "data/ruby/horizon/entity_type/tabby.json",
            br#"{"template": "minecraft:cat"}"#,
        ),
    ];
    let content = hmod("living", MANIFEST_TEXT, files).unwrap();
    let types: Vec<_> = content
        .entity_types
        .iter()
        .map(|t| {
            let attributes: Vec<_> = t.attributes.iter().map(|(a, v)| (a.as_str(), *v)).collect();
            (
                t.id.as_str(),
                t.template.as_str(),
                t.is_living(),
                attributes,
            )
        })
        .collect();
    assert_eq!(
        types,
        [
            (
                "ruby:archer",
                "minecraft:skeleton",
                true,
                vec![("minecraft:max_health", 30.0)]
            ),
            (
                "ruby:ghoul",
                "minecraft:zombie",
                true,
                vec![
                    ("minecraft:max_health", 40.0),
                    ("minecraft:movement_speed", 0.3)
                ]
            ),
            (
                "ruby:hound",
                "minecraft:wolf",
                true,
                vec![("minecraft:max_health", 20.0)]
            ),
            (
                "ruby:kelpie",
                "minecraft:drowned",
                true,
                vec![("minecraft:max_health", 26.0)]
            ),
            ("ruby:macaw", "minecraft:parrot", true, vec![]),
            ("ruby:merchant", "minecraft:wandering_trader", true, vec![]),
            ("ruby:settler", "minecraft:villager", true, vec![]),
            ("ruby:tabby", "minecraft:cat", true, vec![]),
        ]
    );
    let zombie = |rest: &str| format!(r#"{{"template": "minecraft:zombie"{rest}}}"#);
    for (case, file, why) in [
        (
            "living-item",
            zombie(r#", "item": "ruby:gem""#),
            "a living type has no item or damage",
        ),
        (
            "living-damage",
            zombie(r#", "damage": 2"#),
            "a living type has no item or damage",
        ),
        (
            "living-attribute-id",
            zombie(r#", "attributes": {"max_health": 40}"#),
            "is an attribute id",
        ),
        (
            "living-attribute-value",
            zombie(r#", "attributes": {"minecraft:max_health": "40"}"#),
            "invalid type",
        ),
    ] {
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/item/gem.json", ITEM),
            ("data/ruby/horizon/entity_type/a.json", file.as_bytes()),
        ];
        let e = hmod(case, MANIFEST_TEXT, files).unwrap_err();
        assert!(e.contains(why), "{case}: {e}");
    }
}

#[test]
fn living_entity_types_load_passenger_attachments() {
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/entity_type/bird.json",
            br#"{"template": "minecraft:zombie", "passenger_attachments": [0.0, 0.7, -0.1]}"#,
        ),
        (
            "data/ruby/horizon/entity_type/raft.json",
            br#"{"template": "minecraft:villager", "passenger_attachments": [[0.0, 0.5, 0.3], [0.0, 0.5, -0.3]]}"#,
        ),
        (
            "data/ruby/horizon/entity_type/tall.json",
            br#"{"template": "minecraft:wandering_trader", "passenger_attachments": 1.25}"#,
        ),
    ];
    let content = hmod("passengers", MANIFEST_TEXT, files).unwrap();
    assert_eq!(
        content.entity_types[0].passenger_attachments,
        vec![[0.0, 0.7, -0.1]]
    );
    assert_eq!(
        content.entity_types[1].passenger_attachments,
        vec![[0.0, 0.5, 0.3], [0.0, 0.5, -0.3]]
    );
    assert_eq!(
        content.entity_types[2].passenger_attachments,
        vec![[0.0, 1.25, 0.0]]
    );
}

#[test]
fn a_block_may_occlude_nothing() {
    let block = |occludes: &str| {
        let text = format!(
            r#"{{"template": "minecraft:barrel", "properties": {{"occludes": {occludes}}}}}"#
        );
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/panel.json", text.as_bytes())];
        hmod("occludes", MANIFEST_TEXT, files)
    };
    let occludes = |c: Result<Content, String>| c.unwrap().blocks[0].properties.occludes;
    assert_eq!(occludes(block("false")), Some(false));
    assert_eq!(occludes(block("true")), Some(true));
    assert!(block(r#""no""#).is_err());
}

#[test]
fn blocks_choose_their_render_shape() {
    let block = |shape: &str| {
        let text = format!(
            r#"{{"template": "minecraft:stone", "properties": {{"render_shape": {shape}}}}}"#
        );
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/gear.json", text.as_bytes())];
        hmod("render-shape", MANIFEST_TEXT, files)
    };
    let shape = |c: Result<Content, String>| c.unwrap().blocks[0].properties.render_shape;
    assert_eq!(shape(block(r#""MODEL""#)), Some(RenderShape::Model));
    assert_eq!(
        shape(block(r#""ENTITYBLOCK_ANIMATED""#)),
        Some(RenderShape::EntityblockAnimated)
    );
    assert_eq!(shape(block(r#""INVISIBLE""#)), Some(RenderShape::Invisible));
    // Only vanilla's constants, as written there.
    for bad in [r#""animated""#, r#""model""#, "1"] {
        assert!(block(bad).is_err(), "{bad}");
    }
}

#[test]
fn blocks_choose_vanilla_push_reactions() {
    for name in ["PUSH_PULL", "PUSH", "POPPED", "IMMOVEABLE", "IGNORE_ENTITY"] {
        let text = format!(
            r#"{{"template":"minecraft:stone","properties":{{"push_reaction":"{name}"}}}}"#
        );
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/gear.json", text.as_bytes())];
        let content = hmod("push-reaction", MANIFEST_TEXT, files).unwrap();
        assert_eq!(
            content.blocks[0].properties.push_reaction.unwrap().name(),
            name
        );
    }
}

#[test]
fn blocks_choose_vanilla_instruments_and_property_flags() {
    for expected in NoteInstrument::ALL {
        let name = expected.name();
        let text = format!(
            r#"{{"template":"minecraft:stone","properties":{{"instrument":"{name}","ignited_by_lava":true,"replaceable":true,"skip_same_block_faces":true,"redstone_conductor":false}}}}"#
        );
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/tone.json", text.as_bytes())];
        let content = hmod("instrument", MANIFEST_TEXT, files).unwrap();
        let props = &content.blocks[0].properties;
        assert_eq!(props.instrument, Some(expected));
        assert_eq!(props.instrument.unwrap().name(), name);
        assert_eq!(props.ignited_by_lava, Some(true));
        assert_eq!(props.replaceable, Some(true));
        assert_eq!(props.skip_same_block_faces, Some(true));
        assert_eq!(props.redstone_conductor, Some(false));
    }
}

#[test]
fn blocks_pick_the_states_that_tick_randomly() {
    let own = r#""state_properties": {"grown": {"type": "boolean"}}"#;
    let block = |ticks: &str| {
        let text = format!(
            r#"{{"template": "minecraft:dirt", {own}, "properties": {{"random_ticks": {ticks}}}}}"#
        );
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/crop.json", text.as_bytes())];
        hmod("random-ticks", MANIFEST_TEXT, files)
    };
    let ticks = |c: Result<Content, String>| c.unwrap().blocks[0].properties.random_ticks.clone();
    let state = |v: &str| [("grown".to_owned(), v.to_owned())];
    // Every state, whatever the template does; `false` stops a template that ticks.
    let all = ticks(block("true")).unwrap();
    assert!(all.applies(&state("true")) && all.applies(&[]));
    assert!(!ticks(block("false")).unwrap().applies(&state("false")));
    // Chosen states: a crop that stops ticking once it is grown.
    let chosen = ticks(block(r#"{"property": "grown", "values": ["false"]}"#)).unwrap();
    assert!(chosen.applies(&state("false")) && !chosen.applies(&state("true")));
    assert!(
        !chosen.applies(&[]),
        "a state without the property does not tick"
    );
    // Not the block's own property, no values, or a value it doesn't have.
    for bad in [
        r#"{"property": "age", "values": ["0"]}"#,
        r#"{"property": "grown", "values": []}"#,
        r#"{"property": "grown", "values": ["maybe"]}"#,
    ] {
        let e = block(bad).err().unwrap();
        assert!(e.contains("random_ticks"), "{bad}: {e}");
    }
    assert!(block("3").is_err());
}

#[test]
fn block_items_patch_their_components() {
    let block = br#"{"template": "minecraft:iron_block", "components": {
        "minecraft:max_stack_size": 16, "!minecraft:lore": {}}}"#;
    let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/ruby_block.json", block)];
    let content = hmod("block-components", MANIFEST_TEXT, files).unwrap();
    let components = &content.blocks[0].components;
    assert_eq!(
        components.keys().collect::<Vec<_>>(),
        ["!minecraft:lore", "minecraft:max_stack_size"]
    );
    assert_eq!(components["minecraft:max_stack_size"], 16);
}

#[test]
fn a_server_mod_is_refused_for_registry_files_but_not_for_assets() {
    let recipe: &[u8] = br#"{"type": "minecraft:crafting_shapeless"}"#;
    for side in ["server", "both_optional"] {
        let text = MANIFEST_TEXT.replace("side = \"both\"", &format!("side = \"{side}\""));
        let manifest = Manifest::parse(&text).unwrap();
        for (file, bytes) in [
            ("data/ruby/horizon/item/gem.json", ITEM),
            ("data/ruby/horizon/block/ruby_block.json", BLOCK),
        ] {
            let content = hmod("server-refused", &text, &[(file, bytes)]).unwrap();
            assert_eq!(
                content.server_only_refusal(&manifest).unwrap(),
                format!(
                    "ruby: a side = \"{side}\" mod carries {file}, which every client must have; declare side = \"both\""
                )
            );
        }
        let content = hmod(
            "server-loads",
            &text,
            &[
                ("assets/ruby/lang/en_us.json", &b"{}"[..]),
                ("data/ruby/recipe/gem.json", recipe),
            ],
        )
        .unwrap();
        assert_eq!(content.server_only_refusal(&manifest), None);
        assert_eq!(
            content.files,
            ["assets/ruby/lang/en_us.json", "data/ruby/recipe/gem.json"]
        );
    }
}

#[test]
fn folder_mod_reads_the_same() {
    let dir = scratch("folder");
    std::fs::write(dir.join(crate::manifest::MANIFEST), MANIFEST_TEXT).unwrap();
    let block = dir.join("data/ruby/horizon/block");
    std::fs::create_dir_all(&block).unwrap();
    std::fs::write(block.join("ruby_block.json"), BLOCK).unwrap();
    let package = Package::read(&dir).unwrap();
    let content = Content::read(&dir, &package.manifest).unwrap();
    assert_eq!(content.files, ["data/ruby/horizon/block/ruby_block.json"]);
    assert_eq!(content.file(&content.files[0]).unwrap(), BLOCK);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A connecting block names a block tag and copies a `PipeBlock`.
#[test]
fn connecting_blocks_copy_a_pipe_and_name_a_tag() {
    let block = |json: &str| {
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/cable.json", json.as_bytes())];
        hmod("cable", MANIFEST_TEXT, files)
    };
    let content =
        block(r##"{"template": "minecraft:chorus_plant", "connects_to": "#ruby:cable_joins"}"##)
            .unwrap();
    assert_eq!(
        content.blocks[0].connects_to.as_deref(),
        Some("ruby:cable_joins")
    );
    let thin =
        r##"{"template": "minecraft:chorus_plant", "connects_to": "#ruby:j", "thickness": 4}"##;
    assert_eq!(block(thin).unwrap().blocks[0].thickness, Some(4.0));
    let e = block(r#"{"template": "minecraft:chorus_plant", "thickness": 4}"#).unwrap_err();
    assert!(e.contains("connects_to"), "{e}");
    let e = block(
        r##"{"template": "minecraft:chorus_plant", "connects_to": "#ruby:j", "thickness": 16}"##,
    )
    .unwrap_err();
    assert!(e.contains("2 to 14"), "{e}");
    let e = block(r##"{"template": "minecraft:stone", "connects_to": "#ruby:cable_joins"}"##)
        .unwrap_err();
    assert!(e.contains("chorus_plant"), "{e}");
    for tag in ["ruby:cable_joins", "#cable_joins", "#Ruby:Cable"] {
        let json = format!(r#"{{"template": "minecraft:chorus_plant", "connects_to": "{tag}"}}"#);
        let e = block(&json).unwrap_err();
        assert!(e.contains("block tag"), "{tag}: {e}");
    }
}

#[test]
fn gate_sounds_need_a_fence_gate_and_sound_ids() {
    let block = |json: &str| {
        hmod(
            "gate",
            MANIFEST_TEXT,
            &[("data/ruby/horizon/block/gate.json", json.as_bytes())],
        )
    };
    let parsed = block(
        r#"{"template": "minecraft:oak_fence_gate", "open_sound": "ruby:gate.open", "close_sound": "minecraft:block.chain.break"}"#,
    )
    .unwrap();
    assert_eq!(
        parsed.blocks[0].open_sound.as_deref(),
        Some("ruby:gate.open")
    );
    assert_eq!(
        parsed.blocks[0].close_sound.as_deref(),
        Some("minecraft:block.chain.break")
    );
    let plain = block(r#"{"template": "minecraft:oak_fence_gate"}"#).unwrap();
    assert_eq!(
        (&plain.blocks[0].open_sound, &plain.blocks[0].close_sound),
        (&None, &None)
    );
    for (bad, word) in [
        (
            r#"{"template": "minecraft:oak_fence", "open_sound": "ruby:gate.open"}"#,
            "minecraft:oak_fence",
        ),
        (
            r#"{"template": "minecraft:oak_fence_gate", "close_sound": "gate"}"#,
            "namespace:path",
        ),
    ] {
        let e = block(bad).unwrap_err();
        assert!(e.contains(word), "{bad}: {e}");
    }
}

#[test]
fn block_item_names_an_item_and_needs_item_false() {
    let block = |json: &str| {
        hmod(
            "blockitem",
            MANIFEST_TEXT,
            &[("data/ruby/horizon/block/slab.json", json.as_bytes())],
        )
    };
    let parsed =
        block(r#"{"template": "minecraft:stone", "item": false, "block_item": "ruby:slab_item"}"#)
            .unwrap();
    assert_eq!(
        parsed.blocks[0].block_item.as_deref(),
        Some("ruby:slab_item")
    );
    assert_eq!(
        block(r#"{"template": "minecraft:stone"}"#).unwrap().blocks[0].block_item,
        None
    );
    for (bad, word) in [
        (
            r#"{"template": "minecraft:stone", "block_item": "ruby:slab_item"}"#,
            "item is true",
        ),
        (
            r#"{"template": "minecraft:stone", "item": false, "block_item": "none"}"#,
            "\"item\": false",
        ),
        (
            r#"{"template": "minecraft:stone", "item": false, "block_item": "slab"}"#,
            "namespace:path",
        ),
    ] {
        let e = block(bad).unwrap_err();
        assert!(e.contains(word), "{bad}: {e}");
    }
}

#[test]
fn pick_item_names_an_item_whatever_the_blocks_own_is() {
    let block = |json: &str| {
        hmod(
            "pickitem",
            MANIFEST_TEXT,
            &[("data/ruby/horizon/block/crop.json", json.as_bytes())],
        )
    };
    for json in [
        r#"{"template": "minecraft:stone", "item": false, "pick_item": "ruby:seed"}"#,
        r#"{"template": "minecraft:stone", "pick_item": "ruby:seed"}"#,
        r#"{"template": "minecraft:stone", "item": false, "block_item": "ruby:fruit", "pick_item": "ruby:seed"}"#,
    ] {
        let parsed = block(json).unwrap();
        assert_eq!(parsed.blocks[0].pick_item.as_deref(), Some("ruby:seed"));
    }
    assert_eq!(
        block(r#"{"template": "minecraft:stone"}"#).unwrap().blocks[0].pick_item,
        None
    );
    for bad in ["seed", "none", ""] {
        let e = block(&format!(
            r#"{{"template": "minecraft:stone", "pick_item": "{bad}"}}"#
        ))
        .unwrap_err();
        assert!(
            e.contains("pick_item") && e.contains("namespace:path"),
            "{bad}: {e}"
        );
    }
}

#[test]
fn farmland_base_requires_farmland_and_a_block_id() {
    let block = |json: &str| {
        hmod(
            "farmland",
            MANIFEST_TEXT,
            &[("data/ruby/horizon/block/farm.json", json.as_bytes())],
        )
    };
    let parsed = block(r#"{"template":"minecraft:farmland","base_block":"ruby:soil"}"#).unwrap();
    assert_eq!(parsed.blocks[0].base_block.as_deref(), Some("ruby:soil"));
    for bad in [
        r#"{"template":"minecraft:stone","base_block":"ruby:soil"}"#,
        r#"{"template":"minecraft:farmland","base_block":"soil"}"#,
    ] {
        assert!(block(bad).unwrap_err().contains("base_block"));
    }
}

/// A sign names its wood; a standing or ceiling sign names the wall form
/// its item places. Neither means anything on another template.
#[test]
fn signs_name_their_wood_and_wall_form() {
    let block = |json: &str| {
        let files: &[(&str, &[u8])] = &[("data/ruby/horizon/block/notice.json", json.as_bytes())];
        hmod("sign", MANIFEST_TEXT, files)
    };
    let files: &[(&str, &[u8])] = &[
        (
            "data/ruby/horizon/block/notice.json",
            br#"{"template": "minecraft:oak_sign", "wood_type": "ruby:elm", "wall_block": "ruby:notice_wall"}"#,
        ),
        (
            "data/ruby/horizon/block/notice_wall.json",
            br#"{"template": "minecraft:oak_wall_sign", "item": false}"#,
        ),
    ];
    let content = hmod("sign-pair", MANIFEST_TEXT, files).unwrap();
    assert_eq!(content.blocks[0].wood_type.as_deref(), Some("ruby:elm"));
    assert_eq!(
        content.blocks[0].wall_block.as_deref(),
        Some("ruby:notice_wall")
    );
    // Vanilla's woods go by their bare names, as `WoodType.name` does.
    let cherry = r#"{"template": "minecraft:cherry_wall_hanging_sign", "wood_type": "cherry", "item": false}"#;
    assert_eq!(
        block(cherry).unwrap().blocks[0].wood_type.as_deref(),
        Some("cherry")
    );
    assert_eq!(
        block(r#"{"template": "minecraft:oak_sign", "wood_type": "ruby-wood:old/elm"}"#)
            .unwrap()
            .blocks[0]
            .wood_type
            .as_deref(),
        Some("ruby-wood:old/elm")
    );
    for bad in [
        r#"{"template": "minecraft:stone", "wood_type": "ruby:elm"}"#,
        r#"{"template": "minecraft:oak_sign", "wood_type": "Ruby:Elm"}"#,
        r#"{"template": "minecraft:oak_sign", "wood_type": "a:b:c"}"#,
        r#"{"template": "minecraft:oak_sign", "wood_type": "../elm"}"#,
    ] {
        assert!(block(bad).unwrap_err().contains("wood_type"), "{bad}");
    }
    let text = block(
        r#"{"template": "minecraft:oak_sign", "sign_text_color": "light_blue", "sign_text_glow": true}"#,
    )
    .unwrap();
    assert_eq!(
        text.blocks[0].sign_text_color.as_deref(),
        Some("light_blue")
    );
    assert_eq!(text.blocks[0].sign_text_glow, Some(true));
    for bad in [
        r#"{"template": "minecraft:stone", "sign_text_color": "white"}"#,
        r#"{"template": "minecraft:oak_sign", "sign_text_color": "White"}"#,
        r##"{"template": "minecraft:oak_sign", "sign_text_color": "#ffffff"}"##,
    ] {
        assert!(block(bad).unwrap_err().contains("sign_text_color"), "{bad}");
    }
    assert!(
        block(r#"{"template": "minecraft:stone", "sign_text_glow": true}"#)
            .unwrap_err()
            .contains("sign_text_glow")
    );
    for bad in [
        r#"{"template":"minecraft:stone","attachment_direction":"up"}"#,
        r#"{"template":"minecraft:stone","wall_block":"ruby:wall","attachment_direction":"north"}"#,
        r#"{"template":"minecraft:oak_sign","wall_block":"ruby:wall","attachment_direction":"up"}"#,
        r#"{"template":"minecraft:oak_hanging_sign","wall_block":"ruby:wall","attachment_direction":"down"}"#,
    ] {
        assert!(
            block(bad).unwrap_err().contains("attachment_direction"),
            "{bad}"
        );
    }
    for bad in [
        r#"{"template": "minecraft:oak_wall_sign", "wall_block": "ruby:notice_wall", "item": false}"#,
        r#"{"template": "minecraft:oak_sign", "wall_block": "notice_wall"}"#,
        r#"{"template": "minecraft:oak_sign", "wall_block": ":wall"}"#,
        r#"{"template": "minecraft:oak_sign", "wall_block": "ruby:"}"#,
        r#"{"template": "minecraft:oak_sign", "wall_block": "Ruby:wall"}"#,
        r#"{"template": "minecraft:oak_sign", "wall_block": "ruby:wall:other"}"#,
        r#"{"template": "minecraft:oak_sign", "wall_block": "ruby:notice_wall", "item": false}"#,
    ] {
        assert!(block(bad).unwrap_err().contains("wall_block"), "{bad}");
    }
}

/// A sign's wall form is one of the mod's blocks, of the matching wall
/// template, with no item and no other sign. Anything else refuses this
/// mod when it is read, and leaves the other mods alone.
#[test]
fn a_signs_wall_block_is_its_own_mods_wall_form() {
    let refused = |template: &str, wall_block: &str, wall: &str, wanted: &str| {
        let sign =
            format!(r#"{{"template": "minecraft:{template}", "wall_block": "{wall_block}"}}"#);
        let second =
            format!(r#"{{"template": "minecraft:{template}", "wall_block": "ruby:wall"}}"#);
        let mut files: Vec<(&str, &[u8])> = vec![
            ("data/ruby/horizon/block/sign.json", sign.as_bytes()),
            ("data/ruby/horizon/block/wall.json", wall.as_bytes()),
        ];
        if wanted == "already paired" {
            files.push(("data/ruby/horizon/block/second.json", second.as_bytes()));
        }
        let e = hmod("sign-wall", MANIFEST_TEXT, &files).unwrap_err();
        assert!(e.contains(wanted), "{wanted}: {e}");
    };
    let wall = r#"{"template": "minecraft:oak_wall_sign", "item": false}"#;
    for (template, wall_template) in [
        ("oak_sign", "stone"),
        ("oak_sign", "oak_wall_hanging_sign"),
        ("oak_hanging_sign", "oak_wall_sign"),
    ] {
        let other = format!(r#"{{"template": "minecraft:{wall_template}", "item": false}}"#);
        refused(template, "ruby:wall", &other, "needs a template");
    }
    refused(
        "oak_sign",
        "ruby:wall",
        r#"{"template": "minecraft:oak_wall_sign"}"#,
        "\"item\" is false",
    );
    refused("oak_sign", "ruby:wall", wall, "already paired");
    for absent in ["ruby:elsewhere", "other:wall", "minecraft:oak_wall_sign"] {
        refused("oak_sign", absent, wall, "not one of this mod's blocks");
    }
    // A sign and the wall form it hangs as start with the same text, or it would change
    // colour on a wall.
    let pair = |sign_text: &str, wall_text: &str| {
        let sign = format!(
            r#"{{"template": "minecraft:oak_sign", "wall_block": "ruby:wall"{sign_text}}}"#
        );
        let wall =
            format!(r#"{{"template": "minecraft:oak_wall_sign", "item": false{wall_text}}}"#);
        let files: &[(&str, &[u8])] = &[
            ("data/ruby/horizon/block/sign.json", sign.as_bytes()),
            ("data/ruby/horizon/block/wall.json", wall.as_bytes()),
        ];
        hmod("sign-text", MANIFEST_TEXT, files)
    };
    let white = r#", "sign_text_color": "white""#;
    assert!(pair(white, white).is_ok());
    assert!(
        pair(
            "",
            r#", "sign_text_color": "black", "sign_text_glow": false"#
        )
        .is_ok()
    );
    for (sign, wall) in [
        (white, ""),
        ("", white),
        (white, r#", "sign_text_color": "red""#),
    ] {
        assert!(
            pair(sign, wall)
                .unwrap_err()
                .contains("different sign_text")
        );
    }
    assert!(pair(r#", "sign_text_glow": true"#, "").is_err());

    // Declared in code, the same; nothing is added.
    let block = |id: &str, template: &str, item, wall_block: Option<&str>| Block {
        id: id.into(),
        template: template.into(),
        item,
        wall_block: wall_block.map(str::to_owned),
        ..Block::default()
    };
    let mut content = Content::declared("ruby");
    let sign = block("ruby:sign", "minecraft:oak_sign", true, Some("ruby:wall"));
    assert!(content.declare(std::slice::from_ref(&sign), &[]).is_err());
    assert!(content.blocks.is_empty());
    let wall = block("ruby:wall", "minecraft:oak_wall_sign", false, None);
    content.declare(&[sign, wall], &[]).unwrap();
    assert_eq!(content.blocks.len(), 2);
}

#[test]
fn growing_plant_families_validate_their_head_and_body_pair() {
    let family = |head: &str, body: &str| GrowingPlant {
        head: head.into(),
        body: body.into(),
        direction: GrowingPlantDirection::Down,
        kelp: false,
    };
    let block = |id: &str, template: &str, growing_plant: Option<GrowingPlant>| Block {
        id: id.into(),
        template: template.into(),
        growing_plant,
        ..Block::default()
    };
    const VALID_HEAD: &[u8] = br#"{"template":"minecraft:weeping_vines","growing_plant":{"head":"ruby:head","body":"ruby:body","direction":"down"}}"#;
    const MISSING_BODY_HEAD: &[u8] = br#"{"template":"minecraft:weeping_vines","growing_plant":{"head":"ruby:head","body":"ruby:missing","direction":"down"}}"#;
    const VALID_BODY: &[u8] = br#"{"template":"minecraft:weeping_vines_plant","item":false}"#;
    const WRONG_BODY: &[u8] = br#"{"template":"minecraft:twisting_vines_plant"}"#;
    let load = |name: &str, head: &[u8], body: Option<&[u8]>| {
        let mut files = vec![("data/ruby/horizon/block/head.json", head)];
        if let Some(body) = body {
            files.push(("data/ruby/horizon/block/body.json", body));
        }
        hmod(name, MANIFEST_TEXT, &files)
    };

    for (invalid, message) in [
        (
            block(
                "ruby:body",
                "minecraft:weeping_vines_plant",
                Some(family("ruby:head", "ruby:body")),
            ),
            "declared on its head",
        ),
        (
            block(
                "ruby:plant",
                "minecraft:weeping_vines",
                Some(family("ruby:plant", "ruby:plant")),
            ),
            "must be different blocks",
        ),
        (
            block(
                "ruby:plant",
                "minecraft:stone",
                Some(family("ruby:plant", "ruby:body")),
            ),
            "vanilla growing-plant head template",
        ),
    ] {
        assert!(check_block(&invalid).unwrap_err().contains(message));
    }

    let head = block(
        "ruby:head",
        "minecraft:weeping_vines",
        Some(family("ruby:head", "ruby:body")),
    );
    let body = block("ruby:body", "minecraft:weeping_vines_plant", None);

    let foreign_head = block(
        "ruby:head",
        "minecraft:weeping_vines",
        Some(family("ruby:head", "dependency:body")),
    );
    let error = Content::declared("ruby")
        .declare(&[foreign_head], &[])
        .unwrap_err();
    assert!(error.contains("body dependency:body must be one of this mod's blocks"));

    let mut namespaced_content = Content::declared("ruby");
    namespaced_content.namespaces.push("ruby_extra".into());
    namespaced_content
        .declare(
            &[
                block(
                    "ruby:head",
                    "minecraft:weeping_vines",
                    Some(family("ruby:head", "ruby_extra:body")),
                ),
                block("ruby_extra:body", "minecraft:weeping_vines_plant", None),
            ],
            &[],
        )
        .unwrap();

    for (name, body) in [
        {
            let mut body = block("ruby:body", "minecraft:weeping_vines_plant", None);
            body.item = true;
            ("item", body)
        },
        {
            let mut body = block("ruby:body", "minecraft:weeping_vines_plant", None);
            body.block_item = Some("ruby:body_item".into());
            ("block_item", body)
        },
        {
            let mut body = block("ruby:body", "minecraft:weeping_vines_plant", None);
            body.pick_item = Some("ruby:seed".into());
            ("pick_item", body)
        },
    ] {
        let mut content = Content::declared("ruby");
        let error = content.declare(&[head.clone(), body], &[]).unwrap_err();
        assert!(
            error.contains("body ruby:body has no item"),
            "{name}: {error}"
        );
    }

    let mut content = Content::declared("ruby");
    content.declare(&[head, body.clone()], &[]).unwrap();

    let duplicate_head = block(
        "ruby:other_head",
        "minecraft:twisting_vines",
        Some(family("ruby:other_head", "ruby:body")),
    );
    let error = content
        .declare(std::slice::from_ref(&duplicate_head), &[])
        .unwrap_err();
    assert!(error.contains("already assigned to ruby:head"), "{error}");
    assert_eq!(content.blocks.len(), 2, "a rejected family is not declared");

    let loaded = load("growing-plant", VALID_HEAD, Some(VALID_BODY)).unwrap();
    let loaded_head = loaded
        .blocks
        .iter()
        .find(|block| block.id == "ruby:head")
        .unwrap();
    assert_eq!(
        loaded_head.growing_plant.as_ref().unwrap().body,
        "ruby:body"
    );

    let missing_body = load("growing-plant-missing-body", MISSING_BODY_HEAD, None).unwrap_err();
    assert!(
        missing_body.contains("body ruby:missing is not declared"),
        "{missing_body}"
    );

    let wrong_body_template =
        load("growing-plant-wrong-body", VALID_HEAD, Some(WRONG_BODY)).unwrap_err();
    assert!(
        wrong_body_template.contains("must use template minecraft:weeping_vines_plant"),
        "{wrong_body_template}"
    );
}
