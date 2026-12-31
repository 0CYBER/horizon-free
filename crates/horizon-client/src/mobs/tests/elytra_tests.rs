use super::*;
#[test]
fn wings_ease_between_ground_flight_and_crouch() {
    let mut wings = ElytraAnimation::default();
    wings.tick(false, false, Vec3::ZERO);
    assert!((wings.angles[0] - std::f32::consts::PI / 12.0 * 0.3).abs() < 0.000001);
    assert_eq!(wings.angles(0.0), wings.old);
    assert_eq!(wings.angles(1.0), wings.angles);
    for _ in 0..40 {
        wings.tick(true, false, Vec3::new(1.0, 0.0, 0.0));
    }
    assert!((wings.angles[2] + std::f32::consts::FRAC_PI_2).abs() < 0.00001);
    for _ in 0..40 {
        wings.tick(false, true, Vec3::ZERO);
    }
    assert!((wings.angles[1] - 0.08726646).abs() < 0.00001);
}
/// An armour stand never glides or crouches: its wings stay at the angles
/// a standing wearer eases to.
#[test]
fn resting_wings_are_the_standing_target() {
    let mut wings = ElytraAnimation::default();
    for _ in 0..80 {
        wings.tick(false, false, Vec3::ZERO);
    }
    for (angle, resting) in wings.angles.iter().zip(ElytraAnimation::RESTING) {
        assert!((angle - resting).abs() < 0.00001);
    }
}
