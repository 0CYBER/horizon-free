use super::*;

#[test]
fn egg_variant_honors_explicit_removal() {
    use crate::mobs::{Species, finalize::variant_index};
    let mut blue = crate::items::ItemStack::new("minecraft:blue_egg", 1);
    assert_eq!(
        egg_chicken_variant(&blue),
        variant_index(Species::Chicken, "cold")
    );
    let mut data = horizon_items::item_data::StackData::default();
    data.set_other(
        "!minecraft:chicken/variant",
        Some(horizon_core::nbt::Tag::Compound(Default::default())),
    );
    blue.extra = Some(std::sync::Arc::new(data));
    assert_eq!(
        egg_chicken_variant(&blue),
        variant_index(Species::Chicken, "temperate")
    );
}

/// `AbstractArrow`'s pickup constructor applies the ammo stack's
/// `CAN_BREAK` component as the arrow's break predicate
/// (`Projectile.applyImplicitComponent`); a stack without one, or
/// with a value the predicate codec cannot read, leaves none. The
/// drawn (intangible-marked) copy keeps the component, as vanilla
/// applies components before removing `INTANGIBLE_PROJECTILE`.
#[test]
fn an_arrow_spawned_from_a_stack_takes_its_can_break_component() {
    use horizon_core::nbt::Tag;
    let ammo_with = |predicate: Tag| {
        let mut stack = crate::items::ItemStack::new("minecraft:arrow", 1);
        stack
            .data_mut()
            .set_other("minecraft:can_break", Some(predicate));
        stack
    };
    let arrow = |stack: &crate::items::ItemStack| {
        let mut p = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::ZERO,
            None,
        );
        p.apply_can_break_from_stack(stack);
        p.can_break.clone()
    };
    let single = Tag::compound([("blocks", Tag::String("minecraft:chorus_flower".into()))]);
    assert_eq!(arrow(&ammo_with(single.clone())), Some(single.clone()));
    assert_eq!(
        arrow(&crate::arrows::drawn_ammo(&ammo_with(single.clone()), true)),
        Some(single)
    );
    let list = Tag::List(vec![Tag::compound([(
        "blocks",
        Tag::String("minecraft:stone".into()),
    )])]);
    assert_eq!(arrow(&ammo_with(list.clone())), Some(list));
    assert_eq!(
        arrow(&crate::items::ItemStack::new("minecraft:arrow", 1)),
        None
    );
    assert_eq!(arrow(&ammo_with(Tag::Int(3))), None);
    assert_eq!(arrow(&ammo_with(Tag::List(vec![]))), None);
}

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
/// A world whose chunk is gone: the server discard reads it.
struct Chunkless;
impl ProjectileWorld for Chunkless {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &[]
    }
    fn has_chunk_at(&self, _: [i32; 3]) -> bool {
        false
    }
}
/// #21117: `AbstractHurtingProjectile.tick` discards a hurting
/// projectile on the server when its chunk is gone; a client's copy
/// and a non-hurting projectile tick on.
#[test]
fn a_hurting_projectile_in_a_gone_chunk_is_discarded_on_the_server_only() {
    let at = Vec3::new(0.5, 64.0, 0.5);
    let mut server = Projectile::new(ProjectileKind::SmallFireball, at, None);
    assert!(!server.tick(&Chunkless).0);
    let mut client = Projectile::new(ProjectileKind::SmallFireball, at, None);
    assert!(client.tick_remote(&Chunkless).0);
    let mut arrow = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        at,
        None,
    );
    assert!(arrow.tick(&Chunkless).0);
}
/// A level whose maximum block Y the test sets: `floor(y)` at or past `top`
/// is more than `getMaxY() + 30`.
struct Topped {
    top: f64,
}
impl ProjectileWorld for Topped {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &[]
    }
    fn above_world_top(&self, y: f64) -> bool {
        y.floor() >= self.top
    }
}
/// `AbstractHurtingProjectile.killIfTooHigh`: over the level's top a projectile
/// whose `killFromHeight` explodes (a large fireball, a wither skull, a wind
/// charge) leaves the block hit that bursts it, and one that does not (a small
/// or dragon fireball) only vanishes. Under the top both fly on.
#[test]
fn a_hurting_projectile_over_the_level_top_explodes_or_vanishes_by_kind() {
    let top = 350.0;
    let world = Topped { top };
    let at = |y: f64| Vec3::new(0.5, y, 0.5);
    let fired = |kind, y| Projectile::fireball(kind, at(y), None, [1.0, 0.0, 0.0]);
    // Overridden: the burst's block hit, which the caller explodes.
    for kind in [
        ProjectileKind::LargeFireball { power: 1 },
        ProjectileKind::WitherSkull { dangerous: false },
        ProjectileKind::WindCharge,
        ProjectileKind::BreezeWindCharge,
    ] {
        let mut p = fired(kind.clone(), top);
        let (keep, hit) = p.tick(&world);
        assert!(!keep, "{kind:?} flew on above the top");
        assert!(p.was_height_removed(), "{kind:?}");
        assert!(
            matches!(hit, Hit::Block { at, .. } if at == p.position),
            "{kind:?} did not burst where it was: {hit:?}"
        );
    }
    // `AbstractHurtingProjectile` itself: no burst, no hit, the projectile gone.
    for kind in [
        ProjectileKind::SmallFireball,
        ProjectileKind::DragonFireball,
    ] {
        let mut p = fired(kind.clone(), top);
        let (keep, hit) = p.tick(&world);
        assert!(!keep, "{kind:?} flew on above the top");
        assert!(p.was_height_removed(), "{kind:?}");
        assert_eq!(hit, Hit::None, "{kind:?} left a hit to explode");
    }
    // A block under the top is no height limit at all.
    for kind in [
        ProjectileKind::LargeFireball { power: 1 },
        ProjectileKind::SmallFireball,
    ] {
        let mut p = fired(kind.clone(), top - 1.0);
        assert!(p.tick(&world).0, "{kind:?} was removed under the top");
        assert!(!p.was_height_removed(), "{kind:?}");
    }
}
/// Water filled with one kind of bubble column, as in a stasis chamber.
struct Column {
    drag: bool,
    surface: bool,
}
impl ProjectileWorld for Column {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        true
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &[]
    }
    fn bubble_column(&self, _: [i32; 3]) -> Option<(bool, bool)> {
        Some((self.drag, self.surface))
    }
}
/// A column of honey blocks at x 5, z 10, y 200..=209.
struct Honey;
impl ProjectileWorld for Honey {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &[]
    }
    fn honey(&self, p: [i32; 3]) -> bool {
        p[0] == 5 && p[2] == 10 && (200..=209).contains(&p[1])
    }
}
/// `HoneyBlock.entityInside` from `applyEffectsFromBlocks`: a snowball
/// falling beside honey, 0.6 east of its centre (outside the inset shape,
/// inside the cell), slides at `getNewDeltaY(-0.05)`, its horizontal
/// scaled by `-0.05 / getOldDeltaY`. The slide resets the saved fall before
/// this tick's descent is added back. Slow or distant shots keep their motion.
/// Expected values from the Java server's `projectile honey slide` group.
#[test]
fn a_snowball_beside_honey_slides_down_it() {
    let snowball = |x: f64, velocity: Vec3| {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(x, 209.0, 10.5), None);
        p.velocity = velocity;
        p.fall_distance = 5.0;
        p.tick_through(&Honey);
        (p.velocity, p.fall_distance)
    };
    assert_eq!(
        snowball(6.1, Vec3::new(0.0, -0.5, 0.0)),
        (
            Vec3::new(0.0, -0.12740000247955321, 0.0),
            0.5247000050544841
        )
    );
    assert_eq!(
        snowball(6.1, Vec3::new(0.1, -0.6, 0.05)).0,
        Vec3::new(
            0.008896020724866017,
            -0.12740000247955321,
            0.004448010362433009
        )
    );
    let air = f64::from(0.99_f32);
    assert_eq!(
        snowball(6.1, Vec3::ZERO).0,
        Vec3::new(0.0, -0.03 * air, 0.0)
    );
    // Its box (0.25 wide) no longer reaches the honey's cell.
    assert_eq!(
        snowball(6.2, Vec3::new(0.0, -0.5, 0.0)).0,
        Vec3::new(0.0, (-0.5 - 0.03) * air, 0.0)
    );
}
/// `HoneyBlock.isSlidingDown` slides only when `dx + 1.0E-7 > overlap` or
/// `dz + 1.0E-7 > overlap`, so at exact equality nothing slides, and a
/// hair further out it does.
#[test]
fn honey_slides_only_strictly_past_the_overlap() {
    let overlap = 0.4375 + f64::from(0.25_f32 / 2.0);
    let falling = Vec3::new(0.0, -0.5, 0.0);
    // Honey at x -1 (centre -0.5): beside it x is near 0.0625, fine
    // enough in f64 to land `dx + 1.0E-7` exactly on the overlap.
    let honey = [-1, 209, 10];
    let at = |x| honey_slide(falling, Vec3::new(x, 209.0, 10.5), false, 0.25, honey);
    let edge = (0..4096)
        .map(|step| f64::from_bits((overlap - 0.5 - 1.0e-7).to_bits() - 2048 + step))
        .find(|&x| (-0.5 - x).abs() + 1.0e-7 == overlap)
        .expect("an x at exact equality");
    assert_eq!(at(edge), None);
    assert!(at(edge + 1.0e-9).is_some());
}
/// A pearl resting in the water of a column, past its first tick.
fn resting_pearl() -> Projectile {
    let mut p = Projectile::new(ProjectileKind::EnderPearl, Vec3::new(0.5, 100.2, 0.5), None);
    p.age = 5;
    p.touching_water = true;
    p
}
#[test]
fn a_pearl_in_a_bubble_column_is_pushed_after_it_moves() {
    // ThrowableProjectile.tick: gravity 0.03, the water drag 0.8F, the
    // move, then applyEffectsFromBlocks' BubbleColumnBlock.entityInside:
    // ThrownEnderpearl.onInsideBubbleColumn adds 0.06 (-0.03 dragging
    // down) and onAboveBubbleColumn 0.1 at the surface, once a tick.
    let drag = f64::from(0.8_f32);
    for (column, push) in [
        (
            Column {
                drag: false,
                surface: false,
            },
            0.06,
        ),
        (
            Column {
                drag: false,
                surface: true,
            },
            0.1,
        ),
        (
            Column {
                drag: true,
                surface: false,
            },
            -0.03,
        ),
        (
            Column {
                drag: true,
                surface: true,
            },
            -0.03,
        ),
    ] {
        let mut p = resting_pearl();
        p.tick_remote(&column);
        assert_eq!(p.position.y, 100.2 + -0.03 * drag, "the move comes first");
        assert_eq!(
            p.velocity.y,
            -0.03 * drag + push,
            "drag {} surface {}",
            column.drag,
            column.surface
        );
    }
}
#[test]
fn a_new_pearl_takes_its_first_bubble_column_push_before_gravity() {
    // ThrowableProjectile.handleFirstTickBubbleColumn on the first tick,
    // before gravity, then the air drag 0.99F (not yet touching water),
    // then the push after the move.
    let mut p = Projectile::new(ProjectileKind::EnderPearl, Vec3::new(0.5, 100.2, 0.5), None);
    p.tick_remote(&Column {
        drag: false,
        surface: false,
    });
    let air = f64::from(0.99_f32);
    assert_eq!(p.velocity.y, (0.06 - 0.03) * air + 0.06);
}
/// `ThrowableProjectile.handleFirstTickBubbleColumn` on a server: the tick
/// a snowball is shot in pushes it by the column it spawned in, before its
/// gravity and the air drag, and only on that first tick. The client path
/// (`tick_remote`) had it and the host's did not, so a throwable in a bubble
/// column rose for a guest and sank for the host. Every tick then ends with
/// `applyEffectsFromBlocks`, whose columns push it again after the move.
#[test]
fn a_throwable_spawned_in_a_bubble_column_is_pushed_on_its_first_tick() {
    let air = f64::from(0.99_f32);
    for (column, push) in [
        (
            Column {
                drag: false,
                surface: false,
            },
            0.06,
        ),
        (
            Column {
                drag: false,
                surface: true,
            },
            0.1,
        ),
        (
            Column {
                drag: true,
                surface: false,
            },
            -0.03,
        ),
    ] {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 100.5, 0.5), None);
        p.tick(&column);
        assert_eq!(
            p.velocity.y,
            (push - 0.03) * air + push,
            "drag {} surface {}",
            column.drag,
            column.surface
        );
        p.velocity = Vec3::ZERO;
        p.tick(&column);
        // The box is in the column's water after the first move, so the
        // drag is `getWaterDrag`'s 0.8F; the first tick's own scan is not
        // run again, only the push of the blocks the move went through.
        assert_eq!(
            p.velocity.y,
            -0.03 * f64::from(0.8_f32) + push,
            "drag {} surface {}",
            column.drag,
            column.surface
        );
    }
    // A kind that is no `ThrowableProjectile` has no first-tick scan: a
    // hurting projectile is pushed only by the blocks its move went through
    // (`AbstractHurtingProjectile.tick`'s `applyEffectsFromBlocks`): its
    // 1-block box spans two column blocks.
    let mut p = Projectile::new(
        ProjectileKind::LargeFireball { power: 1 },
        Vec3::new(0.5, 100.5, 0.5),
        None,
    );
    p.tick(&Column {
        drag: false,
        surface: false,
    });
    assert_eq!(p.velocity.y, 0.12);
}
/// `ThrownEnderpearl` overrides the bubble column handlers with `Entity`'s
/// clamped ones (`handleOnInsideBubbleColumn`: at least -0.3 dragging down,
/// at most 0.7 rising; `handleOnAboveBubbleColumn`: at least -0.9), where
/// any other projectile's push is unclamped. A pearl thrown hard into a
/// column is caught; a snowball keeps its speed.
#[test]
fn a_fast_pearl_in_a_bubble_column_is_clamped_like_an_entity() {
    let water = f64::from(0.8_f32);
    let tick = |kind, velocity: f64, drag, surface| {
        let mut p = Projectile::new(kind, Vec3::new(0.5, 100.2, 0.5), None);
        p.age = 5;
        p.touching_water = true;
        p.velocity = Vec3::new(0.0, velocity, 0.0);
        p.tick_remote(&Column { drag, surface });
        p.velocity.y
    };
    assert_eq!(tick(ProjectileKind::EnderPearl, -1.5, true, false), -0.3);
    assert_eq!(tick(ProjectileKind::EnderPearl, -1.5, true, true), -0.9);
    assert_eq!(tick(ProjectileKind::EnderPearl, 2.0, false, false), 0.7);
    // The snowball's move sweeps its box through three column blocks
    // (y 98..=100 falling, 100..=102 rising), each pushing it once.
    assert_eq!(
        tick(ProjectileKind::Snowball, -1.5, true, false),
        -1.53 * water - 0.03 - 0.03 - 0.03
    );
    assert_eq!(
        tick(ProjectileKind::Snowball, 2.0, false, false),
        1.97 * water + 0.06 + 0.06 + 0.06
    );
}
#[test]
fn a_pearl_outside_any_bubble_column_only_falls() {
    let mut p = resting_pearl();
    p.tick_remote(&Empty(vec![]));
    assert_eq!(p.velocity.y, -0.03 * f64::from(0.8_f32));
}
#[test]
fn piston_move_releases_a_stuck_arrow_with_start_falling_velocity() {
    let mut p = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::new(0.5, 100.0, 0.5),
        None,
    );
    p.velocity = Vec3::new(1.0, -2.0, 3.0);
    p.stuck = true;
    p.arrow.as_mut().unwrap().in_ground = true;
    let mut random = p.random.0.clone();
    let expected = start_falling_velocity(p.velocity, &mut random);

    p.move_by_piston(Vec3::new(0.5, 0.0, 0.0));
    assert!(p.piston_release_bounds().is_some());
    p.release_after_piston(false);
    assert!(p.arrow.as_ref().unwrap().in_ground);
    assert_eq!(p.velocity, Vec3::new(1.0, -2.0, 3.0));

    p.release_after_piston(true);
    let arrow = p.arrow.as_ref().unwrap();
    assert!(!arrow.in_ground);
    assert_eq!(p.velocity, expected);
    assert!(!p.stuck);
    assert!(p.needs_sync);
    assert!(p.piston_release_bounds().is_none());
}

