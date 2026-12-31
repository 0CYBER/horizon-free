use super::*;
use horizon_assets::item_model::NoEnv;
use horizon_world::native_load_context::DataLoadOrigin;
use std::fs;

const GUI_CONTEXT: Context<'static> = Context {
    display: DisplayContext::Gui,
    owner: None,
    level: None,
    seed: 0,
};

/// Item definitions are read again on every load: a node of a registered type keeps its
/// `models` as the packs now give them, and a definition with a type no mod registered isn't
/// loaded, so its item draws the missing model.
#[test]
fn a_registered_item_model_type_is_read_again_on_each_load() {
    use horizon_assets::resource_source::Resource;
    horizon_assets::item_model::register_item_models(vec!["loadtest:cell".into()]);
    let source = |full: &str| {
        let cell = format!(
            r#"{{"model":{{"type":"loadtest:cell","models":{{"full":{{"type":"minecraft:model","model":"{full}"}}}}}}}}"#
        );
        ResourceSource::indexed(BTreeMap::from([
            (
                "assets/loadtest/items/cell.json".to_owned(),
                Resource::bytes(cell.into_bytes()),
            ),
            (
                "assets/loadtest/items/other.json".to_owned(),
                Resource::bytes(br#"{"model":{"type":"loadtest:unregistered"}}"#.to_vec()),
            ),
        ]))
    };
    let models = |full: &str| {
        let loaded = load_definitions(&source(full));
        assert!(!loaded.contains_key("loadtest:other"));
        let mut models = Vec::new();
        loaded["loadtest:cell"].model.dependencies(&mut models);
        models
    };
    assert_eq!(models("loadtest:item/a"), ["loadtest:item/a"]);
    assert_eq!(models("loadtest:item/b"), ["loadtest:item/b"]);
}

/// A pack's own item models, nested in conditions too, are baked with their corners before
/// anything draws them, as vanilla bakes every model when it loads the pack; the `minecraft`
/// namespace's aren't. The baking worker runs on the guest stack.
#[test]
fn a_packs_own_item_models_are_baked_ahead() {
    let root = std::env::temp_dir().join(format!("horizon-bake-ahead-{}", std::process::id()));
    let write = |name: &str, data: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    write("items.json", "{}");
    write(
        "assets/minecraft/atlases/items.json",
        r#"{"sources":[{"type":"single","resource":"track:item/rail"}]}"#,
    );
    super::glint_tests::png(
        &root.join("assets/track/textures/item/rail.png"),
        16,
        16,
        [90, 90, 90, 255],
    );
    write(
        "assets/track/items/rail.json",
        r#"{"model":{"type":"minecraft:model","model":"track:item/rail"}}"#,
    );
    write(
        "assets/track/models/item/rail.json",
        r##"{"textures":{"all":"track:item/rail"},"elements":[{"from":[0,0,0],"to":[16,2,16],
            "faces":{"up":{"uv":[0,0,16,16],"texture":"#all"}}}]}"##,
    );
    write(
        "assets/track/items/signal.json",
        r#"{"model":{"type":"minecraft:condition","property":"minecraft:using_item",
            "on_true":{"type":"minecraft:model","model":"track:item/signal_on"},
            "on_false":{"type":"minecraft:model","model":"track:item/rail"}}}"#,
    );
    write(
        "assets/track/models/item/signal_on.json",
        r##"{"textures":{"all":"track:item/rail"},"elements":[{"from":[7,0,7],"to":[9,16,9],
            "faces":{"north":{"uv":[0,0,2,16],"texture":"#all"},
            "south":{"uv":[0,0,2,16],"texture":"#all"}}}]}"##,
    );
    write(
        "assets/minecraft/items/stick.json",
        r#"{"model":{"type":"minecraft:model","model":"minecraft:item/stick"}}"#,
    );
    let data = crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload).unwrap();
    let renderer =
        Arc::new(ItemRenderer::load(&ResourceRoot::directory(root.clone()), &data).unwrap());
    // The worker debug-asserts it starts on the guest stack: a mod's model may run its guest.
    renderer.start_bake_ahead().unwrap().join().unwrap();
    let baked = renderer.baked.read().unwrap();
    assert_eq!(baked["track:item/rail"].model.quads.len(), 1);
    assert_eq!(baked["track:item/signal_on"].model.quads.len(), 2);
    assert!(!baked.contains_key("minecraft:item/stick"));
    assert_eq!(baked["track:item/rail"].extents.len(), 4);
    drop(baked);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[ignore = "daily"]
