//! `tick_server_travel` passes by a player that stands outside every portal. What it leaves out must change
//! nothing: the portal state after each tick equals what a walk over every guest leaves.
use super::hold_tests::{CONN, server};
use crate::game::Game;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;

const AT: [f64; 3] = [0.5, 100.0, 0.5];

/// The loop of `tick_server_travel` without the skip: `handle_server_portal` for every guest not on a trip.
fn walk_every_guest(game: &mut Game<'_>) {
    let Some(host) = game.lan.as_ref() else {
        return;
    };
    let conns: Vec<u32> = host
        .hub
        .guests
        .iter()
        .filter(|g| host.hub.here(g) && g.loaded && !g.dead && !g.spectator())
        .map(|g| g.conn)
        .collect();
    for conn in conns {
        if game.on_server_trip(conn) {
            continue;
        }
        let mut portal = game
            .lan
            .as_mut()
            .unwrap()
            .play
            .entry(conn)
            .or_default()
            .portal;
        std::mem::swap(&mut game.portals.player, &mut portal);
        game.handle_server_portal(conn);
        std::mem::swap(&mut game.portals.player, &mut portal);
        game.lan
            .as_mut()
            .unwrap()
            .play
            .entry(conn)
            .or_default()
            .portal = portal;
    }
}

fn place(game: &mut Game<'_>, name: &str, at: [i32; 3]) {
    let state = game.pack.assets.registry.default_state(name).unwrap();
    game.world.set(at[0], at[1], at[2], state).unwrap();
}

fn state_of(game: &Game<'_>) -> String {
    let play = game.lan.as_ref().unwrap().play.get(&CONN);
    format!(
        "{:?} trip {} won {}",
        play.map(|p| p.portal),
        game.on_server_trip(CONN),
        play.is_some_and(|p| p.won_game)
    )
}

/// The portal state after each of `ticks` ticks of a survival player at `AT`, `act` going first in each tick. With
/// `walk` every guest is handled, otherwise `tick_server_travel` runs. Like the engine, each tick ends with the
/// guest's previous position put at its position.
fn run(walk: bool, ticks: usize, act: impl Fn(&mut Game<'_>, usize)) -> Vec<String> {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    game.options.dedicated = Some(Vec::new());
    let body = Box::new(PlayerMotion::new(game.motion, Vec3::new(AT[0], AT[1], AT[2])).unwrap());
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.motion = Some(body));
    let mut seen = Vec::new();
    for tick in 0..ticks {
        act(&mut game, tick);
        if walk {
            walk_every_guest(&mut game);
        } else {
            game.tick_server_travel();
        }
        seen.push(state_of(&game));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.previous_position = g.position);
    }
    seen
}

#[test]
#[ignore = "daily"]
fn a_standing_player_is_passed_by_as_the_walk_leaves_it() {
    // Standing in the open, then a portal appears around it, then it walks into another one.
    let act = |game: &mut Game<'_>, tick: usize| match tick {
        0 => {
            place(game, "minecraft:nether_portal", [3, 100, 0]);
            place(game, "minecraft:nether_portal", [3, 101, 0]);
        }
        3 => {
            place(game, "minecraft:nether_portal", [0, 100, 0]);
            place(game, "minecraft:nether_portal", [0, 101, 0]);
        }
        6 => {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.position = [3.5, 100.0, 0.5]);
        }
        _ => {}
    };
    let seen = run(false, 9, act);
    assert_eq!(seen, run(true, 9, act));
    assert!(seen[2].contains("process: None"), "{}", seen[2]);
    assert!(seen[3].contains("process: Some"), "{}", seen[3]);
}

#[test]
#[ignore = "daily"]
fn a_cooldown_counts_down_for_a_standing_player_as_the_walk_counts_it() {
    let act = |game: &mut Game<'_>, tick: usize| {
        if tick == 0 {
            let play = game.lan.as_mut().unwrap().play.entry(CONN).or_default();
            play.portal.cooldown = 4;
        }
    };
    let seen = run(false, 6, act);
    assert_eq!(seen, run(true, 6, act));
    assert!(seen[0].contains("cooldown: 3"), "{}", seen[0]);
    assert!(seen[5].contains("cooldown: 0"), "{}", seen[5]);
}

#[test]
#[ignore = "daily"]
fn portal_blocks_near_finds_the_three_portal_blocks_and_nothing_else() {
    let mut resources = None;
    let (mut game, _rx) = server(&mut resources);
    let at = Vec3::new(AT[0], AT[1], AT[2]);
    assert!(!game.portal_blocks_near(at), "open air");
    place(&mut game, "minecraft:stone", [0, 101, 0]);
    assert!(!game.portal_blocks_near(at), "stone in the box");
    for name in [
        "minecraft:nether_portal",
        "minecraft:end_portal",
        "minecraft:end_gateway",
    ] {
        place(&mut game, name, [0, 101, 0]);
        assert!(game.portal_blocks_near(at), "{name} in the box");
        place(&mut game, "minecraft:air", [0, 101, 0]);
        place(&mut game, name, [2, 100, 0]);
        assert!(!game.portal_blocks_near(at), "{name} outside the box");
        place(&mut game, "minecraft:air", [2, 100, 0]);
    }
}
