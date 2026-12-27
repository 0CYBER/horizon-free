use super::*;
use crate::mobs::world::with_built_test_world;
use std::sync::Arc;

/// `SlimeBlock.stepOn` (26.4.1): a mob on the ground whose vertical speed is
/// under 0.1 keeps `0.4 + |dy| * 0.2` of its horizontal speed each tick. One
/// with noPhysics keeps it all (`Entity.isAffectedByBlocks`).
#[test]
#[ignore = "daily"]
fn a_slime_block_drags_a_mob_walking_on_it() {
    // The velocity a zombie keeps after one step on `floor`.
    let step = |floor: &str, velocity: Vec3, no_physics: bool| {
        let mut after = None;
        with_built_test_world(
            &[],
            |world, registry| {
                world
                    .chunks
                    .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
                let floor = registry.default_state(floor).unwrap();
                world.set(8, 63, 8, floor).unwrap();
            },
            |w, types| {
                let kind = Arc::new(types.types["minecraft:zombie"].clone());
                let mut m = Mob::new(1, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
                m.on_ground = true;
                m.velocity = velocity;
                m.no_physics = no_physics;
                let mut level = crate::health::TestLevel::new(0);
                effects_from_blocks(&mut m, w, &mut level.level(), &mut Vec::new());
                after = Some(m.velocity);
            },
        );
        after.expect("vanilla data")
    };
    let after_step = |floor: &str, velocity: Vec3| step(floor, velocity, false);
    let walk = Vec3::new(0.2, -0.05, -0.1);
    assert_eq!(after_step("minecraft:stone", walk), walk);
    let slowed = after_step("minecraft:slime_block", walk);
    assert!((slowed.x - 0.2 * 0.41).abs() < 1e-12, "{slowed:?}");
    assert!((slowed.z + 0.1 * 0.41).abs() < 1e-12, "{slowed:?}");
    assert_eq!(slowed.y, walk.y);
    assert_eq!(step("minecraft:slime_block", walk, true), walk);
    let bouncing = Vec3::new(0.2, 0.1, -0.1);
    assert_eq!(after_step("minecraft:slime_block", bouncing), bouncing);
}
