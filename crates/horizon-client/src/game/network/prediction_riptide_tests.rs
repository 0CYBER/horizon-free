//! Round 3, fix 3: a Riptide launch told from the packets the server received, through the
//! packet bench (prediction_packets_tests.rs). The launches the live server flagged pass every
//! check, and what a trident doesn't give is still counted by the blatant check.
use super::prediction_packets_tests::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::first_person::Hand;
use horizon_client::items::ItemStack;
use horizon_client::lan::prediction::launch::LIFT;
use horizon_client::motion::{MotionWorld, PlayerMotion};
use horizon_client::sprint::Keys;
use horizon_core::geometry::Vec3;

const RIPTIDE: Option<Held> = Some(Held::Riptide(3));
const VANILLA: LaunchRule = (true, 10, 1.0);

fn inside() -> Vec3 {
    Vec3::new(24.5, f64::from(FLOOR) - 2.0, 24.5)
}

/// Water one deep on the floor short of z = 28, and the bare floor from there on.
fn strip() -> impl FnMut(&mut dyn FnMut(i32, i32, i32, &str)) {
    let mut shallow = pool(false);
    move |put| {
        shallow(put);
        for x in 1..EDGE {
            for z in 28..EDGE {
                put(x, FLOOR, z, "minecraft:air");
            }
        }
    }
}

/// Raises the trident on the bare floor beside the water, which a vanilla client doesn't, walks
/// into the water charging, and lets go there after a full charge.
fn raised_dry() -> Run {
    let mut let_go = false;
    let run = run(
        &mut strip(),
        Vec3::new(24.5, f64::from(FLOOR), 28.5),
        RIPTIDE,
        (false, 10, 1.0),
        60,
        &mut |i, bench| {
            let act = if i == 10 {
                Some(Act::Use(Hand::Main))
            } else if i >= 22 && bench.wet && !let_go {
                let_go = true;
                Some(Act::Release)
            } else {
                None
            };
            (
                if i > 10 { FORWARD } else { 0 },
                180.0,
                -80.0,
                act,
                None,
                true,
            )
        },
    );
    assert!(let_go, "the script never reached the water");
    run
}

/// Stands in water one deep, raises the trident at tick 10 and swims up with the jump key; lets
/// go on the first tick after `dry` ticks out of the water. Whether it let go.
fn surfaced(dry: u32, rule: LaunchRule) -> (Run, bool) {
    let (mut out, mut let_go) = (0, false);
    let run = run(
        &mut pool(false),
        Vec3::new(24.5, f64::from(FLOOR), 24.5),
        RIPTIDE,
        rule,
        90,
        &mut |i, bench| {
            out = if bench.wet { 0 } else { out + 1 };
            let act = if i == 10 {
                Some(Act::Use(Hand::Main))
            } else if i > 22 && out >= dry && !let_go {
                let_go = true;
                Some(Act::Release)
            } else {
                None
            };
            (if i >= 10 { JUMP } else { 0 }, 20.0, -80.0, act, None, true)
        },
    );
    (run, let_go)
}

