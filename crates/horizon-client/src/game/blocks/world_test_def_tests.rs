//! Test instances come from the data packs the world enables
//! (`Registries.TEST_INSTANCE` is loaded from them), not only from the
//! game's own data: a definition only a world pack has is found and runs
//! (tools/test_world_test_def_parity.py measures the same on vanilla 26.3).
use super::*;
use horizon_client::chunk::Chunk;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// A world folder with one data pack holding `h275:broken`.
fn world_with_pack(tag: &str) -> std::path::PathBuf {
    let world = std::env::temp_dir().join(format!("h275-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world);
    let pack = world.join("datapacks/fixture");
    let tests = pack.join("data/h275/test_instance");
    std::fs::create_dir_all(&tests).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"H275 fixture","pack_format":100}}"#,
    )
    .unwrap();
    std::fs::write(
        tests.join("broken.json"),
        r#"{"type":"minecraft:block_based","structure":"minecraft:empty","environment":"minecraft:default","max_ticks":20,"required":true}"#,
    )
    .unwrap();
    world
}

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
    world: &std::path::Path,
) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.world_root = world.to_path_buf();
    game.build_registries();
    game.set_allow_commands(true);
    game
}

#[test]
#[ignore = "daily"]
fn a_test_instance_from_an_enabled_world_pack_is_found_and_runs() {
    let world = world_with_pack("found");
    let mut resources = None;
    let mut game = game(&mut resources, &world);
    // The world opens: its state, registries and test instances.
    game.load_world_state().unwrap();
    game.ensure_datapacks();
    let enabled = &game.ui.registries.datapacks_enabled;
    assert!(
        enabled.iter().any(|id| id == "file/fixture"),
        "the world's pack is enabled: {enabled:?}"
    );
    let found = game.test_def("h275:broken").expect("the world pack's test");
    assert!(found.block_based && found.required, "its own settings");
    assert!(
        game.test_def("minecraft:always_pass").is_some(),
        "the built-in one"
    );
    assert!(game.test_def("h275:missing").is_none(), "no pack has it");
    // `/test run` places and starts it.
    for cx in -1..=2 {
        for cz in -1..=2 {
            game.world
                .chunks
                .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
        }
    }
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(24.5, 100.0, 8.5))
            .unwrap(),
    );
    game.chat_capture = Some(Vec::new());
    assert!(game.run_command("test run h275:broken"));
    let said: Vec<String> = game
        .chat_capture
        .take()
        .unwrap()
        .iter()
        .map(|t| t.plain())
        .collect();
    assert_eq!(
        said.first().map(String::as_str),
        Some("Running 1 test(s)..."),
        "{said:?}"
    );
    // TestBatchSummaryDisplayer tells the command's source as the batch starts.
    assert_eq!(
        said.get(1).map(String::as_str),
        Some("Starting environment minecraft:default batch 0"),
        "{said:?}"
    );
    let _ = std::fs::remove_dir_all(&world);
}

