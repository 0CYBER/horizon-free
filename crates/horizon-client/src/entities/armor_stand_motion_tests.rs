use super::*;

/// `Entity.move` scales any move of a stuck entity by its stuck multiplier and clears it,
/// a shulker lid's shove too: a stand stuck in a cobweb shoved 0.4 east moves 0.1, and
/// its next move is free.
#[test]
#[ignore = "daily"]
fn a_shulker_shove_of_a_stand_stuck_in_a_cobweb_is_scaled_and_clears_it() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, facts, collision) = (&v.assets, &v.facts, &v.collision);
    let registry = &assets.registry;
    let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
    world.chunks.insert(
        (1, 1),
        std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
    );
    let web = registry.default_state("minecraft:cobweb").unwrap();
    world.set(20, 10, 20, web).unwrap();
    let mut stand = ArmorStand::new(1, Vec3::new(20.5, 10.0, 20.5), 0.0);
    stand.stick_in_blocks(&world, facts);
    assert!(stand.stuck.length_squared() > 0.0, "the web holds it");
    let scene = SceneCollisions {
        world: &world,
        binding: collision,
        subject: None,
    };
    stand.shove(
        scene,
        Vec3::new(0.4, 0.0, 0.0),
        None,
        &[],
        horizon_world::entity_move::MoverType::Shulker,
        crate::test_resources::server_loop_context(),
    );
    assert!(
        (stand.position.x - 20.6).abs() < 1.0e-9,
        "0.25 of the shove: x {}",
        stand.position.x
    );
    assert_eq!(stand.stuck, Vec3::ZERO, "the shove used the multiplier");
}

#[test]
#[ignore = "daily"]
fn honey_slide_runs_after_stand_travel_and_preserves_no_physics_controls() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, facts) = (&v.assets, &v.facts);
    let (collision, motion) = (&v.collision, &v.motion);
    let mut world = World::new(assets.registry.default_state("minecraft:air").unwrap(), 3);
    world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
    );
    for (z, name) in [(4, "minecraft:honey_block"), (10, "minecraft:stone")] {
        for y in 100..=120 {
            world
                .set(6, y, z, assets.registry.default_state(name).unwrap())
                .unwrap();
        }
    }
    // Independently captured Java values after five actual ticks.
    for (z, no_gravity, marker, y, vy, grounded) in [
        (
            4.5,
            false,
            false,
            117.51156798899842,
            -0.12740000247955321,
            false,
        ),
        (10.5, false, false, 118.0, -0.0784000015258789, true),
        (4.5, true, false, 118.0, 0.0, false),
        (4.5, false, true, 118.0, 0.0, false),
    ] {
        let mut stand = ArmorStand::new(1, Vec3::new(5.78, 118.0, z), 0.0);
        // Match the freshly summoned entity rather than the placement constructor.
        stand.on_ground = false;
        stand.no_gravity = no_gravity;
        stand.marker = marker;
        let mut scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        for _ in 0..5 {
            stand.tick(&mut scene, facts, &motion.climbing, false, None);
        }
        assert_eq!(
            stand.position,
            Vec3::new(5.78, y, z),
            "NoGravity={no_gravity}, Marker={marker}"
        );
        assert_eq!(stand.velocity, Vec3::new(0.0, vy, 0.0));
        assert_eq!(stand.on_ground, grounded);
    }
}

#[test]
fn a_name_tag_names_a_live_stand_and_unnamed_tags_pass() {
    let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
    let mut tag = ItemStack::new("minecraft:name_tag", 4);
    assert!(!stand.name_with_tag(&tag));
    assert!(stand.custom_name.is_none());
    let name = horizon_core::nbt::Tag::compound([
        ("text", horizon_core::nbt::Tag::String("Bob".into())),
        ("color", horizon_core::nbt::Tag::String("gold".into())),
    ]);
    tag.data_mut().custom_name = Some(name.clone());
    assert!(stand.name_with_tag(&tag));
    assert_eq!(stand.custom_name, Some(crate::component::name_text(&name)));
    assert_eq!(stand.health, 20.0);
    assert!(!stand.name_with_tag(&ItemStack::new("minecraft:name_tag", 3)));
    stand.health = 0.0;
    tag.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("Other".into()));
    assert!(
        stand.name_with_tag(&tag),
        "a dead target still handles the named tag"
    );
    assert_eq!(stand.custom_name, Some(crate::component::name_text(&name)));
}

