fn forward() -> Vec<(u8, f32)> {
    vec![(1, 0.0); 70]
}

/// Food eaten one after another with the key held, walking (#5860): the client finishes each a
/// few ticks after the server does. Nothing counts.
#[test]
#[ignore = "daily"]
fn item_uses_a_few_ticks_apart_from_the_servers_are_played() {
    let run = Run {
        script: forward(),
        item_use: Some((5..40, 5..37)),
        ..Run::walk()
    };
    let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
        return;
    };
    assert!(steps.iter().all(|s| s.over.ticks == 0));
    let run = Run {
        script: forward(),
        item_use: Some((10..42, 10..33)),
        ..Run::walk()
    };
    let steps = steps_in(run, |_, _, honest| honest, None).unwrap();
    assert!(steps.iter().all(|s| s.over.ticks == 0));
}

/// A meal started through a block (a carrot that can't be planted here, a brush) after the
/// client once let go of an item: it is slowed all the same. The release stood for good, so
/// the replay walked such a meal at full speed: most of the live log's flags of a client that
/// moved less than the replay.
#[test]
fn a_use_started_on_a_block_after_a_release_is_slowed() {
    let run = Run {
        script: forward(),
        released: Some(5),
        item_use: Some((20..60, 20..60)),
        use_on: true,
        ..Run::walk()
    };
    let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
        return;
    };
    // The replay itself, not only the verdict: a meal walked at full speed is forgiven as
    // a move shorter than the replay's.
    for (i, step) in steps.iter().enumerate() {
        assert!(step.played.offset <= 1e-3, "step {i}: {:?}", step.played);
    }
}

/// A click that starts a meal and forty more on blocks, all heard in one tick: the meal is
/// still the one the game's judgement finds.
#[test]
fn refused_uses_behind_a_meal_do_not_push_it_out() {
    let run = Run {
        script: forward(),
        item_use: Some((20..60, 20..60)),
        use_on: true,
        refused: 40,
        released: Some(5),
        ..Run::walk()
    };
    let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
        return;
    };
    for (i, step) in steps.iter().enumerate() {
        assert!(step.played.offset <= 1e-3, "step {i}: {:?}", step.played);
    }
}

/// A release and a new meal through a block heard together: the server shows the new use
/// when the ticks are played, and the release must end on the tick of the block packet.
#[test]
fn a_release_and_a_block_use_in_one_catch_up_are_each_played_from_their_tick() {
    let run = Run {
        script: forward(),
        burst: Some((1, 12)),
        released: Some(3),
        item_use: Some((5..30, 5..30)),
        use_on: true,
        ..Run::walk()
    };
    let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
        return;
    };
    let every: Vec<Played> = steps.into_iter().flat_map(|s| s.every).collect();
    assert_eq!(every.len(), 70);
    for (i, played) in every.iter().enumerate() {
        assert!(played.offset <= 1e-3, "tick {i}: {played:?}");
    }
}