fn archive_item_models_use_real_prepared_tables_without_unpacking() -> crate::Result<()> {
    use horizon_assets::resource_source::Resource;
    use std::io::Write;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let prepared = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").ok_or("resources required")?,
    );
    let scratch = Scratch(std::env::temp_dir().join(format!(
            "horizon-real-item-source-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        )));
    fs::create_dir(&scratch.0)?;
    let mut image = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut image, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()?
            .write_image_data(&[20, 30, 40, 255])?;
    }
    let jar = scratch.0.join("items.jar");
    let mut writer = zip::ZipWriter::new(fs::File::create(&jar)?);
    for (name, bytes) in [
        ("assets/archive_item_smoke/models/item/panel.json", br#"{"parent":"minecraft:item/generated","textures":{"layer0":"archive_item_smoke:item/panel"}}"#.as_slice()),
        ("assets/archive_item_smoke/items/panel.json", br#"{"model":{"type":"minecraft:model","model":"archive_item_smoke:item/panel"}}"#.as_slice()),
        ("assets/archive_item_smoke/textures/item/panel.png", image.as_slice()),
        ("entity-models.json", b"invalid archive table".as_slice()),
        ("items.json", b"invalid archive table".as_slice()),
    ] {
        writer.start_file(name, zip::write::SimpleFileOptions::default())?;
        writer.write_all(bytes)?;
    }
    writer.finish()?;
    let base = ResourceSource::directory(prepared.clone());
    let mut files: BTreeMap<_, _> = base
        .list("assets/")
        .into_iter()
        .map(|name| (name.clone(), Resource::file(base.clone(), name)))
        .collect();
    let archive = ResourceSource::archive(&jar)?;
    for name in archive.list("") {
        files.insert(name.clone(), Resource::file(archive.clone(), name));
    }
    let root = ResourceRoot::new(
        prepared.clone(),
        scratch.0.join("cache"),
        ResourceSource::indexed(files),
    );
    let data = crate::test_resources::item_data(
        &prepared,
        horizon_world::native_load_context::DataLoadOrigin::ClientPreload,
    )?;
    let renderer = ItemRenderer::load(&root, &data)?;
    assert!(
        renderer
            .models
            .definitions
            .contains_key("archive_item_smoke:panel")
    );
    assert!(
        !renderer.parts.is_empty(),
        "prepared entity models stay separate from archive entries"
    );
    let model = renderer.bake("archive_item_smoke:item/panel");
    assert!(!model.quads.is_empty());
    assert_eq!(model.particle.sprite, "archive_item_smoke:item/panel");
    assert!(!prepared.join("assets/archive_item_smoke").exists());
    assert!(!scratch.0.join("assets").exists());
    Ok(())
}

#[test]
fn archive_item_definitions_masks_and_glint_need_no_extracted_files() {
    use std::io::Write;
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 1, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[1, 2, 3, 0, 4, 5, 6, 128])
            .unwrap();
    }
    let folder = std::env::temp_dir().join(format!(
        "horizon-item-source-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&folder).unwrap();
    let jar = folder.join("items.jar");
    let mut writer = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    for (name, bytes) in [
        ("assets/example/textures/item/mask.png", png.as_slice()),
        (
            "assets/example/textures/item/mask.png.mcmeta",
            br#"{"animation":{"width":1,"height":1,"frames":[0,1]}}"#.as_slice(),
        ),
        (
            "assets/example/items/nested/mask.json",
            br#"{"model":{"type":"minecraft:empty"}}"#.as_slice(),
        ),
        (
            "assets/minecraft/atlases/items.json",
            br#"{"sources":[{"type":"minecraft:single","resource":"example:item/mask"}]}"#
                .as_slice(),
        ),
    ] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
    let source = ResourceSource::archive(&jar).unwrap();
    fs::remove_file(&jar).unwrap();
    assert!(load_definitions(&source).contains_key("example:nested/mask"));
    let sprites = FileSprites {
        root: source.clone(),
        permutations: Vec::new(),
        cache: Mutex::default(),
        translucent: RwLock::default(),
    };
    let mask = sprites.mask("example:item/mask").unwrap();
    assert_eq!((mask.width, mask.height), (1, 1));
    assert_eq!(mask.frames, vec![vec![true], vec![false]]);
    assert!(sprites.translucent("example:item/mask"));
    let atlas = glint_atlas::load(&source, 1, 1024).unwrap();
    assert!(atlas.contains_key("example:item/mask"));
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    fs::remove_dir(&folder).unwrap();
}

/// SpriteResourceLoader leaves out an image whose size is no multiple of the frame size its
/// `.mcmeta` names, and the missing sprite stands in: a 32 by 32 texture with 64 by 32 frames
/// (minecolonies' cartographer hut block) gives no mask.
#[test]
fn a_frame_wider_than_its_image_leaves_the_sprite_missing() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("assets/example/textures/block");
    fs::create_dir_all(&dir).unwrap();
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 32, 32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[255; 32 * 32 * 4])
            .unwrap();
    }
    fs::write(dir.join("hut.png"), png).unwrap();
    fs::write(
        dir.join("hut.png.mcmeta"),
        br#"{"animation":{"frametime":1,"width":64,"height":32}}"#,
    )
    .unwrap();
    let sprites = FileSprites {
        root: horizon_assets::resource_source::ResourceSource::directory(root.path().to_owned()),
        permutations: Vec::new(),
        cache: Mutex::default(),
        translucent: RwLock::default(),
    };
    assert!(sprites.mask("example:block/hut").is_none());
}

#[test]
fn custom_model_flags_select_their_model_after_stack_nbt_decoding() {
    let mut actual = Vec::new();
    for flags in [
        Tag::List(vec![Tag::Byte(1), Tag::Byte(0)]),
        Tag::ByteArray(vec![1, 0]),
    ] {
        let mut stack = crate::items::ItemStack::new("minecraft:diamond", 1);
        let component = Tag::compound([
            ("flags", flags),
            ("floats", Tag::List(vec![Tag::Float(1.25f32.to_bits())])),
            ("colors", Tag::List(vec![Tag::Int(0x12_34_56)])),
            ("strings", Tag::List(vec![Tag::String("keep".into())])),
        ]);
        (stack.damage, stack.extra) =
            crate::item_data::decode_components(Some(&Tag::compound([(
                "minecraft:custom_model_data",
                component,
            )])));
        let view = stack_view(&stack);
        for index in 0..3 {
            let mut models = ItemModels::default();
            Arc::make_mut(&mut models.prototypes).insert(
                "minecraft:diamond".into(),
                serde_json::json!({"minecraft:item_model": "minecraft:diamond"}),
            );
            models.definitions.insert("minecraft:diamond".into(), ClientItem::decode(&serde_json::json!({
                "model": {"type": "minecraft:condition", "property": "minecraft:custom_model_data", "index": index,
                    "on_true": {"type": "minecraft:model", "model": "horizon:item/yes"},
                    "on_false": {"type": "minecraft:model", "model": "horizon:item/no"}}
            })).unwrap());
            let resolved = models.resolve(&view, &GUI_CONTEXT, &NoEnv);
            assert_eq!(resolved.layers.len(), 1);
            actual.push(
                resolved.layers[0].content
                    == LayerContent::Model {
                        model: "horizon:item/yes".into(),
                    },
            );
        }
        // Non-boolean fields must retain their codec's numeric/string values.
        let component = view.patch["minecraft:custom_model_data"].as_ref().unwrap();
        assert_eq!(component["floats"], serde_json::json!([1.25]));
        assert_eq!(component["colors"], serde_json::json!([0x12_34_56]));
        assert_eq!(component["strings"], serde_json::json!(["keep"]));
    }
    assert_eq!(actual, [true, false, false, true, false, false]);
}

