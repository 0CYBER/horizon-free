use super::*;
use crate::mobs::control::MoveKind;
use std::sync::Arc;

/// `Frog()`: `new SmoothSwimmingMoveControl<>(this, 85, 10, 0.02F, 0.1F, true)`.
/// The frog's movement speed is 1.0, so the controller's 0.1 outside-water
/// speed is what keeps a walking frog at vanilla's pace. The plain ground
/// controller walks it ten times too fast, which is the jitter, the
/// teleporting and the flying of #2213.
#[test]
fn a_frog_walks_at_the_vanilla_speed() {
    let Some(data) = test_mob_types() else {
        return;
    };
    let kind = Arc::new(data.types.get("minecraft:frog").unwrap().clone());
    assert_eq!(kind.speed, 1.0, "the frog's movement speed attribute");
    let mut m = Mob::new(1, kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    register(&mut m);
    assert_eq!(
        m.ai.mov.kind,
        MoveKind::SmoothSwimming {
            max_turn_x: 85.0,
            max_turn_y: 10.0,
            in_water: 0.02,
            outside: 0.1,
            gravity: true,
        }
    );
}