#[test]
fn a_new_stand_starts_with_matching_previous() {
    let at = Vec3::new(1.0, 2.0, 3.0);
    let stand = ArmorStand::new(1, at, 90.0);
    assert_eq!(stand.previous, at);
    assert_eq!(stand.position, at);
}

fn tick_stand(
    stand: &mut ArmorStand,
    world: &World,
    facts: &BlockFacts,
    collision: &BlockCollisionRegistry,
) {
    let mut scene = SceneCollisions {
        world,
        binding: collision,
        subject: None,
    };
    let empty = Default::default();
    let climbing = horizon_world::climbing::ClimbingRegistry::new(
        collision.registry(),
        &empty,
        &empty,
        &empty,
    )
    .unwrap();
    stand.tick(&mut scene, facts, &climbing, false, None);
}

#[test]
#[ignore = "daily"]
fn climbing_uses_actual_blocks_and_post_collision_position() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, facts) = (&v.assets, &v.facts);
    let (collision, motion) = (&v.collision, &v.motion);
    let registry = &assets.registry;
    let state = |name, properties: &[(&str, &str)]| {
        let mut state = registry
            .state(registry.default_state(name).unwrap())
            .unwrap()
            .clone();
        for (key, value) in properties {
            state.properties.insert((*key).into(), (*value).into());
        }
        registry.id(&state).unwrap()
    };
    let new_world = || {
        let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
        world.chunks.insert(
            (1, 1),
            std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
        );
        world
    };
    for (name, properties, ladder_below, climbable) in [
        ("minecraft:air", vec![], false, false),
        ("minecraft:ladder", vec![("facing", "west")], false, true),
        ("minecraft:vine", vec![("east", "true")], false, true),
        ("minecraft:twisting_vines_plant", vec![], false, true),
        ("minecraft:weeping_vines_plant", vec![], false, true),
        (
            "minecraft:oak_trapdoor",
            vec![("open", "true"), ("facing", "west")],
            true,
            true,
        ),
        (
            "minecraft:oak_trapdoor",
            vec![("open", "true"), ("facing", "east")],
            true,
            false,
        ),
    ] {
        let mut world = new_world();
        world.set(20, 10, 20, state(name, &properties)).unwrap();
        if ladder_below {
            world
                .set(20, 9, 20, state("minecraft:ladder", &[("facing", "west")]))
                .unwrap();
        }
        let mut stand = ArmorStand::new(1, Vec3::new(20.5, 10.0, 20.5), 0.0);
        stand.velocity.y = -0.5;
        let mut scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        stand.tick(&mut scene, facts, &motion.climbing, false, None);
        let fall = if climbable { f64::from(0.15f32) } else { 0.5 };
        assert!(
            (stand.position.y - (10.0 - fall)).abs() < 1e-9,
            "{name} {properties:?}"
        );
    }
    // A wall collision inside a ladder lifts before gravity and drag.
    let mut world = new_world();
    world
        .set(20, 10, 20, state("minecraft:ladder", &[("facing", "west")]))
        .unwrap();
    for y in 10..13 {
        world.set(21, y, 20, state("minecraft:stone", &[])).unwrap();
    }
    let mut stand = ArmorStand::new(1, Vec3::new(20.74, 10.0, 20.5), 0.0);
    stand.velocity = Vec3::new(1.0, 0.0, 0.0);
    let mut scene = SceneCollisions {
        world: &world,
        binding: collision,
        subject: None,
    };
    stand.tick(&mut scene, facts, &motion.climbing, false, None);
    assert!((stand.velocity.y - (0.2 - 0.08) * f64::from(0.98f32)).abs() < 1e-9);
}

