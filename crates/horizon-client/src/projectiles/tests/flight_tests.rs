use super::*;

// Controls added for the DragonFireball owner-hit adapter
// (`DragonFireball.onHit` ignores its own owner, `ownedBy`): a fireball
// that has left its owner and flies through the owner's box, with another
// mob and a wall at x = 1 behind it.
fn dragon_fireball_through(owner: Who) -> (Projectile, (bool, Hit)) {
    let mut p = Projectile::new(
        ProjectileKind::DragonFireball,
        Vec3::new(0.0, 100.5, 0.5),
        Some(owner),
    );
    p.velocity = Vec3::new(0.5, 0.0, 0.0);
    p.left_owner = true;
    let boxed = |x: f64| Aabb::new(Vec3::new(x, 100.0, 0.0), Vec3::new(x + 0.2, 101.0, 1.0));
    let w = Wall(vec![(Who::Mob(7), boxed(0.4)), (Who::Mob(8), boxed(0.8))]);
    let result = p.tick(&w);
    (p, result)
}

/// `Projectile.isOutsideOwnerCollisionRange` in the non-arrow paths
/// (`tick_inner`, `tick_bullet`): the owner is left only once the box
/// swept by this tick's motion, grown by 1, clears the owner's box —
/// a position already outside it (the old point test) is not enough.
/// The anchors differ by kind, as in vanilla: a throwable checks after
/// its move (end box swept onward by the motion, reaching x≈7.6 here,
/// so the x=8 box is clear and the x=4 one is not), while a shulker
/// bullet checks before steering (start box swept to x≈4.6, inside
/// the same two outcomes at these boxes).
#[test]
fn a_thrown_or_bullet_projectile_leaves_its_owner_by_the_swept_box() {
    let owner = Who::Mob(7);
    let near = Aabb::new(Vec3::new(4.0, 59.0, 0.0), Vec3::new(4.6, 61.0, 1.0));
    let clear = Aabb::new(Vec3::new(8.0, 59.0, 0.0), Vec3::new(8.6, 61.0, 1.0));
    let shot = |kind: ProjectileKind| {
        let mut p = Projectile::new(kind, Vec3::new(0.5, 60.0, 0.5), Some(owner));
        p.velocity = Vec3::new(3.0, 0.0, 0.0);
        p
    };
    for kind in [
        ProjectileKind::Snowball,
        ProjectileKind::ShulkerBullet {
            target: None,
            dir: None,
            steps: 0,
            delta: [0.0; 3],
            seed: 0,
        },
    ] {
        let mut p = shot(kind.clone());
        p.tick(&Empty(vec![(owner, near)]));
        assert!(!p.left_owner, "{kind:?}: the sweep reaches the owner box");
        let mut p = shot(kind.clone());
        p.tick(&Empty(vec![(owner, clear)]));
        assert!(p.left_owner, "{kind:?}: the sweep clears the owner box");
    }
}

#[test]
fn control_a_dragon_fireball_stops_at_its_owner_and_flies_on() {
    let (p, (keep, hit)) = dragon_fireball_through(Who::Mob(7));
    assert!(keep, "no discard");
    assert_eq!(hit, Hit::None, "no impact");
    // AbstractHurtingProjectile.tick: the position is the owner hit's
    // location (the owner's box, at x = 0.4, less the margin), not the free
    // step of (0.5 + 0.1) × 0.95F; the motion is kept for the next tick.
    assert!(
        p.position.x > 0.0 && p.position.x <= 0.4,
        "{:?}",
        p.position
    );
    assert_eq!((p.position.y, p.position.z), (100.5, 0.5));
    assert!(p.velocity.x > 0.5, "{:?}", p.velocity);
}

#[test]
fn control_a_dragon_fireball_hits_an_entity_that_is_not_its_owner() {
    let (_, (keep, hit)) = dragon_fireball_through(Who::Mob(9));
    assert!(!keep);
    assert!(
        matches!(
            hit,
            Hit::Entity {
                who: Who::Mob(7),
                ..
            }
        ),
        "{hit:?}"
    );
}

