use super::*;

#[test]
fn loot_binds_world_pack_tags_to_unfiltered_biomes_and_structures() {
    use horizon_world::loot::{LootData, PackOverlay};

    let root = tempfile::tempdir().unwrap();
    let write = |path: &str, body: &str| {
        let file = root.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    };
    write("items.json", "{}");
    write(
        "packs/lower/pack.mcmeta",
        r#"{"pack":{"description":"lower"}}"#,
    );
    write(
        "packs/upper/pack.mcmeta",
        r#"{"pack":{"description":"upper"},"filter":{"block":[
            {"namespace":"demo","path":"^worldgen/biome/nested/hidden[.]json$"},
            {"namespace":"demo","path":"^worldgen/structure/nested/hidden[.]json$"}
        ]}}"#,
    );
    for kind in ["worldgen/biome", "worldgen/structure"] {
        write(&format!("data/minecraft/{kind}/existing.json"), "{}");
        for name in ["visible", "hidden"] {
            write(
                &format!("packs/lower/data/demo/{kind}/nested/{name}.json"),
                "{}",
            );
        }
        write(
            &format!("packs/lower/data/demo/tags/{kind}/places.json"),
            r#"{"values":["demo:nested/visible",{"id":"demo:nested/hidden","required":false}]}"#,
        );
    }
    let packs = discover_folder(&root.path().join("packs"));
    let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
    let files: Vec<_> = store.files.into_iter().collect();
    let defaults = horizon_world::item_defaults::read(root.path()).unwrap();
    let loot = LootData::load(root.path(), &PackOverlay::new(&files), &defaults).unwrap();
    for kind in ["worldgen/biome", "worldgen/structure"] {
        assert!(
            loot.in_tag(kind, "demo:places", "demo:nested/visible"),
            "{kind}"
        );
        assert!(
            !loot.in_tag(kind, "demo:places", "demo:nested/hidden"),
            "{kind}"
        );
    }
}

