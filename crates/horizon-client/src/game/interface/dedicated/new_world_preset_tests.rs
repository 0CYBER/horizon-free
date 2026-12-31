use crate::game::native_machines::tests::server_game;

/// The preset a new dedicated world is saved with, for a pack preset and for a vanilla one.
fn saved(level_type: &str) -> Option<String> {
    let root = std::env::temp_dir().join(format!(
        "hz-dedicated-preset-name-{}-{}",
        std::process::id(),
        level_type.replace(':', "-")
    ));
    let _ = std::fs::remove_dir_all(&root);
    let write = |rel: &str, text: &str| {
        let path = root.join("datapacks/fixture").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "pack.mcmeta",
        r#"{"pack":{"description":"fixture","min_format":107,"max_format":107}}"#,
    );
    write(
        "data/fixture/worldgen/world_preset/islands.json",
        r#"{"dimensions":{"minecraft:overworld":{"type":"minecraft:overworld","generator":{"type":"minecraft:noise","settings":"minecraft:overworld","biome_source":{"type":"minecraft:fixed","biome":"minecraft:plains"}}}}}"#,
    );
    let mut resources = None;
    let game = server_game(&mut resources);
    let file = root.join("server.properties");
    std::fs::write(&file, format!("level-type={level_type}\n")).unwrap();
    let props =
        super::ServerProperties::from_file(&file, &mut super::SystemEntropy::default()).unwrap();
    game.write_world_gen(&root, &props, false, false).unwrap();
    let (preset, _) = horizon_client::save::read_saved_preset(&root).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    preset
}

#[test]
#[ignore = "daily"]
fn a_new_dedicated_world_remembers_a_packs_preset_by_name() {
    assert_eq!(saved("fixture:islands").as_deref(), Some("fixture:islands"));
    assert_eq!(saved("minecraft:normal"), None);
}