#[test]
fn custom_name_and_written_book_nbt_match_component_select_models() {
    let bread_def = ClientItem::decode(&serde_json::json!({
        "model": {
            "type": "minecraft:select",
            "property": "minecraft:component",
            "component": "minecraft:custom_name",
            "cases": [{
                "when": {
                    "text": "",
                    "extra": [{
                        "text": "Styled Item",
                        "strikethrough": false,
                        "obfuscated": false,
                        "bold": false,
                        "italic": true,
                        "underlined": false,
                        "color": "gold"
                    }]
                },
                "model": {"type": "minecraft:model", "model": "example:item/styled"}
            }],
            "fallback": {"type": "minecraft:model", "model": "minecraft:item/bread"}
        }
    }))
    .unwrap();
    let book_def = ClientItem::decode(&serde_json::json!({
        "model": {
            "type": "minecraft:select",
            "property": "minecraft:component",
            "component": "minecraft:written_book_content",
            "cases": [{
                "when": {
                    "generation": 1,
                    "pages": [{"raw": "Page 1\nLine 2"}],
                    "resolved": true,
                    "title": {"raw": "Ledger"},
                    "author": "Alice"
                },
                "model": {"type": "minecraft:model", "model": "example:item/ledger"}
            }],
            "fallback": {"type": "minecraft:model", "model": "minecraft:item/written_book"}
        }
    }))
    .unwrap();
    let egg_def = ClientItem::decode(&serde_json::json!({
        "model": {
            "type": "select",
            "property": "component",
            "component": "entity_data",
            "cases": [{
                "when": {"id": "frog", "variant": "cold"},
                "model": {"type": "minecraft:model", "model": "example:item/cold_variant"}
            }],
            "fallback": {"type": "minecraft:model", "model": "minecraft:item/frog_spawn_egg"}
        }
    }))
    .unwrap();

    let mut models = ItemModels::default();
    models
        .definitions
        .insert("minecraft:bread".into(), bread_def);
    models
        .definitions
        .insert("minecraft:written_book".into(), book_def);
    models
        .definitions
        .insert("minecraft:frog_spawn_egg".into(), egg_def);
    for id in [
        "minecraft:bread",
        "minecraft:written_book",
        "minecraft:frog_spawn_egg",
    ] {
        Arc::make_mut(&mut models.prototypes)
            .insert(id.into(), serde_json::json!({"minecraft:item_model": id}));
    }
    let resolve = |stack: &crate::items::ItemStack| {
        let resolved = models.resolve(&stack_view(stack), &GUI_CONTEXT, &NoEnv);
        let LayerContent::Model { model } = &resolved.layers[0].content else {
            panic!("expected model");
        };
        model.clone()
    };

    let (name_nbt, _) = horizon_core::nbt::parse_snbt(
        r#"{text:"",extra:[{text:"Styled Item",strikethrough:0b,obfuscated:0b,bold:0b,italic:1b,underlined:0b,color:"gold"}]}"#,
    )
    .unwrap();
    let mut bread = crate::items::ItemStack::new("minecraft:bread", 1);
    (bread.damage, bread.extra) = crate::item_data::decode_components(Some(&Tag::compound([(
        "minecraft:custom_name",
        name_nbt,
    )])));
    assert_eq!(resolve(&bread), "example:item/styled");

    let book_nbt = Tag::compound([
        ("title", Tag::String("Ledger".into())),
        ("author", Tag::String("Alice".into())),
        ("generation", Tag::Int(1)),
        (
            "pages",
            Tag::List(vec![Tag::String("Page 1\nLine 2".into())]),
        ),
        ("resolved", Tag::Byte(1)),
    ]);
    let mut book = crate::items::ItemStack::new("minecraft:written_book", 1);
    (book.damage, book.extra) = crate::item_data::decode_components(Some(&Tag::compound([(
        "minecraft:written_book_content",
        book_nbt,
    )])));
    assert_eq!(resolve(&book), "example:item/ledger");

    let egg_nbt = Tag::compound([
        ("id", Tag::String("minecraft:frog".into())),
        ("variant", Tag::String("cold".into())),
    ]);
    let mut egg = crate::items::ItemStack::new("minecraft:frog_spawn_egg", 1);
    (egg.damage, egg.extra) = crate::item_data::decode_components(Some(&Tag::compound([(
        "minecraft:entity_data",
        egg_nbt,
    )])));
    assert_eq!(resolve(&egg), "example:item/cold_variant");
}

#[test]
fn posed_item_bounds_include_each_cluster_transform() {
    let state = ItemRenderState {
        display: DisplayContext::Ground,
        layers: vec![LayerRender {
            nested: false,
            geometry: LayerGeometry::Special {
                model: SpecialModel {
                    kind: horizon_assets::item_model::SpecialKind::Trident,
                },
                argument: Value::Null,
            },
            tints: Vec::new(),
            foil: FoilType::None,
            matrix: Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)),
            particle: String::new(),
            uses_block_light: false,
            extents: Arc::new(vec![
                Vec3::new(-1.0, -0.5, -0.25),
                Vec3::new(0.5, 1.0, 0.25),
            ]),
        }],
        oversized_in_gui: false,
        animated: false,
        cit_glint: None,
        hdr_tier: 0,
        hdr_light: 0,
    };
    let poses = [
        Mat4::from_translation(Vec3::new(2.0, 0.0, 0.0)),
        Mat4::from_translation(Vec3::new(-1.0, 0.0, 0.0)),
    ];
    let (lo, hi) = state.posed_bounds(&poses).expect("item model has vertices");
    assert_eq!(lo, Vec3::new(-2.0, 1.5, -0.25));
    assert_eq!(hi, Vec3::new(2.5, 3.0, 0.25));
}

