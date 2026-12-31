use super::honey_slide_tests::falling_item;
use super::*;

/// `Entity.restituteMovementAfterCollisions` reads the restitution of the block an item
/// lands on (`getBlockBounciness`), 0.8 of it for an item: a bed's bounces it as slime's
/// does (vanilla 26.3: an item dropped on a bed leaves it upward); stone's does not.
#[test]
#[ignore = "daily"]
fn an_item_landing_on_a_bed_bounces() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, facts, collision) = (&v.assets, &v.facts, &v.collision);
    let registry = &assets.registry;
    let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
    let state = |name: &str, properties: &[(&str, &str)]| {
        let mut state = registry
            .state(registry.default_state(name).unwrap())
            .unwrap()
            .clone();
        for (key, value) in properties {
            state.properties.insert((*key).into(), (*value).into());
        }
        registry.id(&state).unwrap()
    };
    let drop = |block| {
        let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
        world.chunks.insert(
            (1, 1),
            std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
        );
        world.set(20, 10, 20, block).unwrap();
        let mut item = falling_item(20.5, 11.0, 20.5, 0.0, -0.5, 0.0);
        item.tick(
            &world,
            registry,
            facts,
            collision,
            false,
            &fluids,
            &[],
            None,
            Some(&v.motion.blocks),
        );
        assert!(item.on_ground, "it landed");
        item.velocity.y
    };
    let bed = drop(state(
        "minecraft:red_bed",
        &[("part", "foot"), ("facing", "east")],
    ));
    assert!(bed > 0.0, "the bed bounces it: {bed}");
    let stone = drop(state("minecraft:stone", &[]));
    assert!(stone <= 0.0, "stone does not: {stone}");
}

/// `Entity.getOnPos` uses the reloadable wall tag, but fence gates
/// keep the support's height by block class, even with no tags.
#[test]
#[ignore = "daily"]
fn a_wall_removed_from_the_tag_no_longer_pins_the_step_height() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let registry = &v.assets.registry;
    let file = horizon_world::registry::BlockTableFile::open(
        &v.root.join("movement-properties.nbt"),
        registry,
    )
    .unwrap();
    let properties = horizon_world::movement_properties::MovementProperties::from_table(
        file.table("movement").unwrap(),
    )
    .unwrap();
    let blocks = properties.bind(&Default::default()).unwrap();
    let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
    world.chunks.insert(
        (1, 1),
        std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
    );
    let support = BlockPos::new(20, 3, 20);
    let feet = Vec3::new(20.5, 4.5, 20.5);
    for (block, y) in [
        ("minecraft:cobblestone_wall", 4),
        ("minecraft:oak_fence_gate", 3),
    ] {
        world
            .set(20, 3, 20, registry.default_state(block).unwrap())
            .unwrap();
        for offset in [0.2, 0.999_999] {
            let on = body_on_pos(&world, &v.facts, Some(&blocks), feet, Some(support), offset);
            assert_eq!(on.y, if offset > 0.5 { 3 } else { y }, "{block}");
        }
    }
}

/// `Entity.restituteMovementAfterCollisions`: a block in `minecraft:suppresses_bounce`
/// gives no bounce, slime too when a datapack puts it there.
#[test]
#[ignore = "daily"]
fn an_item_on_slime_in_suppresses_bounce_does_not_bounce() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, facts, collision) = (&v.assets, &v.facts, &v.collision);
    let registry = &assets.registry;
    let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
    let file = horizon_world::registry::BlockTableFile::open(
        &v.root.join("movement-properties.nbt"),
        registry,
    )
    .unwrap();
    let properties = horizon_world::movement_properties::MovementProperties::from_table(
        file.table("movement").unwrap(),
    )
    .unwrap();
    let blocks = properties
        .bind(&horizon_world::movement_properties::MovementTags {
            suppresses_bounce: ["minecraft:slime_block".to_owned()].into(),
            ..Default::default()
        })
        .unwrap();
    let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
    world.chunks.insert(
        (1, 1),
        std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
    );
    let slime = registry.default_state("minecraft:slime_block").unwrap();
    world.set(20, 10, 20, slime).unwrap();
    let mut item = falling_item(20.5, 11.0, 20.5, 0.0, -0.5, 0.0);
    item.tick(
        &world,
        registry,
        facts,
        collision,
        false,
        &fluids,
        &[],
        None,
        Some(&blocks),
    );
    assert!(item.on_ground, "it landed");
    assert!(item.velocity.y <= 0.0, "no bounce: {}", item.velocity.y);
}