#[test]
fn first_tick_shoot_event_uses_base_tick_position_and_saved_flag() {
    let w = Empty(vec![]);
    for kind in [ProjectileKind::Snowball, ProjectileKind::LlamaSpit] {
        let start = Vec3::new(0.0, 100.0, 0.0);
        let mut p = Projectile::new(kind.clone(), start, None);
        p.velocity = Vec3::new(1.0, 0.0, 0.0);
        p.tick(&w);
        let expected = if kind == ProjectileKind::LlamaSpit {
            start
        } else {
            p.position
        };
        assert!(p.has_been_shot);
        assert_eq!(p.take_shoot_event(), Some(expected));
        assert_eq!(p.take_shoot_event(), None);
        p.tick(&w);
        assert_eq!(p.take_shoot_event(), None);
        let mut saved = Projectile::new(kind, start, None);
        saved.has_been_shot = true;
        saved.tick(&w);
        assert_eq!(saved.take_shoot_event(), None);
    }
}

#[test]
fn ice_ball_damage_is_its_speed_times_1_3_rounded_up() {
    // IceBall.getDamage: Mth.ceil(clamp(length * 1.3F, 0, Integer.MAX_VALUE)).
    for (velocity, expected) in [
        (Vec3::new(0.0, 0.0, 0.0), 0.0),
        (Vec3::new(0.5, 0.0, 0.0), 1.0),
        (Vec3::new(1.0, 0.0, 0.0), 2.0),
        (Vec3::new(0.0, 0.0, 2.0), 3.0),
    ] {
        let mut ball = Projectile::new(ProjectileKind::IceBall, Vec3::ZERO, None);
        ball.velocity = velocity;
        assert_eq!(ball.ice_ball_damage(), expected, "velocity {velocity:?}");
    }
}

