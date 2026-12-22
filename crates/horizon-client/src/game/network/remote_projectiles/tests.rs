use super::*;
use horizon_client::mobs::Who;
use horizon_core::geometry::Aabb;

/// `AreaEffectCloud.setRadius` keeps a radius between 0 and 32, so a
/// tick draws at most ceil(1024 * PI) = 3217 particles, whatever radius
/// a server sends.
#[test]
fn a_cloud_counts_its_particles_from_a_radius_of_at_most_32() {
    // ceil(9 * PI) = ceil(28.27) = 29.
    assert_eq!(cloud_particle_count(3.0), 29);
    assert_eq!(cloud_particle_count(1.0e6), 3217);
    assert_eq!(cloud_particle_count(f32::INFINITY), 3217);
    assert_eq!(cloud_particle_count(f32::NAN), 0);
    assert_eq!(cloud_particle_count(-3.0), 0);
    assert_eq!(cloud_radius(f32::NAN), 0.0);
    assert_eq!(cloud_radius(1.0e6), 32.0);
}

/// A world with nothing in it: the client tick of a projectile only
/// needs the blocks around it.
struct Empty;
impl ProjectileWorld for Empty {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &[]
    }
}

/// An upward bubble column at (0, 100, 0) with water over it.
struct Column;
impl ProjectileWorld for Column {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &[]
    }
    fn bubble_column(&self, p: [i32; 3]) -> Option<(bool, bool)> {
        (p == [0, 100, 0]).then_some((false, false))
    }
}

/// `ShulkerBullet.tick` applies the blocks' effects on the client too
/// (`applyEffectsFromBlocks` after its move), so a bullet in a bubble
/// column gets `Projectile.onInsideBubbleColumn`'s 0.06 up and its fall
/// reset there, between the server's updates.
#[test]
fn a_client_shulker_bullet_in_a_bubble_column_is_pushed_up() {
    let mut p = Projectile::new(
        ProjectileKind::ShulkerBullet {
            target: Some(Who::Player),
            dir: None,
            steps: 0,
            delta: [0.0; 3],
            seed: 0,
        },
        Vec3::new(0.5, 100.1, 0.5),
        None,
    );
    p.fall_distance = 5.0;
    remote_bullet_tick(&mut p, &Column);
    assert_eq!(p.velocity, Vec3::new(0.0, 0.06, 0.0));
    assert_eq!(p.fall_distance, 0.0);
    assert!(p.bubble_surfaces.is_empty());
}

/// A thrown item, as a server's client tracks it: the spawn position and
/// the motion the server gave it.
fn thrown(kind: ProjectileKind) -> Projectile {
    let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None);
    p.velocity = Vec3::new(1.5, 0.0, 0.0);
    p
}

/// The same, under the id a server tracks it by.
fn tracked(kind: ProjectileKind, id: u32) -> Projectile {
    let mut p = thrown(kind);
    p.id = id;
    p
}

#[test]
fn a_shulker_bullet_trail_stays_inside_its_box() {
    let at = Vec3::new(10.0, 20.0, 30.0);
    let mut random = horizon_core::random::LegacyRandom::new(1);
    for _ in 0..32 {
        let [x, y, z] = shulker_bullet_trail_at(at, &mut random);
        assert!((x - at.x).abs() <= 0.3125 * 0.5 + 1e-12, "{x}");
        assert!((0.0..0.3125 + 1e-12).contains(&(y - at.y)), "{y}");
        assert!((z - at.z).abs() <= 0.3125 * 0.5 + 1e-12, "{z}");
    }
}

/// `Entity.setOldPosAndRot`: what the renderer interpolates a projectile's
/// rotation from is the rotation the last tick ended with. An arrow shot
/// straight up at the lowest power a bow fires turns over within a few
/// ticks, so every tick has to carry the value of the one before it.
#[test]
fn a_thrown_item_flies_on_between_the_server_updates() {
    // A thrown egg, an ender pearl and a wind charge (arismoko/horizon#1762): the server
    // sends their position every 10 ticks, and the client ticks them
    // itself in between, as vanilla's no-op interpolation handler does.
    for kind in [
        ProjectileKind::Egg,
        ProjectileKind::EnderPearl,
        ProjectileKind::WindCharge,
    ] {
        let mut p = thrown(kind);
        remote_projectile_tick(&mut p, &Empty);
        assert!(p.position.x > 1.0, "the projectile did not fly on: {p:?}");
        // A second tick moves it further: it keeps flying, not a hop.
        let first = p.position.x;
        remote_projectile_tick(&mut p, &Empty);
        assert!(p.position.x > first, "the projectile stopped: {p:?}");
    }
}

