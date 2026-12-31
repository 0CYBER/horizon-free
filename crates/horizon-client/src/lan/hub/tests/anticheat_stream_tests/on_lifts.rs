//! `ground` on a lift: slime blocks that pistons move down a level at a time, ridden by a client that
//! sees each move late.

use super::*;
use horizon_core::geometry::Direction;
use horizon_world::piston_shape::MovingPistonState;

/// Where the platform's top starts, how many levels it goes down, and the ticks from one to the next.
const TOP: i32 = 30;
const LEVELS: u64 = 12;
const EVERY: u64 = 10;

/// The level the platform goes to in tick `t` of its way, and its progress on the way there.
fn platform(t: u64) -> (i32, f32) {
    let level = (t / EVERY).min(LEVELS);
    let progress = if level == 0 {
        1.0
    } else {
        ((t - level * EVERY) as f32 * 0.5).min(1.0)
    };
    (TOP - 1 - level as i32, progress)
}

/// Rides the lift with a client `late` ticks behind; the claims it makes are `off` over the platform.
/// Returns the highest `ground` level.
fn ride(f: &'static Vanilla, late: u64, off: f64, walk: bool, layers: i32) -> f32 {
    let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
    let block = |name| state(f, name, false).unwrap();
    let (air, slime) = (block("minecraft:air"), block("minecraft:slime_block"));
    let stone = block("minecraft:stone");
    let center = if layers > 1 { 21.0 } else { 20.5 };
    let start = Vec3::new(center, f64::from(TOP), center);
    let mut bench = Bench::new(f, &mut world, start);
    let ping = late as i32 * 50;
    let latency = &bench.hub.guests[0].latency;
    latency.store(ping, std::sync::atomic::Ordering::Relaxed);
    let mut worst = 0.0f32;
    for t in 0..EVERY * (LEVELS + 1) + late {
        bench.hub.anticheat_tick(20.0);
        let (y, progress) = platform(t);
        bench.world.moving_pistons.clear();
        let first = if layers > 1 { 20 } else { 19 };
        for (x, z) in (first..22).flat_map(|x| (first..22).map(move |z| (x, z))) {
            let material = if layers > 1 && z == 21 { stone } else { slime };
            bench.world.set(x, y + 1, z, air).unwrap();
            if progress < 1.0 || (layers > 1 && t >= EVERY && t % EVERY == 2) {
                let moving = MovingPistonState {
                    moved_state: material,
                    direction: Direction::Down,
                    extending: true,
                    source: false,
                    progress,
                    previous_progress: (progress - 0.5).max(0.0),
                };
                for h in 0..layers {
                    bench.world.set(x, y - h, z, air).unwrap();
                    bench.world.moving_pistons.push(([x, y - h, z], moving));
                }
            } else {
                for h in 0..layers {
                    bench.world.set(x, y - h, z, material).unwrap();
                }
            }
        }
        // The client falls with the platform and lands where its own copy of it stops.
        let (y, progress) = platform(t.saturating_sub(late));
        let landed = progress >= 1.0;
        let step = if walk {
            t.saturating_sub(20).min(12) as f64 * 0.1
        } else {
            0.0
        };
        bench.serve(vec![
            S::MovePlayerPos(play::MovePlayerPos {
                x: center + step,
                y: f64::from(y) + 2.0 - f64::from(progress) + off,
                z: center,
                flags: u8::from(landed),
            }),
            S::ClientTickEnd(Empty),
        ]);
        assert_eq!(bench.kicked(), None, "late {late}, off {off}, tick {t}");
        let ground = bench.level(Check::Ground);
        if off == 0.0 {
            assert_eq!(ground, 0.0, "late {late}, tick {t}");
        }
        worst = worst.max(ground);
    }
    worst
}

#[test]
fn a_late_rider_going_down_is_not_flagged() {
    let Some(f) = fixture() else {
        return;
    };
    for late in [0, 3, 6, 12, 18] {
        assert_eq!(ride(f, late, 0.0, false, 1), 0.0, "{late} ticks late");
    }
}