#[test]
fn snowball_falls_with_throwable_gravity_and_drag() {
    let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.0, 100.0, 0.0), None);
    p.velocity = Vec3::new(1.0, 0.0, 0.0);
    let w = Empty(vec![]);
    p.tick(&w);
    // ThrowableProjectile: gravity before inertia, then move.
    // `getAirDrag` is 0.99F, widened to double: 0.9900000095367432.
    assert_eq!(p.velocity.y.to_bits(), 0xbf9e_69ad_47ae_147b);
    assert_eq!(p.position.x.to_bits(), 0x3fef_ae14_8000_0000);
}
/// One fire block in the cell (0, 99, 0), open air around it: a throwable
/// inside that cell is set alight, and one that has left it burns down.
struct Fire {
    targets: Vec<(Who, Aabb)>,
    water: bool,
    lava: bool,
}
impl ProjectileWorld for Fire {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        self.water
    }
    fn in_lava(&self, _: Aabb) -> bool {
        self.lava
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &self.targets
    }
    fn ignites(&self, p: [i32; 3]) -> bool {
        p == [0, 99, 0]
    }
}
/// `ThrowableProjectile.tick` calls `applyEffectsFromBlocks`, so a snowball
/// thrown through a fire block burns for `BaseFireBlock.fireIgnite`'s 160
/// ticks and is drawn with the flame (`Entity.displayFireAnimation`). The
/// port had no fire at all on a thrown projectile: `fire_ticks` stayed 0
/// however long it sat in the flames (#7456).
#[test]
fn a_snowball_in_a_fire_block_burns_and_the_fire_counts_down() {
    let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 99.5, 0.5), None);
    // Falling slowly: it stays inside (0, 99, 0) for this tick.
    p.velocity = Vec3::ZERO;
    let w = Fire {
        targets: vec![],
        water: false,
        lava: false,
    };
    assert!(!p.on_fire());
    p.tick(&w);
    // Ignited for 160, then `Entity.baseTick`'s countdown for this tick.
    assert_eq!(p.fire_ticks, 159);
    assert!(p.on_fire());
    // Out of the flames, the rest of the 160 ticks burn down.
    let air = Empty(vec![]);
    p.position = Vec3::new(0.5, 120.0, 0.5);
    p.tick(&air);
    assert_eq!(p.fire_ticks, 158);
    for _ in 0..158 {
        p.tick(&air);
    }
    assert_eq!(p.fire_ticks, 0, "the fire runs out");
    assert!(!p.on_fire());
    // Water puts it out at once: `Entity.baseTick`'s `isInWaterRainOrBubble`.
    let mut wet = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 99.5, 0.5), None);
    wet.velocity = Vec3::ZERO;
    wet.tick(&w);
    assert_eq!(wet.fire_ticks, 159);
    wet.tick(&Fire {
        targets: vec![],
        water: true,
        lava: false,
    });
    assert_eq!(wet.fire_ticks, 0, "water puts the snowball out");
}
/// `AbstractHurtingProjectile.tick` renews the fire after the base
/// countdown, without shortening a longer fire.
#[test]
fn a_fireball_renews_its_fire_after_the_base_countdown() {
    let mut p = Projectile::new(
        ProjectileKind::SmallFireball,
        Vec3::new(0.5, 99.5, 0.5),
        None,
    );
    let air = Empty(vec![]);
    p.tick(&air);
    assert_eq!(p.fire_ticks, 20);
    assert!(
        !p.synced_fire,
        "the first renewal comes after the shared fire bit"
    );
    p.tick(&air);
    assert_eq!(p.fire_ticks, 20);
    assert!(p.synced_fire);
    p.tick(&Fire {
        targets: vec![],
        water: false,
        lava: false,
    });
    assert_eq!(p.fire_ticks, 159);
    p.tick(&air);
    assert_eq!(p.fire_ticks, 158);
}