#[test]
fn stack_copy_positions_keep_the_flat_and_solid_random_sequences() {
    // Captured from the original cluster renderer with seed 7, three
    // copies and an identity pose. Flat items draw two random values
    // per extra copy; solid items draw three.
    for (depth, expected) in [
        (
            0.03125,
            [
                [0, 0, 3_175_088_128],
                [1_024_310_737, 1_017_789_485, 0],
                [1_025_054_461, 3_180_766_298, 1_027_604_480],
            ],
        ),
        (
            0.25,
            [
                [0, 0, 0],
                [1_032_699_345, 1_026_178_093, 1_033_443_069],
                [3_189_154_906, 3_174_720_933, 3_141_056_154],
            ],
        ),
    ] {
        let copies = cluster_poses_with_depth(Mat4::IDENTITY, 3, 7, depth);
        assert_eq!(copies.len(), expected.len());
        for (pose, position) in copies.iter().zip(expected) {
            let expected = Mat4::from_translation(Vec3::from_array(position.map(f32::from_bits)));
            assert_eq!(
                pose.to_cols_array().map(f32::to_bits),
                expected.to_cols_array().map(f32::to_bits)
            );
        }
    }
    assert!(cluster_poses_with_depth(Mat4::IDENTITY, 0, 7, 0.25).is_empty());
}

/// One frame's glint is read once and shared: every item drawn from the
/// same `GlintFrame` scrolls by the same phase, and without the atlas
/// sprite no item gets a glint (`TextureTransform.setupGlintTexturing`
/// once per batch, `GameRenderer.extractOptions` once per frame).
#[test]
fn a_frame_glint_is_shared_by_every_item() {
    let frame = GlintFrame {
        millis: 123_456.0,
        speed: 0.5,
        alpha: 0.75,
        sprite: true,
    };
    let world = frame.glint(0.5).expect("the atlas has the glint sprite");
    assert_eq!(
        (world.speed, world.alpha, world.millis),
        (0.5, 0.75, 123_456.0)
    );
    assert_eq!(world.scale, 0.5);
    let uvs: Vec<_> = (0..1000)
        .map(|_| frame.glint(0.5).unwrap().uv([0.25, 0.75]))
        .collect();
    assert!(uvs.iter().all(|uv| *uv == uvs[0]));
    assert_eq!(frame.scroll_ticks(), Glint::scroll_ticks(123_456.0, 0.5));
    // 123456 ms * 0.5 * 8 = 493824 ticks, modulo 330000.
    assert_eq!(frame.scroll_ticks(), 163_824.0);
    let missing = GlintFrame {
        sprite: false,
        ..frame
    };
    assert!(missing.glint(0.5).is_none());
    assert_eq!(missing.scroll_ticks(), frame.scroll_ticks());
}

/// A bad item model surfaces only once items.json has loaded, so a broken
/// items.json still reports itself first.
#[test]
fn item_model_errors_wait_for_the_item_definitions() -> crate::Result<()> {
    let root =
        std::env::temp_dir().join(format!("horizon-item-model-errors-{}", std::process::id()));
    let model = root.join("assets/horizon/models/INVALID.json");
    fs::create_dir_all(model.parent().unwrap())?;
    fs::write(model, "{}")?;
    let library = crate::model_library::ParsedModels::load(
        &crate::resource_source::ResourceSource::directory(root.clone()),
    )
    .into_item_library();
    assert!(library.is_err());
    fs::write(root.join("items.json"), "{")?;
    let load = || {
        crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload)
            .and_then(|data| {
                ItemRenderer::load_with_library(
                    &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
                    library.clone(),
                    &data,
                )
            })
            .err()
            .unwrap()
            .to_string()
    };
    let broken_items = load();
    fs::write(root.join("items.json"), r#"{"horizon:bad":false}"#)?;
    let data = crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload)?;
    let broken_components = ItemRenderer::load_with_library(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        library.clone(),
        &data,
    )
    .err()
    .unwrap()
    .to_string();
    fs::write(root.join("items.json"), "{}")?;
    let bad_model = load();
    let _ = fs::remove_dir_all(&root);
    assert!(!broken_items.starts_with("item models:"));
    assert!(!broken_components.starts_with("item models:"));
    assert!(bad_model.starts_with("item models:"));
    Ok(())
}

/// Definitions live at any depth (`items/<dir>/<name>.json`), as
/// ModelEngine's `modelengine:postman/head` does.
#[test]
fn item_definitions_load_from_nested_folders() -> crate::Result<()> {
    let root = std::env::temp_dir().join(format!(
        "horizon-item-definitions-nested-{}",
        std::process::id()
    ));
    let definitions = root.join("assets/horizon/items");
    fs::create_dir_all(definitions.join("postman"))?;
    let empty = r#"{"model":{"type":"minecraft:empty"}}"#;
    fs::write(definitions.join("top.json"), empty)?;
    fs::write(definitions.join("postman/head.json"), empty)?;
    let loaded = load_definitions(&ResourceSource::directory(root.clone()));
    let _ = fs::remove_dir_all(&root);
    assert!(loaded.contains_key("horizon:top"));
    assert!(loaded.contains_key("horizon:postman/head"));
    Ok(())
}

