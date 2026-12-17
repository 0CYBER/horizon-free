use super::*;

#[test]
fn enabled_packs_override_worldgen_in_order() {
    let dir = std::env::temp_dir().join(format!("hz-datapack-worldgen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |pack: &str, p: &str, t: &str| {
        let path = dir.join("datapacks").join(pack).join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    };
    for pack in ["a", "b", "off"] {
        write(pack, "pack.mcmeta", r#"{"pack":{"description":"fixture"}}"#);
        write(pack, "data/minecraft/worldgen/noise/cave.json", pack);
        write(pack, "data/p/structure/room/a.nbt", pack);
        write(
            pack,
            "data/minecraft/tags/worldgen/biome/is_hill.json",
            "{\"values\":[]}",
        );
    }
    write("a", "data/minecraft/worldgen/biome/new_peaks.json", "{}");
    write("a", "data/minecraft/worldgen/biome/plains.json", "{}");
    write(
        "a",
        "data/minecraft/worldgen/world_preset/normal.json",
        "{}",
    );
    write(
        "b",
        "data/minecraft/dimension_type/overworld.json",
        "{\"min_y\":-64,\"height\":2096}",
    );
    // `b` is enabled first, so `a` (enabled after it) wins.
    std::fs::write(
        dir.join("datapacks.json"),
        "{\"enabled\":[\"file/b\",\"file/a\"],\"disabled\":[\"file/off\"]}",
    )
    .unwrap();
    let packs = discover(&dir);
    let enabled = enabled_ids(legacy_selection(&dir).as_ref(), &packs, &[]);
    assert_eq!(enabled, ["file/b", "file/a"]);
    let enabled: Vec<&DataPack> = enabled
        .iter()
        .map(|id| packs.iter().find(|p| &p.id == id).unwrap())
        .collect();
    let (o, warnings) = worldgen_overrides(&enabled, |b| b == "minecraft:plains");
    assert_eq!(
        o.entries("noises").collect::<Vec<_>>(),
        [("minecraft:cave", "a")]
    );
    assert_eq!(o.templates().len(), 1);
    assert_eq!(o.templates()["p:room/a"].read().unwrap(), b"a");
    assert_eq!(
        o.entries("biomes").collect::<Vec<_>>(),
        [("minecraft:plains", "{}")]
    );
    let tag_packs: Vec<&str> = o.tags("biome_tags").map(|(_, p, _)| p).collect();
    assert_eq!(tag_packs, ["file/b", "file/a"]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("minecraft:new_peaks"));
    assert_eq!(
        o.entries(overrides::WORLD_PRESETS).collect::<Vec<_>>(),
        [("minecraft:normal", "{}")]
    );
    assert_eq!(
        o.level_height("minecraft:overworld").map(|h| h.height),
        Some(2096)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn higher_pack_filter_hides_lower_worldgen_and_dimension_files() {
    let dir = std::env::temp_dir().join(format!(
        "hz-datapack-worldgen-filter-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let write_bytes = |pack: &str, rel: &str, bytes: &[u8]| {
        let path = dir.join("datapacks").join(pack).join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    let write = |pack: &str, rel: &str, text: &str| write_bytes(pack, rel, text.as_bytes());

    write(
        "a_lower",
        "pack.mcmeta",
        r#"{"pack":{"description":"lower"}}"#,
    );
    write(
        "a_lower",
        "data/test/worldgen/noise_settings/hidden.json",
        r#"{"sea_level":100}"#,
    );
    write(
        "a_lower",
        "data/test/worldgen/noise_settings/kept.json",
        r#"{"sea_level":63}"#,
    );
    write(
        "a_lower",
        "data/test/dimension/pocket.json",
        r#"{"type":"test:pocket"}"#,
    );
    write(
        "a_lower",
        "data/test/dimension_type/pocket.json",
        r#"{"min_y":0,"height":64,"logical_height":64}"#,
    );
    write(
        "a_lower",
        "data/test/dimension/kept.json",
        r#"{"type":"minecraft:overworld"}"#,
    );
    write(
        "a_lower",
        "data/test/tags/worldgen/biome/blocked.json",
        r#"{"values":["minecraft:plains"]}"#,
    );
    write(
        "a_lower",
        "data/test/tags/worldgen/biome/stacked.json",
        r#"{"values":["minecraft:plains"]}"#,
    );
    write("a_lower", "data/test/structure/blocked.nbt", "nbt");
    write("a_lower", "data/test/structure/kept.nbt", "nbt");
    write(
        "a_lower",
        "data/test/worldgen/world_preset/blocked.json",
        "{}",
    );
    write("a_lower", "data/test/worldgen/world_preset/kept.json", "{}");
    write_bytes(
        "a_lower",
        "data/test/worldgen/noise/blocked_bad.json",
        &[0xff, 0xfe],
    );
    write_bytes(
        "a_lower",
        "data/test/worldgen/noise/kept_bad.json",
        &[0xff, 0xfe],
    );

    write(
        "b_higher",
        "pack.mcmeta",
        r#"{
            "pack":{"description":"higher"},
            "filter":{"block":[
                {"namespace":"^test$","path":"^worldgen/noise_settings/hidden\\.json$"},
                {"namespace":"^test$","path":"^dimension/pocket\\.json$"},
                {"namespace":"^test$","path":"^dimension_type/pocket\\.json$"},
                {"namespace":"^test$","path":"^tags/worldgen/biome/blocked\\.json$"},
                {"namespace":"^test$","path":"^structure/blocked\\.nbt$"},
                {"namespace":"^test$","path":"^worldgen/world_preset/blocked\\.json$"},
                {"namespace":"^test$","path":"^worldgen/noise/blocked_bad\\.json$"},
                {"namespace":"^modns$","path":"^dimension/mod_hidden\\.json$"}
            ]}
        }"#,
    );
    // The higher pack's own matching file must not be hidden by its own filter.
    write(
        "b_higher",
        "data/test/tags/worldgen/biome/blocked.json",
        r#"{"values":["minecraft:forest"]}"#,
    );
    write(
        "b_higher",
        "data/test/tags/worldgen/biome/stacked.json",
        r#"{"values":["minecraft:desert"]}"#,
    );

    let packs = discover(&dir);
    let refs: Vec<&DataPack> = packs.iter().collect();
    let mods = [
        overrides::ModDimension {
            id: "modns:mod_hidden".into(),
            stem: r#"{"type":"modns:mod_hidden"}"#.into(),
            dimension_type: r#"{"min_y":0,"height":64,"logical_height":64}"#.into(),
            sea_level: None,
        },
        overrides::ModDimension {
            id: "modns:mod_kept".into(),
            stem: r#"{"type":"modns:mod_kept"}"#.into(),
            dimension_type: r#"{"min_y":0,"height":64,"logical_height":64}"#.into(),
            sea_level: None,
        },
    ];

    let (o, warnings) = worldgen_overrides_over(&mods, &refs, |_| true);
    assert_eq!(
        o.entries(overrides::NOISE_SETTINGS).collect::<Vec<_>>(),
        [("test:kept", r#"{"sea_level":63}"#)]
    );
    assert_eq!(
        o.entries(overrides::DIMENSIONS)
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        ["modns:mod_kept", "test:kept"]
    );
    assert_eq!(
        o.entries(overrides::DIMENSION_TYPES)
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        ["modns:mod_hidden", "modns:mod_kept"]
    );
    assert_eq!(
        o.templates().keys().map(String::as_str).collect::<Vec<_>>(),
        ["test:kept"]
    );
    // `blocked` has only the higher pack's entry; `stacked` keeps both in pack order.
    let biome_tags: Vec<(&str, &str)> = o
        .tags("biome_tags")
        .map(|(id, pack, _)| (id, pack))
        .collect();
    assert_eq!(
        biome_tags,
        [
            ("test:stacked", "file/a_lower"),
            ("test:blocked", "file/b_higher"),
            ("test:stacked", "file/b_higher"),
        ]
    );
    // Warnings are emitted only for files that survived filtering.
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("kept_bad.json: unreadable")),
        "{warnings:?}"
    );
    assert_eq!(
        o.entries(overrides::WORLD_PRESETS).collect::<Vec<_>>(),
        [("test:kept", "{}")]
    );
    assert!(
        !warnings.iter().any(|w| w.contains("blocked_bad.json")),
        "{warnings:?}"
    );
    // `dimension_stems` respects the same filter view.
    assert_eq!(
        dimension_stems(&refs)
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["test:kept"]
    );

    let _ = std::fs::remove_dir_all(&dir);
}
