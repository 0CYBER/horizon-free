use super::*;
use crate::mobs::sync::{CROUCHING, STANDING};
use crate::mobs::world::with_built_test_world;
use std::sync::Arc;

/// `Cat.isSteppingCarefully` and `Ocelot.isSteppingCarefully` (26.4.1): while
/// it crouches the mob takes nothing from a magma block, a slime block doesn't
/// drag it, and it never breaks a turtle egg. No other mob does so.
#[test]
#[ignore = "daily"]
fn a_crouching_cat_or_ocelot_steps_carefully() {
    let walk = Vec3::new(0.2, -0.05, -0.1);
    // Whether magma hurt it, slime dragged it and an egg broke in 2000 steps.
    let felt = |kind: &str, pose: u8| {
        let mut felt = [false; 3];
        let floors = ["magma_block", "slime_block", "turtle_egg"];
        for (floor, felt) in floors.iter().zip(&mut felt) {
            assert!(
                with_built_test_world(
                    &[],
                    |world, registry| {
                        world
                            .chunks
                            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
                        let floor = registry
                            .default_state(&format!("minecraft:{floor}"))
                            .unwrap();
                        world.set(8, 63, 8, floor).unwrap();
                    },
                    |w, types| {
                        let kind = Arc::new(types.types[kind].clone());
                        let mut m = Mob::new(1, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
                        m.on_ground = true;
                        m.extra.pose = pose;
                        let mut level = crate::health::TestLevel::new(0);
                        let mut events = Vec::new();
                        let health = m.health;
                        for _ in 0..2000 {
                            m.velocity = walk;
                            effects_from_blocks(&mut m, w, &mut level.level(), &mut events);
                            *felt |= m.health < health
                                || m.velocity != walk
                                || events
                                    .iter()
                                    .any(|e| matches!(e, MobEvent::CrackTurtleEgg { .. }));
                            if *felt {
                                break;
                            }
                        }
                    },
                ),
                "vanilla data"
            );
        }
        felt
    };
    for kind in ["minecraft:cat", "minecraft:ocelot"] {
        assert_eq!(felt(kind, CROUCHING), [false; 3], "{kind}");
        assert_eq!(felt(kind, STANDING), [true; 3], "{kind}");
    }
    assert_eq!(felt("minecraft:pig", CROUCHING), [true; 3]);
}