#[test]
fn control_other_kinds_still_hit_their_owner_once_they_left_it() {
    let mut p = Projectile::new(
        ProjectileKind::LargeFireball { power: 1 },
        Vec3::new(0.0, 100.5, 0.5),
        Some(Who::Mob(7)),
    );
    p.velocity = Vec3::new(0.5, 0.0, 0.0);
    p.left_owner = true;
    let boxed = Aabb::new(Vec3::new(0.4, 100.0, 0.0), Vec3::new(0.6, 101.0, 1.0));
    let (keep, hit) = p.tick(&Wall(vec![(Who::Mob(7), boxed)]));
    assert!(!keep);
    assert!(matches!(
        hit,
        Hit::Entity {
            who: Who::Mob(7),
            ..
        }
    ));
}

/// Projectile.checkLeftOwner after the move (AbstractHurtingProjectile.tick's super.tick):
/// a charge thrown from inside its owner's box at a fast gliding pace (its own shot plus the
/// known movement it inherits) leaves the owner in one tick once the box it ends at, widened
/// along its motion and inflated by one block, no longer meets the owner's; a slow one still
/// has the owner in range. The owner is not hit on the first tick either way.
#[test]
fn a_wind_charge_leaves_its_owner_once_its_widened_box_clears_the_owner() {
    let owner = Aabb::new(Vec3::new(-0.3, 100.0, -0.3), Vec3::new(0.3, 100.6, 0.3));
    for (velocity_y, left) in [(-3.0, true), (-0.5, false)] {
        let mut charge = Projectile::new(
            ProjectileKind::WindCharge,
            Vec3::new(0.0, 100.4, 0.0),
            Some(Who::Player),
        );
        charge.velocity = Vec3::new(0.0, velocity_y, 0.0);
        let (keep, hit) = charge.tick(&Wall(vec![(Who::Player, owner)]));
        assert!(keep, "the charge flies on");
        assert_eq!(hit, Hit::None, "the owner is not hit on its first tick");
        assert_eq!(charge.left_owner, left, "velocity {velocity_y}");
    }
}

