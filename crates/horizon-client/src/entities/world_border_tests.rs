use super::*;

/// `Entity.move`'s last step, `getBlockSpeedFactor`: a dropped item sliding
/// over soul sand or honey keeps 40% of the horizontal speed it keeps over
/// stone, in the same tick. Skips quietly without the vanilla data (CI has none).
#[test]
#[ignore = "daily"]
fn a_dropped_item_on_soul_sand_or_honey_is_slowed_by_the_move() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
    let (collision, motion) = (&v.collision, &v.motion);
    let mut after = Vec::new();
    // The tops of the blocks: stone 1, soul sand 7/8, honey 15/16.
    for (block, top) in [
        ("minecraft:stone", 4.0),
        ("minecraft:soul_sand", 3.875),
        ("minecraft:honey_block", 3.9375),
    ] {
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let id = assets.registry.default_state(block).unwrap();
        for x in 18..=23 {
            for z in 19..=21 {
                world.set(x, 3, z, id).unwrap();
            }
        }
        let mut item = super::honey_slide_tests::falling_item(19.5, top, 20.5, 0.2, 0.0, 0.0);
        item.on_ground = true;
        item.tick(
            &world,
            &assets.registry,
            facts,
            collision,
            false,
            &fluids,
            &[],
            None,
            Some(&motion.blocks),
        );
        after.push(item.velocity.x);
    }
    let (stone, soul, honey) = (after[0], after[1], after[2]);
    assert!(stone > 0.0);
    assert!(
        (soul - stone * f64::from(0.4_f32)).abs() < 1.0e-9,
        "soul sand {soul} vs stone {stone}"
    );
    assert!(
        (honey - stone * f64::from(0.4_f32)).abs() < 1.0e-9,
        "honey {honey} vs stone {stone}"
    );
}

/// `Entity.collectColliders` (#7080): the world border's wall stops an
/// item and an experience orb as it stops the player. A border of size
/// 10 around (20, 20) has its east wall at x = 25; each body starts at
/// x = 24 on the flat ground of the test scene, moving 1.5 east.
#[test]
#[ignore = "daily"]
fn the_world_border_stops_items_and_experience_orbs() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
    let collision = &v.collision;
    let world = World::test_scene(assets, render, 3).unwrap();
    let border = BorderGeometry::new([20.0, 20.0], 10.0, 29_999_984).unwrap();
    for bordered in [false, true] {
        let border = bordered.then_some(&border);
        let mut item = super::honey_slide_tests::falling_item(24.0, 4.0, 20.5, 1.5, 0.0, 0.0);
        item.tick(
            &world,
            &assets.registry,
            facts,
            collision,
            false,
            &fluids,
            &[],
            border,
            None,
        );
        let mut orb = ExperienceOrb {
            stuck: horizon_core::geometry::Vec3::ZERO,
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            no_gravity: false,
            id: 2,
            position: Vec3::new(24.0, 4.0, 20.5),
            previous: Vec3::new(24.0, 4.0, 20.5),
            velocity: Vec3::new(1.5, 0.0, 0.0),
            value: 1,
            age: 0,
            on_ground: true,
            support: Default::default(),
            count: 1,
            ticks: 0,
            health: 5,
            air: 300,
            following: None,
            first_tick: false,
            fire_ticks: 0,
            size_answer: None,
        };
        orb.tick(
            &world,
            facts,
            collision,
            None,
            true,
            &mut || 0.0,
            border,
            &fluids,
            crate::test_resources::server_loop_context(),
            &mut |_, _| {},
        );
        for (what, east) in [
            ("item", item.bounds().max_position().x),
            ("orb", orb.bounds().max_position().x),
        ] {
            if bordered {
                assert!(
                    (east - 25.0).abs() < 1.0e-7,
                    "the {what} stops on the wall at x = 25, got {east}"
                );
            } else {
                assert!(east > 25.0, "no border: the {what} goes on, got {east}");
            }
        }
    }
}
