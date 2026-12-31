use super::sensor_scan_tests::kind;
use super::*;

/// `spear` is in `#no_knockback`: the stab's hurt deals no default
/// knockback (the spear pushes with `causeExtraKnockback` itself).
#[test]
fn a_spear_stab_hurts_without_the_default_knockback() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = Mob::new(1, kind(), Vec3::ZERO, 0.0);
    let health = m.health;
    assert!(m.damage(level, 1.0, Damage::spear([2.0, 0.0, 0.0])));
    assert_eq!(m.health, health - 1.0);
    let v = m.velocity;
    assert_eq!([v.x, v.y, v.z], [0.0; 3]);
}

/// a plain player hit still knocks the mob away from the attacker.
#[test]
fn a_player_hit_still_knocks_back() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = Mob::new(1, kind(), Vec3::ZERO, 0.0);
    assert!(m.damage(level, 1.0, Damage::player([2.0, 0.0, 0.0])));
    assert!(m.velocity.x < 0.0, "velocity {:?}", m.velocity);
}