#[test]
fn landing_on_slime_bounces_a_dropped_item_like_vanilla() {
    // Measured on a vanilla 26.3 server: an item falling at -0.6097 that
    // is stopped 0.4865 down leaves with 0.4950 / 0.98 after the bounce.
    let y = vertical_collision_velocity(-0.6097, -0.4865, ITEM_GRAVITY, true, true);
    assert!((y - 0.4950 / 0.98).abs() < 1e-3, "{y}");
    // A tiny landing: -0.0792 stopped after 0.06 gives 0.0862 (vanilla).
    let y = vertical_collision_velocity(-0.0792, -0.06, ITEM_GRAVITY, true, true);
    assert!((y - 0.0862).abs() < 1e-3, "{y}");
    assert_eq!(
        vertical_collision_velocity(-0.04, -0.01, ITEM_GRAVITY, true, true),
        0.0,
        "gravity alone is not a bounce"
    );
}

#[test]
fn landing_on_stone_or_hitting_a_ceiling_zeros_y() {
    assert_eq!(
        vertical_collision_velocity(-1.0, -0.5, ITEM_GRAVITY, true, false),
        0.0
    );
    assert_eq!(
        vertical_collision_velocity(1.0, 0.5, ITEM_GRAVITY, false, true),
        0.0
    );
}

#[test]
fn slime_step_on_drags_slow_vertical_speed_only() {
    let scale = slime_step_on_scale(0.0862).unwrap();
    assert!((scale - 0.41724).abs() < 1e-5);
    assert_eq!(slime_step_on_scale(0.1), None);
}

#[test]
fn a_moving_piston_carrying_slime_still_counts_as_slime() {
    assert!(slime_support_name("minecraft:slime_block", None));
    assert!(slime_support_name(
        "minecraft:moving_piston",
        Some("minecraft:slime_block")
    ));
    assert!(slime_support_name(
        "minecraft:air",
        Some("minecraft:slime_block")
    ));
    assert!(!slime_support_name(
        "minecraft:moving_piston",
        Some("minecraft:stone")
    ));
    assert!(!slime_support_name("minecraft:stone", None));
    assert!(!slime_support_name(
        "minecraft:honey_block",
        Some("minecraft:honey_block")
    ));
}

fn grounded_item() -> ItemEntity {
    let at = Vec3::new(0.5, 2.0, 0.5);
    ItemEntity {
        on_ground: true,
        age: 10,
        ticks: 10,
        ..dropped_item(at, ItemStack::new("minecraft:stone", 1))
    }
}

#[test]
fn a_piston_slime_bounce_launches_the_item_off_the_ground() {
    let mut item = grounded_item();
    item.piston_slime_bounce(Direction::Up);
    assert_eq!(item.velocity, Vec3::new(0.0, 1.0, 0.0));
    assert!(!item.on_ground);
    assert!(item.needs_sync);
    item.needs_sync = false;
    item.piston_slime_bounce(Direction::East);
    assert_eq!(item.velocity, Vec3::new(1.0, 1.0, 0.0));
    assert!(!item.on_ground);
    assert!(item.needs_sync);
}

#[test]
fn a_slime_landing_stays_upward_after_item_friction() {
    // ItemEntity then multiplies Y by 0.98F and applies -0.5 only if still
    // negative on the ground. A slime bounce must remain positive.
    let bounced =
        vertical_collision_velocity(-1.0, -0.5, ITEM_GRAVITY, true, true) * f64::from(0.98_f32);
    assert!(bounced > 0.0);
}

