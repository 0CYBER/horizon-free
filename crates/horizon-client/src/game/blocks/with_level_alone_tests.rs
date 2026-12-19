//! `Game::with_level_alone` (the level without its guests listed) answers a question about the level alone
//! as `Game::with_level` does: here the rain at a block, in the open, under a roof and far away, with and
//! without rain. Needs prepared resources, like the other game tests.
use crate::game::*;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = PathBuf::from(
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
        Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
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
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    for command in ["forceload add 0 0", "fill 0 63 0 15 63 15 stone"] {
        assert!(game.run_command(command), "{command}");
    }
    game
}

#[test]
#[ignore = "daily"]
fn the_rain_at_a_block_is_the_same_with_the_level_alone_or_with_its_guests() {
    let mut resources = None;
    let mut game = game(&mut resources);
    for weather in ["clear", "rain", "thunder"] {
        for command in [
            format!("weather {weather}"),
            "setblock 8 66 4 minecraft:stone".to_owned(),
        ] {
            assert!(game.run_command(&command), "{command}");
        }
        for at in [[4, 64, 4], [8, 64, 4], [12, 70, 12]] {
            let p = horizon_core::position::BlockPos::new(at[0], at[1], at[2]);
            let up = p.offset(0, 1, 0);
            let alone = game.with_level_alone(|b, level, _| {
                b.is_raining_at(level, p) || b.is_raining_at(level, up)
            });
            let with_guests = game
                .with_level(|b, level, _| b.is_raining_at(level, p) || b.is_raining_at(level, up));
            assert_eq!(alone, with_guests, "{weather} at {at:?}");
        }
    }
}

/// `LevelHost::face_sturdy` of the level a block part reads: a full block, a bottom slab, a top
/// slab, a fence post (centre support only) and air, as `BlockState.isFaceSturdy` answers them.
#[test]
#[ignore = "daily"]
fn a_part_s_level_answers_the_face_support_of_its_blocks() {
    use mod_api::{BlockFace, LevelHost, SupportType};
    let mut resources = None;
    let mut game = game(&mut resources);
    for command in [
        "setblock 2 64 2 minecraft:stone_slab[type=bottom]",
        "setblock 4 64 4 minecraft:stone_slab[type=top]",
        "setblock 6 64 6 minecraft:oak_fence",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game.with_level_alone(|_, level, _| {
        let sturdy = |pos, support| level.face_sturdy(pos, BlockFace::Up, support);
        assert_eq!(sturdy([0, 63, 0], SupportType::Full), Some(true), "stone");
        assert_eq!(
            sturdy([2, 64, 2], SupportType::Full),
            Some(false),
            "bottom slab"
        );
        assert_eq!(
            sturdy([2, 64, 2], SupportType::Center),
            Some(false),
            "bottom slab"
        );
        assert_eq!(
            sturdy([4, 64, 4], SupportType::Full),
            Some(true),
            "top slab"
        );
        assert_eq!(
            sturdy([6, 64, 6], SupportType::Center),
            Some(true),
            "fence post"
        );
        assert_eq!(
            sturdy([6, 64, 6], SupportType::Full),
            Some(false),
            "fence post"
        );
        assert_eq!(sturdy([0, 70, 0], SupportType::Center), Some(false), "air");
        assert_eq!(
            sturdy([1600, 64, 1600], SupportType::Full),
            None,
            "an unloaded position"
        );
    });
}

/// `LevelHost::is_solid_render` of the level a block part reads: stone is solid-render, glass
/// (a full face, but see-through), a bottom slab, leaves and air are not; an unloaded column
/// answers None.
#[test]
#[ignore = "daily"]
fn a_part_s_level_answers_whether_a_block_is_solid_render() {
    use mod_api::LevelHost;
    let mut resources = None;
    let mut game = game(&mut resources);
    for command in [
        "setblock 2 64 2 minecraft:glass",
        "setblock 4 64 4 minecraft:stone_slab[type=bottom]",
        "setblock 6 64 6 minecraft:oak_leaves",
        "setblock 8 64 8 minecraft:stone",
        "setblock 10 64 10 minecraft:tinted_glass",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game.with_level_alone(|_, level, _| {
        let solid = |pos| level.is_solid_render(pos);
        assert_eq!(solid([8, 64, 8]), Some(true), "stone");
        assert_eq!(solid([2, 64, 2]), Some(false), "glass");
        assert_eq!(solid([10, 64, 10]), Some(false), "tinted glass");
        assert_eq!(solid([4, 64, 4]), Some(false), "bottom slab");
        assert_eq!(solid([6, 64, 6]), Some(false), "leaves");
        assert_eq!(solid([0, 70, 0]), Some(false), "air");
        assert_eq!(solid([8, 64, 3_000_000]), None, "unloaded");
    });
}