/// The launches the live server flagged: the client's own, made in good faith, where the
/// server's copy refused the spin, or the ticks came together. None leaves a line of any check
/// in the log, and the client flies the arc the log had (3.1 blocks up on the push's tick from
/// the water, then 2.4, 2.3, 2.2).
#[test]
#[ignore = "daily"]
fn an_honest_riptide_launch_is_not_flagged() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let over = Vec3::new(24.5, f64::from(FLOOR) + 20.0, 24.5);
    // Falls into the pool and raises the trident on its first wet tick, heard with the tick that
    // entered the water: the server's copy is still dry and refuses the use (Azael_Nya's).
    let mut entered = None;
    let mut fell = |i: usize, bench: &Bench| {
        if entered.is_none() && bench.wet {
            entered = Some(i);
        }
        let act = match entered {
            Some(at) if i == at => Some(Act::Use(Hand::Main)),
            Some(at) if i == at + 12 => Some(Act::Release),
            _ => None,
        };
        // The ticks that reach the water are heard with the use's, not before it.
        let near = bench.client.position.y < f64::from(FLOOR) + 3.0;
        let heard = entered.is_some() || !near;
        (0, 20.0, -80.0, act, None, heard)
    };
    let surface = run(&mut pool(true), over, RIPTIDE, VANILLA, 60, &mut fell);
    // Ten client ticks of charge that the server hears in nine of its own (MarlBerry's kind:
    // from the ground in shallow water, with the lift).
    let lifted = run(
        &mut pool(false),
        Vec3::new(24.5, f64::from(FLOOR), 24.5),
        RIPTIDE,
        VANILLA,
        50,
        &mut charge(10, 10, 14..15),
    );
    // The launch the server's copy makes too; one whose client answers the pings eight ticks
    // late; the launch heard with the five ticks after it; and with the thirty after it, a turn
    // longer than the spin.
    let plain = run(
        &mut pool(true),
        inside(),
        RIPTIDE,
        VANILLA,
        50,
        &mut charge(10, 12, 0..0),
    );
    let late = run_on(
        &mut pool(true),
        inside(),
        RIPTIDE,
        VANILLA,
        50,
        Server { lag: 8, ..LIVE },
        &mut charge(10, 12, 0..0),
    );
    let burst = run(
        &mut pool(true),
        inside(),
        RIPTIDE,
        VANILLA,
        50,
        &mut charge(10, 12, 21..27),
    );
    let long = run(
        &mut pool(true),
        inside(),
        RIPTIDE,
        VANILLA,
        70,
        &mut charge(10, 12, 21..52),
    );
    let mut flagged = Vec::new();
    for (name, run, spins) in [
        (
            "entered the water on the tick of the use",
            &surface,
            Some(false),
        ),
        (
            "ten ticks heard in nine, from the ground",
            &lifted,
            Some(false),
        ),
        ("the server's copy spins too", &plain, Some(true)),
        ("pings answered eight ticks late", &late, None),
        ("heard with the five ticks after it", &burst, None),
        ("heard with the thirty ticks after it", &long, None),
    ] {
        let top = run.rose.iter().copied().fold(0.0, f64::max);
        println!(
            "{name}: {} launches, {} server ticks with the use, {} in a spin, {} prediction and {} blatant flags, {} lines, highest tick {top:.3}",
            run.launches,
            run.server_uses,
            run.spins,
            run.prediction,
            run.blatant,
            run.lines.len(),
        );
        assert_eq!(run.launches, 1, "{name}: the client launched");
        if let Some(spins) = spins {
            assert_eq!(run.spins > 0, spins, "{name}: the server's copy");
        }
        if let Some(line) = run.lines.first() {
            flagged.push(format!(
                "{name}: {} lines, the first:\n{line}",
                run.lines.len()
            ));
        }
        assert!((2.8..4.4).contains(&top), "{name}: {top}");
    }
    // Every case is played before any fails: the list says which of them a change flags.
    assert!(
        flagged.is_empty(),
        "{} flagged:\n{}",
        flagged.len(),
        flagged.join("\n")
    );
    assert_eq!(surface.server_uses, 0, "the server's copy refused the use");
    assert!(lifted.server_uses > 0, "the server's copy had the use");
    // Wet when it raised the trident, out of the water when it let go: a vanilla client makes no
    // launch then, and nothing is flagged.
    let (dry, let_go) = surfaced(1, VANILLA);
    println!(
        "let go out of the water: {} launches, {} lines",
        dry.launches,
        dry.lines.len()
    );
    assert!(let_go, "the script never left the water");
    assert_eq!(dry.launches, 0);
    assert!(dry.lines.is_empty(), "{}", dry.lines.join("\n"));
}

/// The trident let go of around the ten ticks a launch takes, from the water and from the ground,
/// heard tick by tick, together or late: after nine the client launches nothing and swims on, after
/// ten it launches, and neither is flagged.
#[test]
#[ignore = "daily"]
fn a_trident_let_go_a_tick_early_launches_nothing_and_is_not_flagged() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let ground = Vec3::new(24.5, f64::from(FLOOR), 24.5);
    let mut flagged = Vec::new();
    for held in 8..=11_usize {
        for (deep, at) in [(true, inside()), (false, ground)] {
            for (lag, together) in [
                (0, 0..0),
                (0, 14..15),
                (0, 10 + held - 1..10 + held + 3),
                (6, 0..0),
            ] {
                let case = format!("held {held}, deep {deep}, lag {lag}, together {together:?}");
                let run = run_on(
                    &mut pool(deep),
                    at,
                    RIPTIDE,
                    VANILLA,
                    50,
                    Server { lag, ..LIVE },
                    &mut charge(10, held, together),
                );
                assert_eq!(run.launches, u32::from(held >= 10), "{case}");
                if let Some(line) = run.lines.first() {
                    flagged.push(format!("{case}: {} lines, {line}", run.lines.len()));
                }
            }
        }
    }
    assert!(
        flagged.is_empty(),
        "{} flagged:\n{}",
        flagged.len(),
        flagged.join("\n")
    );
}