/// `Entity.collectColliders` (#7080): the world border's wall stops an
/// armor stand as it stops the player. A border of size 10 around
/// (20, 20) has its east wall at x = 25; the stand starts at x = 24 on the
/// test scene's flat ground, moving 1.5 east.
#[test]
#[ignore = "daily"]
fn the_world_border_stops_an_armor_stand() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let collision = &v.collision;
    let world = World::test_scene(assets, render, 3).unwrap();
    let border = BorderGeometry::new([20.0, 20.0], 10.0, 29_999_984).unwrap();
    for bordered in [false, true] {
        let mut stand = ArmorStand::new(1, Vec3::new(24.0, 4.0, 20.5), 0.0);
        stand.on_ground = true;
        stand.velocity = Vec3::new(1.5, 0.0, 0.0);
        let mut scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        let empty = Default::default();
        let climbing = horizon_world::climbing::ClimbingRegistry::new(
            collision.registry(),
            &empty,
            &empty,
            &empty,
        )
        .unwrap();
        stand.tick(
            &mut scene,
            facts,
            &climbing,
            false,
            bordered.then_some(&border),
        );
        let east = stand.bounds().max_position().x;
        if bordered {
            assert!(
                (east - 25.0).abs() < 1.0e-7,
                "stops on the wall, got {east}"
            );
        } else {
            assert!(east > 25.0, "no border: goes on, got {east}");
        }
    }
}

/// `Entity.collide` (#11877): the boxes `getEntityCollisions` gives a
/// stand (a shulker's here, one block on the test scene's ground, whose
/// top is at y = 4) stop it as blocks do. Dropped from y = 8 it rests on
/// the box's top at y = 5; sliding east at 2 blocks a tick from x = 18 it
/// stops with its east side on the box's west face, x = 20. With no boxes
/// it falls to the ground and slides on.
#[test]
#[ignore = "daily"]
fn a_stand_lands_on_and_stops_at_the_entity_boxes_it_is_given() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let collision = &v.collision;
    let world = World::test_scene(assets, render, 3).unwrap();
    let empty = Default::default();
    let climbing = horizon_world::climbing::ClimbingRegistry::new(
        collision.registry(),
        &empty,
        &empty,
        &empty,
    )
    .unwrap();
    let shulker = Aabb::new(Vec3::new(20.0, 4.0, 20.0), Vec3::new(21.0, 5.0, 21.0));
    let context = crate::test_resources::server_loop_context();
    let run = |stand: &mut ArmorStand, boxes: &[Aabb], ticks: usize| {
        for _ in 0..ticks {
            let mut scene = SceneCollisions {
                world: &world,
                binding: collision,
                subject: None,
            };
            if let Some(step) = stand.tick_move(
                &mut scene,
                facts,
                &climbing,
                StandMedium::Air,
                None,
                boxes,
                context,
            ) {
                stand.tick_settle(StandMedium::Air, step);
            }
        }
    };
    for (boxes, floor) in [(&[shulker][..], 5.0), (&[][..], 4.0)] {
        let mut stand = ArmorStand::new(1, Vec3::new(20.5, 8.0, 20.5), 0.0);
        run(&mut stand, boxes, 20);
        let y = stand.position.y;
        assert!((y - floor).abs() < 1.0e-9, "rests at {floor}, got {y}");
        assert!(stand.on_ground, "on the ground at {floor}");
    }
    for (boxes, blocked) in [(&[shulker][..], true), (&[][..], false)] {
        let mut stand = ArmorStand::new(1, Vec3::new(18.0, 4.0, 20.5), 0.0);
        stand.on_ground = true;
        stand.velocity = Vec3::new(2.0, 0.0, 0.0);
        run(&mut stand, boxes, 1);
        let east = stand.bounds().max_position().x;
        if blocked {
            assert!((east - 20.0).abs() < 1.0e-7, "stops at the box, got {east}");
            assert_eq!(stand.velocity.x, 0.0, "the wall takes its speed");
        } else {
            assert!((east - 20.25).abs() < 1.0e-7, "goes on, got {east}");
        }
    }
}