/// A dedicated server keeps the stacks' default components but reads
/// none of the client item definitions.
#[test]
fn a_server_keeps_prototypes_without_definitions() -> crate::Result<()> {
    let root = std::env::temp_dir().join(format!("horizon-item-server-{}", std::process::id()));
    let definitions = root.join("assets/horizon/items");
    fs::create_dir_all(&definitions)?;
    fs::write(
        definitions.join("top.json"),
        r#"{"model":{"type":"minecraft:empty"}}"#,
    )?;
    fs::write(
        root.join("items.json"),
        r#"{"horizon:top":{"minecraft:max_stack_size":16}}"#,
    )?;
    let cit = root.join("assets/minecraft/optifine");
    fs::create_dir_all(&cit)?;
    fs::write(cit.join("cit.properties"), "useGlint=false\n")?;
    let library = crate::model_library::ParsedModels::load(
        &crate::resource_source::ResourceSource::directory(root.clone()),
    )
    .into_item_library();
    let data = crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload)?;
    let client = ItemRenderer::load_with_library(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        library.clone(),
        &data,
    )?;
    let server = ItemRenderer::load_for_server(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        library,
        &data,
    )?;
    let _ = fs::remove_dir_all(&root);
    assert!(client.models.definitions.contains_key("horizon:top"));
    assert!(server.models.definitions.is_empty());
    assert!(client.cit.is_some());
    assert!(server.cit.is_none());
    assert_eq!(server.models.prototypes, client.models.prototypes);
    Ok(())
}

#[test]
fn rendered_amounts_follow_the_count_bands() {
    let bands: Vec<u32> = [0, 1, 2, 16, 17, 32, 33, 48, 49, 64]
        .iter()
        .map(|c| rendered_amount(*c))
        .collect();
    assert_eq!(bands, [1, 1, 2, 2, 3, 3, 4, 4, 5, 5]);
}
#[test]
fn nbt_components_read_as_json() {
    let tag = Tag::compound([
        ("a", Tag::Int(3)),
        ("b", Tag::List(vec![Tag::String("x".into())])),
        ("c", Tag::Float(1.5f32.to_bits())),
        ("d", Tag::Byte(1)),
    ]);
    assert_eq!(
        tag_json(&tag),
        serde_json::json!({"a": 3, "b": ["x"], "c": 1.5, "d": 1})
    );
}
#[test]
fn stack_glint_override_reaches_the_resolved_item_layers() {
    let mut models = ItemModels::default();
    models.definitions.insert(
        "horizon:fixture".into(),
        ClientItem::from_json(
            r#"{"model":{"type":"minecraft:model","model":"horizon:item/fixture"}}"#,
        )
        .unwrap(),
    );
    for default in [false, true] {
        Arc::make_mut(&mut models.prototypes).insert(
            "minecraft:diamond".into(),
            serde_json::json!({"minecraft:item_model": "horizon:fixture", "minecraft:enchantment_glint_override": default}),
        );
        for (tag, flag) in [
            (Tag::Byte(1), true),
            (Tag::Byte(0), false),
            (Tag::Byte(-1), true),
            (Tag::Short(256), true),
            (Tag::Int(1), true),
            (Tag::Long(1 << 40), true),
            (Tag::Float(0.5_f32.to_bits()), true),
            (Tag::Float((-0.0_f32).to_bits()), false),
            (Tag::Double(0.5_f64.to_bits()), true),
            (Tag::Double((-0.0_f64).to_bits()), false),
            (Tag::Float(f32::NAN.to_bits()), true),
            (Tag::Double(f64::INFINITY.to_bits()), true),
        ] {
            let mut stack = crate::items::ItemStack::new("minecraft:diamond", 1);
            (stack.damage, stack.extra) = crate::item_data::decode_components(Some(
                &Tag::compound([("minecraft:enchantment_glint_override", tag)]),
            ));
            assert_eq!(stack.has_foil(Some(default)), flag);
            let view = stack_view(&stack);
            assert_eq!(
                view.patch["minecraft:enchantment_glint_override"],
                Some(Value::Bool(flag))
            );
            let resolved = models.resolve(&view, &GUI_CONTEXT, &NoEnv);
            assert_eq!(resolved.layers.len(), 1);
            assert_eq!(
                resolved.layers[0].foil,
                if flag {
                    FoilType::Standard
                } else {
                    FoilType::None
                }
            );
        }
    }
}

#[test]
fn palette_trns_partial_alpha_counts_as_translucent() {
    // Slime/honey (and ice) are indexed PNGs with a tRNS chunk. Decode must
    // keep that fractional alpha so FileSprites marks them translucent (#4508).
    let png: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x03, 0x00, 0x00, 0x00, 0x45,
        0x68, 0xfd, 0x16, 0x00, 0x00, 0x00, 0x06, 0x50, 0x4c, 0x54, 0x45, 0x00, 0xff, 0x00, 0x00,
        0x80, 0x00, 0x54, 0x80, 0xe6, 0x08, 0x00, 0x00, 0x00, 0x01, 0x74, 0x52, 0x4e, 0x53, 0xb4,
        0x8c, 0xea, 0xaf, 0xf3, 0x00, 0x00, 0x00, 0x0e, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63,
        0x60, 0x60, 0x64, 0x60, 0x60, 0x04, 0x00, 0x00, 0x0b, 0x00, 0x03, 0x52, 0x29, 0x78, 0x8f,
        0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    let dir = std::env::temp_dir().join("horizon-trns-alpha");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("indexed.png");
    std::fs::write(&path, png).unwrap();
    let (_w, _h, rgba) = crate::hud::decode(&path).unwrap();
    let partial = rgba.chunks(4).filter(|p| matches!(p[3], 1..=254)).count();
    assert!(partial > 0, "tRNS alpha was stripped: {rgba:?}");
}

#[test]
fn normals_follow_the_inverse_transpose() {
    let m = Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
    assert_eq!(transform_normal(m, Vec3::X), Vec3::X);
    let r = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
    assert!((transform_normal(r, Vec3::Z) - Vec3::X).length() < 1e-6);
}