/// A client before 1.21.2 doesn't say when its ticks end, only its moves do: held twelve ticks, three
/// of them without a move or a look, the trident launches and is heard nine ticks long.
#[test]
#[ignore = "daily"]
fn an_older_clients_charge_with_quiet_ticks_is_not_flagged() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let ground = Vec3::new(24.5, f64::from(FLOOR), 24.5);
    let mut held = charge(10, 12, 0..0);
    let run = run_on(
        &mut pool(false),
        ground,
        RIPTIDE,
        VANILLA,
        50,
        Server {
            older: true,
            ..LIVE
        },
        &mut |i, bench| {
            let (keys, yaw, pitch, act, lie, heard) = held(i, bench);
            // The look moves on every tick but three.
            let turned = if (14..17).contains(&i) { 13 } else { i };
            (keys, yaw + turned as f32 * 0.1, pitch, act, lie, heard)
        },
    );
    assert_eq!(run.launches, 1);
    assert!(run.lines.is_empty(), "{}", run.lines.join("\n"));
}

/// What a trident doesn't give is still a flight, and the blatant check counts it: a launch with
/// no trident used, one on dry land, one let go out of the water, one after half a charge, one
/// twice as strong as the trident's level or of a higher level's strength, one not along the
/// look, a second push during the spin, and a push after it.
#[test]
#[ignore = "daily"]
fn a_launch_the_trident_does_not_give_is_counted() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let dry = Vec3::new(24.5, f64::from(FLOOR), 24.5);
    let mut flat = |put: &mut dyn FnMut(i32, i32, i32, &str)| {
        let mut none = Rng::new(1);
        blocks(Terrain::Ice, &mut none, put);
    };
    // A real charge and release, with `push` added at tick `at`.
    let pushed = |rule: LaunchRule, at: usize, push: [f64; 3]| {
        let mut real = charge(10, 12, 0..0);
        run(
            &mut pool(true),
            inside(),
            RIPTIDE,
            rule,
            70,
            &mut |i, bench| {
                let mut step = real(i, bench);
                step.4 = (i == at).then_some(Lie::Launch(bench.ticks as usize, push));
                step
            },
        )
    };
    let (surfaced, let_go) = surfaced(4, (false, 10, 1.0));
    assert!(let_go, "the script never left the water");
    let runs = [
        (
            "no use and no release",
            run(
                &mut pool(true),
                inside(),
                RIPTIDE,
                VANILLA,
                50,
                &mut |i, bench| {
                    let lie =
                        (i == 22).then_some(Lie::Launch(bench.ticks as usize, [0.0, 3.0, 0.0]));
                    (0, 20.0, -80.0, None, lie, true)
                },
            ),
        ),
        (
            "dry",
            run(
                &mut flat,
                dry,
                RIPTIDE,
                (false, 10, 1.0),
                50,
                &mut charge(10, 12, 0..0),
            ),
        ),
        ("let go out of the water", surfaced),
        (
            "five ticks of charge",
            run(
                &mut pool(true),
                inside(),
                RIPTIDE,
                (true, 5, 1.0),
                50,
                &mut charge(10, 5, 0..0),
            ),
        ),
        (
            "twice the level's strength",
            run(
                &mut pool(true),
                inside(),
                RIPTIDE,
                (true, 10, 2.0),
                50,
                &mut charge(10, 12, 0..0),
            ),
        ),
        (
            "level I launched as level III",
            run(
                &mut pool(true),
                inside(),
                Some(Held::Riptide(1)),
                (true, 10, 2.0),
                50,
                &mut charge(10, 12, 0..0),
            ),
        ),
        (
            "pushed across while looking up",
            pushed((true, 10, 0.0), 22, [3.0, 0.0, 0.0]),
        ),
        (
            "a second push in the spin",
            pushed(VANILLA, 27, [0.0, 3.0, 0.0]),
        ),
        (
            "a push after the spin",
            pushed(VANILLA, 47, [0.0, 3.0, 0.0]),
        ),
        ("raised dry, let go in the water", raised_dry()),
        (
            "one use from breaking",
            run(
                &mut pool(true),
                inside(),
                Some(Held::Worn(3)),
                (false, 10, 1.0),
                50,
                &mut charge(10, 12, 0..0),
            ),
        ),
    ];
    for (name, run) in &runs {
        let top = run.rose.iter().copied().fold(0.0, f64::max);
        println!(
            "{name}: {} launches, {} prediction and {} blatant flags, {} lines, highest tick {top:.3}",
            run.launches,
            run.prediction,
            run.blatant,
            run.lines.len()
        );
        assert!(
            run.blatant >= 1,
            "{name}: no blatant flag\n{}",
            run.lines.join("\n")
        );
        assert!(
            run.lines.iter().any(|l| l.contains("exceeded replay")),
            "{name}:\n{}",
            run.lines.join("\n")
        );
    }
}