/// `LivingEntity.travelFallFlying`: a stand whose FallFlying flag is
/// set (from its save) glides — from rest at pitch 0 the glide's first
/// step is gravity × (−1 + 0.75) lifted by 10%, dragged 0.98:
/// 0.08 × −0.25 × 0.9 × 0.98 = −0.01764 — instead of the air path's
/// −0.0784 with no move. On a climbable it travels as in air and the
/// flag clears; in lava the fluid branch takes the tick and it does
/// not glide at all.
#[test]
#[ignore = "daily"]
fn a_fall_flying_flag_glides_a_stand_until_a_climbable_stops_it() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let collision = &v.collision;
    let world = World::test_scene(assets, render, 3).unwrap();
    let climbing = &v.motion.climbing;
    let context = crate::test_resources::server_loop_context();
    let tick = |stand: &mut ArmorStand| {
        let mut scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        if let Some(step) = stand.tick_move(
            &mut scene,
            facts,
            climbing,
            StandMedium::Air,
            None,
            &[],
            context,
        ) {
            stand.tick_settle(StandMedium::Air, step);
        }
    };
    let mut gliding = ArmorStand::new(1, Vec3::new(20.5, 8.0, 20.5), 0.0);
    gliding.fall_flying = true;
    // The collider query expands by this planned delta, glide included.
    assert!(
        (gliding
            .planned_move_velocity(&world, climbing, StandMedium::Air)
            .y
            + 0.01764)
            .abs()
            < 1.0e-6,
        "planned glide delta"
    );
    tick(&mut gliding);
    assert!(
        (gliding.velocity.y + 0.01764).abs() < 1.0e-6,
        "one glide step, got {}",
        gliding.velocity.y
    );
    assert!(
        (gliding.position.y - (8.0 - 0.01764)).abs() < 1.0e-6,
        "the glide moves it, got {}",
        gliding.position.y
    );
    let mut plain = ArmorStand::new(1, Vec3::new(20.5, 8.0, 20.5), 0.0);
    tick(&mut plain);
    assert!(
        (plain.velocity.y + 0.0784).abs() < 1.0e-6,
        "air gravity after a still move, got {}",
        plain.velocity.y
    );
    assert_eq!(plain.position.y, 8.0);
    // In lava the fluid branch takes the tick (`LivingEntity.travel`
    // dispatches fluid before fall-flying): no glide move, and the
    // lava settle sinks a resting stand by gravity / 4.
    let mut lava_stand = ArmorStand::new(1, Vec3::new(20.5, 8.0, 20.5), 0.0);
    lava_stand.fall_flying = true;
    {
        let mut scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        if let Some(step) = lava_stand.tick_move(
            &mut scene,
            facts,
            climbing,
            StandMedium::Lava { shallow: false },
            None,
            &[],
            context,
        ) {
            lava_stand.tick_settle(StandMedium::Lava { shallow: false }, step);
        }
    }
    assert_eq!(lava_stand.position.y, 8.0, "lava does not glide");
    assert!(
        (lava_stand.velocity.y + 0.02).abs() < 1.0e-9,
        "deep lava sink from rest, got {}",
        lava_stand.velocity.y
    );
    assert!(lava_stand.fall_flying, "fluid travel leaves the flag");
    // On a ladder the glide stops: the air path's climb clamp moves
    // it −0.15, and the flag clears.
    let mut ladder_state = assets
        .registry
        .state(assets.registry.default_state("minecraft:ladder").unwrap())
        .unwrap()
        .clone();
    ladder_state
        .properties
        .insert("facing".into(), "west".into());
    let ladder = assets.registry.id(&ladder_state).unwrap();
    let mut world = world;
    world.set(20, 6, 20, ladder).unwrap();
    let tick = |stand: &mut ArmorStand| {
        let mut scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        if let Some(step) = stand.tick_move(
            &mut scene,
            facts,
            climbing,
            StandMedium::Air,
            None,
            &[],
            context,
        ) {
            stand.tick_settle(StandMedium::Air, step);
        }
    };
    let mut climbing_stand = ArmorStand::new(1, Vec3::new(20.5, 6.0, 20.5), 0.0);
    climbing_stand.fall_flying = true;
    climbing_stand.velocity = Vec3::new(0.0, -1.0, 0.0);
    tick(&mut climbing_stand);
    assert!(!climbing_stand.fall_flying, "the climbable stops the glide");
    assert!(
        (climbing_stand.position.y - 5.85).abs() < 1.0e-6,
        "clamped to the climb slide, got {}",
        climbing_stand.position.y
    );
}