/// #22148: a bare-RGB dye tint (alpha 0) on a cutout quad reaches the blended
/// entity pipeline opaque, as vanilla's cutout sheet draws it; a translucent
/// quad keeps the tint alpha vanilla blends by.
#[test]
fn cutout_item_quads_carry_opaque_vertex_alpha_translucent_ones_keep_the_tints() {
    let quad = |translucent: bool| ItemQuad {
        pos: [Vec3::ZERO; 4],
        uv: [[0.0, 0.0]; 4],
        foil_uv: [[0.0, 0.0]; 4],
        gui_glint_uv: None,
        gui_blocks: false,
        normal: Vec3::Z,
        color: 0x00FF_FFFF,
        foil: Foil::None,
        nested: false,
        light_emission: 0,
        cull_back: false,
        translucent,
        oit: false,
        entity_sprite: None,
    };
    let mut out = Vec::new();
    let mut sink = WorldSink {
        out: &mut out,
        light: 0xF0F0,
        lights: None,
        glint: None,
        tier: 0,
        core: Default::default(),
    };
    sink.quad(quad(false));
    sink.quad(quad(true));
    assert_eq!(out[0].color, 0xFFFF_FFFF);
    assert_eq!(out[0].layer & 0xFFFF, 0);
    assert_eq!(out[4].color, 0x00FF_FFFF);
    assert_eq!(out[4].layer & 0xFFFF, crate::gfx::TRANSLUCENT_ITEM_OVERLAY);
}

/// Every vanilla item on the ground, held in either hand, framed and worn on the
/// head, turned, shaded and unshaded: the GPU path's vertices (its jobs expanded as
/// `entity_skin.wgsl` does) are the CPU path's, to the bit and in the same order, for
/// each state it takes. Needs the prepared resources.
#[test]
fn items_posed_on_the_gpu_draw_what_the_cpu_draws() {
    use crate::gfx::entity_skin::{SkinFrame, expand};
    use crate::mobs::skin::{Skin, SkinModels};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("entity-models.json").exists() {
        eprintln!("no prepared resources: skipped");
        return;
    }
    let data = crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload).unwrap();
    let r = ItemRenderer::load(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        &data,
    )
    .unwrap();
    let resolve = |id: &str| {
        let view = StackView::new(id, 1);
        r.resolve(&view, DisplayContext::Ground, None, None, 7, &NoEnv)
    };
    // Each display context's transforms (`ItemTransform`s) pose the same quads.
    let contexts = [
        DisplayContext::Ground,
        DisplayContext::ThirdPersonRightHand,
        DisplayContext::ThirdPersonLeftHand,
        DisplayContext::Fixed,
        DisplayContext::Head,
    ];
    let states: Vec<_> = r
        .models
        .definitions
        .keys()
        .flat_map(|id| {
            contexts.map(|context| {
                let view = StackView::new(id, 1);
                (id, r.resolve(&view, context, None, None, 7, &NoEnv))
            })
        })
        .collect();
    // Each sprite its own rect, so a run drawn with another's shows.
    let mut sprites: HashMap<String, Rect> = HashMap::new();
    for (_, state) in &states {
        for layer in &state.layers {
            if let LayerGeometry::Quads(baked) = &layer.geometry {
                for q in &baked.quads {
                    let n = sprites.len() as f32;
                    sprites
                        .entry(sprite_name(&q.material.sprite).to_owned())
                        .or_insert(Rect {
                            u0: n / 4096.0,
                            v0: 0.5 - n / 8192.0,
                            u1: n / 4096.0 + 0.003,
                            v1: 0.5 - n / 8192.0 + 0.007,
                            w: 16,
                            h: 16,
                        });
                }
            }
        }
    }
    let pose = Mat4::from_translation(Vec3::new(-2.3, 0.7, 5.1))
        * Mat4::from_rotation_y(2.1)
        * Mat4::from_scale(Vec3::splat(0.5));
    let mut models = SkinModels::default();
    let mut frame = SkinFrame::default();
    let (mut taken, mut left) = (0, 0);
    for lights in [
        Some(crate::block_entity_render::diffuse_lights(false)),
        None,
    ] {
        for (id, state) in &states {
            let mut cpu = Vec::new();
            let mut sink = WorldSink {
                out: &mut cpu,
                light: 0x50_a0,
                lights,
                glint: None,
                tier: 1,
                core: Default::default(),
            };
            state.submit(&r, &sprites, &NoHost, pose, &mut sink);
            frame.clear_draws();
            let mut skin = Skin::new(&mut models, &mut frame);
            if !state.submit_skinned(&r, &sprites, pose, (0x50_a0, lights, 1), &mut skin) {
                assert!(frame.jobs.is_empty(), "{id}: left to the CPU after drawing");
                left += 1;
                continue;
            }
            taken += 1;
            let bounds = skin.bounds;
            let gpu = expand(&frame.new_model, &frame);
            assert_eq!(gpu.len(), cpu.len(), "{id}");
            for (i, (g, c)) in gpu.iter().zip(&cpu).enumerate() {
                assert_eq!(
                    bytemuck::bytes_of(g),
                    bytemuck::bytes_of(c),
                    "{id} vertex {i}: {g:?} != {c:?}"
                );
            }
            if let (Some((lo, hi)), false) = (bounds, cpu.is_empty()) {
                for v in &cpu {
                    let p = Vec3::from_array(v.pos);
                    assert!(
                        p.cmpge(lo - 1e-4).all() && p.cmple(hi + 1e-4).all(),
                        "{id}: {p} outside"
                    );
                }
            }
        }
    }
    // The 8 kinds of the `stress_items` scene all take it, and resolved again (as
    // every frame does) they draw the models already stored.
    let stored = frame.new_model.len();
    for id in [
        "stone",
        "oak_log",
        "diamond",
        "apple",
        "iron_sword",
        "bread",
        "redstone",
        "torch",
    ] {
        frame.clear_draws();
        let mut skin = Skin::new(&mut models, &mut frame);
        let state = resolve(&format!("minecraft:{id}"));
        assert!(
            state.submit_skinned(&r, &sprites, pose, (0, None, 0), &mut skin),
            "{id}"
        );
    }
    assert_eq!(frame.new_model.len(), stored, "models stored again");
    eprintln!("{taken} item states on the GPU path, {left} on the CPU");
    assert!(taken > left, "{taken} taken, {left} left");
}