#[test]
fn visual_fire_stays_on_when_a_pearls_fire_ticks_expire() {
    let mut server = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
    server.fire_ticks = 1;
    server.has_visual_fire = true;
    let air = Empty(vec![]);
    server.tick(&air);
    assert_eq!(server.fire_ticks, 0);
    assert!(server.synced_fire);

    let mut client = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
    client.synced_fire = server.synced_fire;
    client.tick_remote(&air);
    assert!(client.on_fire());
}

#[test]
fn restored_wind_charge_fire_counts_down_and_syncs_visual_fire() {
    for kind in [ProjectileKind::WindCharge, ProjectileKind::BreezeWindCharge] {
        let mut p = Projectile::new(kind, Vec3::ZERO, None);
        p.fire_ticks = 20;
        p.has_visual_fire = true;
        p.tick(&Empty(vec![]));
        assert_eq!(p.fire_ticks, 19, "{:?}", p.kind);
        assert!(p.synced_fire, "{:?}", p.kind);
    }
}

/// `ShulkerBullet.tick` runs `Entity.baseTick` first: at 300 remaining
/// ticks the on-fire damage (`300 % 20 == 0`) reaches `hurtServer`, which
/// discards a bullet for any damage, before it moves. A bullet always
/// reports `isOnFire` false, fire or not.
#[test]
fn a_burning_shulker_bullet_burns_up_on_the_on_fire_tick() {
    let mut p = Projectile::new(UNTARGETED_BULLET, Vec3::new(0.5, 120.0, 0.5), None);
    p.fire_ticks = 300;
    assert!(!p.on_fire(), "ShulkerBullet.isOnFire is always false");
    let (keep, hit) = p.tick(&Empty(vec![]));
    assert!(!keep, "the on-fire hurt discards the bullet");
    assert_eq!(hit, Hit::None);
    assert!(p.take_fire_destroyed());
    assert!(!p.take_fire_destroyed(), "the hurt event drains once");
}
/// Off a damage tick the bullet survives its first burning tick only:
/// the base tick counts 99 down and sets the shared flag, then
/// `applyEffectsFromBlocks` resets the fire (a bullet is never
/// `isOnFire`, and no block ignited it), so the next tick's flag is off.
#[test]
fn a_shulker_bullet_off_the_damage_ticks_loses_its_fire() {
    let mut p = Projectile::new(UNTARGETED_BULLET, Vec3::new(0.5, 120.0, 0.5), None);
    p.fire_ticks = 99;
    let w = Empty(vec![]);
    let (keep, _) = p.tick(&w);
    assert!(keep);
    assert!(!p.take_fire_destroyed());
    assert_eq!(p.fire_ticks, 0, "applyEffectsFromBlocks resets it");
    assert!(p.synced_fire, "the base tick already set the shared flag");
    assert!(!p.on_fire());
    let (keep, _) = p.tick(&w);
    assert!(keep);
    assert!(!p.synced_fire);
}
/// A bullet that moves into a fire block or lava is ignited by
/// `applyEffectsFromBlocks` and hurt by the same step, which discards it
/// before its hit lands; in water it is simply extinguished.
#[test]
fn a_shulker_bullet_in_fire_or_lava_burns_up_but_water_puts_it_out() {
    let bullet = |at: Vec3| Projectile::new(UNTARGETED_BULLET, at, None);
    let mut in_fire = bullet(Vec3::new(0.5, 99.5, 0.5));
    let (keep, hit) = in_fire.tick(&Fire {
        targets: vec![],
        water: false,
        lava: false,
    });
    assert!(!keep);
    assert_eq!(hit, Hit::None);
    assert!(in_fire.take_fire_destroyed());
    assert!(!in_fire.take_lava_destroyed());
    assert_eq!(in_fire.fire_ticks, 160, "BaseFireBlock.fireIgnite");

    let mut in_lava = bullet(Vec3::new(0.5, 120.0, 0.5));
    let (keep, hit) = in_lava.tick(&Fire {
        targets: vec![],
        water: false,
        lava: true,
    });
    assert!(!keep);
    assert_eq!(hit, Hit::None);
    assert!(in_lava.take_fire_destroyed());
    assert!(in_lava.take_lava_destroyed(), "lavaHurt took it");
    assert_eq!(in_lava.fire_ticks, 300, "Entity.lavaIgnite");

    let mut in_water = bullet(Vec3::new(0.5, 120.0, 0.5));
    in_water.fire_ticks = 99;
    let (keep, _) = in_water.tick(&Fire {
        targets: vec![],
        water: true,
        lava: false,
    });
    assert!(keep);
    assert!(!in_water.take_fire_destroyed());
    assert_eq!(in_water.fire_ticks, 0, "water extinguishes it");
}
/// `Entity.isInLava` is `!firstTick && isInFluid(LAVA)`: on its first
/// tick (`age` still 0 in the base step) a bullet in lava is not held
/// from the on-fire damage, so `Fire:300` burns it up before it moves;
/// from its second tick the hold applies, it moves, and lava's own hurt
/// destroys it after the move.
#[test]
fn a_shulker_bullet_in_lava_on_its_first_tick_burns_up_before_moving() {
    let bullet = |age: u32| {
        let mut p = Projectile::new(UNTARGETED_BULLET, Vec3::new(0.5, 120.0, 0.5), None);
        p.velocity = Vec3::new(0.3, 0.0, 0.0);
        p.fire_ticks = 300;
        p.age = age;
        p
    };
    let lava = Fire {
        targets: vec![],
        water: false,
        lava: true,
    };

    let mut first = bullet(0);
    let (keep, hit) = first.tick(&lava);
    assert!(!keep);
    assert_eq!(hit, Hit::None);
    assert_eq!(
        first.position,
        Vec3::new(0.5, 120.0, 0.5),
        "destroyed before the move"
    );
    assert_eq!(first.fire_ticks, 299);
    assert!(first.take_fire_destroyed());
    assert!(
        !first.take_lava_destroyed(),
        "the on-fire hurt, not lavaHurt"
    );

    let mut second = bullet(1);
    let (keep, hit) = second.tick(&lava);
    assert!(!keep);
    assert_eq!(hit, Hit::None);
    assert!(
        second.position.x > 0.5,
        "moved before lavaHurt: {}",
        second.position.x
    );
    assert_eq!(
        second.fire_ticks, 300,
        "lava ignites after the held countdown"
    );
    assert!(second.take_fire_destroyed());
    assert!(second.take_lava_destroyed());
}
/// `LlamaSpit.tick` also runs the base tick first, but never applies
/// block effects: its fire counts down and syncs, and a fire block
/// cannot ignite it.
#[test]
fn a_llama_spit_counts_down_and_syncs_without_igniting() {
    let mut burning = Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(0.5, 120.0, 0.5), None);
    burning.fire_ticks = 100;
    burning.tick(&Empty(vec![]));
    assert_eq!(burning.fire_ticks, 99);
    assert!(burning.synced_fire);
    assert!(burning.on_fire());

    let mut in_fire = Projectile::new(ProjectileKind::LlamaSpit, Vec3::new(0.5, 99.5, 0.5), None);
    in_fire.tick(&Fire {
        targets: vec![],
        water: false,
        lava: false,
    });
    assert_eq!(
        in_fire.fire_ticks, 0,
        "no applyEffectsFromBlocks, no ignite"
    );
    assert!(!in_fire.on_fire());
}
/// `LavaFluid.entityInside` ignites a throwable for 300 ticks (its lava
/// hurt does nothing to one), counted down by the same tick's base tick.
#[test]
fn a_snowball_in_lava_burns_for_300_ticks() {
    let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 120.0, 0.5), None);
    p.velocity = Vec3::ZERO;
    let (keep, _) = p.tick(&Fire {
        targets: vec![],
        water: false,
        lava: true,
    });
    assert!(keep);
    assert!(!p.take_fire_destroyed());
    assert_eq!(p.fire_ticks, 299);
    assert!(p.on_fire());
    assert!(p.synced_fire);
}