/// A wall of blocks across x = 1.
struct Wall(Vec<(Who, Aabb)>);
impl ProjectileWorld for Wall {
    fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        (from.x < 1.0 && to.x >= 1.0)
            .then(|| (Vec3::new(1.0, from.y, from.z), [1, 100, 0], [-1, 0, 0]))
    }
    fn empty(&self, p: [i32; 3]) -> bool {
        p[0] < 1
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &self.0
    }
}
/// Open air inside a border from x, z = -4.5 to 5.5 (`/worldborder set
/// 10` centred on 0.5, 0.5).
const BORDER: [f64; 4] = [-4.5, -4.5, 5.5, 5.5];
/// `WorldBorder.clampVec3ToBound`'s far-edge inset, the float 1.0E-5F as
/// the class file holds it.
const INSET: f64 = 9.999999747378752E-6;
struct Bordered(Vec<(Who, Aabb)>);
impl ProjectileWorld for Bordered {
    fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        clip_including_border(None, from, to, BORDER)
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &self.0
    }
}
#[test]
fn a_pearl_thrown_at_the_world_border_stops_on_it() {
    let mut p = Projectile::new(
        ProjectileKind::EnderPearl,
        Vec3::new(3.5, 100.0, 0.5),
        Some(Who::Player),
    );
    (p.left_owner, p.velocity) = (true, Vec3::new(3.0, 0.0, 0.0));
    let (keep, hit) = p.tick(&Bordered(vec![]));
    // It would end at x = 3.5 + 3 * 0.99F = 6.47, past maxX 5.5: the hit
    // is on the border, 1.0E-5F inside it, facing east (+x), at the
    // height it reached (100 - 0.03 * 0.99F).
    let at = Vec3::new(5.5 - INSET, 100.0 - 0.03 * f64::from(0.99_f32), 0.5);
    assert!(!keep, "ThrownEnderpearl.onHit discards the pearl");
    let Hit::Block {
        pos,
        at: hit_at,
        face,
    } = hit
    else {
        panic!("no border hit: {hit:?}");
    };
    assert!((hit_at.x - at.x).abs() < 1e-12, "{hit_at:?}");
    assert!((hit_at.y - at.y).abs() < 1e-9, "{hit_at:?}");
    assert_eq!(hit_at.z, 0.5);
    assert_eq!((pos, face), ([5, 99, 0], [1, 0, 0]));
    assert_eq!(p.position, hit_at, "the pearl stays where it hit");
    // It teleports its owner to where it started that tick (oldPosition),
    // inside the border.
    assert_eq!(p.previous, Vec3::new(3.5, 100.0, 0.5));
}
#[test]
fn a_llama_spit_discards_on_a_border_hit_in_open_air() {
    // `LlamaSpit.onHitBlock` discards on any block hit (server side),
    // border included: a spit does not bounce on the border
    // (`shouldBounceOnWorldBorder` is false), so the border fall-
    // through to `onHit` discards it where it stopped, even though
    // its start-of-tick box touches only air.
    let mut p = Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(3.5, 100.0, 0.5), None);
    (p.left_owner, p.velocity) = (true, Vec3::new(3.0, 0.0, 0.0));
    let (keep, hit) = p.tick(&Bordered(vec![]));
    assert!(!keep, "the border hit discards the spit: {hit:?}");
    assert_eq!(p.position.x, 5.5 - INSET);
    assert!(matches!(hit, Hit::Block { .. }), "{hit:?}");
    // A wall with air beyond it discards the same way, at the wall.
    let mut p = Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(0.0, 100.0, 0.0), None);
    (p.left_owner, p.velocity) = (true, Vec3::new(3.0, 0.0, 0.0));
    let (keep, hit) = p.tick(&Wall(vec![]));
    assert!(!keep, "the wall hit discards the spit: {hit:?}");
    assert_eq!(p.position.x, 1.0);
    assert!(matches!(hit, Hit::Block { .. }), "{hit:?}");
}
#[test]
fn the_border_clamps_each_axis_and_faces_the_travel() {
    // Out across the near edge of z: minZ is kept as is, facing north.
    let from = Vec3::new(0.5, 70.0, -4.0);
    let hit = clip_including_border(None, from, Vec3::new(0.7, 70.0, -6.0), BORDER);
    assert_eq!(
        hit,
        Some((Vec3::new(0.7, 70.0, -4.5), [0, 70, -5], [0, 0, -1]))
    );
    // Ending on maxX itself is outside (isWithinBounds: x < maxX).
    let hit = clip_including_border(None, from, Vec3::new(5.5, 70.0, -4.0), BORDER)
        .expect("a border hit");
    assert_eq!(hit.0.x, 5.5 - INSET);
    assert_eq!(hit.2, [1, 0, 0]);
}
#[test]
fn the_border_leaves_inner_hits_and_rays_from_outside_alone() {
    let inside = Vec3::new(0.5, 70.0, 0.5);
    // A miss that stays inside.
    assert_eq!(
        clip_including_border(None, inside, Vec3::new(5.0, 70.0, 5.0), BORDER),
        None
    );
    // A block struck before the border.
    let block = Some((Vec3::new(2.0, 70.0, 0.5), [2, 70, 0], [-1, 0, 0]));
    assert_eq!(
        clip_including_border(block, inside, Vec3::new(9.0, 70.0, 0.5), BORDER),
        block
    );
    // A ray that starts outside the border is not stopped by it.
    let outside = Vec3::new(7.0, 70.0, 0.5);
    assert_eq!(
        clip_including_border(None, outside, Vec3::new(9.0, 70.0, 0.5), BORDER),
        None
    );
}
fn thrown(kind: ProjectileKind) -> Projectile {
    let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), Some(Who::Player));
    (p.left_owner, p.velocity) = (true, Vec3::new(1.5, 0.0, 0.0));
    p
}
#[test]
fn a_tick_through_a_wall_flies_the_whole_way_and_hits_nothing() {
    for kind in [
        ProjectileKind::Snowball,
        ProjectileKind::SmallFireball,
        ProjectileKind::LlamaSpit,
    ] {
        let wall = Wall(Vec::new());
        let mut hit = thrown(kind.clone());
        let (keep, hits) = hit.tick(&wall);
        assert!(
            !keep
                && matches!(
                    hits,
                    Hit::Block {
                        pos: [1, 100, 0],
                        ..
                    }
                )
        );
        assert_eq!(hit.position.x, 1.0);
        // The same tick, canceled: on, as in open air.
        let mut through = thrown(kind.clone());
        let mut open = thrown(kind);
        let (kept, none) = through.tick_through(&wall);
        assert_eq!(none, Hit::None);
        let _ = open.tick(&Empty(Vec::new()));
        assert_eq!(
            (through.position, through.velocity),
            (open.position, open.velocity)
        );
        assert!(kept);
    }
}
#[test]
fn a_tick_through_an_entity_does_not_hit_it() {
    let pig = Aabb::new(Vec3::new(1.0, 99.5, -0.5), Vec3::new(2.0, 100.5, 0.5));
    let world = Empty(vec![(Who::Mob(7), pig)]);
    let mut hit = thrown(ProjectileKind::EnderPearl);
    assert!(matches!(
        hit.tick(&world),
        (
            false,
            Hit::Entity {
                who: Who::Mob(7),
                ..
            }
        )
    ));
    let mut through = thrown(ProjectileKind::EnderPearl);
    let (keep, none) = through.tick_through(&world);
    assert!(keep && none == Hit::None);
    // Gravity and drag of the tick, then the whole of its motion.
    assert!((through.position.x - 1.5 * f64::from(0.99_f32)).abs() < 1e-9);
}
#[test]
fn a_snowball_with_no_gravity_stays_where_it_was_summoned() {
    // Entity.getGravity is 0 with NoGravity: at rest, it never moves.
    let start = Vec3::new(0.5, 100.0, 0.5);
    let mut p = Projectile::new(ProjectileKind::Snowball, start, None);
    p.no_gravity = true;
    let w = Empty(vec![]);
    for _ in 0..20 {
        p.tick(&w);
    }
    assert_eq!((p.position, p.velocity), (start, Vec3::ZERO));
}
#[test]
fn a_mod_thrown_type_flies_tick_for_tick_as_a_snowball() {
    static BOLT: ThrownType = ThrownType {
        id: "ruby:bolt",
        item: "ruby:gem",
        damage: 2.0,
        slot: 0,
    };
    let start = Vec3::new(0.0, 100.0, 0.0);
    let mut snowball = Projectile::new(ProjectileKind::Snowball, start, None);
    let mut bolt = Projectile::new(ProjectileKind::Thrown(&BOLT), start, None);
    for p in [&mut snowball, &mut bolt] {
        p.velocity = Vec3::new(0.3, 0.4, -0.2);
    }
    let air = Empty(Vec::new());
    for _ in 0..40 {
        assert_eq!(snowball.tick(&air), bolt.tick(&air));
        assert_eq!(
            (snowball.position, snowball.velocity, snowball.bounds()),
            (bolt.position, bolt.velocity, bolt.bounds())
        );
    }
    assert_eq!(bolt.kind.id(), "ruby:bolt");
    assert_eq!(bolt.drawn_item().unwrap().item.as_ref(), "ruby:gem");
    // thrown at a mob, it hits it and is gone, as a snowball is.
    let mut bolt = Projectile::new(ProjectileKind::Thrown(&BOLT), start, Some(Who::Player));
    (bolt.left_owner, bolt.velocity) = (true, Vec3::new(1.5, 0.0, 0.0));
    let pig = Aabb::new(Vec3::new(1.0, 99.5, -0.5), Vec3::new(2.0, 100.5, 0.5));
    let (keep, hit) = bolt.tick(&Empty(vec![(Who::Mob(7), pig)]));
    assert!(!keep);
    assert!(matches!(
        hit,
        Hit::Entity {
            who: Who::Mob(7),
            ..
        }
    ));
}