/// A charge given up: the trident put away for an empty slot, the hands swapped, or the trident
/// taken by the server. The client stops charging and walks on at its own speed, out of the
/// water, and nothing is flagged. Another Riptide trident in the slot it changes to goes on with
/// the charge and launches; so does one given up and raised again, all heard with the launch.
#[test]
#[ignore = "daily"]
fn a_charge_given_up_does_not_slow_the_replay() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let shallow = Vec3::new(24.5, f64::from(FLOOR), 24.5);
    // A second trident in slot 1, raised at tick 10, given up (or not) at 15, a walk out of the
    // water from 16. The server ends the use at another slot whatever it holds; a client that finds
    // the same item there charges on until it hears so, `lag` ticks later.
    let walk = |stop: Act, release: Option<usize>, pitch: f32, lag: u64| {
        run_on(
            &mut strip(),
            shallow,
            RIPTIDE,
            VANILLA,
            60,
            Server {
                lag,
                prediction: true,
                ..LIVE
            },
            &mut move |i, _| {
                let act = match i {
                    5 => Some(Act::Stocked(1)),
                    10 => Some(Act::Use(Hand::Main)),
                    15 => Some(stop),
                    _ if Some(i) == release => Some(Act::Release),
                    _ => None,
                };
                (
                    if i > 15 { FORWARD | SPRINT } else { 0 },
                    0.0,
                    pitch,
                    act,
                    None,
                    true,
                )
            },
        )
    };
    let again = run(
        &mut pool(true),
        inside(),
        RIPTIDE,
        VANILLA,
        50,
        &mut |i, _| {
            let act = match i {
                10 | 15 => Some(Act::Use(Hand::Main)),
                13 => Some(Act::Slot(2)),
                14 => Some(Act::Slot(0)),
                27 => Some(Act::Release),
                _ => None,
            };
            let keys = if (10..27).contains(&i) { FORWARD } else { 0 };
            (keys, 20.0, -80.0, act, None, !(10..28).contains(&i))
        },
    );
    let mut flagged = Vec::new();
    for (name, run, launches) in [
        ("put away", walk(Act::Slot(2), None, 0.0, 0), 0),
        ("the hands swapped", walk(Act::Swap, None, 0.0, 0), 0),
        ("taken by the server", walk(Act::Taken, None, 0.0, 0), 0),
        (
            "another Riptide trident in the slot",
            walk(Act::Slot(1), Some(24), -80.0, 12),
            1,
        ),
        ("given up and raised again, heard together", again, 1),
    ] {
        println!(
            "{name}: {} launches, {} server ticks with the use, {} prediction and {} blatant flags, {} lines",
            run.launches,
            run.server_uses,
            run.prediction,
            run.blatant,
            run.lines.len(),
        );
        assert_eq!(run.launches, launches, "{name}: launches");
        if let Some(line) = run.lines.first() {
            flagged.push(format!(
                "{name}: {} lines, the first:\n{line}",
                run.lines.len()
            ));
        }
    }
    assert!(
        flagged.is_empty(),
        "{} flagged:\n{}",
        flagged.len(),
        flagged.join("\n")
    );
}

/// A charge given up and raised again before the client hears that the first is over: the server's
/// flags stop the second on the client and start it anew when they come, with no packet of the
/// client's. Let go of too soon after that it launches nothing, though the use it sent is long
/// enough ago, and a full one launches: nothing is flagged either way.
#[test]
#[ignore = "daily"]
fn a_charge_the_server_began_anew_is_not_flagged() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let (mut short, mut full, mut flagged) = (0, 0, Vec::new());
    for lag in 1..=5 {
        for held in 9..=16 {
            let run = run_on(
                &mut pool(true),
                inside(),
                RIPTIDE,
                VANILLA,
                60,
                Server {
                    lag,
                    prediction: true,
                    ..LIVE
                },
                &mut |i, _| {
                    let act = match i {
                        10 | 17 => Some(Act::Use(Hand::Main)),
                        15 => Some(Act::Release),
                        _ if i == 17 + held => Some(Act::Release),
                        _ => None,
                    };
                    (0, 20.0, -80.0, act, None, true)
                },
            );
            if run.launches == 0 {
                short += 1;
            } else {
                full += 1;
            }
            if let Some(line) = run.lines.first() {
                flagged.push(format!(
                    "lag {lag}, held {held}: {} launches, {} lines, the first:\n{line}",
                    run.launches,
                    run.lines.len()
                ));
            }
        }
    }
    println!("{short} short by what the client heard, {full} launches");
    assert!(
        flagged.is_empty(),
        "{} flagged:\n{}",
        flagged.len(),
        flagged.join("\n")
    );
    assert!(short >= 5 && full >= 15, "{short} short, {full} launches");
}

