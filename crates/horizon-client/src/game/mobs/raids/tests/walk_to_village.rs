//! #19469: a wave walks from where it spawns to the village
//! (`PathfindToRaidGoal.tick`), on the server's own level tick.
use horizon_client::{chunk::Chunk, mobs::Mob};
use horizon_core::{geometry::Vec3, position::ChunkPos};
use std::sync::Arc;

fn horizontal(a: Vec3, b: Vec3) -> f64 {
    ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

#[test]
#[ignore = "daily"]
fn a_wave_walks_from_its_spawn_to_the_village() {
    let thread = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(run)
        .unwrap();
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

fn run() {
    let mut resources = None;
    let mut game = Box::new(crate::game::game_tests::tests::server_game(&mut resources));
    game.world_root =
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join("raid-walk-world");
    // A flat stone floor at y 199, 320 blocks across, every chunk forced.
    for x in -10..10 {
        for z in -10..10 {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::empty(x, z)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(x, z))
                .unwrap();
            game.streaming.forced.insert((x, z));
        }
    }
    let registry = &game.pack.assets.registry;
    let stone = registry.default_state("minecraft:stone").unwrap();
    for x in -160..160 {
        for z in -160..160 {
            game.world.set(x, 199, z, stone).unwrap();
        }
    }
    // The village: one claimed bed.
    let foot = registry.default_state("minecraft:white_bed").unwrap();
    let mut head_state = registry.state(foot).unwrap().clone();
    head_state.properties.insert("part".into(), "head".into());
    let head = registry.id(&head_state).unwrap();
    game.world.set(2, 200, 2, foot).unwrap();
    game.world.set(2, 200, 1, head).unwrap();
    let kind = game
        .res
        .mob_types()
        .get("minecraft:villager")
        .unwrap()
        .clone();
    let mut villager = Mob::new(162, kind, Vec3::new(3.5, 200.0, 2.5), 0.0);
    villager.no_ai = true;
    villager.extra.bed = Some([2, 200, 1]);
    game.mobs.push(villager);
    // No player: the forced chunks tick, and no target pulls the wave in.
    assert!(game.raid_command_create([8, 200, 8], 1));
    let id = game.raiding.raids.ids()[0];
    let mut spawned = Vec::new();
    for _ in 0..2000 {
        game.world.game_time += 1;
        game.tick_world(true).unwrap();
        if spawned.is_empty() && game.raid_members(id).next().is_some() {
            spawned = game.raid_members(id).map(|m| (m.id, m.position)).collect();
            break;
        }
    }
    assert!(!spawned.is_empty(), "the first wave spawns");
    let center = game.raiding.raids.get(id).unwrap().center;
    let center = Vec3::new(
        f64::from(center[0]) + 0.5,
        f64::from(center[1]),
        f64::from(center[2]) + 0.5,
    );
    for _ in 0..600 {
        game.world.game_time += 1;
        game.tick_world(true).unwrap();
    }
    let mut report = Vec::new();
    let mut walked = 0;
    for &(mob, from) in &spawned {
        let Some(m) = game.mobs.iter().find(|m| m.id == mob) else {
            continue;
        };
        let (before, after) = (horizontal(from, center), horizontal(m.position, center));
        if after < before - 20.0 || after < 16.0 {
            walked += 1;
        }
        let goals: Vec<_> = m.ai.goals.entries().filter(|g| g.2).map(|g| g.1).collect();
        report.push(format!(
            "{:?} from {from:?} ({before:.1}) to {:?} ({after:.1}), goals {goals:?}, target {:?}, nav done {}, state {:?}",
            m.species(),
            m.position,
            m.ai.target,
            m.ai.nav.is_done(),
            horizon_client::mobs::raider::state(m).map(|s| (
                s.active_raid,
                s.raid_over,
                s.in_village,
                s.raid_center
            )),
        ));
    }
    assert_eq!(
        walked,
        spawned.len(),
        "every raider closes in on the village:\n{}",
        report.join("\n")
    );
}
