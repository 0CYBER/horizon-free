use std::sync::Arc;

/// A world pack's recipe parses in `/recipe` after the registries are
/// rebuilt at world open (`load_world_state`'s build, with the
/// advancement tree reset for its prefetch), as 26.4 resolves ids at
/// parse; an unknown id does not.
#[test]
#[ignore = "daily"]
fn a_world_packs_recipe_parses_after_a_registry_rebuild() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );

    let dir =
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("pack-recipe-ids");
    let _ = std::fs::remove_dir_all(&dir);
    let pack = dir.join("datapacks/model");
    let recipes = pack.join("data/example/recipe");
    let advancements = pack.join("data/example/advancement");
    std::fs::create_dir_all(&recipes).unwrap();
    std::fs::create_dir_all(&advancements).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"test","pack_format":121}}"#,
    )
    .unwrap();
    std::fs::write(
        recipes.join("hot_iron.json"),
        r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:coal"], "result":{"id":"minecraft:emerald","count":1}}"#,
    )
    .unwrap();
    std::fs::write(
        advancements.join("custom.json"),
        r#"{"criteria":{"worn":{"trigger":"minecraft:item_durability_changed"}},"requirements":[["worn"]]}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/model"],"disabled":[]}"#,
    )
    .unwrap();
    game.world_root = dir;
    let stack = game.reload_datapacks(false, &[]).unwrap();
    (game.world_tables, game.health_resources, _) =
        game.stage_world_tables(&stack, false, &root).unwrap();
    game.advancement_tree();
    game.sync_advancement_registries();
    game.level.allow_commands = Some(true);
    game.build_registries();
    // World open resets the tree for its prefetch before the second
    // build (`load_world_state`): neither id set may be lost.
    game.adv.tree = Arc::new(horizon_client::advancements::Tree::default());
    game.build_registries();

    let reg = &game.ui.registries;
    assert!(
        reg.recipes.contains(&"example:hot_iron".to_owned()),
        "the pack's recipe survives the rebuild"
    );
    assert!(
        reg.advancements.contains(&"example:custom".to_owned()),
        "the pack's advancement survives the rebuild"
    );
    let parse = |input: &str| {
        horizon_client::command::vanilla::dispatcher()
            .parse(input, reg)
            .executable()
            .map(|_| ())
            .map_err(|e| format!("{e:?}"))
    };
    assert_eq!(parse("recipe give @s example:hot_iron"), Ok(()));
    assert!(parse("recipe give @s example:missing").is_err());
    assert_eq!(parse("advancement grant @s only example:custom"), Ok(()));
    assert!(parse("advancement grant @s only example:missing").is_err());
}
