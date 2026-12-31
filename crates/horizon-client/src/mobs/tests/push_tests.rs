use super::sensor_scan_tests::kind;
use super::*;

/// The pending pushes as one list, scanned for each mob, as before.
fn take_old(events: &mut Vec<MobEvent>, from: usize, pending: &mut Vec<(u32, Vec3)>) {
    let mut i = from;
    while i < events.len() {
        if let MobEvent::Push {
            target: Who::Mob(id),
            velocity,
        } = events[i]
        {
            pending.push((id, Vec3::new(velocity[0], velocity[1], velocity[2])));
            events.remove(i);
        } else {
            i += 1;
        }
    }
}
fn apply_old(velocity: &mut Vec3, id: u32, pending: &mut Vec<(u32, Vec3)>) {
    pending.retain(|(to, v)| {
        if *to != id {
            return true;
        }
        *velocity = Vec3::new(velocity.x + v.x, velocity.y + v.y, velocity.z + v.z);
        false
    });
}
fn mobs(n: u32) -> Vec<Mob> {
    let kind = kind();
    (0..n)
        .map(|id| Mob::new(id, kind.clone(), Vec3::ZERO, 0.0))
        .collect()
}
/// A crowd tick: each mob takes its pushes, then pushes every other
/// mob (and the player, and hisses now and then); then all take theirs.
fn crowd_tick(
    n: u32,
    tick: u32,
    mut on_push: impl FnMut(&mut Vec<MobEvent>, usize),
    mut on_apply: impl FnMut(u32),
) -> Vec<MobEvent> {
    let mut events = Vec::new();
    for i in 0..n {
        on_apply(i);
        let from = events.len();
        for j in 0..n {
            if j != i && !(i * 31 + j * 17 + tick).is_multiple_of(5) {
                let f = f64::from(i * 7 + j + tick) * 0.001;
                events.push(MobEvent::Push {
                    target: Who::Mob(j),
                    velocity: [f, -f * 0.5, f * 0.25],
                });
            }
            if j.is_multiple_of(9) {
                events.push(MobEvent::Hiss { mob: j });
            }
        }
        events.push(MobEvent::Push {
            target: Who::Player,
            velocity: [0.1, 0.0, 0.1],
        });
        on_push(&mut events, from);
    }
    for i in 0..n {
        on_apply(i);
    }
    events
}

#[test]
fn pushes_land_as_with_the_list() {
    for n in [1u32, 3, 8, 20, 60] {
        let mut new_mobs = mobs(n);
        let mut old_v = vec![Vec3::ZERO; n as usize];
        let mut pending = PendingPushes::default();
        let mut old_pending = Vec::new();
        for tick in 0..4 {
            let new_events = {
                let pending = std::cell::RefCell::new(&mut pending);
                let mobs = std::cell::RefCell::new(&mut new_mobs);
                crowd_tick(
                    n,
                    tick,
                    |e, from| take_mob_pushes(e, from, &mut pending.borrow_mut()),
                    |i| {
                        apply_mob_pushes(
                            &mut mobs.borrow_mut()[i as usize],
                            &mut pending.borrow_mut(),
                        )
                    },
                )
            };
            let old_events = {
                let pending = std::cell::RefCell::new(&mut old_pending);
                let v = std::cell::RefCell::new(&mut old_v);
                crowd_tick(
                    n,
                    tick,
                    |e, from| take_old(e, from, &mut pending.borrow_mut()),
                    |i| {
                        apply_old(
                            &mut v.borrow_mut()[i as usize],
                            i,
                            &mut pending.borrow_mut(),
                        )
                    },
                )
            };
            assert_eq!(format!("{new_events:?}"), format!("{old_events:?}"));
            for i in 0..n as usize {
                let (a, b) = (new_mobs[i].velocity, old_v[i]);
                assert_eq!(
                    (a.x.to_bits(), a.y.to_bits(), a.z.to_bits()),
                    (b.x.to_bits(), b.y.to_bits(), b.z.to_bits()),
                    "{n} mobs, tick {tick}, mob {i}"
                );
            }
        }
    }
}

/// One tick of a pen of `n` mobs pushing each other.
#[test]
#[ignore]
fn push_cost() {
    for n in [10u32, 30, 100, 200] {
        let mut ms = mobs(n);
        let mut v = vec![Vec3::ZERO; n as usize];
        let t = std::time::Instant::now();
        {
            let pending = std::cell::RefCell::new(Vec::new());
            let v = std::cell::RefCell::new(&mut v);
            crowd_tick(
                n,
                0,
                |e, from| take_old(e, from, &mut pending.borrow_mut()),
                |i| {
                    apply_old(
                        &mut v.borrow_mut()[i as usize],
                        i,
                        &mut pending.borrow_mut(),
                    )
                },
            );
        }
        let before = t.elapsed().as_secs_f64() * 1e3;
        let t = std::time::Instant::now();
        {
            let pending = std::cell::RefCell::new(PendingPushes::default());
            let ms = std::cell::RefCell::new(&mut ms);
            crowd_tick(
                n,
                0,
                |e, from| take_mob_pushes(e, from, &mut pending.borrow_mut()),
                |i| apply_mob_pushes(&mut ms.borrow_mut()[i as usize], &mut pending.borrow_mut()),
            );
        }
        let after = t.elapsed().as_secs_f64() * 1e3;
        println!("{n} mobs pushing each other: {before:.3} ms -> {after:.3} ms");
    }
}