#[test]
fn a_stand_in_lava_halves_its_motion_and_sinks_by_a_quarter_of_gravity() {
    // LivingEntity.travelInLava, measured on the real server: a stand at
    // rest in deep lava has Motion.y -0.02, then -0.03, then -0.035.
    let step = StandStep {
        falling: true,
        friction: 1.0,
        gliding: false,
    };
    let mut stand = ArmorStand::new(1, Vec3::new(0.5, 100.0, 0.5), 0.0);
    let mut seen = Vec::new();
    for _ in 0..3 {
        stand.tick_settle(StandMedium::Lava { shallow: false }, step);
        seen.push(stand.velocity.y);
    }
    for (got, want) in seen.iter().zip([-0.02, -0.03, -0.035]) {
        assert!((got - want).abs() < 1e-12, "got {got}, want {want}");
    }
    // Shallow lava also applies the 0.8 and the gravity / 16 sink.
    let mut shallow = ArmorStand::new(1, Vec3::new(0.5, 100.0, 0.5), 0.0);
    shallow.velocity = Vec3::new(0.2, -0.1, 0.0);
    shallow.tick_settle(StandMedium::Lava { shallow: true }, step);
    assert!((shallow.velocity.x - 0.1).abs() < 1e-12);
    let want = -0.1 * f64::from(0.8f32) - 0.08 / 16.0 - 0.08 / 4.0;
    assert!((shallow.velocity.y - want).abs() < 1e-12);
    // Air is unchanged: gravity, then the 0.98 drag.
    let mut air = ArmorStand::new(1, Vec3::new(0.5, 100.0, 0.5), 0.0);
    air.tick_settle(StandMedium::Air, step);
    assert!((air.velocity.y + 0.0784).abs() < 1e-6);
}

#[test]
fn lava_depth_picks_the_shallow_or_deep_travel() {
    assert_eq!(StandMedium::from_heights(0.0, 0.0), StandMedium::Air);
    assert_eq!(StandMedium::from_heights(0.3, 1.0), StandMedium::Water);
    assert_eq!(
        StandMedium::from_heights(0.0, 0.4),
        StandMedium::Lava { shallow: true }
    );
    assert_eq!(
        StandMedium::from_heights(0.0, 1.975),
        StandMedium::Lava { shallow: false }
    );
}