/// the registry is set once per process: every test registers the same.
#[test]
fn mod_thrown_types_are_found_by_id_and_item_once_registered() {
    register_test_types();
    assert!(!register_thrown_types([(
        "ruby:late".into(),
        "ruby:x".into(),
        1.0
    )]));
    let bolt = thrown_type("ruby:bolt").unwrap();
    assert_eq!((bolt.item, bolt.damage), ("ruby:gem", 2.0));
    assert_eq!(thrown_by_item("ruby:gem"), Some(bolt));
    assert!(thrown_type("ruby:late").is_none() && thrown_by_item("minecraft:snowball").is_none());
    // its template's tracking settings, not the builder defaults, as a
    // living type's are (arismoko/horizon#4031): a wolf's range of 10 chunks, a cat's and
    // a parrot's of 8, not 5; the vanilla types' own stay as they are.
    let settings = crate::lan::tracking::settings;
    assert_eq!(settings("ruby:bolt"), settings("minecraft:snowball"));
    for (vanilla, range, kind) in [
        ("minecraft:wolf", 10, "ruby:hound"),
        ("minecraft:cat", 8, "ruby:tabby"),
        ("minecraft:parrot", 8, "ruby:macaw"),
    ] {
        assert_eq!(settings(vanilla), (range, 3, true), "{vanilla}");
        assert_eq!(settings(kind), (range, 3, true), "{kind}");
    }
    assert_eq!(settings("ruby:late"), (5, 3, true));
}

