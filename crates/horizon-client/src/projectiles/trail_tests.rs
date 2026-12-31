use super::*;
use crate::particles::ParticleType;
fn arrow(critical: bool) -> Projectile {
    let mut p = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical,
            effect: None,
        },
        Vec3::new(1.0, 2.0, 3.0),
        None,
    );
    p.velocity = Vec3::new(4.0, 2.0, -1.0);
    p
}
#[test]
fn critical_arrow_emits_four_native_streak_samples() {
    let trail = arrow(true).arrow_trail(false);
    assert_eq!(trail.len(), 4);
    for (i, (ty, pos, speed)) in trail.iter().enumerate() {
        assert_eq!(*ty, ParticleType::Crit);
        assert_eq!(
            *pos,
            [1.0 + i as f64, 2.0 + i as f64 * 0.5, 3.0 - i as f64 * 0.25]
        );
        assert_eq!(*speed, [-4.0, -1.8, 1.0]);
    }
}
#[test]
fn submerged_arrow_emits_four_bubbles_after_water_inertia() {
    let trail = arrow(false).arrow_trail(true);
    assert_eq!(trail.len(), 4);
    let drag = f64::from(0.6f32);
    for (ty, pos, speed) in trail {
        assert_eq!(ty, ParticleType::Bubble);
        assert_eq!(speed, [4.0 * drag, 2.0 * drag, -drag]);
        assert_eq!(pos, [1.0 - drag, 2.0 - drag * 0.5, 3.0 + drag * 0.25]);
    }
}
#[test]
fn ordinary_and_stuck_arrows_do_not_emit_critical_trails() {
    assert!(arrow(false).arrow_trail(false).is_empty());
    let mut p = arrow(true);
    p.stuck = true;
    assert!(p.arrow_trail(true).is_empty());
}
/// `AbstractArrow.isCritArrow` on a mob's trident: the flag a summoned
/// critical trident carries, cleared by `onHitBlock`'s `setCritArrow(false)`.
#[test]
fn a_mob_trident_carries_the_critical_flag() {
    let mut p = Projectile::new(
        ProjectileKind::Trident { critical: false },
        Vec3::ZERO,
        None,
    );
    assert!(!p.critical());
    p.set_critical(true);
    assert!(p.critical());
    p.set_critical(false);
    assert!(!p.critical());
}
