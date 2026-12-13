//! A mob saves the live `PortalCooldown` its portal state ticks down
//! (`Entity.saveWithoutId` writes `this.portalCooldown`;
//! `Entity.processPortalCooldown` decrements it every tick), not the value
//! in the loaded compound, and `/data merge entity` reads a merged
//! `PortalCooldown` back into that live counter (`Entity.load`'s
//! `getIntOr("PortalCooldown", 0)`).
use super::*;
use horizon_client::chunk::Chunk;
use horizon_core::nbt::Tag;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

const PIG: &str = "00006095-0000-0000-0000-000000000001";
const ROCKET: &str = "00006095-0000-0000-0000-000000000002";
const TRIDENT: &str = "00006095-0000-0000-0000-000000000003";
const FALLING: &str = "00006095-0000-0000-0000-000000000004";

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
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
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    game.load_ticking_neighbourhood(0, 0);
    for command in [
        "forceload add 0 0",
        "fill 0 99 0 15 99 15 stone",
        "tick freeze",
        "summon pig 8.5 100 4.5 {PersistenceRequired:1b,NoGravity:1b,PortalCooldown:10,UUID:[I;24725,0,0,1]}",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game
}

fn pig(game: &mut Game<'_>) -> usize {
    match game.target_with_uuid(horizon_client::save::uuid_from_text(PIG).unwrap()) {
        Some(super::commands::Target::Mob(id)) => {
            game.mobs.iter().position(|m| m.id == id).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

fn saved_cooldown(game: &mut Game<'_>, i: usize) -> Option<i32> {
    match game.mob_tree_nbt(i).get("PortalCooldown") {
        Some(Tag::Int(cooldown)) => Some(*cooldown),
        other => panic!("saved PortalCooldown: {other:?}"),
    }
}

fn step(game: &mut Game<'_>, ticks: u32) {
    for _ in 0..ticks {
        assert!(game.run_command("tick step 1"));
        game.tick_server(false).unwrap();
    }
}

/// A mob loaded with `PortalCooldown: 10` ticks the live counter down once a
/// tick, and its save writes the decremented value down to 0.
#[test]
#[ignore = "daily"]
fn a_mob_saves_the_live_portal_cooldown_it_ticks_down() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let i = pig(&mut game);
    assert_eq!(saved_cooldown(&mut game, i), Some(10), "loaded");
    step(&mut game, 3);
    assert_eq!(saved_cooldown(&mut game, i), Some(7), "after 3 ticks");
    step(&mut game, 7);
    assert_eq!(saved_cooldown(&mut game, i), Some(0), "after 10 ticks");
}

/// `/data merge entity` with a new `PortalCooldown` updates the live mob's
/// counter: later ticks count down from the merged value and saves show it.
#[test]
#[ignore = "daily"]
fn a_merged_portal_cooldown_reaches_the_live_mob() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let i = pig(&mut game);
    step(&mut game, 4);
    assert_eq!(saved_cooldown(&mut game, i), Some(6), "ticked down");
    assert!(game.run_command(&format!(
        "data merge entity {PIG} {{PortalCooldown:3}}"
    )));
    assert_eq!(saved_cooldown(&mut game, i), Some(3), "the merged value");
    step(&mut game, 2);
    assert_eq!(saved_cooldown(&mut game, i), Some(1), "counting from the merge");
    step(&mut game, 1);
    assert_eq!(saved_cooldown(&mut game, i), Some(0), "expired");
}

/// Rockets and thrown tridents track the same live counter: a merged
/// `PortalCooldown` reaches it, and the command read (and chunk save) write
/// the live value instead of the loaded compound's.
#[test]
#[ignore = "daily"]
fn merged_portal_cooldowns_reach_live_rockets_and_tridents() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon firework_rocket 4.5 100 4.5 {LifeTime:100,NoGravity:1b,PortalCooldown:250,UUID:[I;24725,0,0,2]}"
    ));
    assert!(game.run_command(
        "summon trident 8.5 100 4.5 {NoGravity:1b,PortalCooldown:250,UUID:[I;24725,0,0,3]}"
    ));
    for (uuid_text, merge) in [(ROCKET, "firework_rocket"), (TRIDENT, "trident")] {
        let uuid = horizon_client::save::uuid_from_text(uuid_text).unwrap();
        let target = game.target_with_uuid(uuid).unwrap();
        let id = match target {
            super::commands::Target::Rocket(id) | super::commands::Target::Trident(id) => id,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            game.command_target_nbt(target)
                .unwrap()
                .get("PortalCooldown"),
            Some(&Tag::Int(250)),
            "{merge} loaded"
        );
        assert!(game.run_command(&format!(
            "data merge entity {uuid_text} {{PortalCooldown:120}}"
        )));
        assert_eq!(
            game.portals.entities.get(&id).map(|state| state.cooldown),
            Some(120),
            "{merge} live counter after the merge"
        );
        assert_eq!(
            game.command_target_nbt(target)
                .unwrap()
                .get("PortalCooldown"),
            Some(&Tag::Int(120)),
            "{merge} read after the merge"
        );
        let keys = std::collections::HashSet::from([(0, 0)]);
        let saved = if merge == "firework_rocket" {
            let i = game.rockets.iter().position(|r| r.id == id).unwrap();
            game.save_rocket(i, &keys).unwrap().1
        } else {
            let i = game.tridents.iter().position(|t| t.id == id).unwrap();
            game.save_trident(i, &keys).unwrap().1
        };
        assert_eq!(
            saved.get("PortalCooldown"),
            Some(&Tag::Int(120)),
            "{merge} chunk save after the merge"
        );
    }
}

/// A falling block keeps its cooldown in its own portal state: a merged
/// `PortalCooldown` reaches it, and the command read writes the live value.
#[test]
#[ignore = "daily"]
fn a_merged_portal_cooldown_reaches_a_live_falling_block() {
    let mut resources = None;
    let mut game = game(&mut resources);
    assert!(game.run_command(
        "summon falling_block 4.5 100 4.5 {BlockState:\"minecraft:gravel\",NoGravity:1b,PortalCooldown:17,UUID:[I;24725,0,0,4]}"
    ));
    let target = game
        .target_with_uuid(horizon_client::save::uuid_from_text(FALLING).unwrap())
        .unwrap();
    let id = match target {
        super::commands::Target::Falling(id) => id,
        other => panic!("{other:?}"),
    };
    let falling = game.falling.iter().find(|f| f.id == id).unwrap();
    assert_eq!(falling.portal.cooldown, 17, "loaded");
    assert!(game.run_command(&format!(
        "data merge entity {FALLING} {{PortalCooldown:9}}"
    )));
    let falling = game.falling.iter().find(|f| f.id == id).unwrap();
    assert_eq!(falling.portal.cooldown, 9, "live counter after the merge");
    assert_eq!(
        game.command_target_nbt(target)
            .unwrap()
            .get("PortalCooldown"),
        Some(&Tag::Int(9)),
        "read after the merge"
    );
}
