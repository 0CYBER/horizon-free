//! `Frostbite.addBehaviourGoals` builds its ranged goal with `stopWhenInRange = false`
//! (`RangedZombieRangedAttackGoal(..., false, false)`), so `RangedAttackGoal.tick` keeps
//! moving it to the target while it throws instead of stopping once the target is in
//! range and seen.
use super::*;
use crate::mobs::world::{test_player, with_built_test_world};
use std::sync::Arc;

/// How far a Frostbite is from a player standing still 10 blocks away, after `ticks` AI ticks.
fn distance_after(ticks: i32) -> Option<f64> {
    let mut out = None;
    let ran = with_built_test_world(
        &[],
        |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -1..1 {
                for cz in -1..1 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -14..2 {
                for z in -4..5 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |w, types| {
            let mut w = w.clone();
            let player = Vec3::new(-9.5, 64.0, 0.5);
            w.player = Some(test_player(player));
            let mut m = Mob::new(
                1,
                Arc::new(types.types["minecraft:frostbite"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            crate::mobs::ai::register(&mut m);
            // `RangedZombie.shouldDoRangedAttack`: only with an ice ball in hand, as it spawns.
            m.extra
                .set_main_hand_stack(Some(crate::items::ItemStack::new("minecraft:ice_ball", 1)));
            m.persistent = true;
            m.ai.target = Some(Who::Player);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            for _ in 0..ticks {
                events.clear();
                crate::mobs::ai::tick(&mut m, &w, &mut level.level(), &mut events);
            }
            out = Some(m.position.x - player.x);
        },
    );
    ran.then_some(out).flatten()
}

#[test]
fn a_frostbite_keeps_walking_in_while_it_throws() {
    let Some(distance) = distance_after(40) else {
        return;
    };
    // A goal that stopped in range would hold it near 10 blocks after its first 5 ticks of
    // sight; walking for 40 ticks brings it well inside that.
    assert!(
        distance < 7.0,
        "the Frostbite stayed {distance:.2} blocks away"
    );
}
