//! `ground` over sea-level water: a pond covered in lily pads, which an honest client walks,
//! sprints and jumps across, steps off into the water and climbs back from.

use super::*;

/// A pond two deep under the floor's height, every other cell or so under a lily pad.
fn pond(f: &Vanilla, rng: &mut Rng, pads: f64) -> World {
    let mut world = scene(f, Yard::Bare, rng);
    let water = state(f, "minecraft:water", false).unwrap();
    let pad = state(f, "minecraft:lily_pad", false).unwrap();
    for x in 2..EDGE - 1 {
        for z in 2..EDGE - 1 {
            for y in FLOOR - 2..FLOOR {
                world.set(x, y, z, water).unwrap();
            }
            if rng.chance(pads) {
                world.set(x, FLOOR, z, pad).unwrap();
            }
        }
    }
    world
}

#[test]
fn an_honest_client_on_lily_pads_is_never_flagged() {
    let Some(f) = fixture() else {
        return;
    };
    let (mut flights, mut ticks, mut on_pads, mut failures) = (0u32, 0usize, 0usize, Vec::new());
    for seed in seeds(4) {
        let mut rng = Rng::new(seed);
        let mut world = pond(f, &mut rng, 0.6);
        let pad = state(f, "minecraft:lily_pad", false).unwrap();
        let mut left = steps(3000);
        while left > 0 {
            let length = left.min(60 + rng.below(240) as usize);
            left -= length;
            flights += 1;
            let (x, z) = (3 + rng.below(40) as i32, 3 + rng.below(40) as i32);
            world.set(x, FLOOR, z, pad).unwrap();
            let start = Vec3::new(
                f64::from(x) + 0.5,
                f64::from(FLOOR) + 0.09375,
                f64::from(z) + 0.5,
            );
            let mut bench = Bench::new(f, &mut world, start);
            let mut pilot = Pilot::new(&mut rng);
            for i in 0..length {
                ticks += 1;
                let (input, yaw) = pilot.next(&mut rng);
                let grounded = bench.tick(input, yaw, Claim::Honest, 0);
                on_pads += usize::from(
                    grounded
                        && (bench.client.position.y - (f64::from(FLOOR) + 0.09375)).abs() < 1e-6,
                );
                let level = bench.level(Check::Ground);
                let wrong = if let Some(reason) = bench.kicked() {
                    Some(format!("kicked: {reason}"))
                } else if level > 0.0 {
                    Some(format!("ground level {level}"))
                } else if bench.hub.guests[0].on_ground != grounded {
                    Some(format!("the server has its ground as {}", !grounded))
                } else {
                    None
                };
                if let Some(wrong) = wrong {
                    failures.push(format!(
                        "seed {seed}, flight {flights} from {start:?}, tick {i}: {wrong}; keys {input}, {}; warned: {:?}",
                        bench.around(),
                        bench.warns
                    ));
                    break;
                }
            }
        }
    }
    println!("lily pads: {flights} flights, {ticks} ticks, {on_pads} on a pad");
    assert!(on_pads > 200, "{on_pads} ticks on a pad");
    assert!(
        failures.is_empty(),
        "{} of {flights} flights went wrong\n{}",
        failures.len(),
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// A player standing on a boat that floats on sea-level water: the boat's top is 63.086, a hair
/// under a lily pad's, and the block under the player is water. The boat holds it up; with no boat
/// there, the same claims are flagged.
#[test]
fn a_player_standing_on_a_floating_boat_is_not_flagged() {
    let Some(f) = fixture() else {
        return;
    };
    for boat in [true, false] {
        let mut world = pond(f, &mut Rng::new(1), 0.0);
        // A boat at rest on a source block's surface (FLOOR - 1 + 8/9) floats 0.366 deep.
        let boat_y = f64::from(FLOOR) - 1.0 + 8.0 / 9.0 - 0.3656;
        let top = boat_y + 0.5625;
        let start = Vec3::new(20.5, top, 20.5);
        let mut bench = Bench::new(f, &mut world, start);
        if boat {
            bench.entities.push(crate::lan::entity::EntityState {
                id: 7,
                kind: "minecraft:oak_boat".into(),
                position: [20.5, boat_y, 20.5],
                ..Default::default()
            });
        }
        for i in 0..40u32 {
            let x = 20.5 + f64::from(i % 4) * 0.02;
            bench.serve(vec![
                S::Pong(Ping {
                    id: bench.hub.ticks as u32 as i32,
                }),
                S::MovePlayerPos(play::MovePlayerPos {
                    x,
                    y: top,
                    z: 20.5,
                    flags: 1,
                }),
                S::ClientTickEnd(Empty),
            ]);
        }
        let level = bench.level(Check::Ground);
        assert_eq!(level > 0.0, !boat, "boat: {boat}, level {level}");
    }
}