#[test]
fn a_landing_above_the_lift_is_not_supported() {
    let Some(f) = fixture() else {
        return;
    };
    // Over the level the client's own platform is on: nothing there holds anyone up.
    for late in [12, 18] {
        assert!(ride(f, late, 0.3, false, 1) > 0.0, "{late} ticks late");
    }
}

fn descending(f: &Vanilla) -> ([i32; 3], MovingPistonState) {
    (
        [0, 62, 0],
        MovingPistonState {
            moved_state: state(f, "minecraft:slime_block", false).unwrap(),
            direction: Direction::Down,
            extending: true,
            source: false,
            progress: 0.5,
            previous_progress: 0.0,
        },
    )
}

#[test]
fn the_platform_follows_its_rider_until_the_move_is_acknowledged() {
    let Some(f) = fixture() else { return };
    let (mut home, _rx) = hub_with_a_guest();
    home.set_anticheat(quiet());
    home.ticks = 50;
    let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
    let mut next = 2;
    let border = crate::worldborder::WorldBorder::default();
    let mut ctx = make_ctx(&mut world, &mut next, &border);
    ctx.collision = Some(&f.collision);
    let at = [0.5, 64.0, 0.5];
    home.note_lifts(&[descending(f)]);
    let mut region = home.region_shell();
    region
        .guests
        .extend(home.split_guests(1, |_| Some(0)).pop().unwrap());
    assert!(region.on_lift(0, at, &ctx));
    let mut peer = home.region_shell();
    peer.ticks = 45;
    peer.guests.extend(region.hand_guests(&[1]));
    peer.anticheat_tick(20.0);
    assert!(peer.on_lift(0, at, &ctx));
    region.take_peer_guests(&mut peer);
    home.take_guests_back(&mut region);
    assert!(home.on_lift(0, at, &ctx));
    assert!(!home.on_lift(0, [1.5, 64.0, 0.5], &ctx));
    home.ticks += 1;
    home.guests.update(0, |g| {
        assert!(g.record.get_or_insert_default().pong(51, 51));
    });
    assert!(!home.on_lift(0, at, &ctx));
}

#[test]
fn a_resumed_turn_sees_the_lift_move_in_the_next_tick() {
    let Some(f) = fixture() else { return };
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(quiet());
    let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
    let mut next = 2;
    let border = crate::worldborder::WorldBorder::default();
    let mut ctx = make_ctx(&mut world, &mut next, &border);
    ctx.collision = Some(&f.collision);
    hub.packets_listened = true;
    hub.guests.update(0, |g| {
        g.inbox
            .push_back(InboxItem::uncredited(S::ClientTickEnd(Empty)));
    });
    hub.drain_packets(&mut ctx);
    assert!(hub.packets_paused());
    hub.rule_packet(1, true);
    hub.ticks += 1;
    ctx.world.moving_pistons.push(descending(f));
    hub.drain_packets(&mut ctx);
    ctx.world.moving_pistons.clear();
    let at = [0.5, 64.0, 0.5];
    assert!(hub.on_lift(0, at, &ctx));
    hub.guests
        .update(0, |g| g.dimension = horizon_core::LevelName::NETHER);
    assert!(!hub.on_lift(0, at, &ctx));
    hub.guests
        .update(0, |g| g.dimension = horizon_core::LevelName::OVERWORLD);
    hub.reset_region_shell();
    assert!(!hub.on_lift(0, at, &ctx));
}