/// A second of lag while sprint-jumping, and a meal started at its end: the server hears the
/// ticks together, the use with them, and starts it before the replay plays any. The ticks
/// from before the use weren't slowed by it. Played slowed, 23 of the 25 landed off, by up to
/// 0.235 blocks, and a faster one was gross (the fuzzer's: a landing at 0.34 blocks a tick).
#[test]
fn a_burst_that_ends_with_a_use_is_played_at_full_speed_before_it() {
    // Also a use started on a block, after the client once let go of an item.
    for (released, use_on) in [(None, false), (Some(5), true)] {
        let run = Run {
            start: Vec3::new(25.5, 5.0, 11.5),
            script: vec![(1 | 16 | 64, 0.0); 50],
            burst: Some((10, 35)),
            item_use: Some((35..50, 35..50)),
            released,
            use_on,
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        for (i, step) in steps.iter().enumerate() {
            assert_eq!(
                (step.over.ticks, step.over.gross),
                (0, 0),
                "step {i}: {:?}",
                step.over
            );
        }
    }
}

/// A push the server never sent (a riptide, excused) takes a falling client up while the replay
/// falls on for that tick: the replay's fall was then longer than the client's, and where the
/// client's fall onto powder snow ended just short of the 2.5 blocks the snow holds, the replay
/// stood on the snow and the client was in it (the fuzzer's seed 21 at 50000 steps). Whatever
/// the push, nothing counts after it.
#[test]
fn a_fall_after_an_excused_push_is_as_long_as_the_clients() {
    let snow = (24..=26).flat_map(|x| (15..=34).map(move |z| ([x, 5, z], "minecraft:powder_snow")));
    for up in (40..=80).map(|v| f64::from(v) / 100.0) {
        let mut script = vec![(1 | 16, 0.0)];
        script.resize(60, (1, 0.0));
        let run = Run {
            start: Vec3::new(25.5, 5.0, 12.5),
            script,
            blocks: snow.clone().collect(),
            ..Run::walk()
        };
        let push = Push {
            tick: 9,
            velocity: [0.0, up, 0.2],
            heard: false,
            excused: true,
            taken: true,
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, Some(push)) else {
            return;
        };
        for (i, step) in steps.iter().enumerate().filter(|&(i, _)| i != 9) {
            assert_eq!(
                step.over.ticks, 0,
                "a push of {up} up, tick {i}: {:?}",
                step.played
            );
        }
    }
}

/// A teleport accepted while the client uses an item the server's use of has just ended: the
/// tick after it, the client starts to walk on the ground, slowed by the use, by exactly as
/// much as it would in the air without one. The replay took the air, the first of the two it
/// tried, and was a hundredth of a block off on the ticks after, without the ground's
/// friction; with a sprint or a jump begun then, a tenth and more, which counted (the
/// fuzzer's seeds 1, 34 and 55 at 50000 steps). Whenever the use ends, every tick is exact.
#[test]
fn a_use_through_a_teleport_is_played_on_the_ground() {
    for end in 22..=26 {
        let run = Run {
            script: vec![(1 | 64, 0.0); 45],
            item_use: Some((10..end, 10..21)),
            teleport: Some((18, 21)),
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        for (i, step) in steps.iter().enumerate() {
            assert!(
                step.played.offset <= EXACT,
                "a use until {end}, step {i}: {:?}",
                step.played
            );
        }
    }
}

/// A push the server never sent (a riptide, excused) just above powder snow, under Slow
/// Falling: the client sinks into the snow with the replay still a little off, and for a
/// second or more (without the effect it is through the snow sooner). The replay took what
/// each move was off by for its velocity, which the snow's hold made half as much again of on
/// the next move, the other way: it swung wider around the client on every tick, never met it,
/// and its ticks counted once the excuse ran out (the fuzzer's seed 34 at 50000 steps, off by
/// up to a block; here from 8.685, a quarter of a block off at tick 50). From however high the
/// client comes, the replay is with it again within a few ticks of the push.
#[test]
fn an_excused_push_into_powder_snow_is_met_again() {
    let snow = (24..=26).flat_map(|x| {
        (12..=15).flat_map(move |z| (5..=7).map(move |y| ([x, y, z], "minecraft:powder_snow")))
    });
    for height in (0..=40).map(|k| 8.6 + f64::from(k) / 200.0) {
        let run = Run {
            start: Vec3::new(25.5, height, 13.5),
            script: vec![(0, 0.0); 70],
            blocks: snow.clone().collect(),
            slow_falling: true,
            ..Run::walk()
        };
        let push = Push {
            tick: 9,
            velocity: [0.05, 0.05, 0.02],
            heard: false,
            excused: true,
            taken: true,
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, Some(push)) else {
            return;
        };
        for (i, step) in steps.iter().enumerate().filter(|&(i, _)| i != 9) {
            assert_eq!(
                step.over.ticks, 0,
                "from {height}, tick {i}: {:?}",
                step.played
            );
            assert!(
                i < 14 || step.played.offset < 1.0e-4,
                "from {height}, tick {i}: {:?}",
                step.played
            );
        }
    }
}

/// A client that tells the server no keys (ServerboundPlayerInputPacket withheld) and runs half
/// a block a tick: gross on every tick once it has gone 6 blocks farther than the replay, within
/// a second. Six such ticks are a slide, and never gross.
#[test]
fn a_run_with_no_keys_told_is_gross_once_it_is_no_slide() {
    for ticks in [40, 6] {
        let run = Run {
            start: Vec3::new(25.5, 5.0, 12.5),
            script: vec![(0, 0.0); 50],
            ..Run::walk()
        };
        let cheat = |i: usize, before: Vec3, honest: Vec3| {
            if i < ticks {
                Vec3::new(honest.x, honest.y, before.z + 0.5)
            } else {
                honest
            }
        };
        let Some(steps) = steps_in(run, cheat, None) else {
            return;
        };
        let counted: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.over.gross > 0)
            .map(|(i, _)| i)
            .collect();
        if ticks == 6 {
            assert!(counted.is_empty(), "a slide: {counted:?}");
            continue;
        }
        let first = counted.first().copied().unwrap_or(usize::MAX);
        assert!((12..=20).contains(&first), "{counted:?}");
        assert_eq!(counted, (first..ticks).collect::<Vec<_>>());
    }
}

/// A client that keeps walking at full speed through a use the server started (a no-slow) is
/// caught once the window has passed.
#[test]
#[ignore = "daily"]
fn a_use_without_its_slowdown_is_caught() {
    let run = Run {
        script: forward(),
        item_use: Some((0..0, 5..65)),
        ..Run::walk()
    };
    let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
        return;
    };
    let counted = |r: std::ops::Range<usize>| steps[r].iter().filter(|s| s.over.ticks > 0).count();
    assert!(counted(17..65) >= 40, "{}", counted(17..65));
}

#[test]
fn a_played_tick_tells_its_offset_and_state() {
    let played = Played {
        offset: 0.173,
        candidate: 0,
        ground: true,
        off: [0.0, 0.1729, -0.001],
        moved: 0.2806,
        client: [0.0, 0.125, -0.251],
        state: Played::SPRINTING | Played::WATER,
        input: 1 | 16 | 64,
        at: [12.3, 63.004, -5.5],
        velocity: [0.0, 0.0412, -0.25],
    };
    assert_eq!(
        played.describe(),
        "off +0.000 +0.173 -0.001, moved 0.281, client +0.000 +0.125 -0.251, air water sprinting, keys forward jump sprint, at 12.30 63.00 -5.50, velocity +0.000 +0.041 -0.250"
    );
}

