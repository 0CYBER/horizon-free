use super::Entity as _;
use horizon_client::entities::ExperienceOrb;

/// `Entity.teleportSetPosition`: yaw as given, pitch clamped to -90..90, on
/// every kind (the ones with no field of their own used to drop it).
#[test]
fn set_rotation_keeps_yaw_and_clamps_pitch_on_kinds_that_had_none() {
    let mut orb = ExperienceOrb {
        stuck: horizon_core::geometry::Vec3::ZERO,
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        join: Default::default(),
        section_order: 0,
        no_gravity: false,
        id: 0,
        position: horizon_core::geometry::Vec3::ZERO,
        previous: horizon_core::geometry::Vec3::ZERO,
        velocity: horizon_core::geometry::Vec3::ZERO,
        value: 1,
        age: 0,
        on_ground: false,
        support: Default::default(),
        count: 1,
        ticks: 0,
        health: 5,
        air: 300,
        rotation: [0.0, 0.0],
        following: None,
        first_tick: false,
        fire_ticks: 0,
        size_answer: None,
    };
    orb.set_rotation([90.0, 10.0]);
    assert_eq!(orb.rotation(), [90.0, 10.0]);
    orb.set_rotation([0.0, 200.0]);
    assert_eq!(orb.rotation(), [0.0, 90.0]);
}
