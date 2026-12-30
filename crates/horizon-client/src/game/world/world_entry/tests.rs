use super::*;
use horizon_assets::resource_source::{ResourceRoot, ResourceSource};

#[test]
#[ignore = "daily"]
fn content_only_data_applies_on_initial_open_and_reload() {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    assert!(
        root.join("movement-properties.nbt").exists(),
        "prepared resources missing at {}",
        root.display()
    );

    let scratch = std::env::temp_dir().join(format!(
        "horizon-world-providers-staging-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&scratch);
    let content_dir = scratch.join("content");
    let world_root = scratch.join("world");
    let override_dir = content_dir.join("data/minecraft/context_int_provider/cooking");
    std::fs::create_dir_all(&override_dir).unwrap();
    std::fs::create_dir_all(&world_root).unwrap();
    std::fs::write(override_dir.join("time_coal.json"), "640").unwrap();
    let paintings_dir = content_dir.join("data/mymod/painting_variant");
    std::fs::create_dir_all(&paintings_dir).unwrap();
    std::fs::write(
        paintings_dir.join("tall.json"),
        r#"{"asset_id":"mymod:tall","width":1,"height":2}"#,
    )
    .unwrap();

    let content_source = ResourceSource::directory(content_dir);
    let resource_root = ResourceRoot::directory(root.clone()).with_data(
        ResourceSource::directory(root.clone()),
        content_source.clone(),
    );

    let settings = Settings::default();
    let loaded = load_resources(
        resource_root,
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = loaded.resources;
    let mut game = Game::new(
        &res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&ResourceSource::directory(root.clone())),
        None,
    )
    .unwrap();
    game.join_world_rest().unwrap();

    // Confirm startup rest is ready with the same content generation so the
    // shared-input gate passes on initial open, while startup providers are
    // still root-only (1600).
    let rest = game.res.rest.get().expect("startup rest loaded");
    assert!(rest.table_inputs.content.same_generation(&content_source));
    let coal_provider = serde_json::json!("minecraft:cooking/time_coal");
    let coal_item = mod_api::__private::item_key("minecraft:coal").unwrap();
    assert_eq!(game.active_providers().int_value(&coal_provider), 1600);
    assert_eq!(game.item_burn_time(coal_item), Some(1600));

    let stack = functions::pack_stack(
        &world_root,
        &root,
        &ResourceSource::directory(root.clone()),
        &content_source,
        false,
        &[],
        &[],
    );
    assert!(stack.builtin.is_some());
    assert!(stack.enabled_packs().next().is_none());

    // Initial world open (`reload = false`, shared gate active) must apply
    // the content-only provider override rather than reusing root-only rest.
    game.open_world_tables(&stack, &root).unwrap();
    assert_eq!(game.active_providers().int_value(&coal_provider), 640);
    assert_eq!(game.item_burn_time(coal_item), Some(640));
    assert!(game.painting_variants().get("mymod:tall").is_some());

    // `/reload` (`reload = true`) must produce the same overridden value.
    let (reloaded, _, _) = game.stage_world_tables(&stack, true, &root).unwrap();
    game.world_tables = reloaded;
    assert_eq!(game.active_providers().int_value(&coal_provider), 640);
    assert_eq!(game.item_burn_time(coal_item), Some(640));

    let _ = std::fs::remove_dir_all(&scratch);
}

/// A world data pack's entity type tags replace the game's own in
/// `EntityType.is` checks, including the mod API's `entity_type_in_tag`.
#[test]
#[ignore = "daily"]
fn entity_type_tag_checks_read_the_worlds_packs() {
    mod_platform::testing::with_mods(Default::default(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let root = tempfile::tempdir().unwrap();
            game.world_root = root.path().to_owned();
            game.options.dedicated = Some(Vec::new());
            let pack = root.path().join("datapacks/entity-types");
            let file = pack.join("data/minecraft/tags/entity_type/undead.json");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"Entity type tag fixture"}}"#,
            )
            .unwrap();
            std::fs::write(
                root.path().join("datapacks.json"),
                r#"{"enabled":["file/entity-types"],"disabled":[]}"#,
            )
            .unwrap();
            std::fs::write(&file, r#"{"replace":true,"values":["minecraft:cow"]}"#).unwrap();
            let packs = game.reload_datapacks(false, &[]).unwrap();
            let resources = game.options.resources.clone();
            game.world_tables = game
                .stage_world_tables(&packs, false, &resources)
                .unwrap()
                .0;
            assert!(game.entity_type_is("minecraft:undead", "minecraft:cow"));
            assert!(!game.entity_type_is("minecraft:undead", "minecraft:zombie"));
            assert!(game.entity_type_in_tag("minecraft:cow", "minecraft:undead"));
            assert!(!game.entity_type_in_tag("minecraft:zombie", "minecraft:undead"));
            game.world_tables = None;
        });
    });
}

#[test]
fn work_run_beside_gives_both_answers_with_or_without_a_helper() {
    let here = std::thread::current().id();
    for threads in [1, 4] {
        let (beside, answer) = run_beside(threads, || std::thread::current().id(), || 7);
        assert_eq!(answer, 7);
        assert_eq!(beside == here, threads == 1);
    }
}