/// A trident raised on the tick that falls into the water, which the server's copy, still dry,
/// refuses, while the end of a shield's use is on its way: the client hears that end, stops
/// charging, and with the key up by then never says so. It walks out of the water at its own speed,
/// and nothing is flagged.
#[test]
#[ignore = "daily"]
fn a_refused_charge_the_client_lost_does_not_slow_the_replay() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let over = Vec3::new(24.5, f64::from(FLOOR) + 22.0, 27.0);
    // The ticks that reach the water are heard together with the one that enters it.
    let high = |bench: &Bench| bench.client.position.y >= f64::from(FLOOR) + 3.0;
    let mut entry = None;
    run(&mut strip(), over, RIPTIDE, VANILLA, 60, &mut |i, bench| {
        if bench.wet && entry.is_none() {
            entry = Some(i);
        }
        (0, 0.0, 0.0, None, None, entry.is_some() || high(bench))
    });
    let entry = entry.expect("it falls into the water");
    // The client hears of the shield's use (tick 2) before it lets go of it.
    assert!(entry >= 11, "{entry} ticks of fall");
    let server = Server {
        lag: 5,
        prediction: true,
        ..LIVE
    };
    let lost = run_on(
        &mut strip(),
        over,
        RIPTIDE,
        VANILLA,
        entry + 150,
        server,
        &mut |i, bench| {
            let act = match i {
                0 => Some(Act::Put(1, Held::Shield)),
                1 => Some(Act::Slot(1)),
                2 => Some(Act::Use(Hand::Main)),
                _ if i == entry - 3 => Some(Act::Release),
                _ if i == entry - 2 => Some(Act::Slot(0)),
                _ if i == entry => Some(Act::Use(Hand::Main)),
                _ if i == entry + 4 => Some(Act::Release),
                _ => None,
            };
            let keys = if i > entry + 4 { FORWARD } else { 0 };
            // Straight onto the bare floor, and round in a circle there.
            let yaw = i.saturating_sub(entry + 40) as f32 * 5.0 % 360.0;
            (keys, yaw, 0.0, act, None, i >= entry || high(bench))
        },
    );
    println!(
        "{} launches, {} server ticks with a use, {} lines",
        lost.launches,
        lost.server_uses,
        lost.lines.len()
    );
    assert_eq!(lost.launches, 0);
    assert!(lost.lines.is_empty(), "{}", lost.lines.join("\n"));
}

/// Water poured into a launch's path while the client hears the server eight ticks late: the
/// client flies on through the air it still has, and the replay, in the server's water, lands
/// short of it. Those ticks are off by a change the client hadn't seen, as any other tick can be,
/// and nothing is flagged, with the prediction check on or off (the blatant check alone). With
/// it off, a launch never charged is still counted.
#[test]
#[ignore = "daily"]
fn a_launch_through_a_change_the_client_has_not_heard_is_not_flagged() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    for prediction in [true, false] {
        poured(prediction);
    }
    let never = run_on(
        &mut pool(true),
        inside(),
        RIPTIDE,
        VANILLA,
        50,
        Server {
            prediction: false,
            ..LIVE
        },
        &mut |i, bench| {
            let lie = (i == 22).then_some(Lie::Launch(bench.ticks as usize, [0.0, 3.0, 0.0]));
            (0, 20.0, -80.0, None, lie, true)
        },
    );
    println!(
        "never charged, the prediction off: {} blatant flags, {} lines",
        never.blatant,
        never.lines.len()
    );
    assert!(never.blatant >= 1, "{}", never.lines.join("\n"));
}

