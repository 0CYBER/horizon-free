//! `/fetchprofile entity` answers for any `Avatar` (#20671): a mannequin
//! reports the profile it was given (`Mannequin.getProfile`, encoded by
//! `ResolvableProfile.CODEC`), and an entity that is no avatar has none.
use crate::game::commands::Target;
use crate::game::*;
use horizon_client::chunk::Chunk;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

fn game() -> Game<'static> {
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
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res: &'static _ = Box::leak(Box::new(loaded.resources));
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
fn a_mannequin_reports_its_own_profile_and_a_pig_has_none() {
    let mut game = game();
    assert!(game.run_command(
        "summon minecraft:mannequin 4.5 64 4.5 {NoGravity:1b,profile:{name:\"Notch\"}}"
    ));
    let mannequin = game.mobs.last().unwrap().id;
    assert!(game.run_command("summon minecraft:pig 8.5 64 4.5 {NoAI:1b}"));
    let pig = game.mobs.last().unwrap().id;

    let profile = game
        .avatar_profile(Target::Mob(mannequin))
        .expect("an avatar");
    assert_eq!(horizon_client::snbt::to_snbt(&profile), "{name:\"Notch\"}");
    assert!(game.run_command("fetchprofile entity @e[type=minecraft:mannequin,limit=1]"));

    assert_eq!(game.avatar_profile(Target::Mob(pig)), None);
    assert!(!game.run_command("fetchprofile entity @e[type=minecraft:pig,limit=1]"));
}
