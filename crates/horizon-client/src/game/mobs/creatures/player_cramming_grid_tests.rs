//! The cramming check read from the indexes of the boxes counts what the walk over
//! every guest and mob counts, through guests moving, dying, flying, climbing, spectating, riding, leaving the level,
//! changing teams with collision rules and being written between the checks, and mobs moving, riding and going; a
//! dense crowd takes the very same cramming damage tick by tick with the indexes and with the walk. Needs prepared resources (`HORIZON_TEST_RESOURCES`), like the other guest
//! turn tests.
use super::TEST_GRID;
use crate::game::lan_mobs::view_tests::{cmd, game_of, rec};
use crate::game::*;
use horizon_client::{gamerules::Value, mobs::Mob};
use horizon_core::geometry::Vec3;

/// A small deterministic generator (xorshift), so a failure repeats.
struct Rng(u64);
impl Rng {
    fn step(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.step() % n
    }
    fn unit(&mut self) -> f64 {
        (self.step() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// A spot in the crowded square (x and z 7 to 10), often on a block's edge.
    fn spot(&mut self) -> Vec3 {
        let mut c = || match self.below(4) {
            0 => 7.0 + self.below(4) as f64,
            1 => 7.3 + self.below(3) as f64,
            _ => 7.0 + self.unit() * 3.0,
        };
        let (x, z) = (c(), c());
        let y = [100.0, 100.0, 100.0, 100.5, 101.2][self.below(5) as usize];
        Vec3::new(x, y, z)
    }
}

/// Guests `(conn, name, x)` named `G<n>`, all on the stone floor.
fn named(count: u32, x: impl Fn(u32) -> f64) -> (Vec<String>, Vec<f64>) {
    (
        (0..count).map(|i| format!("G{i}")).collect(),
        (0..count).map(x).collect(),
    )
}

fn guests<'a>(names: &'a [String], xs: &[f64]) -> Vec<(u32, &'a str, f64)> {
    names
        .iter()
        .zip(xs)
        .enumerate()
        .map(|(i, (n, &x))| (i as u32 + 2, n.as_str(), x))
        .collect()
}

/// Three teams with the collision rules that leave someone out (`never`, `pushOwnTeam`, `pushOtherTeams`).
fn teams(game: &mut Game<'_>) {
    for (team, rule) in [
        ("red", "never"),
        ("blue", "pushOwnTeam"),
        ("green", "pushOtherTeams"),
    ] {
        cmd(game, &format!("team add {team}"));
        cmd(game, &format!("team modify {team} collisionRule {rule}"));
    }
}

/// The indexes count what the walk counts for every guest in every state.
#[test]
#[ignore = "daily"]
fn the_indexes_count_what_the_walk_counts() {
    const LIMIT: usize = 3;
    TEST_GRID.set(Some(true));
    let (names, xs) = named(40, |i| 2.5 + f64::from(i % 28));
    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &guests(&names, &xs));
    game.world.random = horizon_core::random::LevelRandom::for_level(
        horizon_core::random::LegacyRandom::new(12345),
    );
    game.tick_guests();
    assert!(
        game.ui
            .rules
            .set("max_entity_cramming", Value::Int(LIMIT as i32))
    );
    teams(&mut game);
    let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    // More cows than the mobs a check walks (`FEW_MOBS`): the grid of their boxes answers too.
    for id in 0..24 {
        let at = rng.spot();
        game.mobs.push(Mob::new(9000 + id, cow.clone(), at, 0.0));
    }
    let conns: Vec<u32> = (0..names.len() as u32).map(|i| i + 2).collect();
    let (mut compared, mut crowded) = (0, 0);
    for step in 0..80 {
        // A few changes before the turns, more between them.
        for _ in 0..(4 + rng.below(12)) {
            change(&mut game, &mut rng, &names, &conns);
        }
        for &conn in &conns {
            if rng.below(3) == 0 {
                change(&mut game, &mut rng, &names, &conns);
            }
            let counts = game
                .as_guest(conn, |g| {
                    let own = g.player.as_ref().map(|p| p.bounds())?;
                    Some((g.cramming_crowd(own, true), g.cramming_crowd(own, false)))
                })
                .flatten();
            let Some((grid, walk)) = counts else {
                continue;
            };
            assert_eq!(
                grid, walk,
                "step {step}, guest {conn}: indexes (left) against the walk (right)"
            );
            compared += 1;
            if walk.all >= LIMIT {
                crowded += 1;
            }
        }
    }
    TEST_GRID.set(None);
    eprintln!("{compared} checks compared, {crowded} of them full");
    assert!(
        compared > 1000 && crowded > 50,
        "the crowd was not crowded enough: {compared} / {crowded}"
    );
}