/// [`a_launch_through_a_change_the_client_has_not_heard_is_not_flagged`] with the prediction
/// check on or off.
fn poured(prediction: bool) {
    let mut real = charge(10, 12, 0..0);
    let poured = run_on(
        &mut pool(true),
        inside(),
        RIPTIDE,
        VANILLA,
        60,
        Server {
            lag: 8,
            prediction,
            ..LIVE
        },
        &mut |i, bench| {
            let mut step = real(i, bench);
            // After the release was heard: the water is no part of whether the client was wet.
            if i == 23 {
                step.3 = Some(Act::Fill(
                    [18, FLOOR, 18],
                    [30, FLOOR + 30, 36],
                    "minecraft:water",
                ));
            }
            step
        },
    );
    let top = poured.rose.iter().copied().fold(0.0, f64::max);
    println!(
        "poured, the prediction {}: {} launches, heard on client ticks {:?}, {} prediction and {} blatant flags, {} lines, highest tick {top:.3}",
        if prediction { "on" } else { "off" },
        poured.launches,
        poured.heard_blocks,
        poured.prediction,
        poured.blatant,
        poured.lines.len()
    );
    assert_eq!(poured.launches, 1);
    let heard = poured.heard_blocks.first().copied();
    assert!(
        heard.is_some_and(|at| at >= 23 + 8),
        "the water reached the client on tick {heard:?}"
    );
    assert!(
        poured.lines.is_empty(),
        "the prediction on: {prediction}\n{}",
        poured.lines.join("\n")
    );
}

/// A launch heard in a burst goes farther in one server tick than vanilla lets a move go (`moved
/// too quickly`): sent back, as vanilla does, and not flagged where it went the way the trident
/// pushed it (across from the ground, across or up and across from the water). One that rose
/// while the look was across is no launch's, and the hub's own blatant check counts it.
#[test]
#[ignore = "daily"]
fn a_launch_heard_in_a_burst_is_judged_by_where_it_went() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let burst = |deep: bool, pitch: f32, rule: LaunchRule, lie: Option<[f64; 3]>| {
        let y = if deep { FLOOR - 2 } else { FLOOR };
        run(
            &mut pool(deep),
            Vec3::new(24.5, f64::from(y), 6.5),
            RIPTIDE,
            rule,
            50,
            &mut move |i, bench| {
                let act = match i {
                    10 => Some(Act::Use(Hand::Main)),
                    22 => Some(Act::Release),
                    _ => None,
                };
                let lie = lie
                    .filter(|_| i == 22)
                    .map(|v| Lie::Launch(bench.ticks as usize, v));
                (0, 0.0, pitch, act, lie, !(21..31).contains(&i))
            },
        )
    };
    let runs = [
        ("across from the ground", burst(false, 0.0, VANILLA, None)),
        ("across in the water", burst(true, 0.0, VANILLA, None)),
        (
            "up and across from the water",
            burst(true, -45.0, VANILLA, None),
        ),
        (
            "rose with the look across",
            burst(true, 0.0, (true, 10, 0.0), Some([0.0, 3.0, 0.0])),
        ),
    ];
    for (name, run) in &runs {
        println!(
            "{name}: {} launches, {} teleports, {} prediction and {} blatant flags, {} lines",
            run.launches,
            run.teleports,
            run.prediction,
            run.blatant,
            run.lines.len()
        );
        for line in run.lines.iter().take(3) {
            println!("  {line}");
        }
    }
    let [honest @ .., (_, rose)] = &runs;
    for (name, run) in honest {
        assert_eq!(run.launches, 1, "{name}: launches");
        assert!(run.teleports >= 1, "{name}: never sent back");
        assert!(run.lines.is_empty(), "{name}:\n{}", run.lines.join("\n"));
    }
    assert!(rose.teleports >= 1, "the rise was never sent back");
    assert!(
        rose.blatant >= 1 && rose.lines.iter().any(|l| l.contains("vertical jump")),
        "the rise:\n{}",
        rose.lines.join("\n")
    );
}

/// A pool three deep with nothing over it: a launch straight up goes as high as it takes it.
fn open_pool() -> impl FnMut(&mut dyn FnMut(i32, i32, i32, &str)) {
    |put| {
        for x in 1..EDGE {
            for z in 1..EDGE {
                put(x, FLOOR - 4, z, "minecraft:stone");
                for y in FLOOR - 3..FLOOR {
                    put(x, y, z, "minecraft:water");
                }
            }
        }
    }
}