#[test]
fn item_air_drag_widens_get_air_drag() {
    // ItemEntity.tick: getAirDrag 0.98F, not the f64 0.98 (#6814).
    let mut item = super::honey_slide_tests::falling_item(0.5, 64.0, 0.5, 0.1, 0.2, -0.1);
    let world = World::new(horizon_world::registry::BlockStateId(0), 0);
    let facts = BlockFacts {
        states: Default::default(),
        contacts: Default::default(),
        air: horizon_world::registry::BlockStateId(0),
        woods: Default::default(),
        sign_texts: Default::default(),
        experience: Default::default(),
    };
    item.tick_settle(
        &world,
        &facts,
        true,
        ItemStep {
            old_velocity: item.velocity,
            vertical_contact: None,
            movement: Some(item.velocity),
            landed: None,
            prior_fall: item.fall_distance,
            fall_move: None,
            touched_water: false,
        },
        None,
        crate::test_resources::server_loop_context(),
    );
    assert_eq!(item.velocity.x.to_bits(), 0x3fb9_1687_3333_3334);
    assert_eq!(item.velocity.y.to_bits(), 0x3fc9_1687_3333_3334);
    assert_eq!(item.velocity.z.to_bits(), 0xbfb9_1687_3333_3334);
}

#[test]
fn item_fluid_drags_widen_float_constants() {
    // setUnderwaterMovement 0.99F / 5.0E-4F; setUnderLavaMovement 0.95F.
    let mut water = super::honey_slide_tests::falling_item(0.5, 64.0, 0.5, 0.1, 0.01, -0.2);
    water.set_fluid_movement(0.99_f32);
    assert_eq!(water.velocity.x.to_bits(), 0x3fb9_5810_6666_6667);
    assert_eq!(water.velocity.y.to_bits(), 0x3f85_8106_25ae_147b);
    assert_eq!(water.velocity.z.to_bits(), 0xbfc9_5810_6666_6667);
    let mut lava = super::honey_slide_tests::falling_item(0.5, 64.0, 0.5, 0.1, 0.01, -0.2);
    lava.set_fluid_movement(0.95_f32);
    assert_eq!(lava.velocity.x.to_bits(), 0x3fb8_51eb_8000_0000);
    assert_eq!(lava.velocity.y.to_bits(), 0x3f85_8106_25ae_147b);
    assert_eq!(lava.velocity.z.to_bits(), 0xbfc8_51eb_8000_0000);
}

#[test]
#[ignore = "daily"]
fn a_slime_bounce_marks_the_item_for_immediate_sync() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
    let collision = &v.collision;
    let mut world = World::test_scene(assets, render, 3).unwrap();
    let slime = assets
        .registry
        .default_state("minecraft:slime_block")
        .unwrap();
    for x in 19..=21 {
        for z in 19..=21 {
            world.set(x, 3, z, slime).unwrap();
        }
    }
    // ItemEntity.tick sets needsSync when getDeltaMovement().subtract(oldMovement).lengthSqr() > 0.01.
    let mut falling = grounded_item();
    falling.position = Vec3::new(20.5, 4.2, 20.5);
    falling.previous = falling.position;
    falling.velocity = Vec3::new(0.0, -0.5, 0.0);
    falling.on_ground = false;
    falling.age = 0;
    falling.id = 1;
    falling.tick(
        &world,
        &assets.registry,
        facts,
        collision,
        false,
        &fluids,
        &[],
        None,
        None,
    );
    assert_eq!(falling.position.y, 4.0);
    assert!(falling.velocity.y > 0.0);
    assert!(falling.on_ground);
    assert!(falling.needs_sync);

    // An idle tick where velocity only steps by -0.04 (0.04^2 = 0.0016 <= 0.01)
    // does not set needs_sync.
    falling.velocity = Vec3::ZERO;
    falling.needs_sync = false;
    falling.tick(
        &world,
        &assets.registry,
        facts,
        collision,
        false,
        &fluids,
        &[],
        None,
        None,
    );
    assert!(!falling.needs_sync);
}
