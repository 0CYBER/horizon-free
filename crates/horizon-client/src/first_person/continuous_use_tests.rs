use super::*;
#[test]
fn eating_and_throwing_have_use_poses_not_attack_poses() {
    let swing = item_pose(false, 0.0, 0.3, ItemPose::Swing);
    assert_ne!(
        swing,
        item_pose(
            false,
            0.0,
            0.3,
            ItemPose::Eat {
                remaining: 10.0,
                duration: 32.0,
                partial: 0.5
            }
        )
    );
    assert_ne!(
        swing,
        item_pose(false, 0.0, 0.3, ItemPose::Trident { ticks_used: 5.0 })
    );
    assert_ne!(swing, item_pose(false, 0.0, 0.3, ItemPose::Using));
}
#[test]
fn a_blocking_sword_is_turned_across_the_body() {
    // The CASE BLOCK transform of `FirstPersonHandsAndItemsRenderer` after the arm's place
    // (translate, -102.25 about X, 13.365 about Y, 78.05 about Z), multiplied out by hand:
    // where the hand's origin and the item's X axis land, for the right then the left arm.
    let cases: [(bool, [f32; 3], [f32; 3]); 2] = [
        (false, [0.4186, -0.44, -0.5786], [0.2015, -0.2544, -0.9459]),
        (true, [-0.4186, -0.44, -0.5786], [0.2015, 0.2544, 0.9459]),
    ];
    for (left, origin, x_axis) in cases {
        let m = item_pose(left, 0.0, 0.3, ItemPose::Block);
        let at = m.transform_point3(glam::Vec3::ZERO);
        let along = m.transform_vector3(glam::Vec3::X);
        for (got, want) in at.to_array().iter().zip(origin) {
            assert!((got - want).abs() < 2e-3, "{left}: origin {at}");
        }
        for (got, want) in along.to_array().iter().zip(x_axis) {
            assert!((got - want).abs() < 2e-3, "{left}: x axis {along}");
        }
    }
    // Blocking ignores the swing, like a use, and differs from a plain use.
    assert_eq!(
        item_pose(false, 0.0, 0.3, ItemPose::Block),
        item_pose(false, 0.0, 0.0, ItemPose::Block)
    );
    assert_ne!(
        item_pose(false, 0.0, 0.0, ItemPose::Block),
        item_pose(false, 0.0, 0.0, ItemPose::Using)
    );
}