#[test]
fn face_normals_of_a_pose_are_its_inverse_transpose() {
    // A dropped item's pose: spun, squashed and moved. Each face's normal is the
    // inverse transpose of the pose's 3x3 applied to the face's axis, renormalized,
    // here worked out in f64 from the cofactors.
    let m = Mat4::from_translation(Vec3::new(3.0, -1.0, 7.5))
        * Mat4::from_rotation_y(0.7)
        * Mat4::from_rotation_x(-0.3)
        * Mat4::from_scale(Vec3::new(0.5, 0.25, 2.0));
    let c = m.to_cols_array();
    let a = |row: usize, col: usize| f64::from(c[col * 4 + row]);
    let cofactor = |row: usize, col: usize| {
        let (r0, r1) = ((row + 1) % 3, (row + 2) % 3);
        let (c0, c1) = ((col + 1) % 3, (col + 2) % 3);
        a(r0, c0) * a(r1, c1) - a(r0, c1) * a(r1, c0)
    };
    let mut normals = FaceNormals::new(m);
    // Twice each: a cached face gives what it gave the first time.
    for d in Direction::ALL.into_iter().chain(Direction::ALL) {
        let axis = direction_vector(d).to_array().map(f64::from);
        // inverse^T = cofactors / det: the det's sign is the only part that survives
        // renormalizing, and it is positive here.
        let n: Vec<f64> = (0..3)
            .map(|row| (0..3).map(|col| cofactor(row, col) * axis[col]).sum())
            .collect();
        let len = n.iter().map(|v| v * v).sum::<f64>().sqrt();
        let got = normals.face(d);
        for (g, e) in got.to_array().into_iter().zip(&n) {
            assert!(
                (f64::from(g) - e / len).abs() < 1e-6,
                "{d:?}: {got} vs {n:?}"
            );
        }
        assert_eq!(got, transform_normal(m, direction_vector(d)), "{d:?}");
    }
}