/// A pack selected below the built-in one loses its shared paths to it:
/// the built-in file follows the pack's, while a path only the pack has
/// and the built-in files no pack shares stay out of the overlay (the
/// tables read those from the resource root).
#[test]
fn the_builtin_pack_follows_a_pack_below_it_on_shared_paths() {
    let root = tempfile::tempdir().unwrap();
    let file = |pack: &str, path: &str, body: &str| {
        let path = root.path().join(pack).join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    file("below", "data/minecraft/recipe/stick.json", "below");
    file("below", "data/test/recipe/own.json", "own");
    file("vanilla", "data/minecraft/recipe/stick.json", "vanilla");
    file("vanilla", "data/minecraft/recipe/torch.json", "torch");
    let below = DataPack::from_source(
        "file/below".into(),
        ResourceSource::directory(root.path().join("below")),
    );
    let builtin = DataPack::from_source(
        "vanilla".into(),
        ResourceSource::directory(root.path().join("vanilla")),
    );
    let files = DataStore::load(&[&below, &builtin]).files;
    assert_eq!(
        files["recipe/minecraft:stick"],
        [b"below".to_vec(), b"vanilla".to_vec()]
    );
    assert_eq!(files["recipe/test:own"], [b"own".to_vec()]);
    assert!(!files.contains_key("recipe/minecraft:torch"));
}

/// A required pack inserted at the bottom goes under the built-in pack
/// too, and the packs the selection had below it stay below it
/// (`PackRepository.rebuildSelected` with `vanilla` in the selection).
#[test]
fn a_required_bottom_pack_lands_below_vanilla_with_the_packs_already_there() {
    use crate::pack_screen::{Compat, PackInfo, Source};
    use crate::packs::Position;
    use crate::text::{Style, Text};
    let root = tempfile::tempdir().unwrap();
    let pack = |id: &str, required: bool, position: Position| {
        let mut pack = DataPack::from_source(
            id.into(),
            ResourceSource::directory(root.path().join(id.replace('/', "_"))),
        );
        pack.selection = Some(PackInfo {
            icon: None,
            id: id.into(),
            title: Text::literal(id),
            description: Text::literal(id),
            description_style: Style::default(),
            source: Source::World,
            compat: Compat::Compatible,
            required,
            position,
            fixed: false,
            hidden: false,
        });
        pack
    };
    let required = pack("mod/req", true, Position::Bottom);
    let below = pack("file/a", false, Position::Top);
    let above = pack("file/b", false, Position::Top);
    let packs = [&required, &below, &above];
    let selected = ["file/a".to_owned(), "vanilla".into(), "file/b".into()];
    let (enabled, below_count) = selected_split(packs.iter().copied(), &selected);
    assert_eq!(enabled, ["mod/req", "file/a", "file/b"]);
    assert_eq!(below_count, 2);
}

/// `MultiPackResourceManager`: a pack's `filter` hides the matching files
/// of the packs below it, never its own.
#[test]
fn a_higher_packs_filter_hides_the_lower_packs_files() {
    let root = std::env::temp_dir().join(format!("hz-pack-filter-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |path: &str, text: &str| {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write("a_lower/pack.mcmeta", r#"{"pack":{"description":"lower"}}"#);
    write("a_lower/data/test/function/lower.mcfunction", "say lower");
    write("a_lower/data/test/recipe/lower.json", "{}");
    write(
        "a_lower/data/test/tags/function/load.json",
        r#"{"values":["test:lower"]}"#,
    );
    // With a byte order mark, which the metadata reader skips as discovery's does.
    write(
        "b_higher/pack.mcmeta",
        concat!(
            "\u{FEFF}",
            r#"{"pack":{"description":"higher"},
            "filter":{"block":[{"namespace":"test","path":"^function/|^recipe/"}]}}"#
        ),
    );
    write(
        "b_higher/data/test/function/higher.mcfunction",
        "say higher",
    );
    let packs = discover_folder(&root);
    let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
    assert_eq!(store.functions.keys().collect::<Vec<_>>(), ["test:higher"]);
    assert!(!store.files.contains_key("recipe/test:lower"));
    // `tags/function/` doesn't match `^function/`: the tag stays.
    assert!(store.function_tags.contains_key("test:load"));
    assert_eq!(store.filters.len(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

/// A winning definition that cannot be read fails the load: the lower pack's is no fallback.
#[cfg(unix)]
#[test]
fn an_unreadable_winning_slot_source_is_a_load_error() {
    use std::os::unix::fs::PermissionsExt;
    let root =
        std::env::temp_dir().join(format!("hz-slot-source-unreadable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for name in ["lower", "higher"] {
        let dir = root.join(name).join("data/test/slot_source");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            root.join(name).join("pack.mcmeta"),
            r#"{"pack":{"description":"slot-source read test"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("one.json"),
            r#"{"type":"minecraft:slot_range","slots":"container.0"}"#,
        )
        .unwrap();
    }
    let packs = discover_folder(&root);
    let higher = root.join("higher/data/test/slot_source/one.json");
    std::fs::set_permissions(&higher, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads any file, so the case cannot be built there.
    if std::fs::read(&higher).is_err() {
        let lower_pack = packs.iter().find(|p| p.id == "file/lower").unwrap();
        let higher_pack = packs.iter().find(|p| p.id == "file/higher").unwrap();
        let store = DataStore::load(&[lower_pack, higher_pack]);
        assert!(!store.slot_sources.contains_key("test:one"));
        assert_eq!(store.slot_source_errors.len(), 1);
        assert_eq!(store.slot_source_errors[0].0, "test:one");
    }
    std::fs::set_permissions(&higher, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn slot_source_parse_errors_follow_the_winning_pack() {
    let root = std::env::temp_dir().join(format!("hz-slot-source-priority-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    for name in ["lower", "higher"] {
        let pack = root.join(name);
        std::fs::create_dir_all(pack.join("data/test/slot_source")).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"slot-source priority test"}}"#,
        )
        .unwrap();
    }
    let lower = root.join("lower/data/test/slot_source/one.json");
    let higher = root.join("higher/data/test/slot_source/one.json");
    let valid = r#"{"type":"minecraft:slot_range","slots":"container.0"}"#;
    let packs = discover_folder(&root);
    let lower_pack = packs.iter().find(|p| p.id == "file/lower").unwrap();
    let higher_pack = packs.iter().find(|p| p.id == "file/higher").unwrap();
    for (low, high, accepted) in [("{", valid, true), (valid, "{", false), ("{", "[", false)] {
        std::fs::write(&lower, low).unwrap();
        std::fs::write(&higher, high).unwrap();
        let store = DataStore::load(&[lower_pack, higher_pack]);
        if accepted {
            assert!(store.slot_source_errors.is_empty());
            assert_eq!(
                store.slot_sources["test:one"],
                serde_json::from_str::<serde_json::Value>(valid).unwrap()
            );
        } else {
            assert!(!store.slot_sources.contains_key("test:one"));
            assert_eq!(store.slot_source_errors.len(), 1);
            assert_eq!(store.slot_source_errors[0].0, "test:one");
            let error = serde_json::from_str::<serde_json::Value>(high).unwrap_err();
            assert_eq!(store.slot_source_errors[0].1, error.to_string());
        }
    }
    // Overriding one resource must not erase another resource's error.
    std::fs::write(lower.with_file_name("other.json"), "{").unwrap();
    std::fs::write(&higher, valid).unwrap();
    let store = DataStore::load(&[lower_pack, higher_pack]);
    assert!(store.slot_sources.contains_key("test:one"));
    assert_eq!(store.slot_source_errors.len(), 1);
    assert_eq!(store.slot_source_errors[0].0, "test:other");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn singleplayer_safe_mode_keeps_optional_mod_packs_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let packs = ["mod/below", "mod/above", "mod/off", "file/broken"]
        .map(|id| DataPack::from_source(id.into(), ResourceSource::directory(dir.path().join(id))));
    let saved = (
        vec![
            "mod/below".into(),
            "vanilla".into(),
            "file/broken".into(),
            "mod/above".into(),
        ],
        vec!["mod/off".into()],
    );
    select_safe_mode_with_mods(dir.path(), &packs[3..], Some(&saved)).unwrap();
    let (loaded, below) =
        enabled_ids_with_below(legacy_selection(dir.path()).as_ref(), &packs, &[]);
    assert_eq!(loaded, ["mod/below", "mod/above"]);
    assert_eq!(below, 1);
    save_safe_mode_selection(dir.path(), &loaded).unwrap();
    assert_eq!(
        enabled_ids(legacy_selection(dir.path()).as_ref(), &packs, &[]),
        ["mod/below", "mod/above", "file/broken"]
    );
}

/// `--safeMode` loads `vanilla` alone whatever the world selected, then saves that selection
/// with nothing disabled, so a normal start loads the world's packs again (vanilla's
/// `configurePackRepository` with `disableInactive = false` in safe mode).
#[test]
fn safe_mode_loads_no_world_pack_and_saves_nothing_disabled() {
    let dir = std::env::temp_dir().join(format!("horizon-safe-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for name in ["broken", "fine"] {
        let pack = dir.join("datapacks").join(name);
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"","pack_format":15}}"#,
        )
        .unwrap();
    }
    let saved = r#"{"enabled":["file/fine","file/broken"],"disabled":[]}"#;
    std::fs::write(dir.join("datapacks.json"), saved).unwrap();
    let packs = discover(&dir);
    assert_eq!(
        enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]),
        ["file/fine", "file/broken"]
    );

    let before = select_safe_mode(&dir, &packs).unwrap();
    assert_eq!(std::fs::read(before.unwrap()).unwrap(), saved.as_bytes());
    let loaded = enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]);
    assert!(loaded.is_empty(), "{loaded:?}");

    save_safe_mode_selection(&dir, &loaded).unwrap();
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("datapacks.json")).unwrap()).unwrap();
    assert_eq!(file, serde_json::json!({"enabled": [], "disabled": []}));
    // The next normal start finds both packs as new ones, in name order.
    assert_eq!(
        enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]),
        ["file/broken", "file/fine"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn safe_mode_rollback_needs_no_space_for_another_copy() {
    let dir = tempfile::tempdir().unwrap();
    let world = dir.path();
    let file = world.join("datapacks.json");
    let before = br#"{"enabled":["file/fine"]}"#;
    std::fs::write(&file, before).unwrap();
    let saved = select_safe_mode(world, &[]).unwrap().unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), before);
    // Block another staged write, as when saving the final selection runs out of space.
    std::fs::create_dir(world.join("datapacks.json.tmp")).unwrap();
    save_safe_mode_selection(world, &[]).unwrap_err();
    restore_safe_mode_selection(world, Some(&saved)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert!(!saved.exists());
}