/// A world folder with one pack holding these `test_instance` files.
fn world_with(tag: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let world = std::env::temp_dir().join(format!("h275-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&world);
    let pack = world.join("datapacks/fixture");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"H275 fixture","pack_format":100}}"#,
    )
    .unwrap();
    for (id, body) in files {
        let (ns, path) = id.split_once(':').unwrap();
        let file = pack.join(format!("data/{ns}/test_instance/{path}.json"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }
    world
}

const FAILING: &str = r#"{"type":"minecraft:block_based","structure":"minecraft:empty","environment":"minecraft:default","max_ticks":20,"required":true}"#;

#[test]
#[ignore = "daily"]
fn enabled_world_registries_bind_consumers_and_travel_in_configuration() {
    use horizon_client::{
        block_transform::Around,
        chunk::LevelShapes,
        lan::data::{SyncData, world::Definitions},
        mobs::{sulfur_cube, trial_spawner},
    };
    use horizon_protocol::registry::Dynamic;
    use serde_json::json;
    let world = world_with(
        "registries",
        &[(
            "fixture:sample",
            &FAILING.replace("minecraft:default", "fixture:batch"),
        )],
    );
    let write = |path: &str, value: serde_json::Value| {
        let file = world
            .join("datapacks/fixture/data")
            .join(format!("{path}.json"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, value.to_string()).unwrap();
    };
    write("fixture/world_clock/local", json!({}));
    write(
        "fixture/timeline/light",
        json!({
            "clock":"fixture:local", "period_ticks":40,
            "time_markers":{"fixture:dusk":{"ticks":20,"show_in_commands":true}},
            "tracks":{
                "minecraft:gameplay/sky_light_level":{"keyframes":[{"ticks":0,"value":14.0},{"ticks":20,"value":3.0}]},
                "minecraft:gameplay/can_pillager_patrol_spawn":{"keyframes":[{"ticks":0,"value":false}]}
            }
        }),
    );
    write(
        "fixture/timeline/test",
        json!({"clock":"fixture:local","tracks":{
            "minecraft:gameplay/sky_light_level":{"keyframes":[{"ticks":0,"value":8.0}]}
        }}),
    );
    write(
        "fixture/test_environment/batch",
        json!({"type":"minecraft:all_of","definitions":[
            {"type":"minecraft:clock_time","clock":"fixture:local","time":0},
            {"type":"minecraft:timeline_attributes","timelines":["fixture:test"]}
        ]}),
    );
    write(
        "minecraft/decorated_pot_pattern/angler",
        json!({"asset_id":"fixture:fish"}),
    );
    write(
        "fixture/worldgen/block_state_provider/gold",
        json!({"type":"minecraft:simple","state":{"id":"minecraft:gold_block"}}),
    );
    write(
        "minecraft/block_transformer/axe",
        json!([{"block_state_provider":"fixture:gold"}]),
    );
    write(
        "fixture/damage_type/acid",
        json!({"message_id":"acid","exhaustion":0.0,"scaling":"never"}),
    );
    write(
        "fixture/trial_spawner/wave",
        json!({"spawn_range":9,"ticks_between_spawn":17}),
    );
    let mut resources = None;
    let mut game = game(&mut resources, &world);
    write(
        "fixture/tags/damage_type/acid",
        json!({"values":["fixture:acid"]}),
    );
    write(
        "minecraft/tags/damage_type/is_fire",
        json!({"values":["#fixture:acid"]}),
    );
    let prepared = |file: &str| {
        serde_json::from_slice::<serde_json::Value>(
            &std::fs::read(game.options.resources.join("data/minecraft").join(file)).unwrap(),
        )
        .unwrap()
    };
    let mut dim = prepared("dimension_type/overworld.json");
    write(
        "fixture/tags/timeline/day",
        json!({"values":["fixture:light"]}),
    );
    dim["timelines"] = json!("#fixture:day");
    dim["default_clock"] = json!("fixture:local");
    write("minecraft/dimension_type/overworld", dim.clone());
    let mut cube = prepared("sulfur_cube_archetype/hot.json");
    cube["items"] = json!(["minecraft:diamond"]);
    cube["contact_damage"]["amount"] = json!(4.0);
    cube["contact_damage"]["damage_type"] = json!("fixture:acid");
    let features = game.level.enabled_features.clone();
    let mut invalid = cube.clone();
    invalid["contact_damage"]["damage_type"] = json!("fixture:missing");
    write("fixture/sulfur_cube_archetype/fire", invalid);
    let Err(why) = game.open_world_datapacks(&features) else {
        panic!("a dangling damage_type must refuse the world")
    };
    assert!(why.to_string().contains("fixture:fire"), "{why}");
    write("fixture/sulfur_cube_archetype/fire", cube);
    game.open_world_datapacks(&features).unwrap();
    game.load_world_state().unwrap();
    assert_eq!(
        game.world_marker("fixture:local", "fixture:dusk")
            .unwrap()
            .resolve(21),
        Some(60)
    );
    assert!(
        game.world_marker("minecraft:overworld", "fixture:dusk")
            .is_none()
    );
    assert_eq!(game.sky_darken(), 1);
    game.set_command_clock_time("fixture:local", 20);
    game.note_clock_mutation();
    assert_eq!(game.sky_darken(), 12);
    let body = sulfur_cube::archetype_of("minecraft:diamond").unwrap();
    assert_eq!(
        (body.name, body.contact_damage),
        ("fixture:fire", Some(4.0))
    );
    assert_eq!(
        trial_spawner::registry_config("fixture:wave")
            .unwrap()
            .ticks_between_spawn,
        17
    );
    struct Block;
    impl Around for Block {
        fn state(&self, _: [i32; 3]) -> horizon_world::chunk::BlockState {
            unreachable!()
        }
    }
    // BlockStateProvider.DIRECT_CODEC selects exactly one of FULL_CODEC
    // and the typed provider. Simple's state accepts the default block id.
    let from_provider = |provider: serde_json::Value| {
        let entry = json!([{"block_state_provider":provider}]);
        horizon_client::block_transform::Transformers::from_entries(
            &game.pack.assets.registry,
            [("fixture:tool", &entry)].into_iter(),
            std::iter::empty(),
        )
    };
    let simple =
        from_provider(json!({"type":"minecraft:simple","state":"minecraft:stone"})).unwrap();
    assert_eq!(
        simple
            .apply(
                game.items(),
                &game.pack.assets.registry,
                "fixture:tool",
                "up",
                &Block
            )
            .unwrap()
            .2
            .name,
        "minecraft:stone"
    );
    assert!(
        from_provider(
            json!({"type":"minecraft:simple","state":"minecraft:stone","id":"minecraft:gold_block"})
        )
        .is_err()
    );
    let (_, _, transformed) = game
        .transformers()
        .apply(
            game.items(),
            &game.pack.assets.registry,
            "minecraft:axe",
            "up",
            &Block,
        )
        .unwrap();
    assert_eq!(transformed.name, "minecraft:gold_block");
    let sync = SyncData::load(
        &game.options.resources,
        &game.pack_files(),
        game.res.item_defaults(),
        &Default::default(),
    )
    .unwrap();
    let known = sync.registry_packets(true, &LevelShapes::VANILLA);
    for (kind, id) in [
        ("world_clock", "fixture:local"),
        ("timeline", "fixture:light"),
        ("test_environment", "fixture:batch"),
        ("test_instance", "fixture:sample"),
        ("block_transformer", "minecraft:axe"),
        ("worldgen/block_state_provider", "fixture:gold"),
        ("damage_type", "fixture:acid"),
        ("decorated_pot_pattern", "minecraft:angler"),
        ("sulfur_cube_archetype", "fixture:fire"),
    ] {
        let packet = known
            .iter()
            .find(|r| r.registry == format!("minecraft:{kind}"))
            .unwrap();
        assert!(
            packet
                .entries
                .iter()
                .any(|e| e.id == id && e.data.is_some()),
            "{kind} {id}"
        );
    }
    assert!(
        known
            .iter()
            .all(|p| p.registry != "minecraft:trial_spawner")
    );
    let mut network = Dynamic::default();
    for packet in sync.registry_packets(false, &LevelShapes::VANILLA) {
        network.try_add(packet).unwrap();
    }
    network.add_tags(&sync.tags);
    let acid = horizon_client::mobs::NamedDamage::received(&network, "fixture:acid").unwrap();
    assert!(acid.has(horizon_client::mobs::NamedDamage::IS_FIRE));
    let received = Definitions::received(&network).unwrap();
    let light = &received.timelines["fixture:light"];
    assert_eq!(light.tracks.len(), 1, "server-only patrol rule is not sent");
    let ids = received.bind_dimension(&dim).unwrap();
    let layers: Vec<_> = ids.iter().map(|name| &received.timelines[name]).collect();
    let client = game
        .res
        .environment()
        .with_timelines(&dim, &layers, &[])
        .unwrap();
    let clock = |id: &str| if id == "fixture:local" { 20 } else { 0 };
    assert_eq!(
        client.value_at("gameplay/sky_light_level", &clock, (0.0, 0.0), None, None),
        Some(horizon_world::environment_attributes::Value::Float(3.0))
    );
    // The test runner must not reopen an edited environment, even on reload.
    write(
        "fixture/test_environment/batch",
        json!({"type":"minecraft:clock_time","clock":"fixture:missing","time":900}),
    );
    game.reload_datapacks(true, &features).unwrap();
    let def = game.test_def("fixture:sample").unwrap();
    let activation = game.activate_test_environment(
        game.test_environment(&def.environment).unwrap(),
        Dim::Overworld,
    );
    assert_eq!(
        (game.command_clock_time("fixture:local"), game.sky_darken()),
        (0, 7)
    );
    game.tear_down_test_environment(activation);
    assert_eq!(
        (game.command_clock_time("fixture:local"), game.sky_darken()),
        (20, 12)
    );
    let Err(why) = game.open_world_datapacks(&features) else {
        panic!("unbound environment accepted")
    };
    assert!(format!("{why:?}").contains("fixture:batch"), "{why:?}");

    // Rejoin with just the configuration packets: no server tables or world pack access.
    let dimension_type = network
        .id("minecraft:dimension_type", "minecraft:overworld")
        .unwrap();
    drop(game);
    std::fs::remove_dir_all(&world).unwrap();
    let mut guest = self::game(&mut resources, &world);
    guest.options.execution_role = execution_role::ExecutionRole::Client;
    let (client, _server) = horizon_protocol::connection::Pipe::pair();
    guest.connect_local(client, "RegistryGuest").unwrap();
    assert!(guest.health_resources.damage.id("fixture:acid").is_none());
    guest.set_registries(Arc::new(network)).unwrap();
    assert_eq!(
        sulfur_cube::archetype_of("minecraft:diamond")
            .unwrap()
            .contact_damage,
        Some(4.0)
    );
    assert!(guest.health_resources.damage.id("fixture:acid").is_none());
    assert_eq!(
        guest
            .transformers()
            .apply(
                guest.items(),
                &guest.pack.assets.registry,
                "minecraft:axe",
                "up",
                &Block
            )
            .unwrap()
            .2
            .name,
        "minecraft:gold_block"
    );
    let spawn = horizon_protocol::packets::play::SpawnInfo {
        dimension_type,
        dimension: "minecraft:overworld".into(),
        game_type: 1,
        previous_game_type: None,
        flat: true,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    };
    guest.enter_remote_dimension(&spawn, false, horizon_client::level_loading::Reason::Other);
    assert_eq!(guest.dimension_type().timelines, ["fixture:light"]);
    assert_eq!(
        guest.dimension_type().default_clock.as_deref(),
        Some("fixture:local")
    );
    assert_eq!(
        guest.test_def("fixture:sample").unwrap().environment,
        "fixture:batch"
    );
    assert_eq!(
        guest.view_environment().value_at(
            "gameplay/sky_light_level",
            &clock,
            (0.0, 0.0),
            None,
            None
        ),
        Some(horizon_world::environment_attributes::Value::Float(3.0))
    );
    guest.leave_server(None).unwrap();
}

/// Added controls (after the baseline): the world opens with its test
/// instances and keeps them. Files changed after it opened, and packs
/// disabled and reloaded, change nothing. The next world replaces them,
/// cached misses and selector ids included. A pack overrides a built-in id.
/// A game with no world opened reads the game's own data as before.
#[test]
#[ignore = "daily"]
fn a_world_keeps_the_test_instances_it_opened_with() {
    let a = world_with(
        "a",
        &[("h275:broken", FAILING), ("minecraft:always_pass", FAILING)],
    );
    let b = world_with("b", &[("h275:other", FAILING)]);
    let mut resources = None;
    let mut game = game(&mut resources, &a);
    // No world opened yet: the game's own data, as before.
    let builtin = game.test_def("minecraft:always_pass").expect("built in");
    assert!(!builtin.block_based, "the built-in function test");
    assert!(game.test_environment(&builtin.environment).is_some());
    // World opening publishes its data packs before snapshotting test instances.
    game.reload_datapacks(false, &game.level.enabled_features.clone())
        .unwrap();
    game.load_world_state().unwrap();
    let ids = |game: &Game<'_>| game.ui.registries.ids("minecraft:test_instance").to_vec();
    assert_eq!(ids(&game), ["h275:broken", "minecraft:always_pass"]);
    assert!(
        game.test_def("minecraft:always_pass").unwrap().block_based,
        "the pack's override"
    );
    assert!(game.test_def("h275:other").is_none(), "a miss in world A");
    // A file changed after the world opened.
    let file = a.join("datapacks/fixture/data/h275/test_instance/broken.json");
    std::fs::write(
        &file,
        FAILING.replace("\"required\":true", "\"required\":false"),
    )
    .unwrap();
    assert!(
        game.test_def("h275:broken").unwrap().required,
        "the opened definition"
    );
    // The pack disabled and the data reloaded.
    assert!(game.run_command("datapack disable \"file/fixture\""));
    assert!(game.run_command("reload"));
    assert!(
        game.test_def("h275:broken").is_some(),
        "kept over /datapack and /reload"
    );
    assert_eq!(ids(&game), ["h275:broken", "minecraft:always_pass"]);
    // World B.
    game.world_root = b.clone();
    game.reload_datapacks(false, &game.level.enabled_features.clone())
        .unwrap();
    game.load_world_state().unwrap();
    assert_eq!(ids(&game), ["h275:other", "minecraft:always_pass"]);
    assert!(
        game.test_def("h275:broken").is_none(),
        "nothing from world A"
    );
    assert!(
        game.test_def("h275:other").is_some(),
        "world A's miss is gone"
    );
    assert!(
        !game.test_def("minecraft:always_pass").unwrap().block_based,
        "built in again"
    );
    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}

/// `RegistryDataLoader.WORLD_REGISTRIES`: an edited list takes effect on
/// reopening the world, while `/reload` keeps the original holders.
#[test]
#[ignore = "daily"]
fn a_world_keeps_its_dispense_behaviors_until_reopened() {
    use horizon_client::{containers::BlockEntity, items::ItemStack};
    use horizon_core::{geometry::Direction, nbt::Tag};

    let world = world_with("dispense", &[]);
    let data = world.join("datapacks/fixture/data");
    let custom = data.join("fixture/dispense_behavior/eject.json");
    let dropper = data.join("minecraft/dispense_behavior/dropper.json");
    for file in [&custom, &dropper] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    }
    std::fs::write(&custom, r#"[{"type":"minecraft:drop_item"}]"#).unwrap();
    std::fs::write(&dropper, "[]").unwrap();

    let mut resources = None;
    let mut game = game(&mut resources, &world);
    let features = game.level.enabled_features.clone();
    game.open_world_datapacks(&features).unwrap();
    game.load_world_state().unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let mut arrow = ItemStack::new("minecraft:arrow", 1);
    arrow.data_mut().set_other(
        "minecraft:dispense_behavior",
        Some(Tag::String("fixture:eject".into())),
    );

    // A dropper takes its own world holder, even when the item says to eject.
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:dropper")
        .unwrap();
    let mut entity = BlockEntity::for_block("minecraft:dropper").unwrap();
    entity.slots_mut()[0] = Some(arrow.clone());
    let pos = (4, 64, 4);
    game.world.set(pos.0, pos.1, pos.2, state).unwrap();
    game.world.block_entities.insert(pos, entity);
    game.dispense_from(BlockPos::new(pos.0, pos.1, pos.2), state)
        .unwrap();
    assert_eq!(
        game.world.block_entities.get(&pos).unwrap().slots()[0].as_ref(),
        Some(&arrow)
    );
    assert!(game.dropped.is_empty());

    let fire = |game: &mut Game<'_>| {
        game.dispense_item((6, 64, 4), Direction::East, arrow.clone())
            .unwrap()
    };
    assert_eq!(fire(&mut game), None);
    assert_eq!(game.dropped[0].stack, arrow);
    std::fs::write(&custom, "[]").unwrap();
    game.reload_datapacks(true, &features).unwrap();
    assert_eq!(fire(&mut game), None);
    assert_eq!(game.dropped.len(), 2);
    game.open_world_datapacks(&features).unwrap();
    assert_eq!(fire(&mut game).as_ref(), Some(&arrow));
    assert_eq!(game.dropped.len(), 2);

    std::fs::write(
        &custom,
        r#"[{"type":"minecraft:transform_block","transformer":"fixture:missing"}]"#,
    )
    .unwrap();
    let Err(why) = game.open_world_datapacks(&features) else {
        panic!("missing transformer accepted")
    };
    let why = why.to_string();
    assert!(
        why.contains("fixture:eject") && why.contains("fixture:missing"),
        "{why}"
    );
    std::fs::remove_dir_all(world).unwrap();
}