/// A launch's spin explains twenty client ticks. A burst that goes on past them is judged as any
/// other: where the ticks after the spin rose as no launch's do (pushed up again), the hub's own
/// blatant check counts them, though the launch's path would still have room for them. The same
/// burst without the push is not flagged, nor are honest ones heard from the ticks whose climb
/// reaches vanilla's limit near the spin's end (a sweep of every start, levels I to III, straight
/// up and at -60, flagged none either).
#[test]
#[ignore = "daily"]
fn a_burst_past_the_spin_is_judged_without_the_launch() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    // Let go looking straight up on tick 22; the spin's first sixteen ticks heard one by one, its
    // last four and ten after it heard together.
    let burst = |lie: bool| {
        let mut real = charge(10, 12, 38..52);
        run(
            &mut open_pool(),
            inside(),
            RIPTIDE,
            VANILLA,
            60,
            &mut |i, bench| {
                let mut step = real(i, bench);
                step.2 = -90.0;
                if lie && i == 43 {
                    step.4 = Some(Lie::Launch(bench.ticks as usize, [0.0, 6.0, 0.0]));
                }
                step
            },
        )
    };
    let (honest, pushed) = (burst(false), burst(true));
    for (name, run) in [("honest", &honest), ("pushed after the spin", &pushed)] {
        let top = run.rose.iter().copied().fold(0.0, f64::max);
        println!(
            "{name}: {} launches, {} teleports, {} prediction and {} blatant flags, {} lines, highest tick {top:.3}",
            run.launches,
            run.teleports,
            run.prediction,
            run.blatant,
            run.lines.len()
        );
        for line in run.lines.iter().take(3) {
            println!("  {line}");
        }
        assert_eq!(run.launches, 1, "{name}: launches");
    }
    assert!(honest.lines.is_empty(), "{}", honest.lines.join("\n"));
    for from in 29..34 {
        let mut real = charge(10, 12, from..52);
        let run = run(
            &mut open_pool(),
            inside(),
            RIPTIDE,
            VANILLA,
            60,
            &mut |i, bench| {
                let mut step = real(i, bench);
                step.2 = -90.0;
                step
            },
        );
        println!(
            "honest, heard together from tick {from}: {} teleports, {} lines",
            run.teleports,
            run.lines.len()
        );
        assert!(
            run.lines.is_empty(),
            "heard together from tick {from}:\n{}",
            run.lines.join("\n")
        );
    }
    assert!(pushed.teleports >= 1, "the push was never sent back");
    assert!(
        pushed.lines.iter().any(|l| l.contains("vertical jump")),
        "{}",
        pushed.lines.join("\n")
    );
}

/// Two uses heard together: bread eaten for four ticks, then a spear raised from the next slot
/// (the hand's other item ends the eating), and by the time the server plays the ticks its copy
/// has the spear's use, which doesn't slow. Each tick is slowed as its own use was, the bread's
/// to a fifth, and nothing is flagged. A client that ate those four ticks at full speed is.
#[test]
#[ignore = "daily"]
fn each_use_heard_together_slows_as_its_own_item() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let walk = |lie: Option<Lie>| {
        let mut floor = |put: &mut dyn FnMut(i32, i32, i32, &str)| {
            for x in 1..EDGE {
                for z in 1..EDGE {
                    put(x, FLOOR - 1, z, "minecraft:stone");
                }
            }
        };
        run(
            &mut floor,
            Vec3::new(8.5, f64::from(FLOOR), 8.5),
            Some(Held::Food),
            VANILLA,
            50,
            &mut |i, _| {
                let act = match i {
                    5 => Some(Act::Put(1, Held::Spear)),
                    10 | 15 => Some(Act::Use(Hand::Main)),
                    14 => Some(Act::Slot(1)),
                    30 => Some(Act::Release),
                    _ => None,
                };
                let lie = lie.filter(|_| (10..14).contains(&i));
                let keys = if i >= 10 { FORWARD } else { 0 };
                (keys, 0.0, 0.0, act, lie, !(10..20).contains(&i))
            },
        )
    };
    let (honest, fast) = (walk(None), walk(Some(Lie::NoSlow)));
    for (name, run) in [("honest", &honest), ("ate at full speed", &fast)] {
        println!(
            "{name}: {} server ticks with a use, {} prediction and {} blatant flags, {} lines",
            run.server_uses,
            run.prediction,
            run.blatant,
            run.lines.len()
        );
        for line in run.lines.iter().take(3) {
            println!("  {line}");
        }
    }
    assert!(honest.server_uses > 0, "the server's copy used nothing");
    assert!(honest.lines.is_empty(), "{}", honest.lines.join("\n"));
    assert!(fast.prediction >= 1, "{}", fast.lines.join("\n"));
}

