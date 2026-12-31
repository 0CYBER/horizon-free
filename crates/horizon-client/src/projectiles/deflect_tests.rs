use super::*;
use horizon_core::random::LegacyRandom;

struct Empty(Vec<(Who, Aabb)>);
impl ProjectileWorld for Empty {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &self.0
    }
}

fn none() -> OwnerFields {
    (None, None, None)
}

/// `WindCharge.deflect` refuses while `noDeflectTicks` > 0, which counts
/// down after each of its ticks: five ticks old, it deflects.
#[test]
fn a_wind_charge_refuses_a_deflection_for_its_first_five_ticks() {
    let w = Empty(vec![]);
    let mut p = Projectile::new(
        ProjectileKind::WindCharge,
        Vec3::new(0.0, 100.0, 0.0),
        Some(Who::Mob(3)),
    );
    p.velocity = Vec3::new(0.0, 1.0, 0.0);
    assert_eq!(p.no_deflect_ticks, 5);
    for left in (1..=5).rev() {
        let (velocity, random) = (p.velocity, p.random.0.clone());
        assert!(!p.deflect(Turn::Reverse, [1.0; 3], none(), true));
        assert_eq!((p.velocity, p.owner), (velocity, Some(Who::Mob(3))));
        assert_eq!(p.random.0.clone().next_float(), random.clone().next_float());
        assert_eq!(p.no_deflect_ticks, left);
        p.tick(&w);
        p.velocity = velocity;
    }
    assert_eq!(p.no_deflect_ticks, 0);
    assert!(p.deflect(Turn::Reverse, [1.0; 3], none(), true));
    assert_eq!(p.owner, None);
    assert_eq!(p.acceleration, 0.1);
    // A breeze's wind charge, and any other kind, has no such window.
    let breeze = Projectile::new(ProjectileKind::BreezeWindCharge, Vec3::ZERO, None);
    assert_eq!(breeze.no_deflect_ticks, 0);
}

/// Two projectiles made at one spot do not share a random stream.
#[test]
fn projectiles_at_one_spot_get_independent_randoms() {
    let at = Vec3::new(1.0, 64.0, 2.0);
    let mut a = Projectile::new(ProjectileKind::Snowball, at, None);
    let mut b = Projectile::new(ProjectileKind::Snowball, at, None);
    let (fa, fb): (Vec<f32>, Vec<f32>) = (0..6)
        .map(|_| (a.random.0.next_float(), b.random.0.next_float()))
        .unzip();
    assert_ne!(fa, fb);
    let arrow = ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: None,
    };
    let mut a = Projectile::new(arrow.clone(), at, None);
    let mut b = Projectile::new(arrow, at, None);
    assert_ne!(
        a.entity_random().next_float(),
        b.entity_random().next_float()
    );
    assert_ne!(
        unique_random(at).next_float(),
        unique_random(at).next_float()
    );
}

/// `REVERSE` takes exactly one float from the projectile's `Entity.random`.
#[test]
fn reverse_draws_one_float_from_the_projectiles_own_random() {
    let mut ball = Projectile::fireball(
        ProjectileKind::LargeFireball { power: 1 },
        Vec3::ZERO,
        None,
        [1.0, 0.0, 0.0],
    );
    ball.random = OwnRandom(horizon_core::random::EntityRandom::own(LegacyRandom::new(
        42,
    )));
    let mut expect = LegacyRandom::new(42);
    let draw = expect.next_float();
    let yaw = ball.yaw;
    assert!(ball.deflect(Turn::Reverse, [1.0; 3], none(), false));
    assert_eq!(ball.yaw, yaw + (170.0 + draw * 20.0));
    assert_eq!(ball.previous_yaw, yaw + (170.0 + draw * 20.0));
    assert_eq!(
        ball.random.0.clone().next_float(),
        expect.clone().next_float()
    );
    let draw = expect.next_float();
    let yaw = ball.yaw;
    assert!(ball.deflect(Turn::Reverse, [1.0; 3], none(), false));
    assert_eq!(ball.yaw, yaw + (170.0 + draw * 20.0));
    assert_eq!(ball.random.0.clone().next_float(), expect.next_float());
}
