/// A server that couldn't catch up (a stall longer than the record keeps) goes on from the
/// client's place, excused until the moves agree, instead of leaving the player unchecked.
/// `cheat_from`: the tick from which the client moves 0.3 blocks farther each tick.
fn after_a_gap(cheat_from: Option<usize>) -> Option<Vec<Step>> {
    // 90 ticks walking +z from z 10.5 stay on the floor (z 10 to 40); ticks 3 to 43 are never
    // played, and at tick 44 the record has 42 unplayed (it keeps 40): the rebase, which plays
    // nothing.
    let run = Run {
        start: Vec3::new(15.5, 5.0, 10.5),
        script: vec![(1, 0.0); 90],
        gap: Some((3, 44)),
        ..Run::walk()
    };
    steps_in(
        run,
        |i, _, honest| match cheat_from {
            Some(from) if i >= from => Vec3::new(honest.x, honest.y, honest.z + 0.3),
            _ => honest,
        },
        None,
    )
}

/// Ticks the replay lost (a gap) are not accused of anything: the client is played again from
/// where the server has it, and nothing counts.
#[test]
#[ignore = "daily"]
fn an_honest_client_after_a_history_gap_is_never_over() {
    let Some(steps) = after_a_gap(None) else {
        return;
    };
    assert_eq!(steps.len(), 90 - 41 - 1);
    assert!(steps.iter().all(|s| s.over == Over::default()));
}

/// The check resumes after the gap without a teleport: a client that starts lying once the
/// excuse has run out (at most [`DRIFT`] ticks after the rebase) is counted on its first
/// lying tick, and none before it is.
#[test]
#[ignore = "daily"]
fn a_cheat_after_a_history_gap_is_counted_again() {
    // Tick 44 is the rebase: the 40 ticks after it spend the excuse, the cheat starts at tick 85.
    let Some(steps) = after_a_gap(Some(85)) else {
        return;
    };
    let first = steps.iter().position(|s| s.over.ticks > 0);
    // Steps hold ticks 0 to 2, then 45 on.
    assert_eq!(first, Some(85 - 42), "{:?}", steps[first.unwrap_or(0)].over);
}

