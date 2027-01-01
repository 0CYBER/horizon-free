use super::*;

fn orb(y: f64) -> ExperienceOrb {
    ExperienceOrb {
        stuck: horizon_core::geometry::Vec3::ZERO,
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        no_gravity: false,
        id: 1,
        position: Vec3::new(0.5, y, 0.5),
        previous: Vec3::new(0.5, y, 0.5),
        velocity: Vec3::new(0.0, 0.0, 0.0),
        value: 3,
        age: 0,
        on_ground: false,
        support: Default::default(),
        count: 1,
        ticks: 0,
        health: 5,
        air: 300,
        following: None,
        first_tick: false,
        fire_ticks: 0,
        size_answer: None,
    }
}

/// `ExperienceOrbRenderer.getBlockLightLevel`: the level's block light
/// plus 7, clamped to 15; the sky light is the level's own. The orb used
/// to be drawn at 10 in both nibbles, so an orb in a dark cave was washed
/// out and one in daylight at block light 5 was too dim.
#[test]
fn an_orb_is_seven_brighter_than_the_block_it_sits_in() {
    let light = |sky: i32, block: i32| (sky << 4) | block;
    // Sky 15, block 0 (daylight): sky stays 15, block goes to 7.
    assert_eq!(
        orb(64.0).render_light(light(15, 0)),
        (15 * 16) | ((7 * 16) << 8)
    );
    // A dark cave: sky 0, block 0 -> block 7, and no invented sky light.
    assert_eq!(orb(20.0).render_light(light(0, 0)), (7 * 16) << 8);
    // Torchlight 9 -> 15, the clamp, not 16.
    assert_eq!(orb(20.0).render_light(light(0, 9)), (15 * 16) << 8);
    assert_eq!(
        orb(20.0).render_light(light(15, 15)),
        (15 * 16) | ((15 * 16) << 8)
    );
}

/// `Entity.getLightProbePosition` is the eye position: an orb's box is
/// half a block, so it reads the light of the cell 0.425 above its feet.
#[test]
fn an_orb_is_lit_from_the_block_its_eye_is_in() {
    assert_eq!(orb(64.6).light_probe_y().floor(), 65.0);
    assert_eq!(orb(64.6).position.y.floor(), 64.0);
    // EntityDimensions stores the eye height as a float, widened by getEyeY.
    assert_eq!(orb(64.0).light_probe_y(), 64.0 + f64::from(0.425_f32));
}

/// `ExperienceOrbRenderer.submit`'s quad: a block tall about the orb's
/// centre, scaled by 0.3, so it spans -0.075 to +0.225 above the 0.1 the
/// pose is translated by. Horizon drew a symmetric 0.3 square, a quarter
/// of the sprite too low.
#[test]
fn the_orb_sprite_hangs_a_quarter_below_its_centre() {
    let off = ORB_QUAD.map(|[x, y]| [x * ORB_QUAD_SCALE, 0.1 + y * ORB_QUAD_SCALE]);
    let want = [
        [-0.15, 0.1 - 0.075],
        [0.15, 0.1 - 0.075],
        [0.15, 0.1 + 0.225],
        [-0.15, 0.1 + 0.225],
    ];
    for (got, want) in off.into_iter().zip(want) {
        assert!((got[0] - want[0]).abs() < 1e-6, "{got:?} vs {want:?}");
        assert!((got[1] - want[1]).abs() < 1e-6, "{got:?} vs {want:?}");
    }
}
