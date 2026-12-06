//! `Chicken.aiStep` without AI: no travel, but the fall is still slowed.
use super::*;
use std::sync::Arc;

/// A chicken summoned with `NoAI` and a downward speed does not move, and its
/// speed falls by 0.6 a tick until the tiny-motion cut zeroes it (measured on
/// vanilla 26.3: -0.5, -0.3, -0.18, ..., -0.0030233088, -0.0018139853, 0).
#[test]
#[ignore = "daily"]
fn a_no_ai_chicken_summoned_falling_slows_by_six_tenths_a_tick() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            let kind = Arc::new(types.types["minecraft:chicken"].clone());
            let mut m = Mob::new(1, kind, Vec3::new(8.5, 300.0, 8.5), 0.0);
            m.no_ai = true;
            m.persistent = true;
            m.on_ground = false;
            m.velocity = Vec3::new(0.0, -0.5, 0.0);
            let mut expected = -0.5f64;
            for t in 1..=12 {
                let mut events = Vec::new();
                assert!(tick(
                    &mut m,
                    w,
                    &mut crate::health::TestLevel::new(2).level(),
                    &mut events
                ));
                expected = if expected.abs() < 0.003 {
                    0.0
                } else {
                    expected * 0.6
                };
                assert_eq!(m.velocity.y, expected, "tick {t}");
                assert_eq!(
                    m.position,
                    Vec3::new(8.5, 300.0, 8.5),
                    "tick {t}: no travel"
                );
            }
            assert_eq!(m.velocity.y, 0.0);
        },
    );
    assert!(ran, "the prepared resources were not found");
}