#[test]
#[ignore = "daily"]
fn a_tick_keeps_the_previous_position_for_interpolation() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, collision, facts) = (&v.assets, &v.render, &v.collision, &v.facts);
    let world = World::test_scene(assets, render, 3).unwrap();
    let start = Vec3::new(20.5, 20.0, 20.5);
    let mut stand = ArmorStand::new(1, start, 0.0);
    stand.on_ground = false;
    // A summoned stand has no motion yet: the first tick only builds it
    // (vanilla moves by the velocity, then applies gravity), so it falls
    // from the second tick on (measured on the real server: drop 0, 0, 0.0784 blocks).
    tick_stand(&mut stand, &world, facts, collision);
    assert_eq!(stand.position, start);
    assert!((stand.velocity.y + 0.0784).abs() < 1e-6);
    tick_stand(&mut stand, &world, facts, collision);
    assert_eq!(stand.previous, start);
    assert!(
        stand.position.y < start.y,
        "an airborne stand must fall, y={}",
        stand.position.y
    );
    let mid = stand.previous.y + (stand.position.y - stand.previous.y) * 0.5;
    assert!(
        mid < start.y && mid > stand.position.y,
        "alpha 0.5 must sit between previous and current"
    );
}

#[test]
#[ignore = "daily"]
fn a_no_gravity_stand_stays_put() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, collision, facts) = (&v.assets, &v.render, &v.collision, &v.facts);
    let world = World::test_scene(assets, render, 3).unwrap();
    let start = Vec3::new(20.5, 20.0, 20.5);
    let mut stand = ArmorStand::new(1, start, 0.0);
    stand.on_ground = false;
    stand.no_gravity = true;
    // ArmorStand.travel does nothing without physics: measured on the real
    // server, Pos and Motion stay exactly as summoned for every tick.
    for _ in 0..5 {
        tick_stand(&mut stand, &world, facts, collision);
        assert_eq!(stand.position, start);
        assert_eq!(stand.velocity, Vec3::ZERO);
    }
    stand.no_gravity = false;
    tick_stand(&mut stand, &world, facts, collision);
    tick_stand(&mut stand, &world, facts, collision);
    assert!(stand.position.y < start.y, "gravity again once cleared");
}

#[test]
#[ignore = "daily"]
fn leather_boots_walk_on_powder_snow() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, collision, facts) = (&v.assets, &v.render, &v.collision, &v.facts);
    let mut world = World::test_scene(assets, render, 3).unwrap();
    let snow = assets
        .registry
        .default_state("minecraft:powder_snow")
        .unwrap();
    for x in 19..=21 {
        for z in 19..=21 {
            world.set(x, 10, z, snow).unwrap();
        }
    }
    let start = Vec3::new(20.5, 11.0, 20.5);
    let mut bare = ArmorStand::new(1, start, 0.0);
    bare.on_ground = true;
    for _ in 0..8 {
        tick_stand(&mut bare, &world, facts, collision);
    }
    assert!(
        bare.position.y < start.y - 0.2,
        "bare feet must sink into powder snow, y={}",
        bare.position.y
    );

    let mut booted = ArmorStand::new(2, start, 0.0);
    booted.on_ground = true;
    booted.equipment[2] = Some(ItemStack::new("minecraft:leather_boots", 1));
    for _ in 0..8 {
        tick_stand(&mut booted, &world, facts, collision);
    }
    assert!(
        (booted.position.y - start.y).abs() < 1.0e-6,
        "leather boots must walk on powder snow, y={}",
        booted.position.y
    );

    // `PowderSnowBlock.canEntityWalkOnPowderSnow` asks the entity type tag
    // first: a stand a datapack put in `powder_snow_walkable_mobs` walks
    // on it barefoot.
    let mut tagged = ArmorStand::new(3, start, 0.0);
    tagged.on_ground = true;
    tagged.powder_snow_walkable = true;
    for _ in 0..8 {
        tick_stand(&mut tagged, &world, facts, collision);
    }
    assert!(
        (tagged.position.y - start.y).abs() < 1.0e-6,
        "a stand in the powder snow walkable tag must walk on powder snow, y={}",
        tagged.position.y
    );
}