/// `ShulkerBullet.tick` with no target: `applyGravity` (0.04, none under
/// NoGravity), then the move, no drag. 20 ticks from y 110 fall 8.4.
#[test]
fn a_shulker_bullet_without_a_target_falls_unless_no_gravity() {
    let bullet = || Projectile::new(UNTARGETED_BULLET, Vec3::new(0.5, 110.0, 0.5), None);
    let w = Empty(vec![]);
    let mut falling = bullet();
    let mut held = bullet();
    held.no_gravity = true;
    for _ in 0..20 {
        falling.tick(&w);
        held.tick(&w);
    }
    assert!(
        (falling.position.y - 101.6).abs() < 1e-6,
        "{}",
        falling.position.y
    );
    assert_eq!(held.position, Vec3::new(0.5, 110.0, 0.5));
}
/// `ShulkerBullet.tick`: a bullet turns off its axis before the block
/// ahead when it could stand on it (`loadedAndEntityCanStandOn`, asked
/// at the bullet's own height), and flies on toward one it could not.
#[test]
fn a_shulker_bullet_turns_before_a_block_it_could_stand_on() {
    struct Ahead(Vec<(Who, Aabb)>, bool);
    impl ProjectileWorld for Ahead {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &self.0
        }
        fn can_stand_on(&self, p: [i32; 3], entity_y: f64) -> bool {
            self.1 && p == [1, 64, 0] && (64.0..65.0).contains(&entity_y)
        }
    }
    // East and above: with the X axis ruled out, up is the only way on.
    let target = Aabb::new(Vec3::new(20.0, 70.0, 0.0), Vec3::new(21.0, 71.0, 1.0));
    for standable in [false, true] {
        let mut p = Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: Some(Who::Mob(2)),
                dir: Some(5),
                steps: 30,
                delta: [0.15, 0.0, 0.0],
                seed: 1,
            },
            Vec3::new(0.5, 64.5, 0.5),
            None,
        );
        p.tick(&Ahead(vec![(Who::Mob(2), target)], standable));
        let ProjectileKind::ShulkerBullet { dir, .. } = p.kind else {
            unreachable!()
        };
        assert_eq!(dir, Some(if standable { 1 } else { 5 }), "{standable}");
    }
}
#[test]
fn llama_spit_moves_first_then_drags_and_falls() {
    let mut p = Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(0.0, 100.0, 0.0), None);
    p.velocity = Vec3::new(1.0, 0.0, 0.0);
    let w = Empty(vec![]);
    let (keep, _) = p.tick(&w);
    assert!(keep);
    assert!((p.position.x - 1.0).abs() < 1e-9);
    assert_eq!(p.velocity.x.to_bits(), 0x3fef_ae14_8000_0000);
    assert!((p.velocity.y + 0.06).abs() < 1e-9);
}
/// Vanilla's projectile classes count no age: a fireball summoned with
/// `acceleration_power:0`, a `NoGravity` thrown item and a llama spit that
/// meet nothing live as long as their chunk does (#20710). `Entity.onBelowWorld`
/// is still a removal.
#[test]
fn a_projectile_that_meets_nothing_has_no_lifetime() {
    let w = Empty(vec![]);
    for kind in [
        ProjectileKind::LargeFireball { power: 0 },
        ProjectileKind::DragonFireball,
        ProjectileKind::WitherSkull { dangerous: false },
        ProjectileKind::WindCharge,
        ProjectileKind::EnderPearl,
        ProjectileKind::Snowball,
        ProjectileKind::LlamaSpit,
    ] {
        let label = format!("{kind:?}");
        let mut p = Projectile::new(kind, Vec3::new(0.5, 100.0, 0.5), None);
        // Nothing brings it down and nothing is on its way: the motionless
        // projectile of `/summon ... {NoGravity:1b,acceleration_power:0d}`.
        p.no_gravity = true;
        p.acceleration = 0.0;
        for _ in 0..6001 {
            let age = p.age;
            assert!(p.tick(&w).0, "{label} discarded at age {age}");
        }
        assert_eq!(p.age, 6001, "{label}");
    }
    let mut below = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, -129.0, 0.5), None);
    assert!(!below.tick(&w).0, "onBelowWorld still discards");
}
/// The DragonFireball owner-hit early return: a fireball whose ray meets
/// its own dragon does nothing and stays there (#20710). This is the one
/// branch whose age bound (1200) the change removed, so it gets its own
/// stay-alive: vanilla's `DragonFireball` never counts its age either.
/// After the early return the fireball sits on its dragon's inflated box,
/// where a ray has no entry to hit, so every tick re-pins one arrival: the
/// `control_a_dragon_fireball_stops_at_its_owner_and_flies_on` control above
/// already shows what one arrival does (stop, no hit, motion kept).
#[test]
fn a_dragon_fireball_parked_on_its_owner_has_no_lifetime() {
    let boxed = |x: f64| Aabb::new(Vec3::new(x, 100.0, 0.0), Vec3::new(x + 0.2, 101.0, 1.0));
    let mut p = Projectile::new(
        ProjectileKind::DragonFireball,
        Vec3::new(0.0, 100.5, 0.5),
        Some(Who::Mob(7)),
    );
    p.left_owner = true;
    // No wall behind: the fireball eases its motion every tick, and a wall
    // would take a legitimate block impact sooner or later. `Empty` clips
    // nothing, so the ray only ever meets its own dragon's box.
    let w = Empty(vec![(Who::Mob(7), boxed(0.4))]);
    for _ in 0..1201 {
        p.position = Vec3::new(0.0, 100.5, 0.5);
        p.velocity = Vec3::new(0.5, 0.0, 0.0);
        let age = p.age;
        assert!(
            p.tick(&w).0,
            "the fireball arriving at its owner discarded at age {age}"
        );
    }
    assert_eq!(p.age, 1201);
}
#[test]
fn arrow_damage_is_speed_times_base() {
    let mut p = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::new(0.0, 100.0, 0.0),
        None,
    );
    p.velocity = Vec3::new(3.0, 0.0, 0.0);
    // ceil(3 * 2) = 6 for a non-critical arrow.
    assert_eq!(p.arrow_damage(), 6.0);
}
#[test]
fn a_dragon_fireball_turns_towards_its_flight_a_fifth_per_tick() {
    let mut p = Projectile::new(
        ProjectileKind::DragonFireball,
        Vec3::new(8.5, 231.0, 8.5),
        None,
    );
    p.velocity = Vec3::new(0.1, 0.25, -0.3);
    p.yaw = 0.0;
    p.pitch = 0.0;
    for _ in 0..3 {
        p.tick(&Wall(vec![]));
    }
    assert!((p.yaw - 8.996_265).abs() < 4e-6, "yaw {}", p.yaw);
    assert!((p.pitch + 18.704_494).abs() < 4e-6, "pitch {}", p.pitch);
}
#[test]
fn a_fireball_turns_the_short_way_across_the_wrap_boundary() {
    let mut p = Projectile::new(
        ProjectileKind::DragonFireball,
        Vec3::new(8.5, 231.0, 8.5),
        None,
    );
    // Movement along -z aims at yaw 0 and pitch 0.
    p.velocity = Vec3::new(0.0, 0.0, -1.0);
    p.previous_yaw = 350.0;
    p.previous_pitch = 350.0;
    p.rotate_towards_movement(0.2);
    assert!((p.yaw + 8.0).abs() < 1e-3, "yaw {}", p.yaw);
    assert!((p.pitch + 8.0).abs() < 1e-3, "pitch {}", p.pitch);
    assert!((p.previous_yaw + 10.0).abs() < 1e-3);
    assert!((p.previous_pitch + 10.0).abs() < 1e-3);
}
#[test]
fn fireball_accelerates_along_its_direction() {
    let mut p = Projectile::fireball(
        ProjectileKind::SmallFireball,
        Vec3::new(0.0, 100.0, 0.0),
        None,
        [1.0, 0.0, 0.0],
    );
    let w = Empty(vec![]);
    p.tick(&w);
    // Fresh Java 26.3: (0.1 + 0.1) * (double) 0.95f.
    assert_eq!(p.velocity.x, 0.189_999_997_615_814_2);
}