/// One random change of a guest, a team or a mob.
fn change(game: &mut Game<'_>, rng: &mut Rng, names: &[String], conns: &[u32]) {
    let conn = conns[rng.below(conns.len() as u64) as usize];
    match rng.below(16) {
        0 => rec(game, conn, |g| g.dead = !g.dead),
        1 => rec(game, conn, |g| {
            g.game_mode = if g.game_mode == 3 { 0 } else { 3 }
        }),
        2 => rec(game, conn, |g| g.abilities.flying = !g.abilities.flying),
        3 => rec(game, conn, |g| {
            if let Some(m) = g.motion.as_mut() {
                m.on_climbable = !m.on_climbable;
            }
        }),
        4 => rec(game, conn, |g| {
            g.vehicle = if g.vehicle.is_some() {
                None
            } else {
                Some(4242)
            }
        }),
        5 => rec(game, conn, |g| g.loaded = !g.loaded),
        6 if rng.below(4) == 0 => rec(game, conn, |g| g.placed = !g.placed),
        7 => rec(game, conn, |g| g.sneaking = !g.sneaking),
        8 => {
            let name = &names[(conn - 2) as usize];
            match rng.below(4) {
                0 => {
                    let _ = game.score.board.remove_from_team(name);
                }
                k => {
                    let team = ["red", "blue", "green"][k as usize - 1];
                    let _ = game.score.board.add_to_team(name, team);
                }
            }
        }
        9 => {
            if !game.mobs.is_empty() {
                let j = rng.below(game.mobs.len() as u64) as usize;
                let at = rng.spot();
                game.mobs[j].position = at;
            }
        }
        10 => {
            if !game.mobs.is_empty() {
                let j = rng.below(game.mobs.len() as u64) as usize;
                let m = &mut game.mobs[j];
                m.extra.mount = if m.extra.mount.is_some() {
                    None
                } else {
                    Some(4243)
                };
            }
        }
        11 if rng.below(3) == 0 => {
            if !game.mobs.is_empty() {
                let j = rng.below(game.mobs.len() as u64) as usize;
                let m = &mut game.mobs[j];
                m.removed = !m.removed;
            }
        }
        _ => {
            let at = rng.spot();
            rec(game, conn, |g| g.position = [at.x, at.y, at.z]);
        }
    }
}

/// Every guest's health and hurt clocks, tick by tick, as text (floats as bits).
fn crowd_run(grid: bool) -> (Vec<String>, usize) {
    TEST_GRID.set(Some(grid));
    // Thirty guests on four spots a step apart, twenty cows among them (more than a check walks): everyone's box is
    // full with the rule at 4.
    let (names, xs) = named(30, |i| 8.3 + f64::from(i % 2) * 0.3);
    let mut resources = None;
    let (mut game, _received) = game_of(&mut resources, &guests(&names, &xs));
    game.world.random =
        horizon_core::random::LevelRandom::for_level(horizon_core::random::LegacyRandom::new(777));
    game.tick_guests();
    assert!(game.ui.rules.set("max_entity_cramming", Value::Int(4)));
    teams(&mut game);
    for (i, name) in names.iter().enumerate() {
        match i % 7 {
            0 => {
                let _ = game.score.board.add_to_team(name, "red");
            }
            1 => {
                let _ = game.score.board.add_to_team(name, "blue");
            }
            2 => rec(&mut game, i as u32 + 2, |g| g.vehicle = Some(4242)),
            3 => rec(&mut game, i as u32 + 2, |g| g.position[2] += 0.3),
            _ => {}
        }
    }
    let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    for id in 0..20 {
        let at = Vec3::new(8.3 + f64::from(id % 2) * 0.3, 100.0, 8.5);
        game.mobs.push(Mob::new(9000 + id, cow.clone(), at, 0.0));
    }
    let look = |game: &Game<'_>| {
        let mut text = String::new();
        for g in game.lan.as_ref().unwrap().hub.guests.iter() {
            let body = g.motion.as_ref().map(|m| {
                let h = &m.health;
                (
                    h.health().to_bits(),
                    h.hurt.cooldown,
                    h.hurt.hurt_time,
                    h.invulnerable_time,
                )
            });
            text.push_str(&format!(
                "[{} hp={:08x} dead={} body={body:?}]",
                g.conn,
                g.health.to_bits(),
                g.dead
            ));
        }
        text
    };
    let mut log = vec![look(&game)];
    for _ in 0..30 {
        game.tick_guests();
        log.push(look(&game));
    }
    let hurt = game
        .lan
        .as_ref()
        .unwrap()
        .hub
        .guests
        .iter()
        .filter(|g| g.motion.as_ref().is_some_and(|m| m.health.health() < 20.0))
        .count();
    TEST_GRID.set(None);
    (log, hurt)
}

/// A dense crowd takes the same cramming damage, tick by tick, with the indexes and with the walk.
#[test]
#[ignore = "daily"]
fn a_dense_crowd_is_hurt_alike_with_the_indexes_and_the_walk() {
    let (walk, walk_hurt) = crowd_run(false);
    let (grid, grid_hurt) = crowd_run(true);
    assert_eq!(walk.len(), grid.len());
    for (tick, (a, b)) in walk.iter().zip(&grid).enumerate() {
        assert_eq!(
            a, b,
            "tick {tick}: the walk (left) against the indexes (right)"
        );
    }
    assert_eq!(walk_hurt, grid_hurt);
    assert!(
        walk_hurt >= 10,
        "most of the crowd is crammed: {walk_hurt} hurt"
    );
}
