use super::*;
#[test]
fn only_successful_actions_swing_once() {
    assert!(UseResult::Success { swing: true }.should_swing(2, 2));
    for result in [
        UseResult::Fail,
        UseResult::Pass,
        UseResult::Success { swing: false },
    ] {
        assert!(!result.should_swing(2, 2));
    }
    assert!(!UseResult::Success { swing: true }.should_swing(2, 3));
}
#[test]
fn a_consumable_names_its_use_animation() {
    use horizon_core::use_animation::UseAnimation::*;
    assert_eq!(consumable_animation(&serde_json::json!({})), Eat);
    for (name, expected) in [
        ("drink", Drink),
        ("block", Block),
        ("bow", Bow),
        ("trident", Trident),
        ("crossbow", Crossbow),
        ("spyglass", Spyglass),
        ("toot_horn", TootHorn),
        ("brush", Brush),
        ("bundle", Bundle),
        ("spear", Spear),
        ("none", None),
    ] {
        assert_eq!(
            consumable_animation(&serde_json::json!({"animation":name})),
            expected,
            "{name}"
        );
    }
}

/// The hands' sway turns the short way round when the yaw wraps from 179 to -179 degrees (a
/// boat turning its rider), instead of swinging them 36 degrees the long way.
#[test]
fn hand_sway_takes_the_short_way_over_the_yaw_wrap() {
    let mut sway = HandSway::default();
    sway.tick_wrapped(0.0, 179.0);
    for _ in 0..20 {
        sway.tick_wrapped(0.0, 179.0);
    }
    // The view is still at 179; one tick later it reads -179 (2 degrees on).
    sway.tick_wrapped(0.0, -179.0);
    let [_, y] = sway.rotation(1.0, 0.0, -179.0);
    assert!(
        y.abs() < 0.5,
        "a 2 degree turn sways the hands by under half a degree: {y}"
    );
}