/// `AbstractHurtingProjectile(type, x, y, z, direction, level)` leaves the
/// rotation `snapTo` kept, (0, 0); the mob's constructor then
/// `setRot(mob.getYRot(), mob.getXRot())`. The first tick eases a fifth of
/// the way from there (`rotateTowardsMovement(0.2F)`) towards the motion,
/// which along +x is yRot atan2(0, x) + 90 = 90 and xRot atan2(x, 0) - 90 = 0.
#[test]
fn a_mobs_fireball_starts_with_its_shooters_angles() {
    let at = Vec3::new(0.0, 100.0, 0.0);
    let plain = Projectile::fireball(ProjectileKind::SmallFireball, at, None, [1.0, 0.0, -1.0]);
    assert_eq!((plain.yaw, plain.pitch), (0.0, 0.0));
    // setRot takes both % 360; setXRot clamps the pitch to +-90.
    let shot = |yaw, pitch| {
        Projectile::fireball(ProjectileKind::SmallFireball, at, None, [1.0, 0.0, 0.0])
            .shot_by(yaw, pitch)
    };
    let p = shot(-400.0, 30.0);
    assert_eq!((p.yaw, p.pitch), (-40.0, 30.0));
    let p = shot(10.0, 450.0);
    assert_eq!((p.yaw, p.pitch), (10.0, 90.0));
    let mut p = shot(360.0, 30.0);
    p.tick(&Empty(vec![]));
    // 0 + 0.2 * (90 - 0), and 30 + 0.2 * (x - 30) where x is
    // (float)(pi / 2 * 57.2957763671875) - 90 = -7.6e-6 (the bytecode
    // multiplies by the folded RAD_TO_DEG), in floats.
    assert_eq!((p.yaw, p.pitch), (18.0, 23.999_998));
}

