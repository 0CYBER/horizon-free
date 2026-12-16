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
    let dir = std::env::temp_dir().join(format!("horizon-pack-variants-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("datapacks/variants/data");
    std::fs::create_dir_all(data.join("mypack/wolf_variant")).unwrap();
    std::fs::create_dir_all(data.join("minecraft/pig_variant")).unwrap();
    std::fs::write(
        dir.join("datapacks/variants/pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    // A new wolf variant above every biome's.
    std::fs::write(
        data.join("mypack/wolf_variant/ghost.json"),
        r#"{"assets":{"wild":"mypack:entity/wolf/ghost","tame":"mypack:entity/wolf/ghost_tame","angry":"mypack:entity/wolf/ghost_angry"},"spawn_conditions":[{"priority":100}]}"#,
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