/// A floor whose top is at y = 100, under the whole world.
struct Floor;
impl ProjectileWorld for Floor {
    fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        (from.y >= 100.0 && to.y < 100.0)
            .then(|| (Vec3::new(to.x, 100.0, to.z), [0, 99, 0], [0, 1, 0]))
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &[]
    }
}

/// `ThrownEnderpearl.onHit` runs on a client too: a server's pearl that
/// lands there bursts into its 32 PORTAL sparks, which no packet carries.
/// A pearl in flight and another thrown item that lands draw none.
#[test]
fn a_remote_ender_pearl_bursts_where_it_lands() {
    let mut pearl = thrown(ProjectileKind::EnderPearl);
    pearl.velocity = Vec3::new(0.0, -1.0, 0.0);
    pearl.position = Vec3::new(0.0, 100.5, 0.0);
    assert!(remote_projectile_tick(&mut pearl.clone(), &Empty).is_empty());
    let sparks = remote_projectile_tick(&mut pearl, &Floor);
    assert_eq!(sparks.len(), 32);
    assert!(
        sparks
            .iter()
            .all(|(at, speed)| (100.0..102.0).contains(&at[1]) && speed[1] == 0.0),
        "{sparks:?}"
    );
    let mut egg = thrown(ProjectileKind::Egg);
    egg.velocity = Vec3::new(0.0, -1.0, 0.0);
    egg.position = Vec3::new(0.0, 100.5, 0.0);
    assert!(remote_projectile_tick(&mut egg, &Floor).is_empty());
}

#[test]
fn a_thrown_item_falls_and_drags_like_a_throwable_projectile() {
    // ThrowableProjectile.tick: gravity 0.03, then the air drag 0.99F
    // (`getAirDrag`, a float widened to the double it scales by).
    let drag = f64::from(0.99_f32);
    let mut p = thrown(ProjectileKind::Egg);
    remote_projectile_tick(&mut p, &Empty);
    assert!((p.velocity.x - 1.5 * drag).abs() < 1e-9, "{p:?}");
    assert!((p.velocity.y - (-0.03 * drag)).abs() < 1e-9, "{p:?}");
    // A wind charge keeps its speed: no gravity and no drag
    // (AbstractWindCharge: acceleration 0, inertia 1).
    let mut p = thrown(ProjectileKind::WindCharge);
    remote_projectile_tick(&mut p, &Empty);
    assert!((p.velocity.x - 1.5).abs() < 1e-9, "{p:?}");
    assert!((p.velocity.y - 0.0).abs() < 1e-9, "{p:?}");
}

#[test]
fn a_power_packet_gives_a_fireball_the_power_its_next_tick_uses() {
    // ClientPacketListener.handleProjectilePowerPacket: the fireball with
    // id 12 gets the power the server sends bundled with its motion.
    let mut list: horizon_client::join_seq::JoinList<Projectile, false> =
        [tracked(ProjectileKind::LargeFireball { power: 1 }, 12)]
            .into_iter()
            .collect();
    remote_projectile_power(&mut list, 12, 0.5);
    assert_eq!(list[0].acceleration, 0.5);
    // AbstractHurtingProjectile.applyInertia: (1.5 + 0.5) * (double) 0.95f.
    list.update(0, |p| {
        remote_projectile_tick(p, &Empty);
    });
    assert_eq!(list[0].velocity.x, 1.899_999_976_158_142);
}

#[test]
fn a_power_packet_ignores_an_arrow_an_unknown_id_and_a_thrown_item() {
    // Vanilla's instanceof AbstractHurtingProjectile: an arrow and a
    // thrown egg are none, and no entity is id 99.
    let mut list: horizon_client::join_seq::JoinList<Projectile, false> = [
        tracked(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            3,
        ),
        tracked(ProjectileKind::Egg, 4),
        tracked(ProjectileKind::LargeFireball { power: 1 }, 12),
    ]
    .into_iter()
    .collect();
    remote_projectile_power(&mut list, 3, 0.5);
    remote_projectile_power(&mut list, 4, 0.5);
    remote_projectile_power(&mut list, 99, 0.5);
    assert_eq!(
        list.iter().map(|p| p.acceleration).collect::<Vec<_>>(),
        [0.1; 3]
    );
}