/// `Fireball.setItem` with `Fireball.defineSynchedData`'s default and
/// `getItem`: a fireball is drawn as a fire charge until it is given
/// another item, and it keeps a single one of it. A kind that is no
/// `Fireball` (a wither skull, a snowball) has no item to set.
#[test]
fn a_fireball_holds_one_of_the_item_it_is_given() {
    let held = |p: &Projectile| {
        p.item
            .as_ref()
            .map(|i| (&*i.item, i.count))
            .map(|(i, n)| (i.to_string(), n))
    };
    for kind in [
        ProjectileKind::LargeFireball { power: 1 },
        ProjectileKind::SmallFireball,
    ] {
        let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None);
        assert_eq!(
            held(&p),
            Some(("minecraft:fire_charge".to_owned(), 1)),
            "the default"
        );
        p.set_item(crate::items::ItemStack::new("minecraft:diamond", 5));
        assert_eq!(
            held(&p),
            Some(("minecraft:diamond".to_owned(), 1)),
            "copyWithCount(1)"
        );
        // `setItem` refuses an empty stack, either way of being empty, and
        // puts the default fire charge back.
        for empty in [
            crate::items::ItemStack::new("minecraft:air", 1),
            crate::items::ItemStack::new("minecraft:diamond", 0),
        ] {
            p.set_item(empty);
            assert_eq!(held(&p), Some(("minecraft:fire_charge".to_owned(), 1)));
        }
    }
    for kind in [
        ProjectileKind::WitherSkull { dangerous: false },
        ProjectileKind::Snowball,
    ] {
        let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None);
        assert_eq!(p.item, None);
        p.set_item(crate::items::ItemStack::new("minecraft:diamond", 1));
        assert_eq!(p.item, None, "no Fireball, no item");
    }
}
/// `ThrownItemRenderer`'s scale per entity type, which the item model a
/// fireball is drawn as is scaled by: 3 for a fireball, 0.75 for a small
/// one, 1 for the other kinds and their own renderers.
#[test]
fn a_fireball_draws_at_thrice_or_three_quarters() {
    let scale = |kind: ProjectileKind| {
        Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None).sprite_scale()
    };
    assert_eq!(scale(ProjectileKind::LargeFireball { power: 1 }), 3.0);
    assert_eq!(scale(ProjectileKind::SmallFireball), 0.75);
    assert_eq!(scale(ProjectileKind::Snowball), 1.0);
}
#[test]
fn fireball_inertia_preserves_custom_acceleration() {
    let mut p = Projectile::fireball(
        ProjectileKind::SmallFireball,
        Vec3::new(0.0, 100.0, 0.0),
        None,
        [1.0, 0.0, 0.0],
    );
    // A redirected projectile can carry a different acceleration power.
    p.acceleration = 0.2;
    p.tick(&Empty(vec![]));
    assert_eq!(p.velocity.x, 0.284_999_996_423_721_37);
    assert_eq!(p.position.x, 0.284_999_996_423_721_37);
}

