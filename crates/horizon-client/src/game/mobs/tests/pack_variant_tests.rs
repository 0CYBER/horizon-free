//! #20849: a world data pack's mob variants spawn. `RegistryDataLoader` loads the
//! variant registries from the world's packs (a new entry joins, the same id in a
//! higher pack replaces the game's), and `VariantUtils.selectVariantToSpawn` picks
//! among all their entries by `spawn_conditions` priority.
use crate::game::game_tests::tests::server_game;
use horizon_client::mobs::{Species, finalize};

#[test]
#[ignore = "daily"]
fn a_world_packs_variants_spawn_and_replace_the_games() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    // The biome at the summon spot, for the pack's biome tag below.
    let biome = game
        .biome_name_at_block([4, 100, 8])
        .expect("the fixture chunk's biome");
    let dir = std::env::temp_dir().join(format!("horizon-pack-variants-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("datapacks/variants/data");
    std::fs::create_dir_all(data.join("mypack/wolf_variant")).unwrap();
    std::fs::create_dir_all(data.join("minecraft/pig_variant")).unwrap();
    std::fs::create_dir_all(data.join("mypack/tags/worldgen/biome")).unwrap();
    // The pack's biome tag: the summon spot's biome, and no other.
    std::fs::write(
        data.join("mypack/tags/worldgen/biome/test.json"),
        format!(r#"{{"values":["{biome}"]}}"#),
    )
    .unwrap();
    std::fs::write(
        dir.join("datapacks/variants/pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    // A new wolf variant above every biome's, in the pack's biome tag's biomes.
    std::fs::write(
        data.join("mypack/wolf_variant/ghost.json"),
        r##"{"assets":{"wild":"mypack:entity/wolf/ghost","tame":"mypack:entity/wolf/ghost_tame","angry":"mypack:entity/wolf/ghost_angry"},"spawn_conditions":[{"priority":100,"condition":{"type":"minecraft:biome","biomes":["#mypack:test"]}}]}"##,
    )
    .unwrap();
    // The game's cold pig, now in every biome.
    std::fs::write(
        data.join("minecraft/pig_variant/cold.json"),
        r#"{"asset_id":"minecraft:entity/pig/pig_cold","model":"cold","spawn_conditions":[{"priority":100}]}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/variants"],"disabled":[]}"#,
    )
    .unwrap();
    game.world_root = dir.clone();
    let root = game.options.resources.clone();
    let stack = crate::game::functions::pack_stack(
        &game.world_root,
        &root,
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
        &Default::default(),
        false,
        &[],
        &[],
    );
    game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
    let _ = std::fs::remove_dir_all(&dir);

    // The natural spawner's level reads the same world biome tags as a
    // summon's finalization: the pack's tag holds the spot's biome.
    {
        use horizon_client::mobs::finalize::FinalizeLevel;
        let level = game.natural_level();
        let pass = crate::game::natural_spawning::PassLevel::new(&level);
        assert!(pass.biome_tag("mypack:test", [4, 100, 8]));
        assert!(!pass.biome_tag("mypack:absent", [4, 100, 8]));
    }

    for (kind, species, expected) in [
        ("wolf", Species::Wolf, "mypack:ghost"),
        ("pig", Species::Pig, "cold"),
    ] {
        for _ in 0..4 {
            assert!(game.run_command(&format!("summon {kind} 4 100 8")));
            let mob = game.mobs.last().expect("summoned");
            assert_eq!(mob.species(), species);
            assert_eq!(finalize::variant_name(species, mob.extra.variant), expected);
        }
    }
    // The save keeps the pack's id, and a summon names it.
    assert!(
        game.run_command(r#"execute if entity @e[type=wolf,nbt={variant:"mypack:ghost"}]"#),
        "the saved variant is the pack's id"
    );
    assert!(game.run_command("kill @e[type=wolf]"));
    assert!(game.run_command(r#"summon wolf 4 100 8 {variant:"mypack:ghost"}"#));
    let wolf = game.mobs.last().unwrap();
    assert_eq!(
        finalize::variant_name(Species::Wolf, wolf.extra.variant),
        "mypack:ghost"
    );
}

/// A `/reload` whose later validation refuses it must leave the live variant
/// registries on the old biome tags: staging refreshes nothing, and only the
/// successful install publishes the reloaded tags.
#[test]
#[ignore = "daily"]
fn a_reload_that_never_installs_keeps_the_old_biome_tags() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    let biome = game
        .biome_name_at_block([4, 100, 8])
        .expect("the fixture chunk's biome");
    let other = if biome == "minecraft:plains" {
        "minecraft:desert"
    } else {
        "minecraft:plains"
    };
    let dir =
        std::env::temp_dir().join(format!("horizon-reload-biome-tags-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("datapacks/variants/data");
    std::fs::create_dir_all(data.join("mypack/tags/worldgen/biome")).unwrap();
    let tag = data.join("mypack/tags/worldgen/biome/test.json");
    std::fs::write(&tag, format!(r#"{{"values":["{biome}"]}}"#)).unwrap();
    std::fs::write(
        dir.join("datapacks/variants/pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/variants"],"disabled":[]}"#,
    )
    .unwrap();
    game.world_root = dir.clone();
    let root = game.options.resources.clone();
    let stack = crate::game::functions::pack_stack(
        &game.world_root,
        &root,
        &horizon_assets::resource_source::ResourceSource::directory(root.clone()),
        &Default::default(),
        false,
        &[],
        &[],
    );
    game.world_tables = game.stage_world_tables(&stack, false, &root).unwrap().0;
    let registries = game
        .world_tables
        .as_ref()
        .expect("the opened world's tables")
        .spawn_registries
        .clone();
    assert_eq!(registries.biome_has("mypack:test", &biome), Some(true));
    assert_eq!(registries.biome_has("mypack:test", other), Some(false));
    // The pack now tags the other biome instead.
    std::fs::write(&tag, format!(r#"{{"values":["{other}"]}}"#)).unwrap();
    // Prepare the reload and drop it uninstalled, as a reload refused by a
    // later validation step is: the live tags stay the old ones.
    let prepared = game.prepare_world_reload(&stack, &root).unwrap();
    assert_eq!(registries.biome_has("mypack:test", &biome), Some(true));
    assert_eq!(registries.biome_has("mypack:test", other), Some(false));
    drop(prepared);
    assert_eq!(registries.biome_has("mypack:test", &biome), Some(true));
    assert_eq!(registries.biome_has("mypack:test", other), Some(false));
    // Installing the prepared reload is what refreshes them.
    let prepared = game.prepare_world_reload(&stack, &root).unwrap();
    game.install_world_tables(prepared);
    assert_eq!(registries.biome_has("mypack:test", &biome), Some(false));
    assert_eq!(registries.biome_has("mypack:test", other), Some(true));
    let _ = std::fs::remove_dir_all(&dir);
}
