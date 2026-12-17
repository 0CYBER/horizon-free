// Test module extracted without changing its logical path.
use super::*;
use crate::pose::SizeAnswer;

/// `EntityEvent.Size`: an `entity_size` answer replaces the mob's dimensions while its
/// pose and vanilla size hold; a change to either goes back to vanilla's.
#[test]
fn a_size_answer_holds_until_the_pose_or_vanilla_size_changes() {
    let mut cow = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
    let vanilla = cow.vanilla_dims();
    assert_eq!(dims_array(cow.dims()), vanilla);
    cow.size_answer = Some(SizeAnswer {
        pose: cow.pose(),
        vanilla,
        size: Some([2.0, 3.0, 2.5]),
    });
    assert_eq!(cow.dims(), (2.0, 3.0, 2.5));
    assert_eq!(
        (cow.width(), cow.height(), cow.eye_height()),
        (2.0, 3.0, 2.5)
    );
    assert_eq!(cow.vanilla_dims(), vanilla);
    // A baby's vanilla size is another one: the answer no longer holds.
    crate::mobs::finalize::set_baby(&mut cow, true);
    assert_ne!(cow.vanilla_dims(), vanilla);
    assert_eq!(dims_array(cow.dims()), cow.vanilla_dims());
    // An answer that left vanilla's size changes nothing.
    cow.size_answer = Some(SizeAnswer {
        pose: cow.pose(),
        vanilla: cow.vanilla_dims(),
        size: None,
    });
    assert_eq!(dims_array(cow.dims()), cow.vanilla_dims());
}

#[test]
fn a_client_copy_mob_uses_its_synched_pose_not_its_bed_facing() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:villager".into();
    kind.species = crate::mobs::Species::Villager;
    let mut villager = Mob::new_remote(2, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    // Setting the bed facing (SLEEPING_POS_ID) moves the villager without changing DATA_POSE.
    villager.extra.ints[1] = 1;
    assert_eq!(villager.pose(), mod_api::Pose::Standing);
    // Synched DATA_POSE = Sleeping (id 2) changes the pose.
    crate::mobs::sync::set_pose(&mut villager, 2);
    assert_eq!(villager.pose(), mod_api::Pose::Sleeping);
}

#[test]
fn a_shulker_bounds_honours_a_holding_size_answer() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:shulker".into();
    kind.species = crate::mobs::Species::Shulker;
    kind.width = 1.0;
    kind.height = 1.0;
    kind.eye_height = 0.5;
    let mut shulker = Mob::new_remote(3, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    let vanilla_bounds = shulker.bounds();
    assert_eq!(vanilla_bounds.size().components(), [1.0, 1.0, 1.0]);
    shulker.size_answer = Some(SizeAnswer {
        pose: shulker.pose(),
        vanilla: shulker.vanilla_dims(),
        size: Some([2.0, 3.0, 1.0]),
    });
    assert_eq!(shulker.bounds().size().components(), [2.0, 3.0, 2.0]);
    shulker.size_answer = None;
    assert_eq!(shulker.bounds(), vanilla_bounds);
}
