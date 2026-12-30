use super::*;
use crate::model_library::ParsedModels;

/// #7013: a pack's blockstate file that defines only some states (here
/// a fence gate's `powered=true` ones) keeps vanilla's model for the
/// rest, as vanilla binds each pack's definition and lets a higher one
/// replace only what it binds.
#[test]
fn a_partial_pack_blockstate_keeps_vanilla_for_the_other_states() {
    let schema: PropertySchema = BTreeMap::from([(
        "powered".to_owned(),
        PropertyValues::Named(BTreeSet::from(["false".to_owned(), "true".to_owned()])),
    )]);
    let states: Vec<Properties> = ["false", "true"]
        .iter()
        .map(|p| BTreeMap::from([("powered".to_owned(), (*p).to_owned())]))
        .collect();
    let stacked = serde_json::json!({ crate::packs::BLOCKSTATE_LAYERS: [
        {"variants":{"":{"model":"minecraft:block/oak_fence_gate"}}},
        {"variants":{"powered=true":{"model":"minecraft:block/stone"}}}
    ]})
    .to_string();
    let layers = definition_layers(&stacked).unwrap();
    assert_eq!(layers.len(), 2);
    let bound = layers
        .iter()
        .map(|text| {
            BlockStateDefinition::from_json(text)
                .unwrap()
                .bind(&schema, &states)
                .unwrap()
        })
        .collect();
    let picked = topmost(bound);
    assert_eq!(picked[0], Some((0, SelectedModels::Variant(0))));
    assert_eq!(picked[1], Some((1, SelectedModels::Variant(0))));
    // A file that isn't stacked is one definition.
    let plain = r#"{"variants":{"":{"model":"minecraft:block/stone"}}}"#;
    assert_eq!(definition_layers(plain).unwrap(), vec![plain.to_owned()]);
}

