//! Plain elytra glides, from the packets the server received, through the packet bench
//! (prediction_packets_tests.rs): honest ones leave nothing in the anticheat's log, and what a
//! glide doesn't give is logged and no more.
use super::prediction_packets_tests::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::first_person::Hand;
use horizon_core::geometry::Vec3;

const START: Vec3 = Vec3::new(14.5, FLOOR as f64 + 60.0, 14.5);
/// The client's tick that jumps to open its elytra, falling.
const OPEN: usize = 3;

/// A flight: `ticks` client ticks, each as `script` says (keys, yaw, pitch, a click, a lie, and
/// whether the server ticks after it).
struct Flight {
    ticks: usize,
    /// Server ticks' packets reach the client this many of its ticks late.
    lag: u64,
    /// Every check restricts from its first flag.
    strict: bool,
}

#[derive(Debug)]
struct Flown {
    lines: Vec<String>,
    levels: usize,
    teleports: u32,
    glided: u32,
    boosted: u32,
}

fn fly(
    build: fn(&mut dyn FnMut(i32, i32, i32, &str)),
    flight: Flight,
    held: Option<Held>,
    script: impl Fn(usize) -> Step,
) -> Flown {
    let mut out = None;
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            let mut bench = Bench::new(game, &mut |put| build(put), START);
            if let Some(held) = held {
                bench.give(game, held, Hand::Main);
            }
            if flight.strict {
                bench.configure(game, |c| {
                    c.prediction.mode = horizon_anticheat::CheckMode::FlagAndTemporaryRestriction;
                    (c.prediction.restrict, c.prediction.alert) = (0.0, 0.0);
                    c.prediction.min_samples = 1;
                    (c.blatant.restrict, c.blatant.alert) = (0.0, 0.0);
                });
            }
            (bench.lag, bench.teleports) = (flight.lag, 0);
            bench.client_tick(game, 0, 0.0, 0.0, Some(Act::Elytra(true)), None);
            bench.server_tick(game);
            for i in 0..flight.ticks {
                let (mut input, yaw, pitch, act, lie, heard) = script(i);
                if i == OPEN {
                    input |= JUMP;
                }
                bench.client_tick(game, input, yaw, pitch, act, lie);
                if heard {
                    bench.server_tick(game);
                }
            }
            for _ in 0..flight.lag + 3 {
                bench.server_tick(game);
            }
            let levels = bench.prediction_ticks.len() + bench.blatant_ticks.len();
            let (teleports, glided, boosted) = (bench.teleports, bench.glided, bench.boosted);
            out = Some(Flown {
                lines: bench.finish(game),
                levels,
                teleports,
                glided,
                boosted,
            });
        });
    });
    out.expect("the game ran")
}

/// An open sky over a stone floor, within the chunks the client has.
fn sky(put: &mut dyn FnMut(i32, i32, i32, &str)) {
    for x in 0..48 {
        for z in 0..48 {
            put(x, FLOOR - 1, z, "minecraft:stone");
        }
    }
}

/// The sky, with a pool under it.
fn lake(put: &mut dyn FnMut(i32, i32, i32, &str)) {
    sky(put);
    for x in 0..48 {
        for z in 0..48 {
            for y in FLOOR..FLOOR + 6 {
                put(x, y, z, "minecraft:water");
            }
        }
    }
}

/// The sky, with lava under it.
fn lava(put: &mut dyn FnMut(i32, i32, i32, &str)) {
    sky(put);
    for x in 0..48 {
        for z in 0..48 {
            put(x, FLOOR, z, "minecraft:lava");
        }
    }
}

/// The sky, with a wall across the way.
fn wall(put: &mut dyn FnMut(i32, i32, i32, &str)) {
    sky(put);
    for x in 0..48 {
        for y in FLOOR..FLOOR + 64 {
            put(x, y, 30, "minecraft:stone");
        }
    }
}

/// Circles, so the flight stays over the chunks the client has.
fn circling(i: usize) -> f32 {
    (i as f32 * 9.0 + 180.0).rem_euclid(360.0) - 180.0
}

/// Ticks of a lag spike: heard by the server at once.
fn heard(i: usize, bursts: bool) -> bool {
    !bursts || i % 25 >= 8
}