#[test]
fn gross_ground_speed_distinguishes_speed_cheats_from_vertical_drift() {
    let base = Played {
        offset: 0.35,
        candidate: 0,
        ground: true,
        off: [0.35, 0.0, 0.0],
        moved: 0.55,
        client: [0.55, 0.0, 0.0],
        state: Played::GROUND,
        input: 1, // forward
        at: [0.0, 64.0, 0.0],
        velocity: [0.2, 0.0, 0.0],
    };
    assert!(is_gross_ground_speed(&base, 0.25));
    // Vertical fall-through drift in air must not trigger.
    assert!(!is_gross_ground_speed(
        &Played {
            off: [0.0, 3.0, 0.0],
            client: [0.22, 0.0, 0.0],
            state: 0,
            ..base
        },
        0.25
    ));
    // Water or gliding must not trigger.
    assert!(!is_gross_ground_speed(
        &Played {
            state: Played::GROUND | Played::WATER,
            ..base
        },
        0.25
    ));
    assert!(!is_gross_ground_speed(
        &Played {
            state: Played::GROUND | Played::GLIDING,
            ..base
        },
        0.25
    ));
    // No direction key: a slide while the slides come to 6 blocks, then gross as any tick.
    let keyless = Played { input: 0, ..base };
    assert!(is_gross_ground_speed(&keyless, 0.25));
    let mut slid = 0.0;
    assert!(is_slide(&keyless, &mut slid) && (slid - 0.35).abs() < 1.0e-9);
    slid = SLIDE;
    assert!(!is_slide(&keyless, &mut slid));
    assert!(!is_slide(&base, &mut slid));
}

