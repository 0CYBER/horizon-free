use super::*;

/// Gravity still stacks on idle ticks; waking every 4th tick zeroes Y on
/// the ground (`ItemEntity.tick` with `onGround`).
#[test]
#[ignore = "daily"]
fn a_resting_item_skips_move_three_of_four_ticks() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
    let collision = &v.collision;
    let mut world = World::test_scene(assets, render, 3).unwrap();
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    for x in 19..=21 {
        for z in 19..=21 {
            world.set(x, 3, z, stone).unwrap();
        }
    }
    let at = Vec3::new(20.5, 4.0, 20.5);
    let mut item = falling_item(at.x, at.y, at.z, 0.0, 0.0, 0.0);
    item.on_ground = true;
    item.age = 0;
    item.ticks = 0;
    item.id = 0;
    let mut ys = Vec::new();
    for _ in 0..8 {
        item.tick(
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
        ys.push(item.velocity.y);
    }
    // Idle ticks keep gravity; the 4th tick's move hits the floor and
    // clears Y (vanilla's sequence for a resting item).
    assert_eq!(ys, vec![-0.04, -0.08, -0.12, 0.0, -0.04, -0.08, -0.12, 0.0]);
    assert_eq!(item.position.y, at.y);
}

/// #4558: idle ticks still run `BubbleColumnBlock.entityInside`, so lift
/// builds and the next wake-up rises off the soul sand.
#[test]
#[ignore = "daily"]
fn a_grounded_item_in_a_soul_sand_column_rises() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
    let collision = &v.collision;
    let mut world = World::test_scene(assets, render, 3).unwrap();
    let soul = assets
        .registry
        .default_state("minecraft:soul_sand")
        .unwrap();
    let mut column = assets
        .registry
        .state(
            assets
                .registry
                .default_state("minecraft:bubble_column")
                .unwrap(),
        )
        .unwrap()
        .clone();
    column.properties.insert("drag".into(), "false".into());
    let column = assets.registry.resolve(&column).unwrap();
    for x in 19..=21 {
        for z in 19..=21 {
            world.set(x, 3, z, soul).unwrap();
            for y in 4..=8 {
                world.set(x, y, z, column).unwrap();
            }
        }
    }
    let at = Vec3::new(20.5, 4.0, 20.5);
    let mut item = falling_item(at.x, at.y, at.z, 0.0, 0.0, 0.0);
    item.on_ground = true;
    item.age = 0;
    item.id = 1;
    let before = item.position.y;
    for _ in 0..16 {
        item.tick(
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
    }
    assert!(
        item.position.y > before + 0.5,
        "expected rise from soul-sand column, y={} (was {})",
        item.position.y,
        before
    );
}

/// `Entity.sendBubbleColumnParticles` is for the top of a column only: an item
/// inside the column shows nothing, one in its surface block shows the block.
#[test]
#[ignore = "daily"]
fn an_item_at_the_top_of_a_bubble_column_is_at_its_surface() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let collision = &v.collision;
    let mut world = World::test_scene(assets, render, 3).unwrap();
    let mut column = assets
        .registry
        .state(
            assets
                .registry
                .default_state("minecraft:bubble_column")
                .unwrap(),
        )
        .unwrap()
        .clone();
    column.properties.insert("drag".into(), "false".into());
    let column = assets.registry.resolve(&column).unwrap();
    for y in 4..=8 {
        world.set(20, y, 20, column).unwrap();
    }
    let surfaces = |y: f64| {
        let item = falling_item(20.5, y, 20.5, 0.0, 0.0, 0.0);
        crate::motion::bubble_column_surfaces(
            &world,
            &assets.registry,
            facts,
            collision,
            item.bounds(),
        )
    };
    assert_eq!(surfaces(8.2), vec![BlockPos::new(20, 8, 20)]);
    assert_eq!(surfaces(5.0), Vec::new());
    // Straddling the two top blocks, it is still at the top of one column.
    assert_eq!(surfaces(7.9), vec![BlockPos::new(20, 8, 20)]);
    assert_eq!(surfaces(9.0), Vec::new());
}

/// A water entry's splash draws from the item's own random: 62 steps of it
/// (2 floats for the pitch, 6 bubbles of 3 doubles, 6 splashes of 2), and
/// none on the first tick or while it stays in water.
#[test]
fn a_splash_advances_the_items_own_random_by_62() {
    let mut item = falling_item(0.5, 64.0, 0.5, 0.0, -0.5, 0.0);
    let mut expected = item.random.clone();
    for _ in 0..62 {
        expected.next_int();
    }
    let mut splashes = 0;
    item.water_entry(true, false, item.velocity, &mut |_| splashes += 1);
    assert!(splashes > 0);
    assert_eq!(item.random.state(), expected.state());
    let after = item.random.state();
    item.water_entry(true, false, item.velocity, &mut |_| {});
    assert_eq!(
        item.random.state(),
        after,
        "still in water: no second splash"
    );
    let mut first = falling_item(0.5, 64.0, 0.5, 0.0, -0.5, 0.0);
    let before = first.random.state();
    first.water_entry(true, true, first.velocity, &mut |_| {});
    assert_eq!(first.random.state(), before, "no splash on the first tick");
}

