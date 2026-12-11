//! `for_each_player_meeting` (the splash potion's player loop) calls `f` for exactly the players `for_each_player`
//! would reach whose box meets the area, in the same order, also from inside a guest's turn, and enters no guest
//! whose box cannot meet it. Needs prepared resources (`HORIZON_TEST_RESOURCES`), like the other guest turn tests.
use crate::game::lan_actions::LOCAL_SWAPS;
use crate::game::lan_mobs::view_tests::{game_of, rec};
use crate::game::*;
use horizon_core::geometry::{Aabb, Vec3};

/// Guests `G0..` one block apart along x on the stone floor.
fn crowd(count: u32) -> (Vec<String>, Vec<f64>) {
    (
        (0..count).map(|i| format!("G{i}")).collect(),
        (0..count).map(|i| 2.5 + f64::from(i)).collect(),
    )
}

/// The box of the player in play (the host's or the guest whose turn runs).
fn own_box(game: &Game<'_>) -> Option<Aabb> {
    let p = game.player.as_ref()?;
    let w = f64::from(p.dimensions.width) / 2.0;
    Some(Aabb::new(
        Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
        Vec3::new(
            p.position.x + w,
            p.position.y + f64::from(p.dimensions.height),
            p.position.z + w,
        ),
    ))
}

/// Who each loop reaches with a box meeting `area` (the acting player as `None`), and the turns the new loop entered.
fn both(game: &mut Game<'_>, area: Aabb) -> (Vec<Option<u32>>, Vec<Option<u32>>, u32) {
    let mut old = Vec::new();
    game.for_each_player(|g| {
        if own_box(g).is_some_and(|b| b.intersects(area)) {
            old.push(g.lan_acting);
        }
    });
    let swaps_before = LOCAL_SWAPS.get();
    let mut new = Vec::new();
    game.for_each_player_meeting(area, |g| {
        if own_box(g).is_some_and(|b| b.intersects(area)) {
            new.push(g.lan_acting);
        }
    });
    (old, new, LOCAL_SWAPS.get() - swaps_before)
}

#[test]
#[ignore = "daily"]
fn the_meeting_loop_reaches_whom_the_full_loop_reaches() {
    let (names, xs) = crowd(28);
    let guests: Vec<(u32, &str, f64)> = names
        .iter()
        .zip(&xs)
        .enumerate()
        .map(|(i, (n, &x))| (i as u32 + 2, n.as_str(), x))
        .collect();
    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &guests);
    for _ in 0..3 {
        game.tick_lan_packets();
        game.tick_guests();
    }
    // A splash's reach (potion box grown by 4, 2, 4) at several places, and one far from everyone.
    for x in [0.0, 6.3, 13.9, 20.5, 29.75, 500.0] {
        let at = Vec3::new(x, 100.0, 8.5);
        let area = Aabb::new(
            Vec3::new(at.x - 0.125, at.y, at.z - 0.125),
            Vec3::new(at.x + 0.125, at.y + 0.25, at.z + 0.125),
        )
        .inflate(Vec3::new(4.0, 2.0, 4.0));
        let (old, new, swaps) = both(&mut game, area);
        assert_eq!(old, new, "players reached at x {x}");
        assert!(
            swaps <= 12,
            "the loop entered {swaps} guests for a splash at x {x}"
        );
    }
    // From inside a guest's turn: that guest is reached by both, wherever its row says it stands.
    let area = Aabb::new(Vec3::new(4.0, 99.0, 6.0), Vec3::new(8.0, 103.0, 11.0));
    let inside = game
        .as_guest(5, |g| {
            let (old, new, _) = both(g, area);
            (old, new)
        })
        .expect("guest 5 takes a turn");
    assert_eq!(inside.0, inside.1, "players reached from guest 5's turn");
}

/// `count` guests spread over a wide field (some beside each other, some far off), so that the box index has rows to
/// choose from. The positions are written through the list, as a move would.
fn spread(game: &mut Game<'_>, count: u32) {
    for conn in 2..2 + count {
        let i = conn as i32;
        let (x, z) = (
            f64::from(i * 7 % 200) - 60.0,
            f64::from(i * 13 % 150) - 40.0,
        );
        rec(game, conn, |g| g.position = [x, 100.0, z]);
    }
}

fn field(count: u32) -> Vec<(u32, String, f64)> {
    (2..2 + count)
        .map(|conn| (conn, format!("G{conn}"), 2.5 + f64::from(conn % 28)))
        .collect()
}

/// The guests a wind burst swaps in, the ones an explosion's packet reaches and the ones a sword sweep hits, from the
/// box index, are the ones a walk over every guest finds, in the same order: at many places, with several radii, over a
/// crowd spread across a field (and the guests that are dead, unloaded or not in the level left out in both).
#[test]
#[ignore = "daily"]
fn wind_explosion_and_sweep_audiences_from_the_box_index_match_the_walk() {
    let names = field(150);
    let list: Vec<(u32, &str, f64)> = names.iter().map(|(c, n, x)| (*c, n.as_str(), *x)).collect();
    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &list);
    spread(&mut game, 150);
    rec(&mut game, 20, |g| g.dead = true);
    rec(&mut game, 21, |g| g.loaded = false);
    let mut centers = vec![
        [0.0, 100.0, 0.0],
        [10.0, 100.0, 10.0],
        [-60.0, 100.0, -40.0],
        [139.0, 100.0, 109.0],
    ];
    centers.extend((0..30).map(|i| {
        [
            f64::from(i * 11 % 190) - 50.0,
            100.0 + f64::from(i % 5),
            f64::from(i * 17 % 150) - 40.0,
        ]
    }));
    // Reach exactly at a guest: its position, and a point a reach away from it.
    let first = game.lan.as_ref().unwrap().hub.guests[0].position;
    centers.push(first);
    centers.push([first[0] + 2.4, first[1], first[2]]);
    let mut swept_somebody = false;
    for center in centers {
        for radius in [1.2f32, 3.0, 6.0] {
            assert_eq!(
                game.wind_reach_guests(center, radius),
                game.wind_reach_guests_walk(center, radius),
                "wind burst at {center:?}, radius {radius}"
            );
        }
        let host = game.lan.as_ref().unwrap();
        assert_eq!(
            crate::game::lan_particles::explosion_audience(host, center),
            crate::game::lan_particles::explosion_audience_walk(host, center),
            "explosion at {center:?}"
        );
        let from = Vec3::new(center[0], center[1], center[2]);
        let hit_box = Aabb::new(
            Vec3::new(center[0] - 1.5, center[1] - 0.5, center[2] - 1.5),
            Vec3::new(center[0] + 1.5, center[1] + 2.0, center[2] + 1.5),
        );
        for attacker in [None, Some(7)] {
            let indexed = crate::game::lan_pvp::swept_guests(host, from, hit_box, attacker);
            swept_somebody |= !indexed.is_empty();
            assert_eq!(
                indexed,
                crate::game::lan_pvp::swept_guests_walk(host, from, hit_box, attacker),
                "sweep at {center:?}, attacker {attacker:?}"
            );
        }
    }
    assert!(swept_somebody, "a sweep reaches somebody");
}