/// Honest glides, heard at once, late and in bursts: diving and climbing until the landing and
/// the walk after it, into water, into lava, into a wall, and with the elytra taken off on the way.
/// None leaves a line of any check in the log, though every check restricts from its first flag.
#[test]
#[ignore = "daily"]
fn an_honest_glide_is_not_flagged() {
    let mut flagged = Vec::new();
    for (lag, bursts) in [(0, false), (4, false), (15, false), (3, true)] {
        let flight = || Flight {
            ticks: 220,
            lag,
            strict: true,
        };
        let dive = |i: usize| -> Step {
            let pitch = if i / 20 % 2 == 0 { 35.0 } else { -20.0 };
            (FORWARD, circling(i), pitch, None, None, heard(i, bursts))
        };
        let glide_down =
            |i: usize| -> Step { (FORWARD, circling(i), 25.0, None, None, heard(i, bursts)) };
        let ahead = |i: usize| -> Step { (FORWARD, 0.0, 20.0, None, None, heard(i, bursts)) };
        let off = |i: usize| -> Step {
            let act = (i == 30).then_some(Act::Elytra(false));
            (FORWARD, circling(i), 10.0, act, None, heard(i, bursts))
        };
        for (name, flown) in [
            ("diving and climbing", fly(sky, flight(), None, dive)),
            ("landing", fly(sky, flight(), None, glide_down)),
            ("into water", fly(lake, flight(), None, glide_down)),
            ("into lava", fly(lava, flight(), None, glide_down)),
            ("into a wall", fly(wall, flight(), None, ahead)),
            ("elytra taken off", fly(sky, flight(), None, off)),
        ] {
            let name = format!("{name}, lag {lag}, bursts {bursts}");
            assert!(flown.glided > 10, "{name}: glided {}", flown.glided);
            if !flown.lines.is_empty() || flown.levels > 0 {
                flagged.push(format!(
                    "{name}: {} lines, {} teleports, the first:\n{}",
                    flown.lines.len(),
                    flown.teleports,
                    flown
                        .lines
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
        }
    }
    assert!(flagged.is_empty(), "{}", flagged.join("\n\n"));
}

/// Honest rocket boosts: the client flies on with a rocket the server has already ended for as
/// long as its latency, longer than the rocket lasts at the worst.
#[test]
#[ignore = "daily"]
fn an_honest_boosted_glide_is_not_flagged() {
    let mut flagged = Vec::new();
    for (lag, bursts) in [(0, false), (6, false), (20, false), (50, false), (3, true)] {
        let flight = Flight {
            ticks: 180,
            lag,
            strict: true,
        };
        let flown = fly(sky, flight, Some(Held::Rocket), |i| {
            let act = (i == 20 || i == 90).then_some(Act::Use(Hand::Main));
            (FORWARD, circling(i), 0.0, act, None, heard(i, bursts))
        });
        let name = format!("lag {lag}, bursts {bursts}");
        assert!(flown.boosted > 10, "{name}: boosted {}", flown.boosted);
        if !flown.lines.is_empty() || flown.levels > 0 {
            flagged.push(format!(
                "{name}: {} lines, {} teleports, the first:\n{}",
                flown.lines.len(),
                flown.teleports,
                flown
                    .lines
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
    }
    assert!(flagged.is_empty(), "{}", flagged.join("\n\n"));
}

/// Speed a glide doesn't give is logged, under lag too, and nothing else happens though every
/// check restricts from its first flag: no level, no setback.
#[test]
#[ignore = "daily"]
fn a_glide_the_replay_does_not_give_is_logged_only() {
    for lag in [0, 8] {
        let flight = Flight {
            ticks: 120,
            lag,
            strict: true,
        };
        let flown = fly(sky, flight, None, |i| {
            // The bench counts the client ticks it played before the script.
            let lie = (i > 10 && i % 20 == 0).then_some(Lie::Launch(16 + i, [0.0, 0.6, 0.0]));
            (FORWARD, circling(i), 0.0, None, lie, true)
        });
        let glide = flown
            .lines
            .iter()
            .filter(|l| l.contains(" gliding, would fail prediction: "))
            .count();
        assert!(glide >= 2, "lag {lag}: {:#?}", flown.lines);
        let glides = flown
            .lines
            .iter()
            .all(|l| l.contains(" gliding, would fail "));
        assert!(glides, "lag {lag}: {:#?}", flown.lines);
        assert_eq!((flown.levels, flown.teleports), (0, 0), "lag {lag}");
    }
}

/// One push the replay doesn't have is one line of each check: the replay takes the client's
/// speed, and doesn't write the same push again on the turns after it.
#[test]
#[ignore = "daily"]
fn one_push_in_a_glide_is_one_line() {
    let flight = Flight {
        ticks: 120,
        lag: 0,
        strict: true,
    };
    let flown = fly(sky, flight, None, |i| {
        let lie = (i == 30).then_some(Lie::Launch(46, [0.0, 0.6, 0.0]));
        (FORWARD, circling(i), 0.0, None, lie, true)
    });
    let lines = |check: &str| {
        let line = format!(" gliding, would fail {check}: ");
        flown.lines.iter().filter(|l| l.contains(&line)).count()
    };
    assert_eq!(lines("prediction"), 1, "{:#?}", flown.lines);
    assert!(lines("blatant") <= 1, "{:#?}", flown.lines);
}