/// A client walking 40 ticks towards +z, over the slab, into `blocks`, its moves passed through
/// `cheat`: the tick the cheat starts counts, and none before it does.
fn caught(blocks: Vec<([i32; 3], &'static str)>, cheat: impl Fn(Vec3, Vec3) -> Option<Vec3>) {
    let run = Run {
        script: vec![(1, 0.0); 40],
        blocks,
        ..Run::walk()
    };
    let started = std::cell::Cell::new(None);
    let Some(steps) = steps_in(
        run,
        |i, before, honest| match cheat(before, honest) {
            Some(p) => {
                started.set(started.get().or(Some(i)));
                p
            }
            None => honest,
        },
        None,
    ) else {
        return;
    };
    let start = started.get().expect("the cheat never started");
    for (i, s) in steps.iter().enumerate().take(start) {
        assert_eq!(s.over, Over::default(), "tick {i}");
    }
    assert_eq!(steps[start].over.ticks, 1, "{:?}", steps[start].played);
    let counted = steps[start..].iter().filter(|s| s.over.ticks > 0).count();
    assert!(counted > 0, "{counted}");
}

/// A wall at z 25 (from y 5 up), which the walk runs into at z 24.7.
fn wall(height: i32) -> Vec<([i32; 3], &'static str)> {
    (19..=21)
        .flat_map(|x| (5..5 + height).map(move |y| ([x, y, 25], "minecraft:stone")))
        .collect()
}

/// Step: up onto a full block without a jump (the most a walk steps up is 0.6).
#[test]
#[ignore = "daily"]
fn a_step_is_caught() {
    caught(wall(1), |before, honest| {
        (honest.z > 24.6 && before.y < 6.0).then(|| Vec3::new(honest.x, 6.0, 25.1))
    });
}

/// Spider: up a wall, 0.2 a tick, with no ladder or vine.
#[test]
#[ignore = "daily"]
fn a_spider_is_caught() {
    caught(wall(4), |before, honest| {
        (honest.z > 24.6).then(|| Vec3::new(honest.x, before.y + 0.2, honest.z))
    });
}

/// Jesus: walking on water as on the ground.
#[test]
#[ignore = "daily"]
fn a_jesus_is_caught() {
    let water = (19..=21)
        .flat_map(|x| (25..=40).map(move |z| ([x, 4, z], "minecraft:water")))
        .collect();
    caught(water, |before, honest| {
        (honest.z > 25.4 && honest.y < before.y).then(|| Vec3::new(honest.x, before.y, honest.z))
    });
}

/// Double jump, up, hover, then down to the floor: flight toggled by the client.
fn fly_script() -> Vec<(u8, f32)> {
    let mut s: Vec<(u8, f32)> = (0..5).map(|_| (1, 0.0)).collect();
    s.extend([(16, 0.0), (0, 0.0), (16, 0.0)]);
    s.extend((0..10).map(|_| (16, 0.0)));
    s.extend((0..6).map(|_| (1, 0.0)));
    s.extend((0..30).map(|_| (32, 0.0)));
    s.extend((0..6).map(|_| (1, 0.0)));
    s
}

/// A player that may fly double-jumps into flight, rises, hovers, comes down and lands, which
/// ends the flight: its client tells the server of each toggle before the tick ends, so the
/// server's flag already has it when the tick is played. Played again exactly, one tick at a
/// time and with the toggle's ticks heard together; and a player that may not fly still can't.
#[test]
fn a_flight_toggled_by_its_client_is_played_again_exactly() {
    // The server may stop the flight too (tick 12, while it rises): the client takes that.
    for (burst, grounded) in [(None, None), (Some((6, 8)), None), (None, Some(12))] {
        let run = Run {
            script: fly_script(),
            may_fly: true,
            burst,
            grounded,
            ..Run::walk()
        };
        let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
            return;
        };
        assert!(
            steps.iter().any(|s| s.played.state & Played::FLYING != 0),
            "it flew"
        );
        for (i, s) in steps.iter().enumerate() {
            assert!(
                s.played.offset <= EXACT,
                "{burst:?} {grounded:?} tick {i}: {:?}",
                s.played
            );
        }
    }
    let fly = |_: usize, _: Vec3, honest: Vec3| honest.add_vector(Vec3::new(0.0, 0.1, 0.0));
    let steps = steps_in(
        Run {
            script: fly_script(),
            ..Run::walk()
        },
        fly,
        None,
    )
    .unwrap();
    assert!(steps.iter().all(|s| s.played.state & Played::FLYING == 0));
    assert!(steps.iter().filter(|s| s.over.ticks > 0).count() > 30);
}

fn replay_flight_tick(
    fixture: &crate::test_fixtures::Vanilla,
    scene: &mut World,
    client: &PlayerMotion,
    server: &PlayerMotion,
    record: &mut Record,
    replay: &mut Option<Box<Replay>>,
    input: u8,
) -> Option<Over> {
    let p = client.position;
    let ground = u8::from(client.ground.on_ground);
    record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
    record.tick_end(input, client.sprinting);
    super::turn::turn(
        record,
        replay,
        server,
        super::turn::Turn {
            held: false,
            waiting: false,
            position: [p.x, p.y, p.z],
            tolerance: 0.03,
            blatant_speed: 0.25,
        },
        |b, keys, sprinting| within(fixture, scene, b, |w| w.replayed_tick(keys, sprinting)),
    )
    .0
}