#[test]
fn hurting_inertia_widens_water_and_dangerous_skull_floats() {
    for (kind, water, expected) in [
        (ProjectileKind::SmallFireball, true, 0.160_000_002_384_185_8),
        (
            ProjectileKind::WitherSkull { dangerous: true },
            false,
            0.146_000_003_814_697_27,
        ),
        // `WitherSkull` overrides `getInertia` only: in water it slows like any other.
        (
            ProjectileKind::WitherSkull { dangerous: true },
            true,
            0.160_000_002_384_185_8,
        ),
    ] {
        let mut p = Projectile::new(kind, Vec3::ZERO, None);
        p.velocity = Vec3::new(0.1, 0.0, 0.0);
        p.acceleration = 0.1;
        p.apply_hurting_inertia(water);
        assert_eq!(p.velocity, Vec3::new(expected, 0.0, 0.0));
    }
}

#[test]
fn a_wind_charge_holds_its_speed_until_a_deflection_gives_it_power() {
    let mut p = Projectile::new(ProjectileKind::WindCharge, Vec3::ZERO, None);
    p.velocity = Vec3::new(0.0, 1.5, 0.0);
    p.apply_hurting_inertia(false);
    assert_eq!(p.velocity, Vec3::new(0.0, 1.5, 0.0));
    // Inertia 1 in water too, and the power adds along the movement.
    p.acceleration = 0.1;
    p.apply_hurting_inertia(true);
    assert!((p.velocity.y - 1.6).abs() < 1e-12, "{p:?}");
}

#[test]
fn ender_pearl_hits_a_wind_charge_box() {
    // Through the charge's box itself: a pearl on its first tick has no
    // margin (`ProjectileUtil.computeMargin`) to reach one it passes near.
    let mut pearl = Projectile::new(
        ProjectileKind::EnderPearl,
        Vec3::new(0.0, 1.1, 0.0),
        Some(Who::Player),
    );
    pearl.left_owner = true;
    pearl.velocity = Vec3::new(2.0, 0.0, 0.0);
    let wind = Projectile::new(
        ProjectileKind::WindCharge,
        Vec3::new(0.6, 1.0, 0.0),
        Some(Who::Player),
    );
    let w = Empty(vec![(Who::Mob(1), wind.aabb())]);
    let (keep, hit) = pearl.tick(&w);
    assert!(!keep, "ThrownEnderpearl.onHit discards the pearl");
    assert!(
        matches!(
            hit,
            Hit::Entity {
                who: Who::Mob(1),
                ..
            }
        ),
        "pearl collides with a pickable wind charge"
    );
}