/// No speed is too fast to be gross. The rules stopped at 1.5 blocks a tick on the ground and
/// 3.5 in the air, and the live server's log holds what flew past them: 2687 lines of flight at
/// 5.025 blocks a tick across (or 5 across and 2 up) from 11 players, and runs at 3 to 5 on the
/// ground, none of them counted. These are ticks of that log.
#[test]
fn no_speed_is_too_fast_to_be_gross() {
    let tick = |off: [f64; 3], client: [f64; 3], state: u8, input: u8| Played {
        offset: (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt(),
        candidate: 0,
        ground: true,
        off,
        moved: (client[0] * client[0] + client[1] * client[1] + client[2] * client[2]).sqrt(),
        client,
        state,
        input,
        at: [0.0, 70.0, 0.0],
        velocity: [0.0, -0.078, 0.0],
    };
    // "off -0.727 +0.970 +4.953, moved 5.025, client -0.730 +0.000 +4.972, air, keys forward"
    let level = tick([-0.727, 0.970, 4.953], [-0.730, 0.0, 4.972], 0, 1);
    assert!(is_gross_air_fly(&level, 0.25));
    // "off +0.645 +2.445 +4.964, moved 5.409, client +0.648 +2.000 +4.984, air, keys forward jump"
    let climbing = tick([0.645, 2.445, 4.964], [0.648, 2.0, 4.984], 0, 1 | 16);
    assert!(is_gross_air_fly(&climbing, 0.25));
    // "off -0.038 +3.587 -0.008, moved 3.752, client -0.020 +3.752 -0.004, air, keys jump"
    let up = tick([-0.038, 3.587, -0.008], [-0.020, 3.752, -0.004], 0, 16);
    assert!(is_gross_air_fly(&up, 0.25));
    // "off -1.069 +0.177 -1.948, moved 3.000, client -1.437 +0.000 -2.633, ground sprinting, keys forward"
    let run = tick(
        [-1.069, 0.177, -1.948],
        [-1.437, 0.0, -2.633],
        Played::GROUND | Played::SPRINTING,
        1,
    );
    assert!(is_gross_ground_speed(&run, 0.25));
    // As far as a move goes before the server's own limit refuses it.
    let far = tick([9.5, 0.0, 0.0], [9.9, 0.0, 0.0], Played::GROUND, 1);
    assert!(is_gross_ground_speed(&far, 0.25));
    assert!(is_gross_air_fly(&Played { state: 0, ..far }, 0.25));
    // A tick that fast which the replay plays too (a glide's landing, a blast it heard of)
    // stays clean.
    let agreed = tick([0.01, 0.0, 0.0], [3.9, 0.0, 0.0], Played::GROUND, 1);
    assert!(!is_gross_ground_speed(&agreed, 0.25));
    assert!(!is_gross_air_fly(&Played { state: 0, ..agreed }, 0.25));
}

#[test]
fn gross_air_fly_catches_midair_flight_but_ignores_normal_jumps_and_gliding() {
    let air = Played {
        offset: 2.0,
        candidate: 0,
        ground: false,
        off: [1.96, 0.30, 0.0],
        moved: 2.0,
        client: [2.0, 0.0, 0.0],
        state: 0,
        input: 1,
        at: [0.0, 90.0, 0.0],
        velocity: [0.04, -0.08, 0.0],
    };
    assert!(is_gross_air_fly(&air, 0.25));
    // The real-client trace rose at roughly flight speed while remaining airborne. Its
    // vertical movement is already gross even before the sustained-hover rule is needed.
    assert!(is_gross_air_fly(
        &Played {
            client: [0.0, 1.5, 1.5],
            off: [0.0, 1.4, 1.4],
            ..air
        },
        0.25
    ));
    // Upward air fly (+1.0 b/t with +0.9 offset, even with no direction keys).
    assert!(is_gross_air_fly(
        &Played {
            client: [0.0, 1.0, 0.0],
            off: [0.0, 0.9, 0.0],
            input: 0,
            ..air
        },
        0.25
    ));
    // Normal +0.42 jump desync must NOT trigger upward fly.
    assert!(!is_gross_air_fly(
        &Played {
            client: [0.0, 0.42, 0.0],
            off: [0.0, 0.79, 0.0],
            ..air
        },
        0.25
    ));
    // Ground, gliding, water, creative flying, and riding are excluded.
    for bit in [
        Played::GROUND,
        Played::GLIDING,
        Played::WATER,
        Played::SWIMMING,
        Played::FLYING,
        Played::RIDING,
    ] {
        assert!(!is_gross_air_fly(&Played { state: bit, ..air }, 0.25));
    }

    // A normal-speed hover is caught once its replay has fallen far enough. A jump apex,
    // supported states and movement effects stay outside the candidate set.
    let hover = Played {
        client: [0.0, 0.0, 0.0],
        off: [0.0, 0.60, 0.0],
        ..air
    };
    assert!(is_air_hover_candidate(&hover, false));
    assert!(!is_air_hover_candidate(
        &Played {
            client: [0.0, 0.42, 0.0],
            ..hover
        },
        false
    ));
    assert!(!is_air_hover_candidate(&hover, true));
    assert!(is_air_hover_candidate(
        &Played {
            ground: false,
            state: Played::GROUND,
            ..hover
        },
        false
    ));
    for bit in [
        Played::WATER,
        Played::GLIDING,
        Played::SWIMMING,
        Played::FLYING,
        Played::RIDING,
    ] {
        assert!(!is_air_hover_candidate(
            &Played {
                state: bit,
                ..hover
            },
            false
        ));
    }
    assert!(!is_air_hover_candidate(
        &Played {
            ground: true,
            state: Played::GROUND,
            ..hover
        },
        false
    ));

    let mut hover_ticks = 0;
    for _ in 0..AIR_HOVER_TICKS - 1 {
        hover_ticks = air_hover_streak(hover_ticks, true);
        assert!(hover_ticks < AIR_HOVER_TICKS);
    }
    hover_ticks = air_hover_streak(hover_ticks, true);
    assert_eq!(hover_ticks, AIR_HOVER_TICKS);
    hover_ticks = air_hover_streak(hover_ticks, false);
    assert_eq!(hover_ticks, AIR_HOVER_TICKS - 1);
    for _ in 0..8 {
        hover_ticks = air_hover_streak(hover_ticks, true);
    }
    hover_ticks = air_hover_streak(hover_ticks, false);
    assert_eq!(hover_ticks, AIR_HOVER_TICKS + 6);
}

#[test]
fn normal_speed_air_hover_becomes_gross_after_a_short_run() {
    let Some(steps) = steps_in(
        Run {
            script: vec![(16, 0.0); 40],
            ..Run::walk()
        },
        |i, _, honest| {
            if i >= 10 {
                Vec3::new(honest.x, 8.0, honest.z)
            } else {
                honest
            }
        },
        None,
    ) else {
        return;
    };

    let first = steps.iter().position(|step| step.over.gross > 0);
    assert!(first.is_some_and(|tick| tick >= 10));
    assert!(
        steps[first.unwrap_or(0)..]
            .iter()
            .any(|step| step.over.gross_air)
    );
}

#[test]
#[ignore = "daily"]
fn a_cheats_worst_tick_is_kept_with_its_offset() {
    let Some(steps) = steps(
        |i, _, honest| honest.add_vector(Vec3::new(if i == 10 { 1.0 } else { 0.0 }, 0.0, 0.0)),
        None,
    ) else {
        return;
    };
    let worst = steps[10].over.at_worst.expect("the lying tick is kept");
    assert!((worst.off[0] - 1.0).abs() < 0.05, "{worst:?}");
    assert!(worst.off[1].abs() < 1e-6 && worst.moved > 0.9, "{worst:?}");
    assert!(
        worst.describe().starts_with("off +1.0"),
        "{}",
        worst.describe()
    );
}

/// A tick weighs its offset in tolerances, and at most 5 however far it lands
/// (docs/anticheat.md): one blink can't kick on its own.
#[test]
fn a_tick_weighs_its_offset_in_tolerances_at_most_5() {
    assert_eq!(weight(0.06, 0.03), 2.0);
    assert_eq!(weight(0.1, 0.05), 2.0);
    assert_eq!(weight(0.3, 0.03), 5.0);
    assert_eq!(weight(100.0, 0.03), 5.0);
}

/// A tick the replay ended in water (or swimming) is allowed [`WATER_SLACK`] more up and
/// down than the tolerance before it counts: an honest water traversal off by the buoyancy or
/// the drag is accepted, while across it counts as before (a speed lie), a teleport is far
/// beyond it either way, and out of water the tolerance is all there is.
#[test]
fn a_water_tick_is_allowed_more_slack_up_and_down_and_a_teleport_is_not() {
    let tolerance = 0.03;
    // The official server's water lines were 0.03 to 0.09 off, up or down.
    assert!(within_tolerance([0.0, 0.09, 0.0], tolerance, Played::WATER));
    assert!(within_tolerance(
        [0.0, -0.089, 0.0],
        tolerance,
        Played::WATER | Played::SPRINTING
    ));
    assert!(within_tolerance(
        [0.0, 0.09, 0.0],
        tolerance,
        Played::SWIMMING
    ));
    // Across, the input and the current are the replay's own: a speed lie counts as before.
    assert!(!within_tolerance(
        [0.0, 0.0, 0.05],
        tolerance,
        Played::WATER
    ));
    assert!(!within_tolerance(
        [0.05, 0.05, 0.0],
        tolerance,
        Played::WATER
    ));
    // Past the slack a water tick counts again.
    assert!(!within_tolerance(
        [0.0, tolerance + WATER_SLACK + 1e-9, 0.0],
        tolerance,
        Played::WATER
    ));
    // A teleport is many slacks beyond.
    assert!(!within_tolerance([0.0, 2.0, 0.0], tolerance, Played::WATER));
    assert!(!within_tolerance([2.0, 0.0, 0.0], tolerance, Played::WATER));
    // Out of water the tolerance is all there is.
    assert!(!within_tolerance(
        [0.0, 0.09, 0.0],
        tolerance,
        Played::GROUND
    ));
    assert!(!within_tolerance(
        [0.0, 0.09, 0.0],
        tolerance,
        Played::GROUND | Played::GLIDING
    ));
}

/// An excuse covers the ticks after it until the moves agree again, at most 40 of them (two
/// seconds, docs/anticheat.md): a client that never agrees again counts again from the 41st.
#[test]
fn an_excuse_lasts_40_ticks_at_most() {
    let push = Push {
        tick: 5,
        velocity: [0.3, 0.0, 0.0],
        heard: false,
        excused: true,
        taken: true,
    };
    // From the push on, a zigzag across that the replay never meets.
    let zigzag = |i: usize, _: Vec3, honest: Vec3| {
        let x = match i {
            0..=5 => 0.0,
            _ if i.is_multiple_of(2) => 0.2,
            _ => -0.2,
        };
        honest.add_vector(Vec3::new(x, 0.0, 0.0))
    };
    let Some(steps) = steps(zigzag, Some(push)) else {
        return;
    };
    let counted: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.over.ticks > 0)
        .map(|(i, _)| i)
        .collect();
    // The push's own tick counts and is excused; the 40 ticks after it don't count; the 41st
    // does (the ones after it only every other tick: the replay tries the velocity it missed).
    assert_eq!(counted.get(..2), Some(&[5, 46][..]), "{counted:?}");
}

