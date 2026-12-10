//! One slip counts once: a replay whose jump fell out of step with the client's (a jump it
//! missed, or made where the client didn't) finds the client's step again on the tick it shows,
//! and a client that really jumps where it can't is still counted at every such jump.

use super::fuzz::*;
use super::*;

/// A client that walks with the jump held across a stone floor for `ticks`, `lie` changing its
/// body before each tick, and `slip` the replay's: the ticks the replay counted.
fn hops(
    ticks: u64,
    mut lie: impl FnMut(u64, &mut PlayerMotion),
    mut slip: impl FnMut(u64, &mut Replay),
) -> Option<Vec<u64>> {
    let f = fixture()?;
    let mut sim = Sim {
        f,
        world: room(f, "minecraft:stone", None),
    };
    let at = Vec3::new(23.5, f64::from(FLOOR), 3.5);
    let mut client = PlayerMotion::new(&f.motion, at).unwrap();
    client.client_side = true;
    let body = PlayerMotion::new(&f.motion, at).unwrap();
    let mut record = Record::default();
    record.teleported([at.x, at.y, at.z], false);
    let mut replay = Replay::new(&body, &record.take_restart().unwrap());
    let mut counted = Vec::new();
    for i in 0..ticks {
        record.pinged(i);
        record.pong(i, i);
        let input = FORWARD | JUMP;
        lie(i, &mut client);
        sim.tick(&mut client, |w| w.controlled_simulation_tick(keys(input)))
            .unwrap();
        let p = client.position;
        let ground = u8::from(client.ground.on_ground);
        record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
        record.tick_end(input, client.sprinting);
        slip(i, &mut replay);
        let over = replay
            .catch_up(&record, &body, 0.03, |b, keys, sprinting| {
                sim.tick(b, |w| w.replayed_tick(keys, sprinting))
            })
            .unwrap();
        if over.ticks > 0 {
            counted.push(i);
        }
    }
    Some(counted)
}

/// The replay misses one jump of an honest client that keeps the jump key down (its wait is
/// longer than the client's, as after a tick it played wrong): that tick counts, and no other.
/// Before, the replay jumped behind the client and every tick of the hop counted: 23 ticks here,
/// where the next landing on the flat floor puts the two in step again, and without end where
/// each landing is a block higher and the jump comes the tick the wait allows.
#[test]
fn a_jump_the_replay_missed_counts_once() {
    let Some(counted) = hops(
        200,
        |_, _| {},
        |i, replay| {
            if i == 40 {
                replay.body.no_jump_delay = 14;
            }
        },
    ) else {
        return;
    };
    println!("a missed jump: counted at {counted:?}");
    assert_eq!(counted.len(), 1, "{counted:?}");
    assert!((40..56).contains(&counted[0]), "{counted:?}");
}

/// The other way round: the client's jump comes a tick after the replay's (its wait held it
/// back for that one tick on the ground).
#[test]
fn a_jump_only_the_replay_made_counts_once() {
    let mut held = false;
    let Some(counted) = hops(
        200,
        |i, client| {
            if i >= 40 && !held && client.ground.on_ground {
                client.no_jump_delay = 2;
                held = true;
            }
        },
        |_, _| {},
    ) else {
        return;
    };
    println!("a jump only the replay made: counted at {counted:?}");
    assert_eq!(counted.len(), 1, "{counted:?}");
}

/// A client that jumps again in the air, every 30 ticks: each of those jumps is counted, however
/// well the replay follows the arc after it.
#[test]
fn a_jump_in_the_air_counts_every_time() {
    let jumps = [45u64, 75, 105, 135, 165];
    let mut made = Vec::new();
    let Some(counted) = hops(
        200,
        |i, client| {
            // The first tick in the air at or after each: a second jump from nothing.
            if jumps.iter().any(|&j| (j..j + 12).contains(&i))
                && !client.ground.on_ground
                && !made.iter().any(|&m: &u64| i < m + 12)
            {
                client.velocity.y = 0.42;
                made.push(i);
            }
        },
        |_, _| {},
    ) else {
        return;
    };
    println!("air jumps at {made:?}: counted at {counted:?}");
    assert_eq!(made.len(), jumps.len());
    for jump in made {
        assert!(
            counted.iter().any(|&c| (jump..jump + 3).contains(&c)),
            "the air jump at {jump} was not counted: {counted:?}"
        );
    }
}