#[test]
fn the_previous_regions_reply_does_not_end_a_new_ride_when_the_clocks_meet() {
    let Some(f) = fixture() else { return };
    let (mut home, _rx) = hub_with_a_guest();
    home.set_anticheat(quiet());
    home.ticks = 50;
    home.guests.update(0, |g| {
        g.record.get_or_insert_default().pinged(50);
    });
    let mut peer = home.region_shell();
    peer.ticks = 48;
    peer.guests.extend(home.hand_guests(&[1]));
    peer.note_lifts(&[descending(f)]);
    assert!(peer.anticheat_pong(0, 50));

    let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
    let mut next = 2;
    let border = crate::worldborder::WorldBorder::default();
    let mut ctx = make_ctx(&mut world, &mut next, &border);
    ctx.collision = Some(&f.collision);
    let at = [0.5, 64.0, 0.5];
    for tick in 49..=51 {
        peer.ticks = tick;
        peer.anticheat_tick(20.0);
        peer.anticheat_ping();
        assert!(peer.on_lift(0, at, &ctx), "tick {tick}");
    }
    assert!(peer.anticheat_pong(0, 51));
    assert!(!peer.on_lift(0, at, &ctx));
}

#[test]
fn a_rider_landing_as_the_platform_slides_sideways_is_not_flagged() {
    let Some(f) = fixture() else { return };
    for (direction, extending, x, z) in [
        (Direction::East, true, 21, 20),
        (Direction::South, false, 20, 19),
    ] {
        let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
        let mut bench = Bench::new(f, &mut world, Vec3::new(20.5, 30.2, 20.5));
        let mut moving = descending(f).1;
        moving.direction = direction;
        moving.extending = extending;
        bench.world.moving_pistons.push(([x, 29, z], moving));
        bench.serve(Vec::new());
        bench.world.moving_pistons.clear();
        bench.world.set(x, 29, z, moving.moved_state).unwrap();
        bench.hub.anticheat_tick(20.0);
        bench.serve(vec![
            S::MovePlayerPos(play::MovePlayerPos {
                x: 20.5,
                y: 30.0,
                z: 20.5,
                flags: 1,
            }),
            S::ClientTickEnd(Empty),
        ]);
        assert_eq!(bench.kicked(), None);
        assert_eq!(bench.level(Check::Ground), 0.0, "{direction:?}");
    }
}

#[test]
fn the_platform_is_forgotten_even_if_no_more_replies_arrive() {
    let Some(f) = fixture() else { return };
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(quiet());
    hub.ticks = 10;
    hub.guests.update(0, |g| {
        let record = g.record.get_or_insert_default();
        record.pinged(9);
        assert!(record.pong(9, 9));
    });
    let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
    let mut next = 2;
    let border = crate::worldborder::WorldBorder::default();
    let mut ctx = make_ctx(&mut world, &mut next, &border);
    ctx.collision = Some(&f.collision);
    let at = [0.5, 64.0, 0.5];
    hub.note_lifts(&[descending(f)]);
    assert!(hub.on_lift(0, at, &ctx));
    for _ in 0..100 {
        hub.ticks += 1;
        hub.anticheat_tick(20.0);
    }
    assert!(!hub.on_lift(0, at, &ctx));
}

#[test]
fn a_rider_steps_across_the_platform_during_the_descent() {
    let Some(f) = fixture() else { return };
    assert_eq!(ride(f, 12, 0.0, true, 1), 0.0);
}

#[test]
fn a_mixed_platform_keeps_the_earlier_landings_of_its_rider() {
    let Some(f) = fixture() else { return };
    assert_eq!(ride(f, 31, 0.0, false, 3), 0.0);
}

#[test]
fn a_teleport_ends_the_ride() {
    let Some(f) = fixture() else { return };
    let (mut hub, _rx) = hub_with_a_guest();
    hub.set_anticheat(quiet());
    let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
    let mut next = 2;
    let border = crate::worldborder::WorldBorder::default();
    let mut ctx = make_ctx(&mut world, &mut next, &border);
    ctx.collision = Some(&f.collision);
    let at = [0.5, 64.0, 0.5];
    hub.note_lifts(&[descending(f)]);
    assert!(hub.on_lift(0, at, &ctx));
    hub.teleport(0, Some([4.5, 64.0, 0.5]));
    assert!(!hub.on_lift(0, at, &ctx));
}