#[test]
#[ignore = "daily"]
fn an_honest_client_is_played_again_exactly() {
    let Some(played) = offsets(|_, honest| honest, None) else {
        return;
    };
    assert_eq!(played.len(), script().len());
    for (i, p) in played.iter().enumerate() {
        assert!(p.offset <= EXACT, "tick {i}: {p:?}");
        assert!(p.ground, "tick {i}: {p:?}");
        assert!(p.candidate == 0 || i == 0, "tick {i}: {p:?}");
    }
}

#[test]
#[ignore = "daily"]
fn a_faster_or_flying_client_is_not() {
    let Some(speed) = offsets(
        |before, honest| {
            let d = honest.subtract(before);
            before.add_vector(Vec3::new(d.x * 1.3, d.y, d.z * 1.3))
        },
        None,
    ) else {
        return;
    };
    let far = speed.iter().filter(|p| p.offset > 0.01).count();
    assert!(far > 30, "{far} of {} ticks off: {speed:?}", speed.len());
    let fly = offsets(
        |_, honest| honest.add_vector(Vec3::new(0.0, 0.1, 0.0)),
        None,
    )
    .unwrap();
    assert!(fly.iter().all(|p| p.offset > 0.05), "{fly:?}");
}

/// Attributes sent mid sprint-jump: one without the movement speed leaves the client's sprint
/// modifier alone (the server's body, which never sprinted here, has none to copy); one with the
/// movement speed but no sprint modifier takes it away while the client sprints on.
#[test]
#[ignore = "daily"]
fn attributes_sent_mid_sprint_are_played_as_the_client_takes_them() {
    for sprint in [None, Some(false), Some(true)] {
        let run = Run {
            attributes: Some((25, sprint)),
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        for (i, s) in steps.iter().enumerate() {
            assert!(
                s.played.offset <= EXACT,
                "{sprint:?}, tick {i}: {:?}",
                s.played
            );
        }
    }
}

/// A walk along a wall with the sprint key held: every tick the client starts a sprint and
/// stops it again (LocalPlayer.aiStep: it may start one, and must stop one against a wall),
/// and tells the server neither. Attributes that come with the sprint modifier then (sent
/// while the server still had the player sprinting) lose it in the client's next tick. The
/// replay kept it, and slid along the wall faster than the client until the next attributes
/// came (the fuzzer's seeds 3 and 8 at 50000 steps: a tick or two counted, 0.03 to 0.04 off).
#[test]
fn a_sprint_modifier_sent_to_a_client_at_a_wall_goes_in_its_next_tick() {
    let mut run = Run::walk();
    // Forward and sprint, half toward the wall.
    run.script = vec![(65, -45.0); 40];
    run.blocks = (15..=35)
        .flat_map(|z| [5, 6].map(|y| ([22, y, z], "minecraft:stone")))
        .collect();
    run.attributes = Some((20, Some(true)));
    let Some(steps) = steps_in(run, |_, _, to| to, None) else {
        return;
    };
    let slid = steps[39].said[2] - steps[20].said[2];
    assert!(slid > 1.0, "the client slid {slid} along the wall");
    for (i, step) in steps.iter().enumerate() {
        let played = step.played;
        assert!(
            step.over == Over::default() && played.offset <= EXACT,
            "tick {i}: {}",
            played.describe()
        );
    }
}

/// A knockback (ClientboundSetEntityMotionPacket) mid-walk: the replay applies it on the first
/// client tick that had seen the server tick that sent it.
#[test]
#[ignore = "daily"]
fn a_push_is_played_on_the_tick_the_client_took_it() {
    let push = |taken| Push {
        tick: 25,
        velocity: [0.3, 0.42, -0.5],
        heard: true,
        excused: false,
        taken,
    };
    let Some(honest) = offsets(|_, honest| honest, Some(push(true))) else {
        return;
    };
    for (i, p) in honest.iter().enumerate() {
        assert!(p.offset <= EXACT && p.ground, "tick {i}: {p:?}");
    }
    // Anti-knockback: a client that ignores the push.
    let ignored = offsets(|_, honest| honest, Some(push(false))).unwrap();
    assert!(ignored[..25].iter().all(|p| p.offset <= EXACT));
    assert!(ignored[25].offset > 0.3, "{:?}", ignored[25]);
}

/// A client that starts flying mid-walk: each tick it flies counts, weighed by how far it is off,
/// and the setback point stays where it last walked honestly.
#[test]
#[ignore = "daily"]
fn a_cheat_counts_from_where_it_started() {
    let Some(steps) = steps(
        |i, _, honest| honest.add_vector(Vec3::new(0.0, if i >= 20 { 0.06 } else { 0.0 }, 0.0)),
        None,
    ) else {
        return;
    };
    for (i, s) in steps.iter().enumerate() {
        if i < 20 {
            assert_eq!(s.over, Over::default(), "tick {i}");
            assert_eq!(s.agreed, s.said, "tick {i}");
        } else {
            assert_eq!(s.over.ticks, 1, "tick {i}: {:?}", s.over);
            assert!(s.over.weight > 1.9, "tick {i}: {:?}", s.over);
            assert_eq!(s.agreed, steps[19].said, "tick {i}");
        }
    }
}

/// Ticks that arrive together when the server's tick lags the client's are played in one
/// catch-up: a lie on the first makes the replay stand at the client's spot, and the honest
/// tick after it must not become the setback point (#5132).
#[test]
#[ignore = "daily"]
fn a_burst_keeps_the_setback_before_its_lie() {
    let Some(steps) = steps_in(
        Run {
            burst: Some((20, 21)),
            ..Run::walk()
        },
        |i, _, honest| {
            if i == 20 {
                honest.add_vector(Vec3::new(3.0, 0.0, 0.0))
            } else {
                honest
            }
        },
        None,
    ) else {
        return;
    };
    // Ticks 0-19 each play on their own; tick 20's lie arrives with tick 21, so the burst's
    // single step is the 21st: the lie counts once, and the setback point stays where the walk
    // agreed, before it.
    assert_eq!(
        steps.len(),
        script().len() - 1,
        "one catch-up for the burst"
    );
    let burst = &steps[20];
    assert_eq!(burst.over.ticks, 1, "{:?}", burst.over);
    assert!(burst.over.worst > 2.9, "{:?}", burst.over);
    assert_eq!(
        burst.agreed, steps[19].said,
        "the setback point must be the last honest spot"
    );
}

/// A push the server never sent (another entity's): excused, the replay takes the client's
/// velocity, is back within the tolerance in a few ticks, and nothing counts.
#[test]
#[ignore = "daily"]
fn an_excused_push_is_caught_up_with() {
    let push = Push {
        tick: 25,
        velocity: [0.3, 0.42, -0.5],
        heard: false,
        excused: true,
        taken: true,
    };
    let Some(steps) = steps(|_, _, honest| honest, Some(push)) else {
        return;
    };
    assert!(steps[25].played.offset > 0.3, "{:?}", steps[25].played);
    assert_eq!(steps[25].over.ticks, 1);
    for (i, s) in steps.iter().enumerate().skip(26) {
        assert_eq!(s.over, Over::default(), "tick {i}");
    }
    let met = steps[26..].iter().position(|s| s.played.offset <= 0.03);
    assert!(
        met.is_some_and(|t| t < 6),
        "{:?}",
        steps.iter().map(|s| s.played.offset).collect::<Vec<_>>()
    );
}

/// A push across the server never sent and doesn't excuse (a hit the replay missed): the replay
/// tries the velocity it left on the next tick, so it counts once, not on each tick it takes to
/// die out.
#[test]
#[ignore = "daily"]
fn a_missed_push_counts_once() {
    for velocity in [[0.3, 0.0, -0.2], [-0.25, 0.0, 0.1], [0.0, 0.0, 0.4]] {
        // The client's alone: the record never has it, and nothing excuses it.
        let push = Push {
            tick: 25,
            velocity,
            heard: false,
            excused: false,
            taken: true,
        };
        let Some(steps) = steps(|_, _, honest| honest, Some(push)) else {
            return;
        };
        let counted: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.over.ticks > 0)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            counted,
            vec![25],
            "{velocity:?}: {:?}",
            steps.iter().map(|s| s.played.offset).collect::<Vec<_>>()
        );
    }
}

