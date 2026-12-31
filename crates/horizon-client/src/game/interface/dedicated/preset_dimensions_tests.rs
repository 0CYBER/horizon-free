use super::preset_dimensions;
use horizon_core::nbt::Tag;

fn at<'a>(tag: &'a Tag, path: &[&str]) -> Option<&'a Tag> {
    path.iter().try_fold(tag, |tag, key| tag.get(key))
}

fn first(tag: &Tag) -> Option<&Tag> {
    match tag {
        Tag::List(entries) => entries.first(),
        _ => None,
    }
}

#[test]
fn a_dedicated_presets_null_survives_reopen_but_an_editor_can_replace_it() {
    use horizon_client::save;
    let dimensions = preset_dimensions(
        r#"{"dimensions":{"overworld":{
        "type":"overworld","generator":{"type":"test:floor","config":null,"label":""}
    }}}"#,
    )
    .unwrap();
    let world = tempfile::tempdir().unwrap();
    save::write_world_gen_settings_with(
        world.path(),
        42,
        Default::default(),
        None,
        None,
        Some(dimensions),
    )
    .unwrap();
    let (_, mut dimensions) = save::read_saved_preset(world.path()).unwrap();
    let stem = dimensions.get_mut("minecraft:overworld").unwrap();
    assert_eq!(
        save::saved_stem_json(stem)["generator"],
        serde_json::json!({
            "type": "test:floor", "config": null, "label": ""
        })
    );
    *stem
        .get_mut("generator")
        .unwrap()
        .get_mut("config")
        .unwrap() = Tag::Int(17);
    assert_eq!(save::saved_stem_json(stem)["generator"]["config"], 17);
}

/// Shorthand ids `Identifier.CODEC` accepts in a preset (a bare path is
/// `minecraft:`'s) come out of `LevelStem.CODEC` qualified, in the
/// biome source as much as in the flat settings.
#[test]
fn shorthand_biome_source_and_structure_ids_are_qualified() {
    let dimensions = preset_dimensions(
        r##"{"dimensions":{
            "minecraft:overworld":{"type":"level_stem","generator":{"type":"noise","settings":"overworld","biome_source":{"type":"multi_noise","preset":"nether"}}},
            "minecraft:the_nether":{"type":"level_stem","generator":{"type":"noise","settings":"nether","biome_source":{"type":"fixed","biome":"basalt_deltas"}}},
            "custom:inline":{"type":"level_stem","generator":{"type":"noise","settings":"overworld","biome_source":{"type":"multi_noise","biomes":[{"parameters":{},"biome":"plains"}]}}},
            "custom:checker":{"type":"level_stem","generator":{"type":"noise","settings":"overworld","biome_source":{"type":"checkerboard","biomes":["desert"]}}},
            "flat":{"type":"level_stem","generator":{"type":"flat","settings":{"biome":"plains","layers":[{"block":"stone","height":1}],"structure_overrides":["villages"]}}},
            "flat_single":{"type":"level_stem","generator":{"type":"flat","settings":{"biome":"plains","layers":[{"block":"stone","height":1}],"structure_overrides":"villages"}}},
            "flat_tag":{"type":"level_stem","generator":{"type":"flat","settings":{"biome":"plains","layers":[{"block":"stone","height":1}],"structure_overrides":"#villages"}}}
        }}"##,
    )
    .unwrap();
    let text = |stem: &str, path: &[&str]| {
        at(&dimensions, &[stem, "generator"])
            .and_then(|generator| at(generator, path))
            .cloned()
    };
    let id = |name: &str| Some(Tag::String(format!("minecraft:{name}").as_str().into()));
    assert_eq!(
        text("minecraft:overworld", &["biome_source", "type"]),
        id("multi_noise")
    );
    assert_eq!(
        text("minecraft:overworld", &["biome_source", "preset"]),
        id("nether")
    );
    assert_eq!(
        text("minecraft:the_nether", &["biome_source", "biome"]),
        id("basalt_deltas")
    );
    let inline_path = ["custom:inline", "generator", "biome_source", "biomes"];
    let inline = at(&dimensions, &inline_path)
        .and_then(first)
        .and_then(|entry| entry.get("biome"))
        .cloned();
    assert_eq!(inline, id("plains"));
    let checker_path = ["custom:checker", "generator", "biome_source", "biomes"];
    let checker = at(&dimensions, &checker_path).and_then(first).cloned();
    assert_eq!(checker, id("desert"));
    assert_eq!(text("minecraft:flat", &["settings", "biome"]), id("plains"));
    let flat = ["minecraft:flat", "generator", "settings"];
    let flat_settings = at(&dimensions, &flat);
    let layers = flat_settings
        .and_then(|settings| settings.get("layers"))
        .and_then(first)
        .and_then(|layer| layer.get("block"))
        .cloned();
    assert_eq!(layers, id("stone"));
    let overrides = flat_settings
        .and_then(|settings| settings.get("structure_overrides"))
        .and_then(first)
        .cloned();
    assert_eq!(overrides, id("villages"));
    assert_eq!(
        text(
            "minecraft:flat_single",
            &["settings", "structure_overrides"]
        ),
        id("villages")
    );
    assert_eq!(
        text("minecraft:flat_tag", &["settings", "structure_overrides"]),
        Some(Tag::String("#minecraft:villages".into()))
    );
}