/// A client teleported into midair at tick 20 while flying: `may_fly` is whether the server
/// lets it fly. The replay starts with `flying` false (having missed the flight before the
/// teleport); at the teleport the hub records `may_fly` as the accepted flight. With `may_fly`
/// false the client still hovers in midair (`client +0 +0 +0`), reproducing the live hover
/// symptom.
fn teleported_fly_case(
    fixture: &crate::test_fixtures::Vanilla,
    may_fly: bool,
) -> Vec<(Option<Over>, Option<Played>)> {
    let mut scene = floor(fixture);
    let start = Vec3::new(20.5, 40.5, 12.5);
    let to = Vec3::new(20.5, 40.5, 30.5);
    let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
    client.client_side = true;
    (client.may_fly, client.flying) = (true, true);
    let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
    server.may_fly = may_fly;
    let mut record = Record::default();
    record.teleported([start.x, start.y, start.z], false);
    let mut replay: Option<Box<Replay>> = None;
    let mut out = Vec::new();
    for tick in 0..45u64 {
        record.pinged(tick);
        if tick == 20 {
            record.changed(tick, Change::Teleport);
            server.flying = may_fly;
            (client.position, client.velocity) = (to, Vec3::ZERO);
            record.teleported_with_flight([to.x, to.y, to.z], false, may_fly);
        }
        assert!(record.pong(tick, tick));
        let input = if may_fly && tick >= 30 { 16 } else { 0 };
        within(fixture, &mut scene, &mut client, |w| {
            w.controlled_simulation_tick(keys(input)).unwrap()
        });
        let over = replay_flight_tick(
            fixture,
            &mut scene,
            &client,
            &server,
            &mut record,
            &mut replay,
            input,
        );
        if tick >= 20 {
            out.push((
                over,
                replay.as_deref().and_then(|r| r.ticks.back().copied()),
            ));
        }
    }
    out
}

/// Teleported into midair while flying (creative, or flight a mod gave it): the client
/// keeps its flight through the teleport, hovers and climbs on jump — no tick lands off
/// after it, though the replay missed the flight before the teleport. A non-flying may-fly
/// player who double-taps jump in the same packet burst right after accepting a teleport
/// also stays clean, because the restart carries the pre-toggle flight (`false`) instead of
/// the post-burst `server.flying` (`true`). A survival player hovering in midair after a
/// teleport still lands off the replay.
#[test]
fn a_flying_player_teleported_into_midair_is_clean_but_a_survival_one_is_flagged() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let flown = teleported_fly_case(fixture, true);
    assert!(
        flown
            .iter()
            .any(|(_, p)| p.is_some_and(|p| p.state & Played::FLYING != 0)),
        "the client flew"
    );
    for (tick, (over, played)) in flown.iter().enumerate() {
        assert!(
            over.is_none(),
            "tick {} after the teleport: {over:?} {played:?}",
            tick + 20
        );
    }

    // Non-flying may-fly player accepts a teleport and double-taps jump in the same batch
    // before the replay runs, so `server.flying` is already true when `turn` executes.
    let mut scene = floor(fixture);
    let start = Vec3::new(20.5, 40.5, 12.5);
    let to = Vec3::new(20.5, 40.5, 30.5);
    let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
    client.client_side = true;
    client.may_fly = true;
    let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
    server.may_fly = true;
    let mut record = Record::default();
    record.teleported_with_flight([start.x, start.y, start.z], false, false);
    let mut replay: Option<Box<Replay>> = None;
    let mut burst_flew = false;
    for tick in 0..30u64 {
        record.pinged(tick);
        if tick == 20 {
            record.changed(tick, Change::Teleport);
            (client.position, client.velocity) = (to, Vec3::ZERO);
            record.teleported_with_flight([to.x, to.y, to.z], false, false);
        }
        assert!(record.pong(tick, tick));
        let input = if tick == 18 || tick == 20 { 16 } else { 0 };
        within(fixture, &mut scene, &mut client, |w| {
            w.controlled_simulation_tick(keys(input)).unwrap()
        });
        // Hub processes S::PlayerAbilities from the same tick burst before guest_replay runs.
        server.flying = client.flying;
        let over = replay_flight_tick(
            fixture,
            &mut scene,
            &client,
            &server,
            &mut record,
            &mut replay,
            input,
        );
        if tick >= 20 {
            burst_flew |= replay
                .as_deref()
                .and_then(|r| r.ticks.back())
                .is_some_and(|p| p.state & Played::FLYING != 0);
            assert!(
                over.is_none(),
                "same-burst toggle flagged at tick {tick}: {over:?}"
            );
        }
    }
    assert!(burst_flew, "same-burst double-tap should enter flight");

    let hovered = teleported_fly_case(fixture, false);
    assert!(
        hovered
            .iter()
            .any(|(over, _)| over.is_some_and(|o| o.ticks > 0)),
        "a survival player hovering in midair after a teleport is still flagged: {hovered:?}"
    );
}

/// A small deterministic generator for the reach tests (the crate has no rand dependency).
struct Xorshift(u64);