/// The catch-up of [`a_missed_push_counts_once`] takes at most half a block a tick
/// ([`MOST_MET`]): a client that gives itself more on its own (a velocity cheat, a dash) still
/// counts on the ticks after, while the rest of its velocity dies out, not on its first tick
/// only.
#[test]
fn a_push_over_half_a_block_counts_until_it_dies_out() {
    for velocity in [[1.0, 0.0, 0.0], [0.0, 0.0, -1.5]] {
        let push = Push {
            tick: 25,
            velocity,
            heard: false,
            excused: false,
            taken: true,
        };
        let Some(steps) = steps(|_, _, honest| honest, Some(push)) else {
            return;
        };
        let counted: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.over.ticks > 0)
            .map(|(i, _)| i)
            .collect();
        // Measured: ticks 25 to 36 count at 1 block a tick, 25 to 37 at 1.5.
        assert!(
            counted.starts_with(&(25..=33).collect::<Vec<_>>()),
            "{velocity:?}: {counted:?}"
        );
    }
}

/// What the catch-up of [`a_missed_push_counts_once`] costs: a small speed lie kept up on every
/// tick of a sprint-jump (a twentieth of a block a tick) goes uncounted only while the velocity
/// the replay took from its first tick still hides it; then it counts on every tick.
#[test]
#[ignore = "daily"]
fn a_small_speed_lie_kept_up_still_counts() {
    let run = Run {
        script: vec![(1 | 16 | 64, 0.0); 60],
        ..Run::walk()
    };
    let Some(steps) = steps_in(
        run,
        |i, _, honest| honest.add_vector(Vec3::new(0.0, 0.0, if i >= 20 { 0.05 } else { 0.0 })),
        None,
    ) else {
        return;
    };
    let counted: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.over.ticks > 0)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(counted.first(), Some(&20), "{counted:?}");
    assert!(counted.iter().all(|&i| i >= 20), "{counted:?}");
    // Measured: ticks 21 to 25 go uncounted, 35 of the 40 count.
    assert!(counted.len() >= 30, "{} of 40: {counted:?}", counted.len());
}

