use super::*;

fn orb_dims() -> crate::pose::Dimensions {
    crate::pose::Dimensions::from_array([0.5, 0.5, 0.425])
}

fn contacts(from: Vec3, to: Vec3) -> usize {
    orb_lava_contacts(orb_dims(), from, to, to.subtract(from), |p| {
        (p == BlockPos::new(0, 0, 0)).then_some(OrbLava::Fluid(f64::from(8.0_f32 / 9.0)))
    })
    .0
}

#[test]
fn lava_uses_the_swept_box_and_fluid_height_not_the_feet_block() {
    let side = Vec3::new(-0.2, 0.1, 0.5);
    assert_eq!(contacts(side, side), 1);
    let above = Vec3::new(0.5, 0.95, 0.5);
    assert_eq!(contacts(above, above), 0);
    let through = Vec3::new(-1.0, 0.1, 0.5);
    let end = Vec3::new(2.0, 0.1, 0.5);
    assert_eq!(contacts(through, end), 1);
    let away = Vec3::new(-1.0, 0.1, -1.0);
    assert_eq!(contacts(away, away), 0);
}

#[test]
fn a_swept_cauldron_is_one_hit_even_across_two_legs() {
    let start = Vec3::new(-1.0, 0.5, 0.5);
    let end = Vec3::new(0.5, 0.5, 1.5);
    let contacts = orb_lava_contacts(orb_dims(), start, end, end.subtract(start), |p| {
        (p == BlockPos::new(0, 0, 0)).then_some(OrbLava::Cauldron)
    });
    assert_eq!(contacts, (1, true));
}

#[test]
fn axis_segments_do_not_damage_twice_for_the_same_lava_cell() {
    let from = Vec3::new(0.1, 0.1, 0.1);
    let to = Vec3::new(0.7, 0.2, 0.7);
    assert_eq!(contacts(from, to), 1);
    assert_eq!(
        orb_lava_contacts(orb_dims(), from, to, Vec3::new(0.1, 0.1, 0.9), |p| {
            (p == BlockPos::new(0, 0, 0)).then_some(OrbLava::Fluid(1.0))
        }),
        (1, false)
    );
}

#[test]
fn an_eye_height_override_keeps_a_painting_clear_of_its_support() {
    let mut painting = Painting {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id: 1,
        pos: [0; 3],
        facing: 0,
        variant: "minecraft:kebab".into(),
        width: 1,
        height: 1,
        check_interval: 0,
        size_answer: None,
    };
    painting.size_answer = Some(crate::pose::SizeAnswer {
        pose: mod_api::Pose::Standing,
        vanilla: painting.vanilla_dims(),
        size: Some([0.5, 0.5, 0.125]),
    });
    assert_eq!(painting.eye_height(), 0.125);
    assert_eq!(painting.bounds(), ([0.0; 3], [1.0, 1.0, 0.0625]));
}

#[test]
fn entity_size_answer_resizes_non_mob_entities_and_reverts_when_vanilla_changes() {
    use crate::pose::SizeAnswer;
    use crate::projectiles::{Projectile, ProjectileKind};

    let doubled = |vanilla: [f32; 3]| {
        Some(SizeAnswer {
            pose: mod_api::Pose::Standing,
            vanilla,
            size: Some([vanilla[0] * 2.0, vanilla[1] * 2.0, vanilla[2]]),
        })
    };

    let mut item = ItemEntity {
        on_ground: true,
        random: EntityRandom::own(crate::random_source::entity()),
        ..dropped_item(Vec3::ZERO, ItemStack::new("minecraft:stone", 1))
    };
    let item_v = item.vanilla_dims();
    item.size_answer = doubled(item_v);
    assert!((item.bounds().size().x - f64::from(item_v[0] * 2.0)).abs() < 1e-6);

    let mut orb = ExperienceOrb {
        stuck: horizon_core::geometry::Vec3::ZERO,
        attachment_lifetime: Default::default(),
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        id: 2,
        position: Vec3::ZERO,
        previous: Vec3::ZERO,
        velocity: Vec3::ZERO,
        value: 1,
        age: 0,
        on_ground: true,
        count: 1,
        ticks: 0,
        health: 5,
        air: 300,
        no_gravity: false,
        following: None,
        first_tick: false,
        fire_ticks: 0,
        fall_distance: 0.0,
        support: Default::default(),
        size_answer: None,
    };
    let orb_v = orb.vanilla_dims();
    orb.size_answer = doubled(orb_v);
    assert!((orb.bounds().size().x - f64::from(orb_v[0] * 2.0)).abs() < 1e-6);

    let mut proj = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
    let proj_v = proj.vanilla_dims();
    proj.size_answer = doubled(proj_v);
    assert!((proj.bounds().size().x - f64::from(proj_v[0] * 2.0)).abs() < 1e-6);

    // Armor stand reverts to new vanilla size when `small` changes.
    let mut stand = ArmorStand::new(3, Vec3::ZERO, 0.0);
    let stand_v = stand.vanilla_dims();
    stand.size_answer = doubled(stand_v);
    assert!((stand.bounds().size().y - f64::from(stand_v[1] * 2.0)).abs() < 1e-6);
    stand.small = true;
    let small_v = stand.vanilla_dims();
    assert!((stand.bounds().size().y - f64::from(small_v[1])).abs() < 1e-6);
}