#[test]
fn a_pack_level_outside_the_worlds_folder_is_not_a_level() {
    let dir = std::env::temp_dir().join(format!("horizon-pack-ids-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks/p");
    for path in [
        "data/test/dimension/pocket.json",
        "data/test/dimension/a/b.json",
        "data/test/dimension/my pocket.json",
        "data/test/dimension/Pocket.json",
        "data/Test/dimension/pocket.json",
    ] {
        let file = pack.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{}").unwrap();
    }
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"","pack_format":15}}"#,
    )
    .unwrap();
    let packs = discover(&dir);
    let refs: Vec<&DataPack> = packs.iter().collect();
    let ids: Vec<String> = dimension_stems(&refs).into_keys().collect();
    assert_eq!(ids, ["test:a/b", "test:pocket"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pack_replaces_a_mods_level() {
    let root = std::env::temp_dir().join(format!("horizon-mod-level-{}", std::process::id()));
    let world = root.join("world");
    let pack = world.join("datapacks/over");
    let types = pack.join("data/test/dimension_type");
    std::fs::create_dir_all(&types).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"","pack_format":15}}"#,
    )
    .unwrap();
    std::fs::write(
        types.join("pocket.json"),
        r#"{"min_y":0,"height":64,"logical_height":64}"#,
    )
    .unwrap();
    let packs = discover(&world);
    let mods = [overrides::ModDimension {
        id: "test:pocket".into(),
        stem: r#"{"type":"test:pocket"}"#.into(),
        dimension_type: r#"{"min_y":-128,"height":448,"logical_height":448}"#.into(),
        sea_level: None,
    }];
    let height = |packs: &[&DataPack]| {
        let (o, _) = worldgen_overrides_over(&mods, packs, |_| true);
        o.level_height("test:pocket").unwrap().height
    };
    assert_eq!(height(&[]), 448);
    assert_eq!(height(&[&packs[0]]), 64);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn structure_templates_read_archive_generations_without_extraction() {
    use std::io::Write;
    use {
        horizon_core::nbt::{Limits, NamedTag},
        horizon_world::{
            registry::BlockRegistry,
            worldgen::structure::{StateTransforms, StructureResources},
        },
    };
    let root = std::env::temp_dir().join(format!("horizon-template-source-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let scratch = Scratch(root);
    let archive = scratch.0.join("templates.jar");
    let write_archive = |width| {
        let tag = Tag::compound([
            (
                "size",
                Tag::List(vec![Tag::Int(width), Tag::Int(3), Tag::Int(4)]),
            ),
            (
                "palette",
                Tag::List(vec![Tag::compound([(
                    "Name",
                    Tag::String("minecraft:stone".into()),
                )])]),
            ),
            (
                "blocks",
                Tag::List(vec![Tag::compound([
                    (
                        "pos",
                        Tag::List(vec![Tag::Int(1), Tag::Int(0), Tag::Int(1)]),
                    ),
                    ("state", Tag::Int(0)),
                ])]),
            ),
            ("entities", Tag::List(Vec::new())),
        ]);
        let bytes = horizon_core::nbt::write_named(
            &NamedTag {
                name: "".into(),
                tag,
            },
            Limits::templates(),
        )
        .unwrap();
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gzip.write_all(&bytes).unwrap();
        let temporary = scratch.0.join("replacement.jar");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&temporary).unwrap());
        zip.start_file(
            "data/example/structure/nested/piece.nbt",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(&gzip.finish().unwrap()).unwrap();
        zip.finish().unwrap();
        std::fs::rename(temporary, &archive).unwrap();
    };
    write_archive(2);
    let old = DataPack::from_source("passive".into(), ResourceSource::archive(&archive).unwrap());
    let (before, warnings) = worldgen_overrides(&[&old], |_| true);
    assert!(warnings.is_empty(), "{warnings:?}");
    write_archive(5);
    let new = DataPack::from_source("passive".into(), ResourceSource::archive(&archive).unwrap());
    let (after, warnings) = worldgen_overrides(&[&new], |_| true);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_ne!(
        before, after,
        "a reopened archive invalidates the generator cache"
    );
    let registry = Box::leak(Box::new(
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    Tag::compound([("id", Tag::String("minecraft:air".into()))]),
                    Tag::compound([("id", Tag::String("minecraft:stone".into()))]),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:stone", Tag::Int(1)),
                ]),
            ),
        ]))
        .unwrap(),
    ));
    let manager = |overrides: &WorldgenOverrides| {
        let transforms = StateTransforms::from_json(
            r#"{"rotate":[[0,0,0],[1,1,1]],"mirror":[[0,0],[1,1]],"full_block":[false,true]}"#,
            2,
        )
        .unwrap();
        StructureResources::new(
            registry,
            transforms,
            &scratch.0.join("unpacked-templates"),
            BTreeMap::new(),
            &BTreeMap::new(),
        )
        .with_templates(overrides.templates().clone())
    };
    // Neither generation has read its NBT yet; the old one must still
    // read from the reader retained before the archive was replaced.
    let first = manager(&before).template("example:nested/piece").unwrap();
    let second = manager(&after).template("example:nested/piece").unwrap();
    assert_eq!(first.size, [2, 3, 4]);
    assert_eq!(second.size, [5, 3, 4]);
    let blocks: Vec<_> = second.palettes()[0].blocks().collect();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].pos, [1, 0, 1]);
    assert_eq!(blocks[0].state.0, 1);
    assert!(!scratch.0.join("data").exists());
    assert!(!scratch.0.join("unpacked-templates").exists());
}

