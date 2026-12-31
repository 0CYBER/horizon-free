/// A world pack's damage type is a `/damage` type once the world opens,
/// beside vanilla's, and the registry keeps vanilla's tags.
#[test]
#[ignore = "daily"]
fn a_world_packs_damage_type_parses_in_damage() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );

    let dir =
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("damage-type-ids");
    let pack = dir.join("datapacks/model");
    let types = pack.join("data/example/damage_type");
    std::fs::create_dir_all(&types).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"test","pack_format":121}}"#,
    )
    .unwrap();
    std::fs::write(
        types.join("test.json"),
        r#"{"message_id":"example.test","scaling":"never","exhaustion":0.0}"#,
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
    game.level.allow_commands = Some(true);
    game.build_registries();

    let reg = &game.ui.registries;
    assert!(
        reg.damage_types.contains(&"example:test".to_owned()),
        "the damage catalog holds the pack's type"
    );
    let parse = |input: &str| {
        horizon_client::command::vanilla::dispatcher()
            .parse(input, reg)
            .executable()
            .map(|_| ())
            .map_err(|e| format!("{e:?}"))
    };
    assert_eq!(parse("damage @s 1 example:test"), Ok(()));
    assert_eq!(parse("damage @s 1 minecraft:magic"), Ok(()));
    assert!(parse("damage @s 1 example:missing").is_err());
    assert!(
        reg.tags("minecraft:damage_type")
            .contains(&"minecraft:is_fire".to_owned()),
        "vanilla's damage type tags stay"
    );
}