struct Fixture(std::path::PathBuf);
impl Fixture {
    fn write(&self, name: &str, json: &str) {
        let (namespace, path) = name.split_once(':').unwrap();
        let path = self
            .0
            .join(format!("assets/{namespace}/models/{path}.json"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, json).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn archive_models_bind_prepared_states_and_load_world_texture_features_in_place() -> Result<()> {
    use crate::resource_source::{ResourceRoot, ResourceSource};
    use std::io::Write;
    use {horizon_core::nbt::Tag, horizon_world::DATA_VERSION};
    let fixture =
        Fixture(std::env::temp_dir().join(format!("horizon-world-archive-{}", std::process::id())));
    let prepared = fixture.0.join("prepared");
    fs::create_dir_all(&prepared)?;
    fs::write(
        prepared.join("model-states.json"),
        br#"{"demo:stone":{"schema":{},"states":[{}]}}"#,
    )?;
    let state = BlockState {
        name: "demo:stone".into(),
        properties: Default::default(),
    };
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", Tag::List(vec![state.to_nbt()])),
        ("defaults", Tag::compound([("demo:stone", Tag::Int(0))])),
    ]))?;
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()?
            .write_image_data(&[10, 20, 30, 255].repeat(256))?;
    }
    let jar = fixture.0.join("world.jar");
    let mut writer = zip::ZipWriter::new(fs::File::create(&jar)?);
    for (name, bytes) in [
        ("model-states.json", b"this is not the prepared schema".as_slice()),
        ("assets/demo/blockstates/stone.json", br#"{"variants":{"":{"model":"demo:block/child"}}}"#),
        ("assets/demo/models/block/child.json", br#"{"loader":"fusion:model","type":"fusion:connecting","parent":"demo:block/base"}"#),
        ("assets/demo/models/block/base.json", br##"{"textures":{"all":"demo:block/stone","particle":"#all"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"north":{"texture":"#all"}}}]}"##),
        ("assets/demo/textures/block/stone.png.mcmeta", br#"{"fusion":{"type":"connecting","layout":"simple"}}"#),
        ("assets/demo/optifine/ctm/stone.properties", b"matchBlocks=demo:stone\nmethod=fixed\ntiles=./tile\n"),
    ] {
        writer.start_file(name, zip::write::SimpleFileOptions::default())?;
        writer.write_all(bytes)?;
    }
    for (name, color) in [
        ("assets/demo/textures/block/stone.png", [10, 20, 30, 255]),
        ("assets/demo/textures/block/stone_e.png", [30, 40, 50, 255]),
        ("assets/demo/optifine/ctm/tile.png", [50, 60, 70, 255]),
        ("assets/demo/optifine/ctm/tile_e.png", [70, 80, 90, 255]),
        (
            "assets/demo/textures/emissive/glow.png",
            [90, 100, 110, 255],
        ),
    ] {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 16, 16);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()?
                .write_image_data(&color.repeat(256))?;
        }
        writer.start_file(name, zip::write::SimpleFileOptions::default())?;
        writer.write_all(&bytes)?;
    }
    writer.finish()?;
    let root = ResourceRoot::new(
        prepared.clone(),
        fixture.0.join("cache"),
        ResourceSource::archive(&jar)?,
    );
    let mut sprites = Sprites::with_disk_cache(&root);
    let mut catalog = StateModels::load(&root, &registry, &["demo:stone"], &mut sprites)?;
    let base = sprites.layers["demo:block/stone"];
    let picked = catalog.collect(BlockStateId(0), BlockPos::new(0, 0, 0))?;
    assert_eq!(picked.len(), 1);
    assert_eq!(
        picked[0].1.faces.len(),
        1,
        "parent geometry loaded from the jar"
    );
    assert_eq!(picked[0].1.faces[0].layer, base);
    assert_eq!(picked[0].1.particle, Some(base));
    assert!(
        sprites
            .try_insert_limited("demo:block/stone", png.len() as u64 - 1)
            .is_err(),
        "the byte limit also applies to cached layers"
    );
    assert_eq!(
        sprites.try_insert_limited("demo:block/stone", png.len() as u64)?,
        base
    );
    let _fusion =
        crate::fusion::FusionTextures::load(root.source(), &registry, &mut sprites, &mut catalog);
    let first = &catalog.collect(BlockStateId(0), BlockPos::new(0, 0, 0))?[0];
    assert!(first.1.faces[0].fusion.is_some());
    let connected = crate::connected::ConnectedTextures::load(
        root.source(),
        horizon_optifine::ctm::load(root.source()),
        &registry,
        &mut sprites,
        |_| false,
        |_, _| Some(base),
        |_| None,
    );
    assert!(!connected.is_empty());
    crate::native_emissive::load(root.source(), &mut sprites);
    assert!(sprites.layers.contains_key("demo:emissive/glow"));
    let pairs = crate::native_emissive::load_optifine(root.source(), &mut sprites);
    assert!(pairs.contains(&("demo:block/stone".into(), "demo:block/stone_e".into())));
    assert!(pairs.contains(&(
        "assets/demo/optifine/ctm/tile.png".into(),
        "assets/demo/optifine/ctm/tile_e.png".into()
    )));
    sprites.save_disk_cache();
    sprites.finish();
    let offset = base as usize * (sprites.size * sprites.size * 4) as usize;
    assert_eq!(sprites.pixels[offset..offset + 4], [10, 20, 30, 255]);
    assert!(!prepared.join("assets").exists());
    assert!(!fixture.0.join("assets").exists());
    assert_eq!(
        fs::read_dir(&prepared)?.count(),
        1,
        "asset reads did not touch prepared tables"
    );
    Ok(())
}

#[test]
fn a_model_that_does_not_resolve_is_the_missing_model_for_its_block_only() -> Result<()> {
    use crate::resource_source::ResourceSource;
    use {horizon_core::nbt::Tag, horizon_world::DATA_VERSION};
    let fixture =
        Fixture(std::env::temp_dir().join(format!("horizon-unresolved-{}", std::process::id())));
    fixture.write(
        "demo:block/good",
        r##"{"textures":{"all":"demo:block/good"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#all"}}}]}"##,
    );
    // Each alias copies the 64 KiB sprite: past what one resolve may copy.
    let mut textures = vec![format!(r#""all":"demo:block/{}""#, "a".repeat(64 << 10))];
    textures.extend((0..32).map(|i| format!(r##""a{i}":"#all""##)));
    fixture.write(
        "demo:block/huge",
        &format!(r#"{{"textures":{{{}}}}}"#, textures.join(",")),
    );
    let mut names = Vec::new();
    let mut states = Vec::new();
    for block in ["good", "huge"] {
        let path = fixture
            .0
            .join(format!("assets/demo/blockstates/{block}.json"));
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(
            path,
            format!(r#"{{"variants":{{"":{{"model":"demo:block/{block}"}}}}}}"#),
        )?;
        names.push(format!("demo:{block}"));
        states.push(
            BlockState {
                name: format!("demo:{block}"),
                properties: Default::default(),
            }
            .to_nbt(),
        );
    }
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", Tag::List(states)),
        (
            "defaults",
            Tag::compound([("demo:good", Tag::Int(0)), ("demo:huge", Tag::Int(1))]),
        ),
    ]))?;
    let facts: BTreeMap<String, Value> = serde_json::from_str(
        r#"{"demo:good":{"schema":{},"states":[{}]},"demo:huge":{"schema":{},"states":[{}]}}"#,
    )?;
    let source = ResourceSource::directory(fixture.0.clone());
    let mut sprites = Sprites::new(source.clone());
    let blocks: Vec<&str> = names.iter().map(String::as_str).collect();
    let catalog = StateModels::from_facts(&source, &registry, &blocks, &mut sprites, &facts)?;
    let faces = |state| -> Result<usize> {
        let picked = catalog.collect(BlockStateId(state), BlockPos::new(0, 0, 0))?;
        Ok(picked[0].1.faces.len())
    };
    assert_eq!(faces(0)?, 1, "the good block keeps its own model");
    assert_eq!(faces(1)?, 6, "the other one is the missing cube");
    assert_eq!(
        catalog.block_state_model_keys(BlockStateId(1)),
        Err(mod_api::ModelError::UnknownModel),
        "the fallback cube does not make the broken model available"
    );
    Ok(())
}

#[test]
fn standalone_models_bake_once_and_skip_what_does_not_read() -> Result<()> {
    let fixture =
        Fixture(std::env::temp_dir().join(format!("horizon-standalone-{}", std::process::id())));
    // A half shaft: one element, two faces; a child with its parent's elements.
    fixture.write(
        "lanef:block/shaft_half",
        r##"{"textures":{"side":"lanef:block/shaft"},"elements":[{"from":[6,6,0],"to":[10,10,8],"faces":{"north":{"texture":"#side"},"up":{"texture":"#side"}}}]}"##,
    );
    fixture.write(
        "lanef:block/cog",
        r#"{"parent":"lanef:block/shaft_half","textures":{"side":"lanef:block/cog"}}"#,
    );
    fixture.write("lanef:block/orphan", r#"{"parent":"lanef:block/absent"}"#);
    let mut models = StateModels::default();
    let mut sprites = Sprites::new(crate::resource_source::ResourceSource::directory(
        fixture.0.clone(),
    ));
    let names: Vec<String> = [
        "lanef:block/shaft_half",
        "lanef:block/cog",
        "lanef:block/orphan",
        "lanef:block/absent",
        "lanef:block/shaft_half",
    ]
    .map(str::to_owned)
    .into();
    let parsed = ParsedModels::load(&crate::resource_source::ResourceSource::directory(
        fixture.0.clone(),
    ));
    models.bake_standalone(
        &horizon_assets::resource_source::ResourceSource::directory(fixture.0.to_path_buf()),
        &mut sprites,
        &parsed,
        &names,
    )?;
    let shaft = models.standalone("lanef:block/shaft_half").expect("baked");
    assert_eq!(shaft.faces.len(), 2);
    let cog = models.standalone("lanef:block/cog").expect("baked");
    assert_eq!(cog.faces.len(), 2);
    assert_ne!(cog.faces[0].layer, shaft.faces[0].layer, "its own texture");
    assert!(models.standalone("lanef:block/orphan").is_none());
    assert!(models.standalone("lanef:block/absent").is_none());
    assert!(models.standalone("lanef:block/unnamed").is_none());
    // Named twice, baked once.
    assert_eq!(models.baked.len(), 2);
    // Without a parsed library, the files are read directly.
    let mut direct = StateModels::default();
    direct.bake_standalone(
        &horizon_assets::resource_source::ResourceSource::directory(fixture.0.to_path_buf()),
        &mut sprites,
        &ParsedModels::default(),
        &names,
    )?;
    assert_eq!(
        direct.standalone("lanef:block/cog").map(|m| m.faces.len()),
        Some(2)
    );
    Ok(())
}

#[test]
fn a_standalone_model_a_state_bakes_unturned_is_shared() -> Result<()> {
    let mut models = StateModels::default();
    let variant = |rotations| Variant {
        model: "lanef:block/shared".into(),
        rotations,
        uv_lock: false,
    };
    let empty = || BakedModel {
        ambient_occlusion: true,
        particle: None,
        faces: Vec::new(),
    };
    models.baked.push((variant([0, 90, 0]), empty()));
    models.baked.push((variant([0; 3]), empty()));
    let names = vec!["lanef:block/shared".to_owned()];
    let root = std::env::temp_dir().join("horizon-standalone-none");
    models.bake_standalone(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        &mut Sprites::default(),
        &ParsedModels::default(),
        &names,
    )?;
    assert_eq!(models.baked.len(), 2);
    assert_eq!(models.standalone.get("lanef:block/shared"), Some(&1));
    Ok(())
}

#[test]
fn matching_geometry_and_sprite_preserve_forced_translucency() -> Result<()> {
    let mut bake_resolved = model_baker();
    let mut sprites = Sprites::default();
    for forced in [false, true, false] {
        let json = serde_json::json!({
            "textures": {"panel": {"sprite": "minecraft:missingno", "force_translucent": forced}},
            "elements": [{
                "from": [0, 0, 0], "to": [16, 16, 16],
                "faces": {"up": {"texture": "#panel"}}
            }]
        });
        let model = horizon_assets::model::CuboidModel::from_json(&json.to_string())?;
        let library = horizon_assets::resolve::ModelLibrary::new(BTreeMap::from([(
            "test:panel".into(),
            model,
        )]))?;
        let baked = bake_resolved(&mut sprites, &library.resolve("test:panel")?, [0; 3], false)?;
        // The missing texture is opaque. Only the material can force a translucent pass.
        assert_eq!(baked.faces[0].translucent, forced);
    }
    Ok(())
}

#[test]
fn cull_flags_tracks_culled_uncullable_and_rotations() {
    assert_eq!(std::mem::size_of::<CullFlags>(), 1);
    let bake = |json: &str, turns: [u8; 3]| {
        let model = horizon_assets::model::CuboidModel::from_json(json).unwrap();
        let library = horizon_assets::resolve::ModelLibrary::new(BTreeMap::from([(
            "horizon:test".to_owned(),
            model,
        )]))
        .unwrap();
        bake_variant(
            &mut Sprites::default(),
            &library,
            "horizon:test",
            turns,
            false,
        )
        .unwrap()
    };

    // All six faces culled, none uncullable.
    let all_culled = serde_json::json!({
        "textures": {"all": "horizon:block/test"},
        "elements": [{
            "from": [0, 0, 0], "to": [16, 16, 16],
            "faces": {
                "down": {"texture": "#all", "cullface": "down"},
                "up": {"texture": "#all", "cullface": "up"},
                "north": {"texture": "#all", "cullface": "north"},
                "south": {"texture": "#all", "cullface": "south"},
                "west": {"texture": "#all", "cullface": "west"},
                "east": {"texture": "#all", "cullface": "east"}
            }
        }]
    })
    .to_string();
    let baked = bake(&all_culled, [0, 0, 0]);
    let flags = CullFlags::from_faces(&baked.faces);
    assert_eq!(flags.cull_mask(), 0b0011_1111);
    assert!(!flags.has_uncullable());

    // Subset of culled faces under rotations: flags track rotated cull directions.
    let subset_culled = serde_json::json!({
        "textures": {"all": "horizon:block/test"},
        "elements": [{
            "from": [0, 0, 0], "to": [16, 16, 16],
            "faces": {
                "down": {"texture": "#all", "cullface": "down"},
                "north": {"texture": "#all", "cullface": "north"},
                "east": {"texture": "#all", "cullface": "east"}
            }
        }]
    })
    .to_string();
    let unrotated = bake(&subset_culled, [0, 0, 0]);
    let unrotated_flags = CullFlags::from_faces(&unrotated.faces);
    assert_eq!(
        unrotated_flags.cull_mask(),
        (1u8 << Direction::Down as u8)
            | (1u8 << Direction::North as u8)
            | (1u8 << Direction::East as u8)
    );
    assert!(!unrotated_flags.has_uncullable());
    for turns in [[0, 90, 0], [90, 0, 0], [90, 180, 0]] {
        let rotated = bake(&subset_culled, turns);
        let rotated_flags = CullFlags::from_faces(&rotated.faces);
        assert!(!rotated_flags.has_uncullable(), "turns={turns:?}");
        let expected_mask = rotated.faces.iter().fold(0u8, |mask, f| {
            mask | f.quad.cull.map_or(0, |d| 1u8 << (d as u8))
        });
        assert_eq!(rotated_flags.cull_mask(), expected_mask, "turns={turns:?}");
    }

    // Uncullable only.
    let uncullable_only = serde_json::json!({
        "textures": {"all": "horizon:block/test"},
        "elements": [{
            "from": [2, 2, 2], "to": [14, 14, 14],
            "faces": {"up": {"texture": "#all"}, "north": {"texture": "#all"}}
        }]
    })
    .to_string();
    let baked = bake(&uncullable_only, [0, 0, 0]);
    let uncullable_flags = CullFlags::from_faces(&baked.faces);
    assert_eq!(uncullable_flags.cull_mask(), 0);
    assert!(uncullable_flags.has_uncullable());

    // Mixed culled and uncullable faces.
    let mixed = serde_json::json!({
        "textures": {"all": "horizon:block/test"},
        "elements": [{
            "from": [0, 0, 0], "to": [16, 8, 16],
            "faces": {
                "down": {"texture": "#all", "cullface": "down"},
                "up": {"texture": "#all"}
            }
        }]
    })
    .to_string();
    let baked = bake(&mixed, [0, 0, 0]);
    let mixed_flags = CullFlags::from_faces(&baked.faces);
    assert_eq!(mixed_flags.cull_mask(), 1u8 << Direction::Down as u8);
    assert!(mixed_flags.has_uncullable());

    // Union combines cull masks and uncullable bit.
    let union = unrotated_flags.union(uncullable_flags);
    assert_eq!(union.cull_mask(), unrotated_flags.cull_mask());
    assert!(union.has_uncullable());

    // Empty model (no faces).
    let empty = serde_json::json!({
        "textures": {"all": "horizon:block/test"},
        "elements": []
    })
    .to_string();
    let baked = bake(&empty, [0, 0, 0]);
    assert_eq!(CullFlags::from_faces(&baked.faces), CullFlags::EMPTY);
}

#[test]
fn combined_standalone_model_refreshes_cull_flags() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, value: Value| {
        let path = dir.path().join(format!("assets/merge/models/{name}.json"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value.to_string()).unwrap();
    };
    write(
        "culled",
        serde_json::json!({
            "textures": {"all": "merge:block/a"},
            "elements": [{
                "from": [0, 0, 0], "to": [16, 16, 16],
                "faces": {
                    "north": {"texture": "#all", "cullface": "north"},
                    "west": {"texture": "#all", "cullface": "west"}
                }
            }]
        }),
    );
    write(
        "uncullable",
        serde_json::json!({
            "textures": {"all": "merge:block/a"},
            "elements": [{
                "from": [2, 2, 2], "to": [14, 14, 14],
                "faces": {
                    "up": {"texture": "#all"},
                    "south": {"texture": "#all", "cullface": "south"}
                }
            }]
        }),
    );
    let source = crate::resource_source::ResourceSource::directory(dir.path().to_path_buf());
    let parsed = ParsedModels::load(&source);
    let mut catalog = StateModels::default();
    // Warm cache before standalone baking to verify bake_standalone_forms invalidates it.
    assert!(catalog.cull_flags().is_empty());
    catalog.bake_standalone_forms(
        &source,
        &mut Sprites::default(),
        &parsed,
        &[crate::models::StandaloneFormRegistration {
            owner: "test",
            form: mod_api::StandaloneModelForm::Combined {
                id: "merge:combined".into(),
                parts: vec!["merge:culled".into(), "merge:uncullable".into()],
            },
        }],
    );
    let slot = catalog.standalone_slot("merge:combined").expect("baked");
    let flags = catalog.cull_flags()[slot as usize];
    assert_eq!(
        flags.cull_mask(),
        (1u8 << Direction::North as u8)
            | (1u8 << Direction::West as u8)
            | (1u8 << Direction::South as u8)
    );
    assert!(flags.has_uncullable());
}

#[test]
fn model_slots_at_small_matches_models_at_inline_and_spilled() {
    let model_for = |name: &str, cull: Option<&str>| {
        let mut face = serde_json::json!({"texture": "#all"});
        if let Some(c) = cull {
            face["cullface"] = Value::String(c.to_owned());
        }
        let json = serde_json::json!({
            "textures": {"all": "horizon:block/test"},
            "elements": [{"from": [0, 0, 0], "to": [16, 16, 16], "faces": {"up": face}}]
        })
        .to_string();
        let model = horizon_assets::model::CuboidModel::from_json(&json).unwrap();
        let library =
            horizon_assets::resolve::ModelLibrary::new(BTreeMap::from([(name.to_owned(), model)]))
                .unwrap();
        let baked = bake_variant(&mut Sprites::default(), &library, name, [0; 3], false).unwrap();
        (
            Variant {
                model: name.to_owned(),
                rotations: [0; 3],
                uv_lock: false,
            },
            baked,
        )
    };
    let baked = vec![
        model_for("horizon:a", Some("up")),
        model_for("horizon:b", Some("north")),
        model_for("horizon:c", None),
    ];
    let map_index = |v: &Variant| match v.model.as_str() {
        "horizon:a" => 0u32,
        "horizon:b" => 1u32,
        _ => 2u32,
    };
    let single_def =
        BlockStateDefinition::from_json(r#"{"variants":{"":{"model":"horizon:a"}}}"#).unwrap();
    let weighted_def = BlockStateDefinition::from_json(
        r#"{"variants":{"":[{"model":"horizon:a","weight":1},{"model":"horizon:b","weight":3}]}}"#,
    )
    .unwrap();
    let multi_def = BlockStateDefinition::from_json(
        r#"{"multipart":[{"apply":{"model":"horizon:a"}},{"apply":{"model":"horizon:b"}},{"apply":{"model":"horizon:c"}}]}"#,
    )
    .unwrap();
    let catalog = StateModels {
        choices: vec![
            CompiledChoices::new(&single_def).unwrap().map(map_index),
            CompiledChoices::new(&weighted_def).unwrap().map(map_index),
            CompiledChoices::new(&multi_def).unwrap().map(map_index),
        ],
        bounds: OnceLock::new(),
        cull_flags: OnceLock::new(),
        states: vec![
            Bound(Some((0, SelectedModels::Variant(0)))),
            Bound(Some((1, SelectedModels::Variant(0)))),
            Bound(Some((2, SelectedModels::Multipart(vec![0, 1, 2])))),
        ]
        .into(),
        single_models: vec![Some(0), None, None],
        missing: Box::default(),
        baked,
        standalone: BTreeMap::new(),
    };

    let first_flags = catalog.cull_flags();
    let second_flags = catalog.cull_flags();
    assert!(std::ptr::eq(first_flags.as_ptr(), second_flags.as_ptr()));
    assert_eq!(first_flags[0].cull_mask(), 1u8 << Direction::Up as u8);
    assert!(!first_flags[0].has_uncullable());
    assert_eq!(first_flags[1].cull_mask(), 1u8 << Direction::North as u8);
    assert!(!first_flags[1].has_uncullable());
    assert_eq!(first_flags[2].cull_mask(), 0);
    assert!(first_flags[2].has_uncullable());

    let mut vec_buf = Vec::new();
    let mut slots_buf = Vec::new();
    let mut inline_buf: smallvec::SmallVec<[u32; 8]> = smallvec::SmallVec::new();
    let mut spill_buf: smallvec::SmallVec<[u32; 2]> = smallvec::SmallVec::new();

    for i in 0..32 {
        let pos = BlockPos::new(i * 7 - 5, i % 16, -i * 11);
        for state_id in [0u32, 1, 2] {
            let id = BlockStateId(state_id);
            catalog.models_at(id, pos, &mut vec_buf).unwrap();
            catalog
                .model_slots_at_small(id, pos, &mut inline_buf)
                .unwrap();
            catalog
                .model_slots_at_small(id, pos, &mut spill_buf)
                .unwrap();

            assert!(
                !inline_buf.spilled(),
                "8-slot buffer must stay on the stack"
            );
            if state_id == 2 {
                assert!(
                    spill_buf.spilled(),
                    "2-slot buffer must spill for 3-part multipart"
                );
            }
            let expected: Vec<*const BakedModel> =
                vec_buf.iter().map(|&m| m as *const BakedModel).collect();
            let got_inline: Vec<*const BakedModel> = inline_buf
                .iter()
                .map(|&slot| catalog.model_by_slot(slot).unwrap() as *const BakedModel)
                .collect();
            let got_spill: Vec<*const BakedModel> = spill_buf
                .iter()
                .map(|&slot| catalog.model_by_slot(slot).unwrap() as *const BakedModel)
                .collect();
            assert_eq!(got_inline, expected);
            assert_eq!(got_spill, expected);
            // The caller-owned slot list the falling-block cache keys by
            // agrees with both, single-model and multipart alike.
            catalog.model_slots_at(id, pos, &mut slots_buf).unwrap();
            assert_eq!(slots_buf.as_slice(), &inline_buf[..]);
        }
    }
}

#[test]
fn models_mut_invalidates_cull_flags_for_face_cull_edits() {
    let json = serde_json::json!({
        "textures": {"all": "horizon:block/test"},
        "elements": [{
            "from": [0, 0, 0], "to": [16, 16, 16],
            "faces": {"north": {"texture": "#all", "cullface": "north"}}
        }]
    })
    .to_string();
    let model = horizon_assets::model::CuboidModel::from_json(&json).unwrap();
    let library = horizon_assets::resolve::ModelLibrary::new(BTreeMap::from([(
        "horizon:panel".to_owned(),
        model,
    )]))
    .unwrap();
    let baked = bake_variant(
        &mut Sprites::default(),
        &library,
        "horizon:panel",
        [0; 3],
        false,
    )
    .unwrap();
    let mut catalog = StateModels {
        baked: vec![(
            Variant {
                model: "horizon:panel".to_owned(),
                rotations: [0; 3],
                uv_lock: false,
            },
            baked,
        )],
        ..StateModels::default()
    };

    // Warm cache: single north-culled face.
    let initial = catalog.cull_flags();
    assert_eq!(initial[0].cull_mask(), 1u8 << Direction::North as u8);
    assert!(!initial[0].has_uncullable());
    assert!(std::ptr::eq(
        initial.as_ptr(),
        catalog.cull_flags().as_ptr()
    ));

    // Mutate the yielded `&mut BakedModel` even after the iterator itself has been dropped.
    let (_, model) = catalog.models_mut().next().unwrap();
    model.faces[0].quad.cull = None;
    let uncullable = catalog.cull_flags()[0];
    assert_eq!(uncullable.cull_mask(), 0);
    assert!(uncullable.has_uncullable());

    // Change cull direction from uncullable to south-culled.
    for (_, model) in catalog.models_mut() {
        model.faces[0].quad.cull = Some(Direction::South);
    }
    let south_culled = catalog.cull_flags()[0];
    assert_eq!(south_culled.cull_mask(), 1u8 << Direction::South as u8);
    assert!(!south_culled.has_uncullable());

    // Removing all faces resets flags to empty.
    for (_, model) in catalog.models_mut() {
        model.faces.clear();
    }
    assert_eq!(catalog.cull_flags()[0], CullFlags::EMPTY);
}
