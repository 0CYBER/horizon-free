//! The experience orb's saved form (docs: `entity_nbt::orb_to_nbt`) and the exact-total
//! write boundary that keeps a merge's result reloadable.
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::entities::ExperienceOrb;
use horizon_client::entity_nbt::{orb_to_nbt, orbs_from_nbt};
use horizon_core::geometry::Vec3;

fn orb(id: u32, value: i32, count: u32) -> ExperienceOrb {
    let at = Vec3::new(0.5, 70.0, 0.5);
    ExperienceOrb {
        stuck: horizon_core::geometry::Vec3::ZERO,
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        id,
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        value,
        age: 0,
        on_ground: true,
        support: Default::default(),
        count,
        fire_ticks: 0,
        ticks: 0,
        health: 5,
        air: 300,
        no_gravity: true,
        following: None,
        first_tick: false,
        size_answer: None,
    }
}

/// `ExperienceOrb.merge` keeps the younger age, even when it is below zero.
#[test]
#[ignore = "daily"]
fn resident_orbs_keep_the_signed_minimum_age() {
    with_game(|game| {
        let mut younger = orb(41, 3, 1);
        younger.age = -1000;
        game.orbs.push(orb(1, 3, 2));
        game.orbs.push(younger);
        game.merge_orb(0);
        assert_eq!(game.orbs.len(), 1);
        let saved = orb_to_nbt(&game.orbs[0], [0; 4]);
        let merged = orbs_from_nbt(&saved).remove(0);
        assert_eq!((merged.age, merged.count), (-1000, 3));
    });
}

/// Every pair `set_experience_orb` accepts reloads unchanged: `Value` is a short and
/// `Count` an int in the save.
#[test]
fn every_accepted_orb_value_and_count_survives_save_and_reload() {
    for (value, count) in [(11, 1), (32767, i32::MAX as u32), (-32768, 1)] {
        let back = orbs_from_nbt(&orb_to_nbt(&orb(1, value, count), [0; 4]));
        assert_eq!((back[0].value, back[0].count), (value, count));
    }
}

#[test]
#[ignore = "daily"]
fn mod_orb_age_writes_survive_a_reload_before_the_next_tick() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let dimension = game.dim.id().to_owned();
        let mut resident = orb(7, 3, 1);
        resident.age = -1000;
        game.orbs.push(resident);
        for (age, expected) in [
            (None, -1000),
            (Some(5999), 5999),
            (Some(32768), 32767),
            (Some(u32::MAX), 32767),
        ] {
            assert!(game.set_experience_orb(&dimension, 7, Some(5), None, age));
            let saved = orb_to_nbt(&game.orbs[0], [0; 4]);
            let reloaded = orbs_from_nbt(&saved).remove(0);
            assert_eq!((reloaded.value, reloaded.age), (5, expected));
        }
    });
}

/// A write outside the save's range is refused whole: no value changed, no count changed.
#[test]
#[ignore = "daily"]
fn set_experience_orb_refuses_a_write_a_save_cannot_hold() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.orbs.push(orb(7, 3, 2));
        let dimension = game.dim.id().to_owned();
        assert!(!game.set_experience_orb(&dimension, 7, Some(40_000), None, None));
        assert!(!game.set_experience_orb(&dimension, 7, None, Some(i32::MAX as u32 + 1), None));
        assert!(!game.set_experience_orb(&dimension, 7, None, Some(0), None));
        assert_eq!((game.orbs[0].value, game.orbs[0].count), (3, 2));
        assert!(game.set_experience_orb(&dimension, 7, Some(11), Some(1), None));
        assert_eq!((game.orbs[0].value, game.orbs[0].count), (11, 1));
    });
}