#[test]
fn throwables_in_water_leave_bubbles_behind_them() {
    let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 60.0, 0.5), None);
    p.velocity = Vec3::new(1.0, 0.5, -2.0);
    assert_eq!(p.water_bubbles(), None);
    p.touching_water = true;
    let (at, speed) = p.water_bubbles().expect("a snowball in water");
    let expected_at = [0.25, 60.0 - 0.47 * 0.25, 1.0];
    let expected_speed = [1.0, 0.47, -2.0];
    for i in 0..3 {
        assert!((at[i] - expected_at[i]).abs() < 1e-12, "{at:?}");
        assert!((speed[i] - expected_speed[i]).abs() < 1e-12, "{speed:?}");
    }
    let mut bottle = Projectile::new(
        ProjectileKind::ExperienceBottle,
        Vec3::new(0.5, 60.0, 0.5),
        None,
    );
    bottle.touching_water = true;
    let (_, speed) = bottle.water_bubbles().expect("a bottle in water");
    assert!((speed[1] + 0.07).abs() < 1e-12, "{speed:?}");
    for kind in [
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        ProjectileKind::LlamaSpit,
    ] {
        let mut other = Projectile::new(kind, Vec3::new(0.5, 60.0, 0.5), None);
        other.touching_water = true;
        assert_eq!(other.water_bubbles(), None);
    }
}
/// `AbstractHurtingProjectile.applyInertia`: four bubbles on the motion
/// the projectile already has, with no gravity taken off first.
#[test]
fn hurting_projectiles_in_water_bubble_along_their_motion() {
    let expected_at = [0.25, 59.875, 1.0];
    let expected_speed = [1.0, 0.5, -2.0];
    for kind in [
        ProjectileKind::SmallFireball,
        ProjectileKind::LargeFireball { power: 1 },
        ProjectileKind::WitherSkull { dangerous: true },
        ProjectileKind::WindCharge,
        ProjectileKind::BreezeWindCharge,
    ] {
        let label = format!("{kind:?}");
        let mut p = Projectile::new(kind, Vec3::new(0.5, 60.0, 0.5), None);
        p.velocity = Vec3::new(1.0, 0.5, -2.0);
        assert_eq!(p.water_bubbles(), None, "{label} in air leaves no trail");
        p.touching_water = true;
        let (at, speed) = p.water_bubbles().expect("bubbles in water");
        for i in 0..3 {
            assert!((at[i] - expected_at[i]).abs() < 1e-12, "{label} {at:?}");
            assert!(
                (speed[i] - expected_speed[i]).abs() < 1e-12,
                "{label} {speed:?}"
            );
        }
    }
}

mod flight_tests;