#[test]
fn folder_metadata_is_required_before_contents_are_discovered() {
    let root = std::env::temp_dir().join(format!("horizon-folder-metadata-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for (name, metadata) in [
        ("broken", Some("{")),
        ("root_empty", Some("{}")),
        ("root_array", Some("[]")),
        ("pack_empty", Some(r#"{"pack":{}}"#)),
        ("pack_string", Some(r#"{"pack":"bad"}"#)),
        ("missing", None),
        (
            "full",
            Some(
                r#"{"pack":{"description":"full","pack_format":129,"min_format":[129,0],"max_format":[129,0]}}"#,
            ),
        ),
        (
            "description",
            Some(r#"{"pack":{"description":"description only"}}"#),
        ),
        ("numeric", Some(r#"{"pack":{"description":42}}"#)),
        ("null", Some(r#"{"pack":{"description":null}}"#)),
        ("bom", Some("\u{feff}{\"pack\":{\"description\":\"BOM\"}}")),
        (
            "comment",
            Some("{\"pack\":{\"description\":\"comment\"}}\n// trailing"),
        ),
    ] {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("data/h146/function")).unwrap();
        std::fs::write(
            dir.join(format!("data/h146/function/{name}.mcfunction")),
            "scoreboard players set admitted h146 1\n",
        )
        .unwrap();
        if let Some(metadata) = metadata {
            std::fs::write(dir.join("pack.mcmeta"), metadata).unwrap();
        }
    }
    let packs = discover_folder(&root);
    assert_eq!(
        packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["file/bom", "file/comment", "file/description", "file/full"]
    );
    let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
    assert_eq!(
        store
            .functions
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["h146:bom", "h146:comment", "h146:description", "h146:full"]
    );
    // Builtin and feature construction still have their independent paths.
    let resources = root.join("resources");
    let feature = resources.join("data/minecraft/datapacks/feature");
    std::fs::create_dir_all(&feature).unwrap();
    std::fs::write(
        feature.join("pack.mcmeta"),
        r#"{"pack":{"description":"feature"}}"#,
    )
    .unwrap();
    assert_eq!(
        feature_packs(&resources)
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["feature"]
    );
    assert_eq!(DataPack::builtin(&resources).id, "vanilla");
    std::fs::remove_dir_all(root).unwrap();
}

/// A description the Component codec rejects drops the pack before its
/// functions load, in a folder, a zip, and the feature-pack source;
/// valid rich descriptions still load.
#[test]
fn a_pack_whose_description_fails_the_component_codec_is_dropped() {
    let root =
        std::env::temp_dir().join(format!("horizon-rich-description-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cases: &[(&str, &str, bool)] = &[
        ("empty_object", "{}", false),
        ("empty_list", "[]", false),
        ("number", "42", false),
        ("bool", "true", false),
        ("bad_text", r#"{"text":42}"#, false),
        ("numeric_flag", r#"{"text":"x","bold":1}"#, false),
        ("bad_color", r#"{"text":"x","color":"notacolor"}"#, false),
        ("nested_bad", r#"["ok",{}]"#, false),
        ("bad_arg", r#"{"translate":"k","with":[{}]}"#, false),
        ("plain", r#""plain""#, true),
        ("styled", r#"{"text":"x","bold":true}"#, true),
        ("list", r#"["a",{"text":"b"}]"#, true),
        ("args", r#"{"translate":"k","with":[1,true,"s"]}"#, true),
        ("extra", r#"{"text":"x","extra":[{"text":"y"}]}"#, true),
    ];
    for (name, description, _) in cases {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("data/rich/function")).unwrap();
        std::fs::write(
            dir.join(format!("data/rich/function/{name}.mcfunction")),
            "say hi\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("pack.mcmeta"),
            format!(r#"{{"pack":{{"description":{description}}}}}"#),
        )
        .unwrap();
    }
    let packs = discover_folder(&root);
    let mut admitted: Vec<&str> = cases
        .iter()
        .filter(|(_, _, ok)| *ok)
        .map(|(name, _, _)| *name)
        .collect();
    admitted.sort_unstable();
    assert_eq!(
        packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        admitted
            .iter()
            .map(|name| format!("file/{name}"))
            .collect::<Vec<_>>()
    );
    let store = DataStore::load(&packs.iter().collect::<Vec<_>>());
    assert_eq!(
        store
            .functions
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        admitted
            .iter()
            .map(|name| format!("rich:{name}"))
            .collect::<Vec<_>>()
    );
    // The feature-pack source applies the same gate.
    let resources = root.join("resources");
    for (name, description) in [("good", r#""feature""#), ("bad", "{}")] {
        let feature = resources.join(format!("data/minecraft/datapacks/{name}"));
        std::fs::create_dir_all(&feature).unwrap();
        std::fs::write(
            feature.join("pack.mcmeta"),
            format!(r#"{{"pack":{{"description":{description}}}}}"#),
        )
        .unwrap();
    }
    assert_eq!(
        feature_packs(&resources)
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["good"]
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn data_map_files_are_content_files_keyed_by_map_namespace_and_registry() {
    assert_eq!(
        content_id("data/mymod/data_maps/item/fuel.json").as_deref(),
        Some("data_maps/mymod:item/fuel")
    );
    assert_eq!(content_id("data/mymod/data_maps/item/fuel.txt"), None);
}

#[test]
fn a_pack_that_cannot_be_copied_is_reported() {
    let root = std::env::temp_dir().join(format!("hz-datapack-copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let pack = root.join("pack");
    std::fs::create_dir_all(pack.join("data")).unwrap();
    std::fs::write(pack.join("pack.mcmeta"), "{}").unwrap();
    std::fs::write(pack.join("data/functions.mcfunction"), "").unwrap();
    // A file where the pack's folder goes: every copy under it fails.
    let blocked = root.join("blocked");
    std::fs::write(&blocked, "").unwrap();
    let validator = crate::packs::DirectoryValidator::default();
    let failed = crate::packs::import_dropped(std::slice::from_ref(&pack), &blocked, &validator);
    assert!(failed.copied && failed.copy_failed);
    let dir = root.join("packs");
    let copied = crate::packs::import_dropped(&[pack], &dir, &validator);
    assert!(copied.copied && !copied.copy_failed && copied.rejected.is_empty());
    assert!(dir.join("pack/pack.mcmeta").is_file());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_game_folder_s_new_world_packs_go_into_new_worlds_only() {
    let root = std::env::temp_dir().join(format!("hz-new-world-packs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (game, world, old) = (root.join("game"), root.join("new"), root.join("old"));
    assert!(seed_create_world(&game).is_none());
    assert_eq!(install_new_world_packs(&game, &world), Ok(()));
    assert!(!world.join("datapacks").exists());
    for pack in ["void", "islands"] {
        let dir = game.join(NEW_WORLD_PACKS).join(pack);
        std::fs::create_dir_all(dir.join("data/v/function")).unwrap();
        std::fs::write(dir.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#).unwrap();
        std::fs::write(dir.join("data/v/function/a.mcfunction"), "say a").unwrap();
    }
    let (temp, ids) = seed_create_world(&game).unwrap();
    assert_eq!(ids, ["file/islands", "file/void"]);
    assert!(temp.join("void/data/v/function/a.mcfunction").is_file());
    let _ = std::fs::remove_dir_all(&temp);
    install_new_world_packs(&game, &world).unwrap();
    let ids: Vec<String> = discover(&world).into_iter().map(|p| p.id).collect();
    assert_eq!(ids, ["file/islands", "file/void"]);
    // A world that exists already keeps the packs it has.
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("level.dat"), "").unwrap();
    install_new_world_packs(&game, &old).unwrap();
    assert!(discover(&old).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

/// A folder of packs is copied with a new world, and a Realm's is uploaded.
#[cfg(unix)]
#[test]
fn a_link_that_is_not_allowed_is_not_copied_with_the_packs() {
    use crate::packs::DirectoryValidator;
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let (packs, outside) = (root.path().join("packs"), root.path().join("outside"));
    for dir in [&packs.join("good/data"), &packs.join("bad"), &outside] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for pack in ["good", "bad"] {
        std::fs::write(packs.join(pack).join("pack.mcmeta"), "{}").unwrap();
    }
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    symlink(outside.join("secret.txt"), packs.join("bad/leaked.txt")).unwrap();
    symlink("..", packs.join("bad/loop")).unwrap();
    symlink(&outside, packs.join("elsewhere")).unwrap();
    symlink(outside.join("secret.txt"), packs.join("notes.txt")).unwrap();
    let names = |dir: &Path| {
        let entries = std::fs::read_dir(dir).unwrap();
        let mut names: Vec<_> = entries.map(|e| e.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let copied = |to: &str, validator: &DirectoryValidator| {
        let to = root.path().join(to);
        copy_packs_with(&packs, &to, validator).map(|()| to)
    };
    let none = DirectoryValidator::default();
    let world = copied("none", &none).unwrap();
    assert_eq!(names(&world), ["good"]);
    assert_eq!(names(&world.join("good")), ["data", "pack.mcmeta"]);
    // Allowed links are followed, but not in circles.
    let list = root.path().join(crate::packs::ALLOWED_SYMLINKS_CONFIG_NAME);
    std::fs::write(&list, format!("{}\n", outside.display())).unwrap();
    let world = copied("allowed", &DirectoryValidator::parse(&list)).unwrap();
    assert_eq!(names(&world), ["elsewhere", "good", "notes.txt"]);
    assert!(world.join("elsewhere/secret.txt").is_file());
    assert!(!world.join("elsewhere").is_symlink());
    std::fs::write(&list, format!("{}\n..\n", outside.display())).unwrap();
    let circle = copied("circle", &DirectoryValidator::parse(&list)).unwrap_err();
    assert!(circle.contains("a link to a folder it is in"), "{circle}");
    // A world's own `datapacks` that leads elsewhere is not written through.
    symlink(&outside, root.path().join("linked")).unwrap();
    assert!(copied("linked", &none).is_err());
    assert_eq!(names(&outside), ["secret.txt"]);
    // Nor read through when that world is recreated.
    std::fs::create_dir_all(root.path().join("saved")).unwrap();
    symlink(&packs, root.path().join("saved/datapacks")).unwrap();
    assert_eq!(for_recreate(&root.path().join("saved"), None).0, None);
    // Nor through a link deeper in the world.
    for (world, at) in [("folder", "good"), ("file", "good/pack.mcmeta")] {
        let at = root.path().join(world).join(at);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        symlink(outside.join("made"), &at).unwrap();
        assert!(copied(world, &none).is_err());
    }
    assert_eq!(names(&outside), ["secret.txt"]);
    // An allowed link that leads nowhere is left out, as in the pack list, and the rest copied.
    symlink("../outside/gone", packs.join("relative")).unwrap();
    std::fs::write(&list, "../outside\n").unwrap();
    let world = copied("relative", &DirectoryValidator::parse(&list)).unwrap();
    assert_eq!(names(&world), ["good"]);
    // Behind an allowed link, too, every link has to be allowed: in its folder, and when it
    // leads to another link.
    let (shared, chain) = (root.path().join("shared"), root.path().join("shared-chain"));
    for (pack, target) in [("inner", &shared), ("chained", &chain)] {
        std::fs::create_dir_all(shared.join("deeper")).unwrap();
        std::fs::create_dir_all(packs.join(pack)).unwrap();
        symlink(target, packs.join(pack).join("data")).unwrap();
    }
    symlink(&outside, &chain).unwrap();
    std::fs::write(&list, format!("{}\n", shared.display())).unwrap();
    let validator = DirectoryValidator::parse(&list);
    std::fs::remove_file(packs.join("relative")).unwrap();
    let world = copied("clean", &validator).unwrap();
    assert_eq!(names(&world), ["good", "inner"]);
    symlink(outside.join("secret.txt"), shared.join("deeper/leaked")).unwrap();
    let world = copied("behind", &validator).unwrap();
    assert_eq!(names(&world), ["good"]);
    std::fs::remove_file(shared.join("deeper/leaked")).unwrap();
    // A circle behind one ends the check, and the copy refuses it.
    symlink(&shared, shared.join("deeper/around")).unwrap();
    assert!(copied("around", &validator).is_err());
    std::fs::remove_file(shared.join("deeper/around")).unwrap();
    // Nor into a folder that the copy itself is in.
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("packs");
    std::fs::create_dir(&packs).unwrap();
    symlink(root.path(), packs.join("around")).unwrap();
    let list = root.path().join(crate::packs::ALLOWED_SYMLINKS_CONFIG_NAME);
    std::fs::write(&list, root.path().display().to_string()).unwrap();
    let validator = DirectoryValidator::parse(&list);
    assert!(copy_packs_with(&packs, &root.path().join("world"), &validator).is_err());
}
/// Two packs with an allowed link to one folder both come with a new world and a recreated one.
#[cfg(unix)]
#[test]
fn packs_that_share_an_allowed_folder_both_go_into_a_new_world() {
    use crate::packs::DirectoryValidator;
    let root = tempfile::tempdir().unwrap();
    let (game, shared) = (root.path().join("game"), root.path().join("shared"));
    std::fs::create_dir_all(shared.join("v/function")).unwrap();
    std::fs::write(shared.join("v/function/a.mcfunction"), "say a").unwrap();
    let packs = game.join(NEW_WORLD_PACKS);
    for pack in ["islands", "void"] {
        std::fs::create_dir_all(packs.join(pack)).unwrap();
        let meta = r#"{"pack":{"description":""}}"#;
        std::fs::write(packs.join(pack).join("pack.mcmeta"), meta).unwrap();
        std::os::unix::fs::symlink(&shared, packs.join(pack).join("data")).unwrap();
    }
    let list = root.path().join(crate::packs::ALLOWED_SYMLINKS_CONFIG_NAME);
    std::fs::write(&list, shared.display().to_string()).unwrap();
    let validator = DirectoryValidator::parse(&list);
    let both = ["file/islands", "file/void"];
    let whole = |dir: &Path| {
        let file = |pack: &str| dir.join(pack).join("data/v/function/a.mcfunction");
        assert!(file("islands").is_file() && file("void").is_file());
    };
    // Create World: its folder and selection, then the world itself.
    let (temp, ids) = seed_create_world_with(&game, &validator).unwrap();
    assert_eq!(ids, both);
    let world = root.path().join("world");
    install(&temp, &world).unwrap();
    std::fs::remove_dir_all(&temp).unwrap();
    whole(&world.join("datapacks"));
    let found: Vec<String> = discover(&world).into_iter().map(|p| p.id).collect();
    assert_eq!(found, both);
    // Re-Create, from a world that holds the links themselves.
    let saved = root.path().join("saved");
    std::fs::create_dir(&saved).unwrap();
    std::fs::rename(&packs, saved.join("datapacks")).unwrap();
    let (temp, selected) = for_recreate_with(&saved, None, &validator);
    let temp = temp.unwrap();
    whole(&temp);
    std::fs::remove_dir_all(&temp).unwrap();
    assert!(
        both.iter().all(|id| selected.iter().any(|s| s == id)),
        "{selected:?}"
    );
    // One pack still visits a folder once only.
    let twice = saved.join("datapacks/void/again");
    std::os::unix::fs::symlink(&shared, twice).unwrap();
    assert!(
        copy_packs_with(
            &saved.join("datapacks"),
            &root.path().join("twice"),
            &validator
        )
        .is_err()
    );
}
/// A pack without its files must stop the world from being made; a refused one must not.
#[cfg(unix)]
#[test]
fn a_pack_that_cannot_be_read_stops_the_copy() {
    use crate::packs::DirectoryValidator;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let (packs, outside) = (root.path().join("packs"), root.path().join("outside"));
    let data = packs.join("selected/data");
    for dir in [&data, &packs.join("refused"), &outside] {
        std::fs::create_dir_all(dir).unwrap();
    }
    symlink(&outside, packs.join("refused/data")).unwrap();
    let copied = |to: &str, validator: &DirectoryValidator| {
        let to = root.path().join(to);
        copy_packs_with(&packs, &to, validator).map(|()| to)
    };
    let none = DirectoryValidator::default();
    let world = copied("refused", &none).unwrap();
    assert!(world.join("selected/data").is_dir());
    assert!(!world.join("refused").exists());
    let mode = |mode| std::fs::set_permissions(&data, PermissionsExt::from_mode(mode)).unwrap();
    mode(0o000);
    // Root reads it all the same.
    let unreadable = std::fs::read_dir(&data).is_err();
    let result = copied("unreadable", &none);
    mode(0o755);
    assert_eq!(result.is_err(), unreadable, "{result:?}");
    // Neither does a pack go missing for an allowed link in it that can't be followed.
    let list = root.path().join(crate::packs::ALLOWED_SYMLINKS_CONFIG_NAME);
    for target in ["gone", "link"] {
        std::fs::write(&list, target).unwrap();
        symlink(target, data.join("link")).unwrap();
        let result = copied(target, &DirectoryValidator::parse(&list));
        assert!(result.is_err_and(|e| e.contains("selected")), "{target}");
        std::fs::remove_file(data.join("link")).unwrap();
    }
}

#[test]
fn initial_selection_saves_only_available_packs_as_disabled() {
    let dir = std::env::temp_dir().join(format!("hz-datapack-initial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for pack in ["z", "a"] {
        let path = dir.join("datapacks").join(pack);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
    }
    let packs = discover(&dir);
    let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // server.properties' blank initial-disabled-packs splits into one empty id.
    let selection = initial_pack_selection(None, &packs, &ids(&["vanilla"]), &ids(&["", "file/z"]));
    assert_eq!(selection.enabled, ["vanilla", "file/a"]);
    assert_eq!(selection.disabled, ["file/z"]);
    let selection = initial_pack_selection(
        None,
        &packs,
        &ids(&["file/z"]),
        &ids(&["vanilla", "missing"]),
    );
    assert_eq!(selection.enabled, ["file/z", "file/a"]);
    assert_eq!(selection.disabled, ["vanilla"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The selection in a vanilla-saved level.dat's `DataPacks` (parsed by
/// `save::data_pack_selection`): `enabled_ids` follows it, and the legacy
/// `datapacks.json`, once written, stands for it instead.
#[test]
fn a_saved_level_dat_selection_selects_its_packs() {
    let dir = std::env::temp_dir().join(format!("hz-datapack-level-dat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for pack in ["new", "off", "on"] {
        let path = dir.join("datapacks").join(pack);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("pack.mcmeta"),
            r#"{"pack":{"description":"fixture"}}"#,
        )
        .unwrap();
    }
    let packs = discover(&dir);
    // The selection a vanilla-saved level.dat holds (`save::data_pack_selection`
    // parses it): the enabled pack, then the one neither list names; the
    // disabled one stays off, the missing one is skipped.
    let saved: Selection = (
        ["vanilla", "file/on", "file/gone"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        ["file/off", "trade_rebalance"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    );
    assert_eq!(
        enabled_ids(Some(&saved), &packs, &[]),
        ["file/on", "file/new"]
    );
    // Horizon's own selection file, once written, is the selection.
    std::fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/off"],"disabled":["file/on","file/new"]}"#,
    )
    .unwrap();
    assert_eq!(
        enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]),
        ["file/off"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}