#[test]
fn a_guest_draws_a_fireball_as_the_item_the_server_sends() {
    // `ClientPacketListener.handleSetEntityData` of
    // Fireball.DATA_ITEM_STACK: the item `Fireball.getItem` returns, which
    // is the fire charge the default was until the server says otherwise.
    let mut list: horizon_client::join_seq::JoinList<Projectile, false> = [
        tracked(ProjectileKind::LargeFireball { power: 1 }, 12),
        tracked(ProjectileKind::SmallFireball, 13),
    ]
    .into_iter()
    .collect();
    remote_projectile_item(&mut list, 12, ItemStack::new("minecraft:diamond", 4));
    assert_eq!(
        list[0].item.as_ref().map(|i| (&*i.item, i.count)),
        Some(("minecraft:diamond", 1)),
        "one of it, as `setItem` keeps"
    );
    // The default fire charge goes back when the server sends an empty
    // stack.
    remote_projectile_item(&mut list, 13, ItemStack::new("minecraft:air", 1));
    assert_eq!(
        list[1].item.as_ref().map(|i| (&*i.item, i.count)),
        Some(("minecraft:fire_charge", 1))
    );
}

#[test]
fn a_guests_egg_breaks_into_crumbs_of_the_item_the_server_sends() {
    // ThrowableItemProjectile.DATA_ITEM_STACK: `ThrownEgg` and `Snowball`
    // break into `ItemParticleOption(ITEM, getItem())`, the synced stack,
    // their kind's own item until the server sends another.
    let mut list: horizon_client::join_seq::JoinList<Projectile, false> = [
        tracked(ProjectileKind::Egg, 12),
        tracked(ProjectileKind::Snowball, 13),
        tracked(ProjectileKind::Egg, 14),
    ]
    .into_iter()
    .collect();
    remote_projectile_item(&mut list, 12, ItemStack::new("minecraft:blue_egg", 3));
    remote_projectile_item(&mut list, 13, ItemStack::new("minecraft:diamond", 1));
    let crumbs = |p: &Projectile| p.thrown_stack().map(|s| (s.item.to_string(), s.count));
    assert_eq!(crumbs(&list[0]), Some(("minecraft:blue_egg".into(), 1)));
    assert_eq!(crumbs(&list[1]), Some(("minecraft:diamond".into(), 1)));
    assert_eq!(crumbs(&list[2]), Some(("minecraft:egg".into(), 1)));
}

#[test]
fn a_guests_pearl_is_drawn_as_the_item_the_server_sends() {
    // ThrowableItemProjectile.DATA_ITEM_STACK of an ender pearl, an
    // experience bottle and a mod's thrown type: the stack the guest
    // draws (`ThrownItemRenderer`'s `getItem`), its kind's default
    // until the server sends another — an empty stack puts a pearl
    // back to its own sprite.
    use horizon_client::projectiles::ThrownType;
    static BOLT: ThrownType = ThrownType {
        id: "ruby:bolt",
        item: "ruby:gem",
        damage: 2.0,
        slot: 0,
    };
    let mut list: horizon_client::join_seq::JoinList<Projectile, false> = [
        tracked(ProjectileKind::EnderPearl, 12),
        tracked(ProjectileKind::ExperienceBottle, 13),
        tracked(ProjectileKind::Thrown(&BOLT), 14),
        tracked(ProjectileKind::EnderPearl, 15),
    ]
    .into_iter()
    .collect();
    remote_projectile_item(&mut list, 12, ItemStack::new("minecraft:diamond", 4));
    remote_projectile_item(&mut list, 13, ItemStack::new("minecraft:emerald", 1));
    remote_projectile_item(&mut list, 14, ItemStack::new("minecraft:diamond", 1));
    remote_projectile_item(&mut list, 15, ItemStack::new("minecraft:diamond", 1));
    remote_projectile_item(&mut list, 15, ItemStack::new("minecraft:air", 0));
    let drawn = |p: &Projectile| p.drawn_item().map(|s| (s.item.to_string(), s.count));
    assert_eq!(drawn(&list[0]), Some(("minecraft:diamond".into(), 1)));
    assert_eq!(drawn(&list[1]), Some(("minecraft:emerald".into(), 1)));
    assert_eq!(drawn(&list[2]), Some(("minecraft:diamond".into(), 1)));
    assert_eq!(drawn(&list[3]), None);
    assert_eq!(list[3].item_sprite(), Some("item/ender_pearl"));
    assert_eq!(
        list[3]
            .thrown_stack()
            .map(|s| (s.item.to_string(), s.count)),
        Some(("minecraft:ender_pearl".into(), 1))
    );
}