fn write_test_file(root: &std::path::Path, rel: &str, data: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn test_cube_model(sprite: &str, size: u32, particle: &str, tint: bool) -> String {
    let tint_field = if tint { r#","tintindex":0"# } else { "" };
    let faces = ["north", "east", "south", "west", "up", "down"]
        .map(|f| format!(r##""{f}":{{"uv":[0,0,{size},{size}],"texture":"#all"{tint_field}}}"##))
        .join(",");
    format!(
        r#"{{"textures":{{"all":"{sprite}","particle":"{particle}"}},"elements":[{{"from":[0,0,0],"to":[{size},{size},{size}],"faces":{{{faces}}}}}],"display":{{"ground":{{"scale":[0.5,0.5,0.5]}},"fixed":{{"rotation":[0,180,0]}},"gui":{{"rotation":[30,225,0],"scale":[0.625,0.625,0.625]}}}}}}"#
    )
}

pub(super) fn build_static_cache_pack(
    root: &std::path::Path,
    widget_model: &str,
    morph_dynamic: bool,
    with_cit: bool,
) -> ItemRenderer {
    let items_json = serde_json::json!({
        "test:widget": {"minecraft:item_model": "test:widget"},
        "test:composite": {"minecraft:item_model": "test:composite"},
        "test:morph": {"minecraft:item_model": "test:morph"},
        "test:foil_apple": {
            "minecraft:item_model": "test:widget",
            "minecraft:enchantment_glint_override": true
        },
        "test:compass": {"minecraft:item_model": "test:compass"},
        "test:clock": {"minecraft:item_model": "test:clock"},
        "test:bow": {"minecraft:item_model": "test:bow"},
        "test:trimmed": {"minecraft:item_model": "test:trimmed"},
        "test:dyed": {"minecraft:item_model": "test:dyed"},
        "test:cmd": {"minecraft:item_model": "test:cmd"},
        "test:breakable": {
            "minecraft:item_model": "test:breakable",
            "minecraft:max_damage": 10,
            "minecraft:damage": 0
        },
        "test:named_select": {"minecraft:item_model": "test:named_select"},
        "test:potion": {"minecraft:item_model": "test:potion"},
        "test:bundle": {"minecraft:item_model": "test:bundle"},
        "test:grass": {"minecraft:item_model": "test:grass"},
        "minecraft:air": {"minecraft:item_model": "test:widget"}
    });
    write_test_file(root, "items.json", &items_json.to_string());
    write_test_file(
        root,
        "assets/minecraft/atlases/items.json",
        r#"{"sources":[{"type":"single","resource":"test:item/a"},{"type":"single","resource":"test:item/b"}]}"#,
    );
    glint_tests::png(
        &root.join("assets/test/textures/item/a.png"),
        16,
        16,
        [200, 100, 50, 255],
    );
    glint_tests::png(
        &root.join("assets/test/textures/item/b.png"),
        16,
        16,
        [50, 150, 220, 255],
    );
    write_test_file(
        root,
        "assets/test/models/item/a.json",
        &test_cube_model("test:item/a", 8, "test:item/a", false),
    );
    write_test_file(
        root,
        "assets/test/models/item/b.json",
        &test_cube_model("test:item/b", 12, "test:item/b", true),
    );
    write_test_file(
        root,
        "assets/test/items/widget.json",
        &format!(r#"{{"model":{{"type":"minecraft:model","model":"{widget_model}"}}}}"#),
    );
    write_test_file(
        root,
        "assets/test/items/composite.json",
        r#"{"oversized_in_gui":true,"model":{"type":"minecraft:composite","models":[{"type":"minecraft:model","model":"test:item/a"},{"type":"minecraft:model","model":"test:item/b","tints":[{"type":"minecraft:constant","value":-16711936}]}]}}"#,
    );
    let morph_def = if morph_dynamic {
        r#"{"model":{"type":"minecraft:select","property":"minecraft:display_context","cases":[{"when":"gui","model":{"type":"minecraft:model","model":"test:item/b"}}],"fallback":{"type":"minecraft:model","model":"test:item/a"}}}"#
    } else {
        r#"{"model":{"type":"minecraft:model","model":"test:item/a"}}"#
    };
    write_test_file(root, "assets/test/items/morph.json", morph_def);
    write_test_file(
        root,
        "assets/test/items/compass.json",
        r#"{"model":{"type":"minecraft:range_dispatch","property":"minecraft:compass","target":"spawn","entries":[{"threshold":0.0,"model":{"type":"minecraft:model","model":"test:item/a"}}],"fallback":{"type":"minecraft:model","model":"test:item/a"}}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/clock.json",
        r#"{"model":{"type":"minecraft:range_dispatch","property":"minecraft:time","source":"daytime","entries":[{"threshold":0.0,"model":{"type":"minecraft:model","model":"test:item/a"}}],"fallback":{"type":"minecraft:model","model":"test:item/a"}}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/bow.json",
        r#"{"model":{"type":"minecraft:condition","property":"minecraft:using_item","on_true":{"type":"minecraft:model","model":"test:item/b"},"on_false":{"type":"minecraft:model","model":"test:item/a"}}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/trimmed.json",
        r#"{"model":{"type":"minecraft:select","property":"minecraft:trim_material","cases":[{"when":"minecraft:gold","model":{"type":"minecraft:model","model":"test:item/b"}}],"fallback":{"type":"minecraft:model","model":"test:item/a"}}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/dyed.json",
        r#"{"model":{"type":"minecraft:model","model":"test:item/b","tints":[{"type":"minecraft:dye","default":-6265536}]}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/cmd.json",
        r#"{"model":{"type":"minecraft:condition","property":"minecraft:custom_model_data","index":0,"on_true":{"type":"minecraft:model","model":"test:item/b","tints":[{"type":"minecraft:custom_model_data","index":0,"default":-1}]},"on_false":{"type":"minecraft:model","model":"test:item/a"}}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/breakable.json",
        r#"{"model":{"type":"minecraft:condition","property":"minecraft:broken","on_true":{"type":"minecraft:model","model":"test:item/b"},"on_false":{"type":"minecraft:model","model":"test:item/a"}}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/named_select.json",
        r#"{"model":{"type":"minecraft:select","property":"minecraft:component","component":"minecraft:custom_name","cases":[{"when":"Special","model":{"type":"minecraft:model","model":"test:item/b"}}],"fallback":{"type":"minecraft:model","model":"test:item/a"}}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/potion.json",
        r#"{"model":{"type":"minecraft:model","model":"test:item/b","tints":[{"type":"minecraft:potion","default":-13083194}]}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/bundle.json",
        r#"{"model":{"type":"minecraft:bundle/selected_item"}}"#,
    );
    write_test_file(
        root,
        "assets/test/items/grass.json",
        r#"{"model":{"type":"minecraft:model","model":"test:item/b","tints":[{"type":"minecraft:grass","temperature":0.5,"downfall":1.0}]}}"#,
    );
    if with_cit {
        write_test_file(
            root,
            "assets/minecraft/optifine/cit.properties",
            "useGlint=false\n",
        );
    }
    let data = crate::test_resources::item_data(root, DataLoadOrigin::ClientPreload).unwrap();
    ItemRenderer::load(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        &data,
    )
    .unwrap()
}

pub(super) fn assert_states_bit_equal(a: &ItemRenderState, b: &ItemRenderState, label: &str) {
    assert_eq!(a.display, b.display, "{label}: display");
    assert_eq!(
        a.oversized_in_gui, b.oversized_in_gui,
        "{label}: oversized_in_gui"
    );
    assert_eq!(a.animated, b.animated, "{label}: animated");
    assert_eq!(a.hdr_tier, b.hdr_tier, "{label}: hdr_tier");
    assert_eq!(a.hdr_light, b.hdr_light, "{label}: hdr_light");
    assert_eq!(a.layers.len(), b.layers.len(), "{label}: layers len");
    for (i, (la, lb)) in a.layers.iter().zip(&b.layers).enumerate() {
        assert_eq!(la.tints, lb.tints, "{label} layer {i}: tints");
        assert_eq!(la.foil, lb.foil, "{label} layer {i}: foil");
        assert_eq!(
            la.matrix.to_cols_array().map(f32::to_bits),
            lb.matrix.to_cols_array().map(f32::to_bits),
            "{label} layer {i}: matrix"
        );
        assert_eq!(
            la.uses_block_light, lb.uses_block_light,
            "{label} layer {i}: light"
        );
        assert_eq!(la.particle, lb.particle, "{label} layer {i}: particle");
        assert_eq!(*la.extents, *lb.extents, "{label} layer {i}: extents");
        match (&la.geometry, &lb.geometry) {
            (LayerGeometry::Quads(ba), LayerGeometry::Quads(bb)) => {
                assert!(
                    Arc::ptr_eq(ba, bb),
                    "{label} layer {i}: shared BakedItemModel Arc"
                );
            }
            _ => panic!("{label} layer {i}: unexpected non-quad static geometry"),
        }
    }
}

mod cache_and_gpu_tests;