/// Riptide's lift precedes the movement tick. Even with jump held, the
/// airborne player gets neither a ground jump nor the sprint jump boost.
#[test]
#[ignore = "daily"]
fn riptide_lift_leaves_the_client_airborne_before_jump() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            let start = Vec3::new(24.5, f64::from(FLOOR), 24.5);
            let mut bench = Bench::new(game, &mut pool(false), start);
            assert!(bench.client.ground.on_ground && bench.wet);
            let keys = |jump: bool| Keys {
                forward: true,
                sprint: true,
                jump,
                ..Keys::default()
            };
            // Horizon's own: the client's release, then its tick.
            let own = |game: &mut super::Game<'_>, body: &PlayerMotion, jump: bool| {
                let mut riptide = ItemStack::new("minecraft:trident", 1);
                riptide.enchant("minecraft:riptide", 3);
                game.player = Some(body.clone());
                *game.held_mut() = Some(riptide);
                (game.yaw, game.pitch) = (0.0, 0.0);
                game.release_trident(10);
                let lifted = game.player.clone().unwrap();
                MotionWorld {
                    entities: &[],
                    player: game.player.as_mut().unwrap(),
                    scene: &mut game.world,
                    assets: &game.pack.assets,
                    collision_binding: game.collision,
                    resources: game.motion,
                    health: &game.health_resources,
                    loop_context: &game.loop_context,
                    damage_hooks: &game.damage_hooks,
                    tag_items: None,
                    block_registries: None,
                }
                .controlled_simulation_tick(keys(jump))
                .unwrap();
                (lifted, game.player.take().unwrap())
            };
            let body = bench.client.clone();
            let (lifted, jumped) = own(game, &body, true);
            let (_, walked) = own(game, &body, false);
            println!(
                "lifted {:.4} standing {}; the tick rose {:.4} with the jump (its wait {}), {:.4} without",
                lifted.position.y - start.y,
                lifted.ground.on_ground,
                jumped.position.y - lifted.position.y,
                jumped.no_jump_delay,
                walked.position.y - lifted.position.y,
            );
            assert!((lifted.position.y - start.y - LIFT).abs() < 1e-6, "lifted");
            assert!(!lifted.ground.on_ground);
            assert_eq!(jumped.no_jump_delay, 0);
            assert_eq!(jumped.position, walked.position);
            assert_eq!(jumped.velocity, walked.velocity);
            // The bench's client, as it sends what Horizon's would.
            (bench.client.yaw, bench.client.pitch) = (0.0, 0.0);
            bench.launch(game, 3);
            game.player = None;
            MotionWorld {
                entities: &[],
                player: &mut bench.client,
                scene: &mut game.world,
                assets: &game.pack.assets,
                collision_binding: game.collision,
                resources: game.motion,
                health: &game.health_resources,
                loop_context: &game.loop_context,
                damage_hooks: &game.damage_hooks,
                tag_items: None,
                block_registries: None,
            }
            .controlled_simulation_tick(keys(true))
            .unwrap();
            let off = bench.client.position.distance(jumped.position);
            assert!(off < 1e-9, "the bench's client is {off} from Horizon's");

            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(24, FLOOR + 2, 24, stone).unwrap();
            let (clipped, _) = own(game, &body, false);
            assert_eq!(clipped.bounds().max_position().y, f64::from(FLOOR + 2));
            assert!(clipped.collision.vertical);
            assert!(!clipped.ground.on_ground);
        });
    });
}

/// Let go from the ground with the jump key, forward and sprint held from the release on, as
/// Horizon's client does it: not flagged, looking up, across or up and
/// across.
#[test]
#[ignore = "daily"]
fn a_launch_from_the_ground_jumping_is_not_flagged() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let mut flagged = Vec::new();
    for pitch in [-80.0, -30.0, 0.0] {
        let run = run(
            &mut pool(false),
            Vec3::new(24.5, f64::from(FLOOR), 6.5),
            RIPTIDE,
            VANILLA,
            50,
            &mut |i, _| {
                let act = match i {
                    10 => Some(Act::Use(Hand::Main)),
                    22 => Some(Act::Release),
                    _ => None,
                };
                let keys = if i >= 22 {
                    FORWARD | SPRINT | JUMP
                } else if i >= 10 {
                    FORWARD
                } else {
                    0
                };
                (keys, 0.0, pitch, act, None, true)
            },
        );
        let top = run.rose.iter().copied().fold(0.0, f64::max);
        println!(
            "pitch {pitch}: {} launches, {} prediction and {} blatant flags, {} lines, highest tick {top:.3}",
            run.launches,
            run.prediction,
            run.blatant,
            run.lines.len()
        );
        assert_eq!(run.launches, 1, "pitch {pitch}: launches");
        if let Some(line) = run.lines.first() {
            flagged.push(format!(
                "pitch {pitch}: {} lines, the first:\n{line}",
                run.lines.len()
            ));
        }
    }
    assert!(flagged.is_empty(), "{}", flagged.join("\n"));
}