/// `PowderSnowBlock.getCollisionShape`: a stand that has fallen over 2.5 blocks lands on
/// the 0.9 high falling shape (vanilla 26.3: a stand dropped 6 blocks stops at y 301.9 on
/// powder snow at 301); with a shorter fall it goes into the snow.
#[test]
#[ignore = "daily"]
fn a_stand_falling_far_lands_on_top_of_powder_snow() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, collision, facts) = (&v.assets, &v.render, &v.collision, &v.facts);
    let mut world = World::test_scene(assets, render, 3).unwrap();
    let snow = assets
        .registry
        .default_state("minecraft:powder_snow")
        .unwrap();
    world.set(20, 10, 20, snow).unwrap();
    let top = 10.0 + f64::from(0.9f32);
    let drop = |fall_distance: f64| {
        let mut stand = ArmorStand::new(1, Vec3::new(20.5, 11.2, 20.5), 0.0);
        stand.velocity = Vec3::new(0.0, -0.5, 0.0);
        stand.enchantment_fall_distance = fall_distance;
        tick_stand(&mut stand, &world, facts, collision);
        stand.position.y
    };
    let landed = drop(3.0);
    assert!(
        (landed - top).abs() < 1.0e-9,
        "a fall over 2.5 blocks lands on the falling shape, y={landed}"
    );
    assert!(drop(1.0) < top, "a short fall goes into the snow");
}

/// `LivingEntity.handleOnClimbable` forgets the fall before the move, so powder snow sees
/// the forgotten fall: a stand that fell 3 blocks onto a ladder over powder snow climbs down
/// into the snow (0.15 a tick) instead of landing on its 0.9 high falling shape.
#[test]
#[ignore = "daily"]
fn a_stand_on_a_ladder_over_powder_snow_goes_into_it_after_the_climb_reset() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, facts) = (&v.assets, &v.facts);
    let (collision, motion) = (&v.collision, &v.motion);
    let registry = &assets.registry;
    let mut ladder = registry
        .state(registry.default_state("minecraft:ladder").unwrap())
        .unwrap()
        .clone();
    ladder.properties.insert("facing".into(), "west".into());
    let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
    world.chunks.insert(
        (1, 1),
        std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
    );
    world
        .set(20, 11, 20, registry.id(&ladder).unwrap())
        .unwrap();
    let snow = registry.default_state("minecraft:powder_snow").unwrap();
    world.set(20, 10, 20, snow).unwrap();
    let mut stand = ArmorStand::new(1, Vec3::new(20.5, 11.0, 20.5), 0.0);
    stand.velocity.y = -0.5;
    stand.enchantment_fall_distance = 3.0;
    let mut scene = SceneCollisions {
        world: &world,
        binding: collision,
        subject: None,
    };
    stand.tick(&mut scene, facts, &motion.climbing, false, None);
    let climbed = 11.0 - f64::from(0.15f32);
    assert!(
        (stand.position.y - climbed).abs() < 1.0e-9,
        "the climb forgot the fall: into the snow, y={}",
        stand.position.y
    );
}

/// A stand without leather boots collides in the context it always had for content
/// shapes declared per entity class (none, as a position context), with the entity
/// powder snow asks about; with boots it is the living context it had.
#[test]
fn a_stand_keeps_its_collision_context_class() {
    use horizon_world::collision_context::EntityContextKind;
    let mut stand = ArmorStand::new(1, Vec3::new(0.5, 64.0, 0.5), 0.0);
    stand.enchantment_fall_distance = 3.0;
    let context = crate::test_resources::server_loop_context();
    let bare = SceneCollisions::subject_context(Some(stand.powder_snow_subject(context)), 64.0);
    assert_eq!(bare.entity_kind(), EntityContextKind::None);
    assert!(bare.entity().is_some(), "powder snow sees the stand");
    stand.equipment[2] = Some(ItemStack::new("minecraft:leather_boots", 1));
    let booted = SceneCollisions::subject_context(Some(stand.powder_snow_subject(context)), 64.0);
    assert_eq!(booted.entity_kind(), EntityContextKind::Living);
}