impl Xorshift {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// In [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// For random viewers and random sections, a section with a block near the viewer is never
/// rejected by its box, and a section with none may be.
#[test]
fn reach_box_never_rejects_a_near_block() {
    let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
    let mut near_sections = 0;
    assert!(
        !reaches([0.5; 3], 0.0, bounds(&[])),
        "an empty section reaches nobody"
    );
    for _ in 0..20_000 {
        let at: [f64; 3] = std::array::from_fn(|_| (rng.unit() - 0.5) * 200.0);
        let slack = rng.unit() * 16.0;
        // Blocks out to the reach of `near` and a little past it, on every side.
        let span = 2.0 * (4.5 + slack + 2.0);
        let count = 1 + (rng.next_u64() % 16) as usize;
        let mut positions = Vec::with_capacity(count);
        for _ in 0..count {
            let b: [i32; 3] =
                std::array::from_fn(|i| (at[i] + (rng.unit() - 0.5) * span).floor() as i32);
            positions.push((b[0], b[1], b[2]));
        }
        if positions
            .iter()
            .any(|&(x, y, z)| near(at, [x, y, z], slack))
        {
            near_sections += 1;
            assert!(
                reaches(at, slack, bounds(&positions)),
                "rejected {at:?} with slack {slack} and {positions:?}"
            );
        }
    }
    assert!(
        near_sections > 1_000,
        "only {near_sections} sections were near"
    );
}

/// Every single block around a viewer, one at a time, on the edge of the reach included.
#[test]
fn reach_box_keeps_every_block_on_the_edge() {
    let mut rng = Xorshift(0xD1B5_4A32_D192_ED03);
    let mut near_blocks = 0;
    for _ in 0..60 {
        let at: [f64; 3] = std::array::from_fn(|_| (rng.unit() - 0.5) * 64.0);
        let slack = rng.unit() * 16.0;
        let base = at.map(|v| v.floor() as i32);
        let span = (4.5 + slack).ceil() as i32 + 2;
        for dx in -span..=span {
            for dy in -span..=span {
                for dz in -span..=span {
                    let b = (base[0] + dx, base[1] + dy, base[2] + dz);
                    if near(at, [b.0, b.1, b.2], slack) {
                        near_blocks += 1;
                        assert!(
                            reaches(at, slack, bounds(&[b])),
                            "rejected {at:?} with slack {slack} and {b:?}"
                        );
                    }
                }
            }
        }
    }
    assert!(near_blocks > 1_000, "only {near_blocks} blocks were near");
}

/// A Riptide launch from the ground under an overhang: the lift stops at it, short of the
/// full lift, and the push's tick lands that much higher than the replay's body, whose lifted
/// tries miss. The launch explains the tick, and the blatant check doesn't count it, with the
/// prediction's check on or off (no tolerance).
#[test]
fn a_lift_an_overhang_clipped_is_not_blatant_with_the_prediction_off() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let at = [0.5, 64.0, 0.5];
    let server = PlayerMotion::new(&fixture.motion, Vec3::new(at[0], at[1], at[2])).unwrap();
    // Blocks play no part: each run moves the body by its velocity, standing on y 64.
    let run = |body: &mut PlayerMotion, _: Keys, _: bool| {
        body.position = body.position.add_vector(body.velocity);
        body.ground.on_ground = body.position.y <= at[1];
        Ok(())
    };
    let push = launch::Launch::new(3.0, 0.0, -80.0, true).push();
    // 0.7 of the lift, then the push's tick.
    let to = [at[0] + push[0], at[1] + 0.7 + push[1], at[2] + push[2]];
    for tolerance in [0.03, f64::INFINITY] {
        let mut record = Record::default();
        record.teleported(at, false);
        let mut replay = Replay::new(&server, &record.take_restart().unwrap());
        record.moved(Some(at), Some((0.0, -80.0)), 1);
        record.tick_end(0, false);
        record.released();
        record.moved(Some(to), None, 0);
        record.tick_end(0, false);
        record.launched(3.0, true);
        let over = replay
            .catch_up_with(&record, &server, tolerance, 0.25, run)
            .unwrap();
        assert_eq!((over.ticks, over.gross), (0, 0), "tolerance {tolerance}");
    }
}
