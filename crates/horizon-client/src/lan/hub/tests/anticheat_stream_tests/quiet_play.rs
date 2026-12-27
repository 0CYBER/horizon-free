//! Ordinary play that a check with statistics or limits could take for a cheat: fighting, building
//! and sorting a chest on foot, riding, gliding, beside a moving piston, in and out of spectator,
//! and with a mod that attacks behind the tick's move, each as it comes and through lag spikes.
//! None of the checks that judge it flags; a made-up critical hit is.
use super::*;

/// What `quiet` turns on besides: the checks an honest player's play is measured by.
const JUDGED: [Check; 7] = [
    Check::Combat,
    Check::Reach,
    Check::Rotation,
    Check::Autoclicker,
    Check::Criticals,
    Check::WorldInteraction,
    Check::Inventory,
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Play {
    Foot,
    Riding,
    Gliding,
    Piston,
    Spectator,
    LateAttack,
}

fn attack() -> [S; 2] {
    [S::Attack(play::Attack { id: 99 }), S::Punch(Empty)]
}

fn container_click(slot: i16) -> S {
    S::ContainerClick(play::ContainerClick {
        container: 0,
        state: 0,
        slot,
        button: 0,
        input: 0,
        changed: Vec::new(),
        carried: None,
    })
}

fn place_block() -> S {
    S::UseItemOn(play::UseItemOn {
        hand: 0,
        pos: [20, FLOOR - 1, 20],
        face: 1,
        cursor: [0.5; 3],
        inside: false,
        world_border: false,
        sequence: 1,
    })
}

#[test]
fn ordinary_play_is_not_flagged() {
    let Some(f) = fixture() else {
        return;
    };
    let plays = [
        Play::Foot,
        Play::Riding,
        Play::Gliding,
        Play::Piston,
        Play::Spectator,
        Play::LateAttack,
    ];
    // The packets of this many client ticks come at once.
    let lags = [1, 10, 40];
    for (play, lag) in plays.into_iter().flat_map(|p| lags.map(|lag| (p, lag))) {
        for seed in seeds(3) {
            let mut rng = Rng::new(seed);
            let mut world = scene(f, Yard::Bare, &mut rng);
            let start = Vec3::new(20.5, f64::from(FLOOR), 20.5);
            let mut bench = Bench::new(f, &mut world, start);
            let mut held = Vec::new();
            let (mut hits, mut clicks, mut blocks) = (0, 0, 0);
            // The highest level of any check, and which it was.
            let mut worst = (0.0, Check::Combat);
            let mut serve = |bench: &mut Bench<'_>, packets| {
                bench.serve(packets);
                for check in JUDGED {
                    let level = bench.level(check);
                    if level > worst.0 {
                        worst = (level, check);
                    }
                }
            };
            let mut next_hit = 0;
            for t in 0..480u64 {
                let spectating = play == Play::Spectator && (120..200).contains(&t);
                if play == Play::Spectator && (t == 120 || t == 200) {
                    let mode = if spectating { 3 } else { 0 };
                    bench.hub.guests.update(0, |g| g.change_game_mode(mode));
                }
                bench.hub.guests.update(0, |g| {
                    g.vehicle = (play == Play::Riding).then_some(7);
                    g.fall_flying = play == Play::Gliding;
                });
                if play == Play::Piston {
                    let moving = horizon_world::piston_shape::MovingPistonState {
                        moved_state: state(f, "minecraft:slime_block", false).unwrap(),
                        direction: horizon_core::geometry::Direction::Up,
                        extending: true,
                        source: false,
                        progress: 0.5,
                        previous_progress: 0.0,
                    };
                    let p = bench.client.position;
                    let at = [p.x, p.y, p.z].map(|v| v.floor() as i32);
                    bench.world.moving_pistons = vec![(at, moving)];
                }
                // Eight seconds of a fight, jumping, then two at an open chest.
                let sorting = t % 200 >= 160;
                let input = match t % 200 {
                    _ if sorting => 0,
                    n if n % 12 < 8 => FORWARD | SPRINT | JUMP,
                    _ => FORWARD | SPRINT,
                };
                let yaw = (t as f32 * 9.0 + rng.range(-6.0, 6.0) as f32).rem_euclid(360.0) - 180.0;
                let (mut packets, _) = bench.step(input, yaw, Claim::Honest, 0);
                if play == Play::Riding {
                    // A rider sends its look; its vehicle's moves are another packet.
                    for packet in &mut packets {
                        if let S::MovePlayerPosRot(p) = packet {
                            *packet = S::MovePlayerRot(play::MovePlayerRot {
                                yaw: p.yaw,
                                pitch: 0.0,
                                flags: 0,
                            });
                        }
                    }
                    packets.retain(|p| !matches!(p, S::MovePlayerPos(_)));
                }
                let pongs = packets
                    .iter()
                    .take_while(|p| matches!(p, S::Pong(_) | S::AcceptTeleportation(_)));
                let first = pongs.count();
                if !sorting && !spectating && t >= next_hit {
                    next_hit = t + 1 + rng.below(4);
                    hits += 1;
                    let at = if play == Play::LateAttack {
                        packets.len() - 1
                    } else {
                        first
                    };
                    packets.splice(at..at, attack());
                }
                // The first click comes a tick after the keys are let go.
                if sorting && !spectating && t % 200 >= 161 && rng.chance(0.4) {
                    clicks += 1;
                    packets.insert(first, container_click(9 + rng.below(27) as i16));
                }
                // A builder at 25 clicks a second, more than a hand makes: one a tick, two in every fourth.
                if !sorting && !spectating && t % 200 < 60 {
                    for _ in 0..1 + u64::from(t % 4 == 0) {
                        blocks += 1;
                        packets.insert(first, place_block());
                    }
                }
                held.extend(packets);
                let ready = (t + 1) % lag == 0;
                let sent = if ready {
                    std::mem::take(&mut held)
                } else {
                    Vec::new()
                };
                serve(&mut bench, sent);
            }
            for _ in 0..400 {
                serve(&mut bench, Vec::new());
            }
            assert!(bench.hub.guests[0].inbox.is_empty());
            assert_eq!(bench.kicked(), None, "{play:?}, lag {lag}");
            assert!(
                hits > 60 && clicks > 10 && blocks > 100,
                "{hits}, {clicks}, {blocks}"
            );
            assert_eq!(
                worst.0, 0.0,
                "{play:?}, lag {lag}, seed {seed}: {:?}",
                worst.1
            );
        }
    }
}