/// A sprint stopped for one tick (forward let go) and started again: the server hears the STOP
/// and the START in two of its ticks, and sends each back (the shared flags and the movement
/// speed). The STOP's reach the client `late` ticks after it sprints again: its flag cleared, it
/// starts the sprint again in its next aiStep, its modifier with it, and says nothing. The
/// START's come one tick later (the live server's `ground sprinting` flags, 0.045 off).
fn sprint_restarted(late: usize, gap: usize) -> Run {
    let mut script = vec![(1 | 64, 0.0); 20];
    script.push((0, 0.0));
    script.extend(vec![(1 | 64, 0.0); 20]);
    Run {
        script,
        server_sprint: vec![(21 + late, false), (21 + late + gap, true)],
        ..Run::walk()
    }
}

#[test]
#[ignore = "daily"]
fn a_sprint_the_server_cleared_is_started_again() {
    for (late, gap) in [(1, 1), (2, 1), (3, 2)] {
        let Some(steps) = steps_in(sprint_restarted(late, gap), |_, _, honest| honest, None) else {
            return;
        };
        for (i, s) in steps.iter().enumerate() {
            assert!(
                s.played.offset <= EXACT && s.over == Over::default(),
                "late {late}, gap {gap}, tick {i}: {:?}",
                s.played
            );
        }
    }
}

/// The same with a speed lie (a twentieth of a block a tick) from the tick the STOP's packets
/// reach the client: it counts from that tick on.
#[test]
#[ignore = "daily"]
fn a_speed_lie_through_a_sprint_restart_still_counts() {
    let Some(steps) = steps_in(
        sprint_restarted(2, 1),
        |i, _, honest| honest.add_vector(Vec3::new(0.0, 0.0, if i >= 23 { 0.05 } else { 0.0 })),
        None,
    ) else {
        return;
    };
    let counted: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.over.ticks > 0)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(counted.first(), Some(&23), "{counted:?}");
    assert!(counted.len() >= 10, "{} of 18: {counted:?}", counted.len());
}

