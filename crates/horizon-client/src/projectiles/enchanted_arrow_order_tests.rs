use super::*;
#[test]
fn enchanted_base_is_scaled_before_rounding_and_critical_draw() {
    let mut arrow = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::ZERO,
        None,
    );
    arrow.velocity = Vec3::new(3.0, 0.0, 0.0);
    // Power I adds 1 to base damage, not to the scaled hit.
    assert_eq!(arrow.arrow_damage_with_base(3.0), 9.0);
    if let ProjectileKind::Arrow { critical, .. } = &mut arrow.kind {
        *critical = true;
    }
    arrow.random.0 =
        horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(42));
    // java.util.Random(42): nextInt(6) = 2.
    assert_eq!(arrow.arrow_damage_with_base(3.0), 11.0);
    assert_eq!(arrow.random.0.next_int(), 234785527);
}

/// `Projectile::tick` records the projectile's chunk (including negative coordinates) and
/// entity type in the CPU sampler context, and `clear_work` clears them afterward.
#[cfg(target_os = "linux")]
#[test]
fn tick_records_projectile_chunk_for_negative_coordinates() {
    use std::cell::Cell;

    struct SpyWorld {
        seen: Cell<Option<horizon_threads::sampler::Context>>,
    }
    impl ProjectileWorld for SpyWorld {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            self.seen.set(Some(horizon_threads::sampler::context()));
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
    }

    let world = SpyWorld {
        seen: Cell::new(None),
    };
    let mut p = Projectile::new(
        ProjectileKind::Snowball,
        Vec3::new(-17.25, 64.0, -0.5),
        None,
    );
    p.velocity = Vec3::new(0.1, 0.0, 0.0);
    p.tick(&world);

    let ctx = world.seen.get().expect("clip was called during tick");
    assert_eq!(ctx.chunk, (-2, -1));
    assert_eq!(
        horizon_threads::work::name(horizon_threads::work::Space::Entity, ctx.entity_type),
        Some("minecraft:snowball")
    );

    horizon_threads::work::clear_work();
    let cleared = horizon_threads::sampler::context();
    assert_eq!(cleared.chunk, (0, 0));
    assert_eq!(cleared.entity_type, 0);
}
