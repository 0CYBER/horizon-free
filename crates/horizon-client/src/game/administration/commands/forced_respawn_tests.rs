use crate::game::native_entity_refs::tests::with_game;
use horizon_client::chunk::Chunk;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn setworldspawn_reports_normalized_rotation() {
    use horizon_client::{motion::PlayerMotion, text::Text};

    with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(5.5, 64.0, 5.5)).unwrap());
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.chat_capture = Some(Vec::new());

        assert!(game.run_command("setworldspawn 5 64 5 270 120"));
        assert_eq!(game.level.world_spawn_angle, [-90.0, 90.0]);
        let expected = Text::translate(
            "commands.setworldspawn.success",
            &["5", "64", "5", "-90.0", "90.0", "minecraft:overworld"].map(Text::literal),
        );
        let lines = game.chat_capture.take().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].plain(), expected.plain());
    });
}

#[test]
#[ignore = "daily"]
fn spawnpoint_keeps_and_prints_the_yaw_vanilla_wraps() {
    // SetSpawnCommand.setSpawn: `Mth.wrapDegrees(rotation.y)`, so 37.3 stays
    // 37.3f (not 37.300003f) and 200.2 becomes 200.2f % 360 - 360.
    use horizon_client::{motion::PlayerMotion, text::Text};

    with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(5.5, 64.0, 5.5)).unwrap());
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        for (yaw, expected, printed) in [
            ("37.3", 37.3_f32, "37.3"),
            ("-45.7", -45.7_f32, "-45.7"),
            ("0.1", 0.1_f32, "0.1"),
            ("200.2", 200.2_f32 - 360.0, "-159.8"),
        ] {
            game.chat_capture = Some(Vec::new());
            assert!(game.run_command(&format!("spawnpoint @s 5 64 5 {yaw} 0")));
            let config = game.respawn_config.expect("a forced spawn point");
            assert_eq!(config.yaw.to_bits(), expected.to_bits(), "{yaw}");
            assert_eq!(config.pitch, 0.0);
            let name = game.target_name(super::Target::Player);
            let mut args = ["5", "64", "5", printed, "0.0", "minecraft:overworld"]
                .map(Text::literal)
                .to_vec();
            args.push(name);
            let expected = Text::translate("commands.spawnpoint.success.single", &args);
            let lines = game.chat_capture.take().unwrap();
            assert_eq!(lines.len(), 1, "{yaw}");
            assert_eq!(lines[0].plain(), expected.plain(), "{yaw}");
        }
    });
}

#[test]
#[ignore = "daily"]
fn setworldspawn_accepts_unloaded_spawnable_positions() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        for pos in [
            [1_000_000, 1024, -1_000_000],
            [-29_999_999, -1024, 29_999_999],
        ] {
            assert!(!game.world.chunks.contains_key(&(pos[0] >> 4, pos[2] >> 4)));
            assert!(game.run_command(&format!("setworldspawn {} {} {}", pos[0], pos[1], pos[2])));
            assert_eq!(game.level.world_spawn, Some(pos));
        }
        let previous = game.level.world_spawn;
        for pos in [
            [30_000_000, 64, 0],
            [0, 20_000_000, 0],
            [0, 64, -30_000_001],
        ] {
            assert!(!game.run_command(&format!("setworldspawn {} {} {}", pos[0], pos[1], pos[2])));
            assert_eq!(game.level.world_spawn, previous);
        }
    });
}

#[test]
#[ignore = "daily"]
fn overworld_spawnpoint_is_validated_at_both_player_blocks() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(5.5, 64.0, 5.5)).unwrap(),
    );
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.level.world_spawn = Some([0, 80, 0]);
    let registry = &game.pack.assets.registry.clone();
    let air = registry.default_state("minecraft:air").unwrap();
    // Liquid is a block property: aquatic plants such as kelp still permit
    // a forced point, while a bubble column does not, at feet or head.
    for (block, allowed) in [
        ("air", true),
        ("water", false),
        ("lava", false),
        ("bubble_column", false),
        ("kelp", true),
        ("stone", false),
    ] {
        let state = registry
            .default_state(&format!("minecraft:{block}"))
            .unwrap();
        for height in [0, 1] {
            game.world.set(5, 64, 5, air).unwrap();
            game.world.set(5, 65, 5, air).unwrap();
            game.world.set(5, 64 + height, 5, state).unwrap();
            assert!(game.run_command("spawnpoint @s 5 64 5"));
            let config = game
                .respawn_config
                .expect("Overworld commands must retain a forced configuration");
            assert!(config.forced);
            assert_eq!(config.pos, [5, 64, 5]);
            let actual = game.resolve_server_respawn(config, true);
            assert_eq!(actual.is_some(), allowed, "{block} at height {height}");
            assert_eq!(game.respawn_config.is_some(), allowed);
            assert_eq!(game.level.world_spawn, Some([0, 80, 0]));
            if let Some((at, yaw, pitch)) = actual {
                assert_eq!(at, Vec3::new(5.5, 64.1, 5.5));
                assert_eq!(yaw, 0.0);
                assert_eq!(pitch, 0.0);
            }
        }
    }
}

#[test]
#[ignore = "daily"]
fn a_forced_spawnpoint_on_a_respawn_anchor_still_depletes_with_its_sound() {
    // PlayerList.respawn: the deplete sound has no `forced` test, so a point
    // that `/spawnpoint` kept (a forced anchor config) whooshes on every
    // respawn at it, while the anchor keeps its charges
    // (ServerPlayer.findRespawnAndUseSpawnBlock only consumes one when the
    // config is not forced).
    use crate::game::{Dim, respawn_anchor::RespawnConfig};
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, 99, z, stone).unwrap();
            }
        }
        game.dim = Dim::Nether;
        let mut anchor = registry
            .state(registry.default_state("minecraft:respawn_anchor").unwrap())
            .unwrap()
            .clone();
        anchor.properties.insert("charges".into(), "2".into());
        let anchor = registry.resolve(&anchor).unwrap();
        let pos = [5, 100, 5];
        game.world.set(pos[0], pos[1], pos[2], anchor).unwrap();
        game.audio.capture = Some(Vec::new());
        let config = RespawnConfig::forced(Dim::Nether, pos, 0.0, 0.0);
        game.respawn_config = Some(config);
        game.resolve_server_respawn(config, true)
            .expect("a forced anchor keeps the point");
        // The whoosh is the anchor's own block position, at full volume and pitch.
        let played = game.audio.capture.take().expect("capture");
        let sound = played
            .iter()
            .find(|s| s.event == "minecraft:block.respawn_anchor.deplete")
            .expect("the deplete sound plays for a forced anchor too");
        assert_eq!(sound.position, [5.0, 100.0, 5.0]);
        assert_eq!((sound.volume, sound.pitch), (1.0, 1.0));
        assert_eq!(
            game.audio
                .heard
                .get("minecraft:block.respawn_anchor.deplete"),
            Some(&1)
        );
        assert_eq!(
            game.world.block(pos[0], pos[1], pos[2]),
            anchor,
            "a forced config does not use a charge"
        );
        assert_eq!(game.respawn_config, Some(config));
    });
}
