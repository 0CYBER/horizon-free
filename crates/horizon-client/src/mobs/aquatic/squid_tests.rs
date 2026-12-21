use super::*;
use std::sync::Arc;

/// `Squid.aiStep`: sinking velocity on land is applied even when NoAI skips server AI (#14467).
#[test]
fn noai_squid_sinks_in_squid_ai_step() {
    let mut k = crate::mobs::sensor_scan_tests::kind();
    let km = Arc::make_mut(&mut k);
    km.id = "minecraft:squid".into();
    km.species = Species::Squid;
    km.gravity = 0.08;
    let mut squid = Mob::new(1, k, Vec3::ZERO, 0.0);
    squid.no_ai = true;
    squid_ai_step(&mut squid);
    assert_eq!(squid.velocity, Vec3::new(0.0, -0.0784000015258789, 0.0));
}

/// The same sinking velocity through a whole mob tick in a world.
#[test]
#[ignore = "daily"]
fn noai_squid_on_land_sets_sinking_velocity() {
    use crate::mobs::world::with_test_world;
    assert!(
        with_test_world(&[], |w, types| {
            let kind = Arc::new(types.types["minecraft:squid"].clone());
            let mut squid = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            squid.no_ai = true;
            squid.tick(
                w,
                &mut crate::health::TestLevel::new(0).level(),
                &mut Vec::new(),
            );
            assert_eq!(squid.velocity, Vec3::new(0.0, -0.0784000015258789, 0.0));
        }),
        "vanilla data is missing"
    );
}