#[test]
fn higher_pack_filter_hides_lower_world_preset() {
    let dir =
        std::env::temp_dir().join(format!("hz-dedicated-preset-filter-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |pack: &str, rel: &str, text: &str| {
        let path = dir.join("datapacks").join(pack).join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("a", "pack.mcmeta", r#"{"pack":{"description":"a"}}"#);
    write(
        "a",
        "data/fixture/worldgen/world_preset/terraces.json",
        r#"{"dimensions":{}}"#,
    );
    write(
        "b",
        "pack.mcmeta",
        r#"{"pack":{"description":"b"},"filter":{"block":[{"namespace":"fixture","path":"worldgen/world_preset/terraces\\.json"}]}}"#,
    );
    let packs = horizon_client::datapack::discover(&dir);
    let selection = vec!["vanilla".into(), "file/a".into(), "file/b".into()];
    let mut bundled = std::collections::BTreeMap::from([(
        "minecraft:normal".to_owned(),
        r#"{"dimensions":{}}"#.to_owned(),
    )]);
    let overrides = super::load_world_presets(&selection, &packs, &mut bundled).unwrap();
    let (preset, _, fallback) = overrides
        .resolve_world_preset(&bundled, "fixture:terraces")
        .unwrap();
    assert_eq!(preset, "minecraft:normal");
    assert!(fallback);
    // A content mod's preset is below the pack even when the pack is below vanilla.
    bundled.insert("fixture:terraces".into(), r#"{"dimensions":{}}"#.into());
    let selection = vec!["file/b".into(), "vanilla".into()];
    super::load_world_presets(&selection, &packs, &mut bundled).unwrap();
    assert_eq!(bundled.keys().collect::<Vec<_>>(), ["minecraft:normal"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn safe_mode_initial_packs_skips_non_vanilla_presets_and_features() {
    let dir = std::env::temp_dir().join(format!(
        "hz-dedicated-preset-safe-mode-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |pack: &str, rel: &str, text: &str| {
        let path = dir.join("datapacks").join(pack).join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "fixture",
        "pack.mcmeta",
        r#"{"pack":{"description":"fixture"},"features":{"enabled":["minecraft:trade_rebalance"]}}"#,
    );
    write(
        "fixture",
        "data/fixture/worldgen/world_preset/terraces.json",
        r#"{"dimensions":{}}"#,
    );
    let packs = horizon_client::datapack::discover(&dir);
    let selection = super::initial_dedicated_packs(&dir, &packs, &["vanilla".into()], &[], true);
    assert_eq!(selection.enabled, ["vanilla"]);
    assert_eq!(selection.disabled, ["file/fixture"]);
    assert_eq!(selection.features, ["minecraft:vanilla"]);
    let mut bundled = std::collections::BTreeMap::from([(
        "minecraft:normal".to_owned(),
        r#"{"dimensions":{}}"#.to_owned(),
    )]);
    let overrides = super::load_world_presets(&selection.enabled, &packs, &mut bundled).unwrap();
    let (preset, _, fallback) = overrides
        .resolve_world_preset(&bundled, "fixture:terraces")
        .unwrap();
    assert_eq!(preset, "minecraft:normal");
    assert!(fallback);
    let _ = std::fs::remove_dir_all(&dir);
}
