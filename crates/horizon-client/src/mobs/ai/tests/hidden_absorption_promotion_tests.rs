use super::*;
use std::sync::Arc;

/// #11384: a promoted hidden instance goes through `onEffectUpdated(effect,
/// true)`, whose `refreshDirtyAttributes` clamps the absorption amount to the
/// weaker effect's `max_absorption` (Absorption II's 8 down to I's 4).
#[test]
fn a_promoted_weaker_absorption_clamps_the_amount() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:pig".into();
    kind.species = Species::Pig;
    let mut m = Mob::new(203, Arc::new(kind), Vec3::ZERO, 0.0);
    m.add_effect("absorption", 600, 0);
    m.add_effect("absorption", 2, 1);
    assert_eq!(m.extra.effect_chains.len(), 1, "Absorption I waits");
    assert_eq!(
        (m.absorption, super::super::armor::max_absorption(&m)),
        (8.0, 8.0)
    );
    for _ in 0..3 {
        tick_effects(
            &mut m,
            crate::test_resources::server_loop_context(),
            &mut crate::health::TestLevel::new(0).level(),
            None,
            |_| {},
        );
    }
    assert_eq!(m.extra.effects.len(), 1);
    assert_eq!(m.extra.effects[0].amplifier, 0, "Absorption I took over");
    assert_eq!(super::super::armor::max_absorption(&m), 4.0);
    assert_eq!(m.absorption, 4.0);
}