/// A client standing still that tells of a hop of a sixteenth of a block before each hit, for the
/// server to count it as critical.
#[test]
fn a_made_up_critical_hit_is_flagged() {
    let Some(f) = fixture() else {
        return;
    };
    let mut world = scene(f, Yard::Bare, &mut Rng::new(0));
    let floor = f64::from(FLOOR);
    let mut bench = Bench::new(f, &mut world, Vec3::new(20.5, floor, 20.5));
    let moved = |y: f64, flags: u8| {
        S::MovePlayerPos(play::MovePlayerPos {
            x: 20.5,
            y,
            z: 20.5,
            flags,
        })
    };
    bench.serve(vec![moved(floor, 1), S::ClientTickEnd(Empty)]);
    for hit in 1..=5 {
        for _ in 0..5 {
            bench.serve(vec![moved(floor, 1), S::ClientTickEnd(Empty)]);
        }
        // The hit alone, from the ground, is none.
        let before = bench.level(Check::Criticals);
        let [attack, punch] = attack();
        bench.serve(vec![attack.clone(), punch.clone(), S::ClientTickEnd(Empty)]);
        assert!(bench.level(Check::Criticals) <= before);
        bench.serve(vec![moved(floor + 0.0625, 0), S::ClientTickEnd(Empty)]);
        bench.serve(vec![moved(floor, 0), S::ClientTickEnd(Empty)]);
        let before = bench.level(Check::Criticals);
        bench.serve(vec![attack, punch, S::ClientTickEnd(Empty)]);
        assert!(bench.level(Check::Criticals) > before, "hit {hit}");
    }
}
