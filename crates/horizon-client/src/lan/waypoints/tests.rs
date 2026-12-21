use super::*;

/// A measurement's switches: the flat step off, the sparse moves off (the long way for every pair).
pub(super) static NO_STEP: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(super) static NO_SPARSE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Ticks the moves were met by what changed alone.
pub(super) static SPARSE_TICKS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

fn player(uuid: u128, conn: u32, position: [f64; 3]) -> Player {
    Player {
        uuid,
        conn: Some(conn),
        position,
        spectator: false,
        transmit_range: PLAYER_RANGE,
        receive_range: PLAYER_RANGE,
        ranges_known: true,
        first_tick: false,
        view_distance: 4,
        team: None,
        icon: Icon::default(),
    }
}

/// The packets to `conn`, as (operation, target).
fn to(out: &[(u32, Sent)], conn: u32) -> Vec<(i32, WaypointTarget)> {
    out.iter()
        .filter(|(c, _)| *c == conn)
        .map(|(_, p)| match p.packet() {
            C::TrackedWaypoint(w) => (w.operation, w.target),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_new_player_shows_once_it_moves() {
    let mut w = Waypoints::default();
    let a = player(1, 10, [0.5, 100.0, 0.5]);
    let mut b = player(2, 20, [5.5, 100.0, 0.5]);
    b.first_tick = true;
    w.tick(std::slice::from_ref(&a), &[], true);
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    // B gets A at once; A sees nothing of B while B hasn't ticked.
    assert_eq!(to(&out, 20), [(0, WaypointTarget::Block([0, 100, 0]))]);
    assert!(to(&out, 10).is_empty());
    b.first_tick = false;
    assert!(w.tick(&[a.clone(), b.clone()], &[], true).is_empty());
    b.position[0] += 1.0;
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert_eq!(to(&out, 10), [(0, WaypointTarget::Block([6, 100, 0]))]);
    // One block: an update. Three: a new connection. Out of view: a chunk.
    b.position[0] += 1.0;
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert_eq!(to(&out, 10), [(2, WaypointTarget::Block([7, 100, 0]))]);
    b.position[0] += 3.0;
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert_eq!(to(&out, 10), [(0, WaypointTarget::Block([10, 100, 0]))]);
    b.position[0] = 100.5;
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert_eq!(to(&out, 10), [(0, WaypointTarget::Chunk([6, 0]))]);
    // Really far: an angle.
    b.position[0] = 1000.5;
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert!(matches!(
        to(&out, 10)[..],
        [(0, WaypointTarget::Azimuth(_))]
    ));
    // Hidden: untracked; the rule off: every connection broken.
    b.transmit_range = 0.0;
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert_eq!(to(&out, 10), [(1, WaypointTarget::Empty)]);
    let out = w.tick(&[a.clone(), b.clone()], &[], false);
    assert_eq!(to(&out, 20), [(1, WaypointTarget::Empty)]);
    assert!(to(&out, 10).is_empty());
    // Leaving untracks what was left.
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert!(matches!(
        to(&out, 20)[..],
        [(0, WaypointTarget::Azimuth(_))]
    ));
    let out = w.tick(&[b.clone()], &[], true);
    assert_eq!(to(&out, 20), [(1, WaypointTarget::Empty)]);
}

/// What a connection to `source` shows, as (operation, style, colour).
fn icons(out: &[(u32, Sent)], conn: u32) -> Vec<(i32, Identifier, Option<i32>)> {
    out.iter()
        .filter(|(c, _)| *c == conn)
        .map(|(_, p)| match p.packet() {
            C::TrackedWaypoint(w) => (w.operation, w.style.clone(), w.color),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_changed_icon_is_untracked_and_tracked_again_for_whoever_sees_it() {
    let (a, mut b) = (
        player(1, 10, [0.5, 64.0, 0.5]),
        player(2, 20, [4.5, 64.0, 0.5]),
    );
    let mut w = Waypoints::default();
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert_eq!(
        icons(&out, 10),
        [(0, Identifier::parse("minecraft:default").unwrap(), None)],
        "A sees B's default icon"
    );
    assert!(w.tick(&[a.clone(), b.clone()], &[], true).is_empty());

    let flag = Identifier::parse("example:flag").unwrap();
    b.icon = Icon {
        style: flag.clone(),
        color: Some(0x12_34AB),
    };
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert_eq!(
        icons(&out, 10),
        [
            (waypoint_operation::UNTRACK, Icon::default().style, None),
            (waypoint_operation::TRACK, flag.clone(), Some(0x12_34AB)),
        ]
    );
    // B's own bar shows A as before: B's icon is not A's.
    assert!(icons(&out, 20).is_empty());
    assert!(w.tick(&[a.clone(), b.clone()], &[], true).is_empty());

    // The icon is the player's own, not their team's colour, once it has one.
    b.team = Some(("red".into(), Some(0xFF5555)));
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert_eq!(
        icons(&out, 10).last(),
        Some(&(waypoint_operation::TRACK, flag, Some(0x12_34AB)))
    );
}

#[test]
fn a_hidden_players_changed_icon_shows_nobody_anything() {
    let (a, mut b) = (
        player(1, 10, [0.5, 64.0, 0.5]),
        player(2, 20, [4.5, 64.0, 0.5]),
    );
    b.transmit_range = 0.0;
    let mut w = Waypoints::default();
    w.tick(&[a.clone(), b.clone()], &[], true);
    let flag = Identifier::parse("example:flag").unwrap();
    b.icon.style = flag.clone();
    assert!(w.tick(&[a.clone(), b.clone()], &[], true).is_empty());
    // Showing again carries the new style.
    b.transmit_range = PLAYER_RANGE;
    let out = w.tick(&[a, b], &[], true);
    assert_eq!(icons(&out, 10), [(waypoint_operation::TRACK, flag, None)]);
}

#[test]
fn a_player_leaving_the_level_loses_its_waypoints() {
    let (a, b) = (
        player(1, 10, [0.5, 64.0, 0.5]),
        player(2, 20, [4.5, 64.0, 0.5]),
    );
    let mut w = Waypoints::default();
    w.tick(&[a.clone(), b.clone()], &[], true);
    let mut moved = b.clone();
    moved.position = [5.5, 64.0, 0.5];
    w.tick(&[a.clone(), moved], &[], true);
    // B goes to another level: A loses B, and B (reached through `away`) loses A.
    let out = w.tick_level(std::slice::from_ref(&a), &[(2, 20)], &[], true);
    assert_eq!(
        to(&out, 10),
        vec![(waypoint_operation::UNTRACK, WaypointTarget::Empty)]
    );
    assert_eq!(
        to(&out, 20),
        vec![(waypoint_operation::UNTRACK, WaypointTarget::Empty)]
    );
}

/// A player who receives nothing is still a source (`onTrackingEnd` calls `removePlayer` for
/// every ServerPlayer): leaving the level, or being replaced, untracks it, and it joins afresh.
#[test]
fn a_player_receiving_nothing_leaves_and_returns_like_any_other() {
    let a = player(1, 10, [0.5, 64.0, 0.5]);
    let mut b = player(2, 20, [4.5, 64.0, 0.5]);
    let untrack = vec![(waypoint_operation::UNTRACK, WaypointTarget::Empty)];
    let track = vec![(waypoint_operation::TRACK, WaypointTarget::Block([4, 64, 0]))];
    for respawn in [false, true] {
        let mut w = Waypoints::default();
        w.tick(&[a.clone(), b.clone()], &[], true);
        // Receiving nothing removes B's reception and (vanilla) its waypoint; a new transmit
        // value tracks it again, and it is a source still.
        b.receive_range = 0.0;
        let out = w.tick(&[a.clone(), b.clone()], &[], true);
        assert_eq!(to(&out, 10), untrack);
        b.transmit_range = 10.0;
        let out = w.tick(&[a.clone(), b.clone()], &[], true);
        assert_eq!(to(&out, 10), track);
        // B leaves (or respawns): A loses it, though B never was a receiver.
        let out = if respawn {
            w.tick_level(&[a.clone(), b.clone()], &[], &[2], true)
        } else {
            w.tick_level(std::slice::from_ref(&a), &[(2, 20)], &[], true)
        };
        assert_eq!(to(&out, 10), untrack);
        if respawn {
            // The new ServerPlayer shows once it has ticked and moved.
            b.position[0] += 1.0;
            let out = w.tick(&[a.clone(), b.clone()], &[], true);
            assert_eq!(
                to(&out, 10),
                [(waypoint_operation::TRACK, WaypointTarget::Block([5, 64, 0]))]
            );
            b.position[0] -= 1.0;
        } else {
            assert!(!w.memo.contains_key(&2));
            // It comes back with nothing changed: joined afresh, tracked, receiving nothing.
            let out = w.tick(&[a.clone(), b.clone()], &[], true);
            assert_eq!(to(&out, 10), track);
            assert!(to(&out, 20).is_empty());
        }
        b.receive_range = 60_000_000.0;
        b.transmit_range = 60_000_000.0;
    }
}

/// Both ranges change in one tick: the transmit callback tracks B and the receive callback's
/// `addPlayer` tracks it again (`trackWaypoint` always sends), so A is told twice.
#[test]
fn both_ranges_changing_in_one_tick_track_twice() {
    let a = player(1, 10, [0.5, 64.0, 0.5]);
    let mut b = player(2, 20, [4.5, 64.0, 0.5]);
    let mut w = Waypoints::default();
    w.tick(&[a.clone(), b.clone()], &[], true);
    b.transmit_range = 5.0e7;
    b.receive_range = 5.0e7;
    let out = w.tick(&[a, b], &[], true);
    let track = (waypoint_operation::TRACK, WaypointTarget::Block([4, 64, 0]));
    assert_eq!(to(&out, 10), vec![track; 2]);
}

/// A guest first read without a body has the default ranges; when its saved receive range of
/// zero arrives, that is how it joined, not a change: it stays a source for the others.
#[test]
fn a_guests_first_real_ranges_do_not_untrack_it() {
    let a = player(1, 10, [0.5, 64.0, 0.5]);
    let mut b = player(2, 20, [4.5, 64.0, 0.5]);
    b.ranges_known = false;
    let mut w = Waypoints::default();
    w.tick(&[a.clone(), b.clone()], &[], true);
    b.ranges_known = true;
    b.receive_range = 0.0;
    let out = w.tick(&[a.clone(), b.clone()], &[], true);
    assert!(to(&out, 10).is_empty());
    // It receives nothing now: it only drops A's marker.
    assert_eq!(
        to(&out, 20),
        [(waypoint_operation::UNTRACK, WaypointTarget::Empty)]
    );
    // Moving on, A still hears of it.
    b.position[0] += 1.0;
    let out = w.tick(&[a, b], &[], true);
    assert_eq!(
        to(&out, 10),
        [(
            waypoint_operation::UPDATE,
            WaypointTarget::Block([5, 64, 0])
        )]
    );
}

/// Each connection's packets as bytes, in the order it is sent them.
fn by_conn(out: &[(u32, Sent)]) -> std::collections::BTreeMap<u32, Vec<Vec<u8>>> {
    let mut by = std::collections::BTreeMap::<u32, Vec<Vec<u8>>>::new();
    for (conn, packet) in out {
        let bytes = packet.packet().encode();
        if let Sent::Shared(e) = packet {
            assert_eq!(&*e.body, &bytes[..], "a shared body is its packet's bytes");
        }
        by.entry(*conn).or_default().push(bytes);
    }
    by
}

/// The moves worked out by receiver give every connection the bytes the one loop gives,
/// in its order: crowds walking, crossing chunks and going far, with joins, leaves,
/// respawns, hiding, team changes, spectators and the rule switched (which take the loop).
#[test]
#[ignore = "daily"]
fn moves_by_receiver_match_the_loop() {
    // Most players move, as a crowd walking.
    crowds_match_the_loop((3, 4), true);
}

/// A hub: most players stand still (1 in 20, then 3 in 10 move a tick), with the events that
/// do not take the tick off the sparse path (joins, leaves, respawns, hiding, teams, icons), and
/// with every event, spectators and other ranges too: the moves are met by what changed in the
/// first, by the whole loop in the second, and either way the bytes of every connection are
/// the one loop's.
#[test]
#[ignore = "daily"]
fn moves_by_receiver_match_the_loop_when_most_players_stand_still() {
    let before = SPARSE_TICKS.load(std::sync::atomic::Ordering::Relaxed);
    crowds_match_the_loop((1, 20), false);
    crowds_match_the_loop((3, 10), false);
    crowds_match_the_loop((1, 2), false);
    let met = SPARSE_TICKS.load(std::sync::atomic::Ordering::Relaxed) - before;
    assert!(met > 150, "the calm ticks took the sparse path ({met})");
    crowds_match_the_loop((1, 20), true);
    crowds_match_the_loop((3, 10), true);
}

fn crowds_match_the_loop(move_odds: (u64, u64), all_events: bool) {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let (mut sent, mut shared) = (0, 0);
    for level in 0..16 {
        let (mut serial, mut by_receiver) = (Waypoints::default(), Waypoints::default());
        let count = 2 + next(60) as u32;
        let spread = [4.0, 40.0, 400.0, 4000.0][level % 4];
        let mut players: Vec<Player> = (0..count)
            .map(|i| {
                let mut p = player(
                    u128::from(i) * 7 + 1,
                    100 + i,
                    [
                        (next(1000) as f64 / 1000.0 - 0.5) * spread,
                        64.0,
                        (next(1000) as f64 / 1000.0 - 0.5) * spread,
                    ],
                );
                p.view_distance = 2 + next(10) as i32;
                p.first_tick = next(4) == 0;
                p
            })
            .collect();
        let mut joined = count;
        for tick in 0..30 {
            let mut respawned = Vec::new();
            let calm = tick % 3 != 0;
            for p in &mut players {
                p.first_tick = p.first_tick && next(3) == 0;
                if next(move_odds.1) < move_odds.0 {
                    let step = if next(20) == 0 { spread } else { 1.5 };
                    p.position[0] += (next(1000) as f64 / 1000.0 - 0.5) * step;
                    p.position[2] += (next(1000) as f64 / 1000.0 - 0.5) * step;
                }
                if !calm {
                    match next(40) {
                        0 => {
                            p.transmit_range = if p.transmit_range > 0.0 {
                                0.0
                            } else {
                                PLAYER_RANGE
                            }
                        }
                        1 => p.team = Some(("red".into(), team_rgb("red"))),
                        2 => p.team = None,
                        3 if all_events => p.spectator = !p.spectator,
                        4 => respawned.push(p.uuid),
                        5 => {
                            p.icon = if p.icon == Icon::default() {
                                Icon {
                                    style: Identifier::parse("example:flag").unwrap(),
                                    color: Some(0x12_34AB),
                                }
                            } else {
                                Icon::default()
                            }
                        }
                        6 if all_events => {
                            p.receive_range = if p.receive_range == PLAYER_RANGE {
                                100.0
                            } else {
                                PLAYER_RANGE
                            }
                        }
                        7 if all_events => {
                            p.transmit_range = if p.transmit_range == PLAYER_RANGE {
                                30.0
                            } else {
                                PLAYER_RANGE
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !calm && next(3) == 0 && players.len() > 2 {
                players.remove(next(players.len() as u64) as usize);
            }
            if !calm && next(3) == 0 {
                joined += 1;
                let mut p = player(u128::from(joined) * 7 + 1, 100 + joined, [0.5, 64.0, 0.5]);
                p.first_tick = true;
                players.push(p);
            }
            let rule = calm || next(10) != 0;
            let a = serial.tick_with(&players, &[], &respawned, rule, usize::MAX);
            let b = by_receiver.tick_with(&players, &[], &respawned, rule, 0);
            sent += a.len();
            shared += b
                .iter()
                .filter(|(_, p)| matches!(p, Sent::Shared(_)))
                .count();
            let (ba, bb) = (by_conn(&a), by_conn(&b));
            if ba != bb {
                let show = |out: &[(u32, Sent)], conn: u32| -> Vec<String> {
                    out.iter()
                        .filter(|(c, _)| *c == conn)
                        .map(|(_, p)| match p.packet() {
                            C::TrackedWaypoint(w) => {
                                format!("{}:{:?}:{:?}", w.operation, w.id, w.target)
                            }
                            _ => String::new(),
                        })
                        .collect()
                };
                let conn = ba
                    .keys()
                    .chain(bb.keys())
                    .copied()
                    .find(|c| ba.get(c) != bb.get(c))
                    .unwrap();
                panic!(
                    "odds {move_odds:?} events {all_events} level {level}, tick {tick}, conn {conn}\n serial {:#?}\n rows {:#?}",
                    show(&a, conn),
                    show(&b, conn)
                );
            }
        }
    }
    let (least, least_shared) = match move_odds.0 * 100 / move_odds.1 {
        0..=10 => (300, 20),
        11..=40 => (1_000, 100),
        _ => (4_000, 1_000),
    };
    assert!(
        sent > least,
        "the crowds were sent their waypoints ({sent}, odds {move_odds:?})"
    );
    assert!(
        shared > least_shared,
        "most updates are shared bodies ({shared}, odds {move_odds:?})"
    );
    assert!(shared > 1_000, "most updates are shared bodies ({shared})");
}

/// A crowd of `n` bots in a few chunks, `movers` percent of them walking, the moves worked out by
/// receiver: (updates sent, ticks). Run under `perf stat -e instructions:u,cache-misses:u,
/// L1-dcache-load-misses:u` with `--ignored --nocapture`: the cost of the manager alone.
fn crowd(n: u32, ticks: u32, movers: u32) -> (usize, usize) {
    let mut seed = 0x1234_5678_9abc_def1_u64;
    let mut next = move |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    let side = (f64::from(n) * 2.0).sqrt().max(8.0);
    let mut players: Vec<Player> = (0..n)
        .map(|i| {
            player(
                u128::from(i) * 7 + 1,
                100 + i,
                [
                    next(1000) as f64 / 1000.0 * side,
                    -36.0,
                    next(1000) as f64 / 1000.0 * side,
                ],
            )
        })
        .collect();
    let walks: Vec<bool> = (0..n).map(|_| next(100) < u64::from(movers)).collect();
    let mut heading: Vec<f64> = (0..n).map(|_| next(6283) as f64 / 1000.0).collect();
    let mut w = Waypoints::default();
    w.tick_with(&players, &[], &[], true, 0);
    let (mut sent, mut counted) = (0, 0);
    for t in 0..ticks {
        for ((p, h), walk) in players.iter_mut().zip(&mut heading).zip(&walks) {
            if !walk {
                continue;
            }
            if next(40) == 0 {
                *h = next(6283) as f64 / 1000.0;
            }
            p.position[0] = (p.position[0] + 0.28 * h.cos()).clamp(0.0, side);
            p.position[2] = (p.position[2] + 0.28 * h.sin()).clamp(0.0, side);
            p.first_tick = false;
        }
        let out = w.tick_with(&players, &[], &[], true, 0);
        if t >= 50 {
            sent += out.len();
            counted += 1;
        }
    }
    (sent, counted)
}

#[test]
#[ignore = "daily"]
fn crowd_cost() {
    let var = |name: &str, default: u32| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    NO_STEP.store(
        std::env::var_os("NO_STEP").is_some(),
        std::sync::atomic::Ordering::Relaxed,
    );
    NO_SPARSE.store(
        std::env::var_os("NO_SPARSE").is_some(),
        std::sync::atomic::Ordering::Relaxed,
    );
    let (n, ticks, movers) = (var("CROWD", 200), var("TICKS", 600), var("MOVERS", 100));
    let (sent, counted) = crowd(n, ticks, movers);
    println!(
        "crowd {n}, {movers} % walking: {sent} packets in {counted} ticks = {} a tick",
        sent / counted
    );
}

/// The floor of the receiver x mover check, on flat arrays: the source's block compared with
/// the one its connections last showed, and the receiver's distance to it against the range
/// (`ignores`). Run with `cargo test --release ... flat_pair_floor -- --ignored --nocapture`
/// under `perf stat -e instructions:u`: the prototype's cost per ordered pair.
#[test]
#[ignore = "daily"]
fn flat_pair_floor() {
    let n = 200usize;
    let mut seed = 12345u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 1000) as f64 / 1000.0
    };
    let (mut x, mut y, mut z) = (vec![0.0f64; n], vec![0.0f64; n], vec![0.0f64; n]);
    let mut last = vec![[0i32; 3]; n];
    for i in 0..n {
        x[i] = rnd() * 6.0;
        y[i] = -36.0;
        z[i] = rnd() * 6.0;
        last[i] = [
            x[i].floor() as i32,
            y[i].floor() as i32,
            z[i].floor() as i32,
        ];
    }
    let range2 = PLAYER_RANGE * PLAYER_RANGE;
    let ticks = 2_000;
    let mut changed = 0u64;
    for t in 0..ticks {
        // Each source steps a fraction of a block; its block changes now and then.
        for i in 0..n {
            x[i] += 0.2 * (((t + i) % 7) as f64 / 7.0);
        }
        for m in 0..n {
            let b = [
                x[m].floor() as i32,
                y[m].floor() as i32,
                z[m].floor() as i32,
            ];
            for r in 0..n {
                if r == m {
                    continue;
                }
                let (dx, dy, dz) = (x[r] - x[m], y[r] - y[m], z[r] - z[m]);
                if b == last[m] && dx * dx + dy * dy + dz * dz < range2 {
                    continue;
                }
                changed += 1;
            }
            last[m] = b;
        }
    }
    let pairs = (ticks * n * (n - 1)) as u64;
    println!("flat floor: {pairs} ordered pairs, {changed} needing a packet");
}

#[test]
fn team_colours() {
    assert_eq!(team_rgb("red"), Some(0xFF5555));
    assert_eq!(team_rgb("black"), Some(0xFF30_3030_u32 as i32));
    assert_eq!(team_rgb("reset"), None);
}

/// Pooled `moves_by_receiver` matches the serial reference loop across consecutive sparse and
/// dense ticks while reusing tick-scoped scratch buffers.
#[test]
fn pooled_moves_match_serial_across_sparse_and_dense_ticks() {
    let mut seed = 0x517c_c1b7_2722_0a95_u64;
    let mut next = move |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    let n = 64u32;
    let mut players: Vec<Player> = (0..n)
        .map(|i| {
            let mut p = player(
                u128::from(i) * 11 + 1,
                200 + i,
                [
                    (next(1000) as f64 / 1000.0 - 0.5) * 200.0,
                    64.0,
                    (next(1000) as f64 / 1000.0 - 0.5) * 200.0,
                ],
            );
            p.view_distance = 2 + next(6) as i32;
            p
        })
        .collect();
    let mut serial = Waypoints::default();
    let mut pooled = Waypoints::default();
    let a = serial.tick_with(&players, &[], &[], true, usize::MAX);
    let b = pooled.tick_with(&players, &[], &[], true, 0);
    assert_eq!(by_conn(&a), by_conn(&b));

    let sparse_before = SPARSE_TICKS.load(std::sync::atomic::Ordering::Relaxed);
    let mut total_sent = 0usize;
    for tick in 0..24 {
        // Alternate sparse calm ticks (0..8, 16..24) with dense ticks (8..16, where player 0 is
        // a spectator so `Self::calm` returns false and `iota_scratch` is exercised).
        players[0].spectator = (8..16).contains(&tick);
        for (i, p) in players.iter_mut().enumerate() {
            if (i + tick) % 2 == 0 {
                let step = if (i + tick) % 7 == 0 { 24.0 } else { 0.85 };
                p.position[0] += (next(1000) as f64 / 1000.0 - 0.5) * step;
                p.position[2] += (next(1000) as f64 / 1000.0 - 0.5) * step;
            }
        }
        let a = serial.tick_with(&players, &[], &[], true, usize::MAX);
        let b = pooled.tick_with(&players, &[], &[], true, 0);
        total_sent += a.len();
        assert_eq!(
            by_conn(&a),
            by_conn(&b),
            "pooled moves_by_receiver diverged from serial on tick {tick}"
        );
    }
    let sparse_ticks = SPARSE_TICKS.load(std::sync::atomic::Ordering::Relaxed) - sparse_before;
    assert!(
        sparse_ticks >= 16,
        "calm ticks should take the sparse path ({sparse_ticks})"
    );
    assert!(total_sent > 0, "crowd should emit waypoint updates");

    // Shrink the crowd after dense 64-player ticks (64 -> 16 -> 4) across both dense and calm
    // ticks to exercise scratch clear/resize and `iota_scratch` prefix slicing on shrink.
    let mut shrink_players = players;
    for (phase, keep) in [(0usize, 16usize), (1, 4)] {
        shrink_players.truncate(keep);
        for sub in 0..4 {
            shrink_players[0].spectator = sub < 2;
            for (i, p) in shrink_players.iter_mut().enumerate() {
                if (i + sub) % 2 == 0 {
                    p.position[0] += (next(1000) as f64 / 1000.0 - 0.5) * 12.0;
                    p.position[2] += (next(1000) as f64 / 1000.0 - 0.5) * 12.0;
                }
            }
            let a = serial.tick_with(&shrink_players, &[], &[], true, usize::MAX);
            let b = pooled.tick_with(&shrink_players, &[], &[], true, 0);
            assert_eq!(
                by_conn(&a),
                by_conn(&b),
                "pooled diverged from serial after shrinking to {keep} (phase {phase}, sub {sub})"
            );
        }
    }
}