/// `bounds`' ordered fast path must agree with `Aabb::new`'s Java
/// min/max bit for bit, signed zeros, infinities and NaNs included.
#[test]
fn bounds_match_aabb_new_bit_for_bit() {
    let bits = |b: Aabb| {
        let (lo, hi) = (b.min_position(), b.max_position());
        [
            lo.x.to_bits(),
            lo.y.to_bits(),
            lo.z.to_bits(),
            hi.x.to_bits(),
            hi.y.to_bits(),
            hi.z.to_bits(),
        ]
    };
    for position in [
        Vec3::new(0.5, 64.0, -0.5),
        Vec3::new(0.125, -0.0, -0.125),
        Vec3::new(-0.125, 0.0, 0.125),
        Vec3::new(f64::INFINITY, 1.0, f64::NEG_INFINITY),
        Vec3::new(f64::NAN, 1.0, 2.0),
        Vec3::new(1.0, f64::NAN, 2.0),
        Vec3::new(1.0, 2.0, f64::NAN),
        Vec3::new(1e300, -1e300, 0.0),
    ] {
        let mut item = falling_item(0.5, 64.0, 0.5, 0.0, 0.0, 0.0);
        item.position = position;
        let expected = Aabb::new(
            Vec3::new(position.x - 0.125, position.y, position.z - 0.125),
            Vec3::new(position.x + 0.125, position.y + 0.25, position.z + 0.125),
        );
        assert_eq!(bits(item.bounds()), bits(expected), "{position:?}");
    }
    // Effective sizes from an `entity_size` answer: ordered ones take
    // the fast path, the rest keep `Aabb::new`'s min/max (a negative
    // width swaps the corners under `new`).
    for size in [
        [0.5, 1.0, 0.2125],
        [0.0, 0.0, 0.2125],
        [-1.0, 0.25, 0.2125],
        [0.25, -0.5, 0.2125],
        [f32::NAN, 0.25, 0.2125],
        [0.25, f32::INFINITY, 0.2125],
    ] {
        let mut item = falling_item(0.5, 64.0, -0.5, 0.0, 0.0, 0.0);
        item.size_answer = Some(crate::pose::SizeAnswer {
            pose: mod_api::Pose::Standing,
            vanilla: item.vanilla_dims(),
            size: Some(size),
        });
        let (h, fh) = (f64::from(size[0]) / 2.0, f64::from(size[1]));
        let position = item.position;
        let expected = Aabb::new(
            Vec3::new(position.x - h, position.y, position.z - h),
            Vec3::new(position.x + h, position.y + fh, position.z + h),
        );
        assert_eq!(bits(item.bounds()), bits(expected), "{size:?}");
    }
}

pub(super) fn falling_item(x: f64, y: f64, z: f64, vx: f64, vy: f64, vz: f64) -> ItemEntity {
    let at = Vec3::new(x, y, z);
    ItemEntity {
        velocity: Vec3::new(vx, vy, vz),
        age: 10,
        ticks: 10,
        ..dropped_item(at, ItemStack::new("minecraft:stone", 1))
    }
}

fn old_delta_y(dy: f64) -> f64 {
    dy / f64::from(0.98_f32) + 0.08
}
fn new_delta_y(dy: f64) -> f64 {
    (dy - 0.08) * f64::from(0.98_f32)
}

#[test]
fn a_falling_item_beside_honey_slides_down() {
    // Item width 0.25: overlap 0.5625. Honey at (0, 10, 0); centre 0.5.
    // x = -0.0625 is against the west face (inset 1/16).
    let mut item = falling_item(-0.0625, 10.4, 0.5, 0.12, -0.20, 0.04);
    assert!(old_delta_y(-0.20) < -0.08);
    assert!(old_delta_y(-0.20) >= -0.13);
    item.honey_block_inside([0, 10, 0]);
    assert_eq!(item.velocity.x, 0.12);
    assert_eq!(item.velocity.z, 0.04);
    assert_eq!(item.velocity.y, new_delta_y(-0.05));
}

#[test]
fn a_fast_fall_scales_the_horizontal_speed() {
    let mut item = falling_item(-0.0625, 10.4, 0.5, 0.2, -0.30, -0.1);
    let old = old_delta_y(-0.30);
    assert!(old < -0.13);
    item.honey_block_inside([0, 10, 0]);
    let factor = -0.05 / old;
    assert_eq!(item.velocity.x, 0.2 * factor);
    assert_eq!(item.velocity.z, -0.1 * factor);
    assert_eq!(item.velocity.y, new_delta_y(-0.05));
}

#[test]
fn an_item_on_the_ground_or_on_top_does_not_slide() {
    let mut grounded = falling_item(-0.0625, 10.4, 0.5, 0.0, -0.20, 0.0);
    grounded.on_ground = true;
    grounded.honey_block_inside([0, 10, 0]);
    assert_eq!(grounded.velocity.y, -0.20);

    let mut on_top = falling_item(0.5, 10.9375, 0.5, 0.0, -0.20, 0.0);
    on_top.honey_block_inside([0, 10, 0]);
    assert_eq!(on_top.velocity.y, -0.20, "standing on the honey");
}

#[test]
fn a_centred_or_slow_item_does_not_slide() {
    let mut centred = falling_item(0.5, 10.4, 0.5, 0.0, -0.20, 0.0);
    centred.honey_block_inside([0, 10, 0]);
    assert_eq!(centred.velocity.y, -0.20, "inside, not on a side");

    let mut slow = falling_item(-0.0625, 10.4, 0.5, 0.0, -0.04, 0.0);
    assert!(old_delta_y(-0.04) >= -0.08);
    slow.honey_block_inside([0, 10, 0]);
    assert_eq!(slow.velocity.y, -0.04);
}