/// A sprint the server stopped after a hit (Player.causeExtraKnockback), which the client's own
/// attack on a mob doesn't: the server's flag and movement speed reach the client on tick 14.
/// Forward is held throughout, the sprint key for the first 10 ticks, and for the rest if `key`.
/// The client's own commands say what it does: with the key it starts the sprint again in its
/// next aiStep and says nothing (the live server's `ground, keys forward sprint` flags, where
/// the record took the server's player and played the rest of the sprint as a walk); without it
/// it stops and says STOP. `water`: the same swimming across a pool, toward its surface.
fn sprint_hit(key: bool, water: bool) -> Run {
    let sprint = if key { 64 } else { 0 };
    let mut script = vec![(1 | 64, 0.0); 10];
    script.extend(vec![(1 | sprint, 0.0); 40]);
    let mut blocks = Vec::new();
    if water {
        for x in 14..=26 {
            for y in 5..=7 {
                for z in 14..=40 {
                    blocks.push(([x, y, z], "minecraft:water"));
                }
            }
        }
    }
    Run {
        script,
        pitch: if water { -8.0 } else { 0.0 },
        blocks,
        server_sprint: vec![(14, false)],
        ..Run::walk()
    }
}

#[test]
#[ignore = "daily"]
fn a_sprint_the_server_stopped_after_a_hit_is_the_clients() {
    for (key, water) in [(true, false), (false, false), (true, true), (false, true)] {
        let Some(steps) = steps_in(sprint_hit(key, water), |_, _, honest| honest, None) else {
            return;
        };
        for (i, s) in steps.iter().enumerate() {
            assert!(
                s.played.offset <= EXACT && s.over == Over::default(),
                "key {key}, water {water}, tick {i}: {:?}",
                s.played
            );
        }
        // The client sprints on after the hit only with the key.
        let last = steps.last().unwrap().played.state;
        assert_eq!(
            last & Played::SPRINTING != 0,
            key,
            "water {water}: {last:b}"
        );
    }
}

/// A client that sprints on through the server's stop without the sprint key, which vanilla's
/// starts again only with it, is played walking from the tick the stop reaches it; one that
/// holds the key and moves a twentieth of a block a tick too far counts from there too.
#[test]
#[ignore = "daily"]
fn a_sprint_kept_without_the_key_or_sped_up_after_a_hit_counts() {
    for water in [false, true] {
        let kept = Run {
            keep_sprint: true,
            ..sprint_hit(false, water)
        };
        let fast = |i: usize, _, honest: Vec3| {
            honest.add_vector(Vec3::new(0.0, 0.0, if i >= 14 { 0.05 } else { 0.0 }))
        };
        for (name, steps) in [
            ("kept", steps_in(kept, |_, _, honest| honest, None)),
            ("fast", steps_in(sprint_hit(true, water), fast, None)),
        ] {
            let Some(steps) = steps else {
                return;
            };
            let counted: Vec<usize> = steps
                .iter()
                .enumerate()
                .filter(|(_, s)| s.over.ticks > 0)
                .map(|(i, _)| i)
                .collect();
            // In water what is up or down has a slack of its own (`WATER_SLACK`), so only
            // the part across counts: it passes the tolerance a tick later.
            let latest = if water { 17 } else { 16 };
            assert!(
                counted.first().is_some_and(|&i| (14..=latest).contains(&i)),
                "{name}, water {water}: {counted:?}"
            );
            assert!(
                counted.len() >= 25,
                "{name}, water {water}: {} of 36: {counted:?}",
                counted.len()
            );
        }
    }
}

/// An elytra: a jump while falling starts a glide, played again exactly.
#[test]
#[ignore = "daily"]
fn a_glide_is_played_again_exactly() {
    let mut script = vec![(0, 0.0); 4];
    script.push((16, 0.0));
    script.extend(vec![(0, 0.0); 25]);
    let run = Run {
        start: Vec3::new(20.5, 40.0, 12.5),
        script,
        pitch: 10.0,
        glider: true,
        ..Run::walk()
    };
    let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
        return;
    };
    let offsets: Vec<f64> = steps.iter().map(|s| s.played.offset).collect();
    assert!(offsets.iter().all(|&o| o <= EXACT), "{offsets:?}");
    // It glided: forward, not just down.
    let forward = steps.last().unwrap().said[2] - steps[4].said[2];
    assert!(forward > 5.0, "{forward}");
}

/// A teleport accepted after a burst of ticks the server hadn't played yet: the replay plays
/// them first, so the jump delay they started goes on through the teleport as the client's does.
#[test]
#[ignore = "daily"]
fn a_burst_before_a_teleport_is_played_first() {
    let mut run = Run::walk();
    // The burst holds the first sprint-jump (tick 20). Back on the floor at tick 23, the client
    // holds jump but its jump delay (10 ticks from 20) holds it until tick 30.
    run.teleport = Some((19, 23));
    let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
        return;
    };
    let offsets: Vec<f64> = steps.iter().map(|s| s.played.offset).collect();
    assert!(offsets.iter().all(|&o| o <= EXACT), "{offsets:?}");
    assert!(steps.iter().all(|s| s.over == Over::default()));
}
