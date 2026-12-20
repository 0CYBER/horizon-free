//! The spikes' crystals are placed once, by `EndSpikeFeature.placeSpike` in world generation:
//! `EnderDragonFight` never puts them back, so an End that vanilla saved keeps the crystals its
//! players destroyed destroyed (#20889).
use super::*;
use crate::game::{Audio, Options, Progress, Settings, execution_role, load_resources};
use horizon_client::{chunk::Chunk, motion::PlayerMotion};

fn end_game(resources: &mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'_> {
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
    assert_eq!(
        game.enter_command_level(crate::game::Dim::End),
        Some(crate::game::Dim::Overworld)
    );
    assert!(game.dimension_type().has_ender_dragon_fight, "the End");
    game
}

/// The crystals in the End after two seconds of its fight, from `ender_dragon_fight.dat` as
/// vanilla's `EnderDragonFight.Data` codec writes it (no Horizon key), in an arena whose
/// chunks hold no crystal: every one was destroyed before the world was saved.
fn crystals_after_vanilla_fight(killed: bool) -> usize {
    let scratch = tempfile::tempdir().unwrap();
    let mut resources = None;
    let mut game = end_game(&mut resources);
    game.world_root = scratch.path().to_path_buf();
    let b = |v: bool| Tag::Byte(i8::from(v));
    let data = Tag::compound([
        ("needs_state_scanning", b(false)),
        ("dragon_killed", b(killed)),
        ("previously_killed", b(killed)),
        ("respawn_time", Tag::Int(0)),
        ("gateways", Tag::IntArray((0..20).collect())),
    ]);
    horizon_client::save::write_dat(
        &game.fight_path(),
        Tag::compound([
            ("data", data),
            ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
        ]),
    )
    .unwrap();
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 128.0, 0.5)).unwrap());
    // The chunks `EnderDragonFight.isArenaLoaded` waits for, lit as received chunks are.
    {
        let streaming = &mut game.streaming;
        let world = &mut game.world;
        for z in -2..=1 {
            for x in -2..=1 {
                streaming.insert_remote(world, Chunk::empty(x, z));
            }
        }
    }
    for _ in 0..40 {
        game.tick_fight();
    }
    game.crystals.len()
}

#[test]
#[ignore = "daily"]
fn a_vanilla_end_gets_no_spike_crystals_back() {
    assert_eq!(
        crystals_after_vanilla_fight(true),
        0,
        "the dragon beaten in vanilla: its spikes stay bare"
    );
    assert_eq!(
        crystals_after_vanilla_fight(false),
        0,
        "a fight under way: the crystals destroyed in vanilla stay destroyed"
    );
}
